// SPDX-License-Identifier: Apache-2.0

//! Bounded SOCKS5 TCP negotiation and byte-transparent relay.

use std::collections::BTreeSet;
use std::future::pending;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::watch;
use tokio::time::{timeout, Instant};

use crate::http1::{
    read_request_in_context, serve_http, HttpRequestContext, HttpRun, ObservationContext,
    ProtocolError,
};
use crate::{
    ApplicationEvent, ApplicationEventKind, DestinationAuthority, DestinationPolicy,
    GenericUdpDatagram, GenericUdpDirection, GenericUdpOutcome, ProtocolAccounting, ProtocolLimits,
    ProxyObservation, QuicAssociationGateway, QuicGatewayIoError, QuicGatewayTerminal,
    QuicInspectionPlan, QuicRefusalCode, SessionCapability, SocksClassification, SocksConnectEvent,
    SocksNegotiationEvent, SocksTransferEvent, SocksUdpEvent, UdpSocketError, UpstreamError,
    UpstreamStage,
};

const SOCKS_VERSION: u8 = 5;
const AUTH_VERSION: u8 = 1;
const USERNAME_PASSWORD: u8 = 2;
const NO_ACCEPTABLE_METHODS: u8 = 0xff;
const CONNECT: u8 = 1;
const UDP_ASSOCIATE: u8 = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SocksAddressType {
    Ipv4,
    Domain,
    Ipv6,
}

impl SocksAddressType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ipv4 => "ipv4",
            Self::Domain => "domain",
            Self::Ipv6 => "ipv6",
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SocksReplyCode {
    Succeeded = 0,
    GeneralFailure = 1,
    NetworkUnreachable = 3,
    HostUnreachable = 4,
    ConnectionRefused = 5,
    TtlExpired = 6,
    CommandNotSupported = 7,
    AddressTypeNotSupported = 8,
}

#[derive(Debug)]
pub(crate) struct ConnectRequest {
    authority: DestinationAuthority,
    address_type: SocksAddressType,
}

#[derive(Debug)]
pub(crate) struct UdpAssociateRequest {
    client_endpoint: Option<SocketAddr>,
    address_type: SocksAddressType,
}

#[derive(Debug)]
pub(crate) enum SocksRequest {
    Connect(ConnectRequest),
    UdpAssociate(UdpAssociateRequest),
}

pub(crate) struct SocksConnectionContext<'a> {
    pub limits: &'a ProtocolLimits,
    pub shutdown: watch::Receiver<bool>,
    pub session_id: &'a str,
    pub connection_id: u64,
    pub peer: SocketAddr,
    pub local: SocketAddr,
    pub sink: &'a crate::application::SharedEventSink,
    pub body_resources: crate::body::SessionBodyResources,
    pub buffer_bytes: usize,
    pub certificate_authority: std::sync::Arc<crate::SessionCertificateAuthority>,
    pub leaf_cache: std::sync::Arc<tokio::sync::Mutex<crate::LeafCache>>,
    pub tls_client_config: std::sync::Arc<rustls::ClientConfig>,
    pub key_log: Option<std::sync::Arc<crate::SessionKeyLog>>,
    pub quic_slots: std::sync::Arc<tokio::sync::Semaphore>,
    pub inspection_decider: Option<std::sync::Arc<dyn crate::InspectionDecider>>,
    pub inspection_slots: std::sync::Arc<tokio::sync::Semaphore>,
    pub on_association_inspection: &'a (dyn Fn(crate::InspectionDecision) + Send + Sync),
    /// Called at the actual stage boundary, before relay or association teardown.
    pub on_stage: &'a (dyn Fn(crate::ConnectionStage, bool) + Send + Sync),
    pub decision: crate::InspectionDecision,
}

pub(crate) async fn is_socks5(stream: &TcpStream, budget: Duration) -> bool {
    let mut byte = [0_u8; 1];
    matches!(timeout(budget, stream.peek(&mut byte)).await, Ok(Ok(1))) && byte[0] == SOCKS_VERSION
}

pub(crate) async fn serve_socks5(
    mut client: TcpStream,
    capability: &SessionCapability,
    policy: &DestinationPolicy,
    context: SocksConnectionContext<'_>,
) -> HttpRun {
    let SocksConnectionContext {
        limits,
        mut shutdown,
        session_id,
        connection_id,
        peer,
        local,
        sink,
        body_resources,
        buffer_bytes,
        certificate_authority,
        leaf_cache,
        tls_client_config,
        key_log,
        quic_slots,
        inspection_decider,
        inspection_slots,
        on_association_inspection,
        on_stage,
        decision,
    } = context;
    let mut accounting = ProtocolAccounting {
        socks_negotiations: 1,
        ..Default::default()
    };
    let result = tokio::select! {
        _ = shutdown.changed() => Err(SocksFailure::cancelled()),
        result = negotiate(&mut client, capability, limits.header_timeout) => result,
    };
    if let Err(failure) = result {
        if failure.authentication_refused {
            accounting.socks_auth_refused = 1;
        } else {
            accounting.parse_refused = 1;
        }
        accounting.timed_out = u64::from(failure.timed_out);
        crate::application::emit(
            sink,
            ApplicationEvent::now(
                session_id,
                connection_id,
                None,
                None,
                ApplicationEventKind::SocksNegotiation(SocksNegotiationEvent {
                    authenticated: false,
                }),
            ),
        );
        return failed(accounting, failure);
    }
    accounting.socks_auth_succeeded = 1;
    on_stage(crate::ConnectionStage::Authentication, true);
    crate::application::emit(
        sink,
        ApplicationEvent::now(
            session_id,
            connection_id,
            None,
            None,
            ApplicationEventKind::SocksNegotiation(SocksNegotiationEvent {
                authenticated: true,
            }),
        ),
    );

    on_stage(crate::ConnectionStage::Authority, false);
    let request = tokio::select! {
        _ = shutdown.changed() => Err(SocksFailure::cancelled()),
        result = read_request(&mut client, limits.header_timeout) => result,
    };
    let request = match request {
        Ok(request) => request,
        Err(failure) => {
            accounting.parse_refused = 1;
            if failure.request_command == Some(UDP_ASSOCIATE) {
                accounting.socks_udp_associate_requested = 1;
                accounting.socks_udp_associate_refused = 1;
            } else {
                accounting.socks_connect_refused = 1;
            }
            crate::application::emit(
                sink,
                ApplicationEvent::now(
                    session_id,
                    connection_id,
                    None,
                    None,
                    ApplicationEventKind::Error { code: failure.code },
                ),
            );
            let _ = write_reply(&mut client, failure.reply, None).await;
            return failed(accounting, failure);
        }
    };
    on_stage(crate::ConnectionStage::Authority, true);
    on_stage(crate::ConnectionStage::Protocol, true);
    let request = match request {
        SocksRequest::Connect(request) => request,
        SocksRequest::UdpAssociate(request) => {
            accounting.socks_udp_associate_requested = 1;
            return serve_udp_association(
                client,
                request,
                policy,
                UdpAssociationContext {
                    limits,
                    shutdown,
                    session_id,
                    connection_id,
                    peer,
                    local,
                    sink,
                    body_resources,
                    certificate_authority,
                    leaf_cache,
                    tls_client_config,
                    key_log,
                    quic_slots,
                    inspection_decider,
                    inspection_slots,
                    on_association_inspection,
                },
                accounting,
            )
            .await;
        }
    };
    accounting.socks_connect_requested = 1;
    match request.address_type {
        SocksAddressType::Ipv4 => accounting.socks_ipv4 = 1,
        SocksAddressType::Ipv6 => accounting.socks_ipv6 = 1,
        SocksAddressType::Domain => {
            accounting.socks_domain = 1;
            accounting.socks_dns_owned = 1;
        }
    }
    let authority_text = request.authority.lookup_host();
    let upstream = tokio::select! {
        _ = shutdown.changed() => Err(SocksFailure::cancelled()),
        result = crate::upstream::connect_upstream_observed(
            &request.authority,
            policy,
            limits.upstream,
            || on_stage(crate::ConnectionStage::UpstreamTcp, false),
        ) => {
            result.map_err(SocksFailure::upstream)
        }
    };
    let mut upstream = match upstream {
        Ok(upstream) => {
            on_stage(crate::ConnectionStage::UpstreamTcp, true);
            upstream
        }
        Err(failure) => {
            accounting.socks_connect_refused = 1;
            accounting.policy_refused = u64::from(failure.policy_refused);
            accounting.timed_out = u64::from(failure.timed_out);
            let _ = write_reply(&mut client, failure.reply, None).await;
            emit_connect(
                sink,
                session_id,
                connection_id,
                &authority_text,
                request.address_type,
                "refused",
                None,
                None,
                None,
            );
            return failed_with_observation(
                accounting,
                failure,
                observation(
                    session_id,
                    connection_id,
                    peer,
                    local,
                    &authority_text,
                    "inconclusive",
                ),
            );
        }
    };
    let bound = upstream.local_addr().ok();
    let selected_peer = upstream.peer_addr().ok();
    on_stage(crate::ConnectionStage::TunnelResponse, false);
    if let Err(error) = write_reply(&mut client, SocksReplyCode::Succeeded, bound).await {
        accounting.socks_connect_refused = 1;
        return failed(
            accounting,
            SocksFailure::new("socks-reply-write-failed", error.to_string()),
        );
    }
    on_stage(crate::ConnectionStage::TunnelResponse, true);
    accounting.socks_connect_succeeded = 1;
    let direct_owner =
        decision.owner_proof == "direct-original-socket-and-managed-process-instance";
    let classification_budget = if direct_owner {
        limits.header_timeout
    } else {
        limits.header_timeout.min(Duration::from_millis(25))
    };
    let partial_budget = if direct_owner {
        limits.header_timeout.min(Duration::from_millis(100))
    } else {
        classification_budget
    };
    let classification = classify_prefix(&client, classification_budget, partial_budget).await;
    match classification {
        SocksClassification::Http => accounting.socks_http = 1,
        SocksClassification::Tls => accounting.socks_tls = 1,
        SocksClassification::OpaqueTcp => accounting.socks_tcp_opaque = 1,
        SocksClassification::Undetermined => accounting.socks_tcp_undetermined = 1,
    }
    emit_connect(
        sink,
        session_id,
        connection_id,
        &authority_text,
        request.address_type,
        "connected",
        Some(classification),
        bound,
        selected_peer,
    );
    if classification == SocksClassification::Http
        && direct_owner
        && decision.action == crate::InspectionAction::Inspect
    {
        on_stage(crate::ConnectionStage::FirstRequest, false);
        let first =
            match read_request_in_context(&mut client, limits, HttpRequestContext::CleartextProxy)
                .await
            {
                Ok(Some(first)) if !first.is_connect() => first,
                Ok(Some(_)) => {
                    return failed(
                        accounting,
                        SocksFailure::new(
                            "direct-http-nested-connect",
                            "direct HTTP bytes contain a CONNECT request",
                        ),
                    )
                }
                Ok(None) => {
                    return failed(
                        accounting,
                        SocksFailure::new(
                            "direct-http-no-request",
                            "direct HTTP stream ended before its request",
                        ),
                    )
                }
                Err(error) => {
                    return HttpRun {
                        observations: Vec::new(),
                        accounting,
                        failure: Some(error),
                    }
                }
            };
        on_stage(crate::ConnectionStage::FirstRequest, true);
        let original = request.authority.clone();
        let original_port = original.port();
        let budgets = limits.upstream;
        let policy = policy.clone();
        let mut first_upstream = Some(upstream);
        let mut run = serve_http(
            client,
            first,
            capability,
            limits,
            ObservationContext {
                session_id,
                connection_id,
                client_peer: peer,
                proxy_local: local,
                protocol: "http",
                application_sink: sink.clone(),
                body_resources: body_resources.clone(),
            },
            false,
            move |requested| {
                let existing = first_upstream.take();
                let original = original.clone();
                let policy = policy.clone();
                async move {
                    if requested.port() != original_port {
                        return Err(ProtocolError::new(
                            "direct-http-port-mismatch",
                            "HTTP authority port differs from the selected original socket",
                        ));
                    }
                    match existing {
                        Some(stream) => Ok(stream),
                        None => crate::upstream::connect_upstream(&original, &policy, budgets)
                            .await
                            .map_err(|error| ProtocolError::new(error.code, error.detail)),
                    }
                }
            },
        )
        .await;
        carry_socks_connect_accounting(&mut run.accounting, &accounting);
        return run;
    }
    if classification == SocksClassification::Tls
        && direct_owner
        && decision.action == crate::InspectionAction::Inspect
    {
        // A failed leg has no negotiated version. Keep the connection and
        // stable code so the terminal result can distinguish trust failure
        // from a transport ending without a TLS alert.
        let tls_failure = |boundary, authority: &DestinationAuthority, code: &'static str| {
            crate::application::emit(
                sink,
                ApplicationEvent::now(
                    session_id,
                    connection_id,
                    None,
                    None,
                    ApplicationEventKind::Error { code },
                ),
            );
            crate::runtime::tls_observation(
                session_id,
                connection_id,
                peer,
                local,
                crate::runtime::tls_negotiation(boundary, authority, None, None),
                Some(code),
            )
        };
        on_stage(crate::ConnectionStage::ClientTls, false);
        let (mut client_tls, authority) = match crate::tls::accept_direct_client_tls(
            client,
            &request.authority,
            &certificate_authority,
            &leaf_cache,
            key_log.clone(),
            limits,
        )
        .await
        {
            Ok(result) => result,
            Err(error) => {
                return HttpRun {
                    observations: vec![tls_failure(
                        crate::TlsBoundary::Client,
                        &request.authority,
                        error.code,
                    )],
                    accounting,
                    failure: Some(error),
                }
            }
        };
        on_stage(crate::ConnectionStage::ClientTls, true);
        accounting.client_tls_completed = 1;
        let client_alpn = client_tls.get_ref().1.alpn_protocol().map(<[u8]>::to_vec);
        let client_facts = crate::runtime::tls_negotiation(
            crate::TlsBoundary::Client,
            &authority,
            client_tls.get_ref().1.protocol_version(),
            client_alpn.clone(),
        );
        crate::application::emit(
            sink,
            ApplicationEvent::now(
                session_id,
                connection_id,
                None,
                None,
                ApplicationEventKind::TlsNegotiation(client_facts.clone()),
            ),
        );
        let client_observation = crate::runtime::tls_observation(
            session_id,
            connection_id,
            peer,
            local,
            client_facts,
            None,
        );
        let upstream_config = client_alpn.as_ref().map_or_else(
            || crate::tls::upstream_client_config_without_alpn(&tls_client_config),
            |alpn| crate::tls::upstream_client_config_for_alpn(&tls_client_config, alpn.clone()),
        );
        on_stage(crate::ConnectionStage::UpstreamTls, false);
        let mut upstream_tls = match crate::upstream::connect_tls_over_upstream(
            &authority,
            upstream,
            limits.upstream,
            upstream_config.clone(),
        )
        .await
        {
            Ok(stream) => stream,
            Err(error) => {
                let mut failure = ProtocolError::new(error.code, error.detail);
                failure.boundary = Some("upstream");
                failure.tls_alert = error.tls_alert;
                failure.transport_category = error.transport_category;
                failure.os_error_code = error.os_error_code;
                return HttpRun {
                    observations: vec![
                        client_observation,
                        tls_failure(crate::TlsBoundary::Upstream, &authority, error.code),
                    ],
                    accounting,
                    failure: Some(failure),
                };
            }
        };
        on_stage(crate::ConnectionStage::UpstreamTls, true);
        accounting.upstream_tls_completed = 1;
        let upstream_alpn = upstream_tls.alpn_protocol();
        let alpn_matches = match client_alpn.as_deref() {
            Some(b"h2") => upstream_alpn.as_deref() == Some(b"h2"),
            Some(b"http/1.1") => matches!(upstream_alpn.as_deref(), Some(b"http/1.1") | None),
            None => upstream_alpn.is_none(),
            Some(_) => false,
        };
        if !alpn_matches {
            return HttpRun {
                observations: vec![client_observation],
                accounting,
                failure: Some(ProtocolError::new(
                    "direct-tls-alpn-mismatch",
                    "client and origin selected different application protocols",
                )),
            };
        }
        let upstream_facts = crate::runtime::tls_negotiation(
            crate::TlsBoundary::Upstream,
            &authority,
            upstream_tls.protocol_version(),
            upstream_alpn,
        );
        crate::application::emit(
            sink,
            ApplicationEvent::now(
                session_id,
                connection_id,
                None,
                None,
                ApplicationEventKind::TlsNegotiation(upstream_facts.clone()),
            ),
        );
        let upstream_observation = crate::runtime::tls_observation(
            session_id,
            connection_id,
            peer,
            local,
            upstream_facts,
            None,
        );
        if client_alpn.as_deref() == Some(b"h2") {
            let h2 = crate::http2::serve_http2(
                client_tls,
                upstream_tls,
                authority,
                crate::http2::Http2ConnectionContext {
                    limits: limits.clone(),
                    session_id: session_id.to_string(),
                    connection_id,
                    sink: sink.clone(),
                    body_resources,
                    blind_relay: false,
                },
            )
            .await;
            let mut protocol = h2.accounting;
            carry_socks_connect_accounting(&mut protocol, &accounting);
            return HttpRun {
                observations: vec![client_observation, upstream_observation],
                accounting: protocol,
                failure: h2.failure,
            };
        }
        let no_alpn = client_alpn.is_none();
        let (is_http, prefix) = if no_alpn {
            crate::runtime::read_protocol_prefix(
                &mut client_tls,
                limits.header_timeout.min(Duration::from_millis(25)),
                limits.max_header_bytes,
            )
            .await
        } else {
            (true, Vec::new())
        };
        let mut client_tls = crate::runtime::PrefixedIo::new(prefix, client_tls);
        if no_alpn && !is_http {
            let generic = crate::relay_generic(
                &mut client_tls,
                &mut upstream_tls,
                crate::GenericRelayContext {
                    limits,
                    upstream_read_timeout: Some(limits.upstream.read),
                    shutdown: &mut shutdown,
                    session_id,
                    connection_id,
                    sink,
                    body_resources,
                    buffer_bytes,
                    provenance: crate::GenericStreamProvenance::TlsDecrypted,
                },
            )
            .await;
            accounting.generic_streams_tls_intercepted = 1;
            accounting.generic_stream_bytes_observed = generic.report.observed_bytes;
            accounting.generic_stream_bytes_retained = generic.report.retained_bytes;
            accounting.generic_stream_bytes_omitted = generic.report.omitted_bytes;
            let failure = generic
                .error
                .map(|error| ProtocolError::new("direct-tls-relay-failed", format!("{error:?}")));
            return HttpRun {
                observations: vec![
                    client_observation,
                    upstream_observation,
                    crate::runtime::generic_tls_observation(
                        session_id,
                        connection_id,
                        peer,
                        local,
                        &authority,
                        failure.as_ref().map(|error| error.code),
                    ),
                ],
                accounting,
                failure,
            };
        }
        on_stage(crate::ConnectionStage::FirstRequest, false);
        let first =
            match read_request_in_context(&mut client_tls, limits, HttpRequestContext::HttpsTunnel)
                .await
            {
                Ok(Some(first)) if !first.is_connect() => first,
                Ok(Some(_)) => {
                    return HttpRun {
                        observations: vec![client_observation, upstream_observation],
                        accounting,
                        failure: Some(ProtocolError::new(
                            "direct-tls-nested-connect",
                            "nested CONNECT is unsupported",
                        )),
                    }
                }
                Ok(None) => {
                    return HttpRun {
                        observations: vec![client_observation, upstream_observation],
                        accounting,
                        failure: Some(ProtocolError::new(
                            "direct-tls-no-http",
                            "TLS ended before HTTP request",
                        )),
                    }
                }
                Err(error) => {
                    return HttpRun {
                        observations: vec![client_observation, upstream_observation],
                        accounting,
                        failure: Some(error),
                    }
                }
            };
        on_stage(crate::ConnectionStage::FirstRequest, true);
        let original = request.authority.clone();
        let tls_identity = authority.clone();
        let mut first_upstream = Some(upstream_tls);
        let mut run = serve_http(
            client_tls,
            first,
            capability,
            limits,
            ObservationContext {
                session_id,
                connection_id,
                client_peer: peer,
                proxy_local: local,
                protocol: "https",
                application_sink: sink.clone(),
                body_resources,
            },
            false,
            move |requested| {
                let existing = first_upstream.take();
                let original = original.clone();
                let tls_identity = tls_identity.clone();
                let policy = policy.clone();
                let limits = limits.clone();
                let upstream_config = upstream_config.clone();
                async move {
                    if requested.port() != original.port() {
                        return Err(ProtocolError::new(
                            "direct-tls-port-mismatch",
                            "HTTP authority port differs from original socket",
                        ));
                    }
                    match existing {
                        Some(stream) => Ok(stream),
                        None => {
                            crate::tls::connect_verified_tls_to_destination(
                                original,
                                tls_identity,
                                policy,
                                limits,
                                upstream_config,
                            )
                            .await
                        }
                    }
                }
            },
        )
        .await;
        carry_socks_connect_accounting(&mut run.accounting, &accounting);
        run.accounting.client_tls_completed = accounting.client_tls_completed;
        run.accounting.upstream_tls_completed = accounting.upstream_tls_completed;
        run.observations
            .splice(0..0, [client_observation, upstream_observation]);
        return run;
    }
    let provenance = match classification {
        SocksClassification::Tls => crate::GenericStreamProvenance::TlsEncrypted,
        SocksClassification::Http => crate::GenericStreamProvenance::TcpPlaintext,
        SocksClassification::OpaqueTcp | SocksClassification::Undetermined => {
            crate::GenericStreamProvenance::Unknown
        }
    };
    match classification {
        SocksClassification::Tls => accounting.generic_streams_tls_opaque = 1,
        SocksClassification::Http => {
            accounting.generic_streams_plain = 1;
        }
        SocksClassification::OpaqueTcp | SocksClassification::Undetermined => {
            accounting.generic_streams_unknown = 1;
        }
    }
    let muted_sink: crate::application::SharedEventSink = None;
    let relay_limits = ProtocolLimits {
        capture_payloads: decision.action != crate::InspectionAction::Uninspected
            && limits.capture_payloads,
        ..limits.clone()
    };
    let stream_sink = if decision.action == crate::InspectionAction::Uninspected {
        &muted_sink
    } else {
        sink
    };
    let forwarding = crate::relay_generic(
        &mut client,
        &mut upstream,
        crate::GenericRelayContext {
            limits: &relay_limits,
            upstream_read_timeout: (decision.action == crate::InspectionAction::Inspect)
                .then_some(limits.upstream.read),
            shutdown: &mut shutdown,
            session_id,
            connection_id,
            sink: stream_sink,
            body_resources,
            buffer_bytes,
            provenance,
        },
    )
    .await;
    let report = forwarding.report;
    let client_bytes = report.client_to_upstream_bytes;
    let upstream_bytes = report.upstream_to_client_bytes;
    accounting.socks_client_bytes = client_bytes;
    accounting.socks_upstream_bytes = upstream_bytes;
    accounting.generic_stream_bytes_observed = report.observed_bytes;
    accounting.generic_stream_bytes_retained = report.retained_bytes;
    accounting.generic_stream_bytes_omitted = report.omitted_bytes;
    if decision.action == crate::InspectionAction::Uninspected {
        accounting.relay_client_bytes = client_bytes;
        accounting.relay_upstream_bytes = upstream_bytes;
    }
    crate::application::emit(
        sink,
        ApplicationEvent::now(
            session_id,
            connection_id,
            None,
            None,
            ApplicationEventKind::SocksTransfer(SocksTransferEvent {
                client_to_upstream_bytes: client_bytes,
                upstream_to_client_bytes: upstream_bytes,
            }),
        ),
    );
    match forwarding.error {
        None => HttpRun {
            observations: vec![observation(
                session_id,
                connection_id,
                peer,
                local,
                &authority_text,
                classification.as_str(),
            )],
            accounting,
            failure: None,
        },
        Some(error) => {
            let failure = match error {
                crate::GenericRelayFailure::IdleTimeout => {
                    SocksFailure::timeout("socks-forward-timeout", SocksReplyCode::TtlExpired)
                }
                crate::GenericRelayFailure::OperationTimeout => SocksFailure::timeout(
                    "socks-forward-operation-timeout",
                    SocksReplyCode::TtlExpired,
                ),
                crate::GenericRelayFailure::Cancelled => SocksFailure::cancelled(),
                crate::GenericRelayFailure::Transport(error) => {
                    SocksFailure::new("socks-forward-failed", error.to_string())
                }
            };
            accounting.timed_out = u64::from(failure.timed_out);
            failed_with_observation(
                accounting,
                failure,
                observation(
                    session_id,
                    connection_id,
                    peer,
                    local,
                    &authority_text,
                    classification.as_str(),
                ),
            )
        }
    }
}

fn carry_socks_connect_accounting(target: &mut ProtocolAccounting, source: &ProtocolAccounting) {
    target.socks_negotiations = source.socks_negotiations;
    target.socks_auth_succeeded = source.socks_auth_succeeded;
    target.socks_connect_requested = source.socks_connect_requested;
    target.socks_connect_succeeded = source.socks_connect_succeeded;
    target.socks_ipv4 = source.socks_ipv4;
    target.socks_ipv6 = source.socks_ipv6;
    target.socks_domain = source.socks_domain;
    target.socks_http = source.socks_http;
    target.socks_tls = source.socks_tls;
}

pub(crate) async fn negotiate<S>(
    stream: &mut S,
    capability: &SessionCapability,
    budget: Duration,
) -> Result<(), SocksFailure>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let deadline = Instant::now() + budget;
    let mut head = [0_u8; 2];
    read_exact_until(stream, &mut head, deadline, "socks-greeting").await?;
    if head[0] != SOCKS_VERSION || head[1] == 0 {
        return Err(SocksFailure::auth("socks-greeting-invalid"));
    }
    let mut methods = vec![0_u8; usize::from(head[1])];
    read_exact_until(stream, &mut methods, deadline, "socks-methods").await?;
    if !methods.contains(&USERNAME_PASSWORD) {
        let _ = stream
            .write_all(&[SOCKS_VERSION, NO_ACCEPTABLE_METHODS])
            .await;
        return Err(SocksFailure::auth("socks-auth-method-required"));
    }
    stream
        .write_all(&[SOCKS_VERSION, USERNAME_PASSWORD])
        .await
        .map_err(|error| SocksFailure::new("socks-method-write-failed", error.to_string()))?;
    let mut auth_head = [0_u8; 2];
    read_exact_until(stream, &mut auth_head, deadline, "socks-auth-head").await?;
    if auth_head[0] != AUTH_VERSION || auth_head[1] == 0 {
        let _ = stream.write_all(&[AUTH_VERSION, 1]).await;
        return Err(SocksFailure::auth("socks-auth-malformed"));
    }
    let mut username = vec![0_u8; usize::from(auth_head[1])];
    read_exact_until(stream, &mut username, deadline, "socks-username").await?;
    let mut password_len = [0_u8; 1];
    read_exact_until(stream, &mut password_len, deadline, "socks-password-length").await?;
    if password_len[0] == 0 {
        let _ = stream.write_all(&[AUTH_VERSION, 1]).await;
        return Err(SocksFailure::auth("socks-auth-malformed"));
    }
    let mut password = zeroize::Zeroizing::new(vec![0_u8; usize::from(password_len[0])]);
    read_exact_until(stream, password.as_mut_slice(), deadline, "socks-password").await?;
    if !capability.authenticates_socks_credentials(&username, &password) {
        let _ = stream.write_all(&[AUTH_VERSION, 1]).await;
        return Err(SocksFailure::auth("socks-auth-refused"));
    }
    stream
        .write_all(&[AUTH_VERSION, 0])
        .await
        .map_err(|error| SocksFailure::new("socks-auth-write-failed", error.to_string()))
}

pub(crate) async fn read_request<S>(
    stream: &mut S,
    budget: Duration,
) -> Result<SocksRequest, SocksFailure>
where
    S: AsyncRead + Unpin,
{
    let deadline = Instant::now() + budget;
    let mut prefix = [0_u8; 2];
    read_exact_until(stream, &mut prefix, deadline, "socks-request-prefix").await?;
    let command = prefix[1];
    let mut suffix = [0_u8; 2];
    read_exact_until(stream, &mut suffix, deadline, "socks-request-head")
        .await
        .map_err(|failure| failure.for_request_command(command))?;
    let head = [prefix[0], prefix[1], suffix[0], suffix[1]];
    let result = async {
        if head[0] != SOCKS_VERSION || head[2] != 0 {
            return Err(SocksFailure::reply(
                "socks-request-invalid",
                SocksReplyCode::GeneralFailure,
            ));
        }
        let (host, address_type) = match head[3] {
            1 => {
                let mut octets = [0_u8; 4];
                read_exact_until(stream, &mut octets, deadline, "socks-ipv4").await?;
                (
                    IpAddr::V4(Ipv4Addr::from(octets)).to_string(),
                    SocksAddressType::Ipv4,
                )
            }
            3 => {
                let mut length = [0_u8; 1];
                read_exact_until(stream, &mut length, deadline, "socks-domain-length").await?;
                if length[0] == 0 {
                    return Err(SocksFailure::reply(
                        "socks-domain-empty",
                        SocksReplyCode::AddressTypeNotSupported,
                    ));
                }
                let mut bytes = vec![0_u8; usize::from(length[0])];
                read_exact_until(stream, &mut bytes, deadline, "socks-domain").await?;
                let domain = std::str::from_utf8(&bytes).map_err(|_| {
                    SocksFailure::reply(
                        "socks-domain-invalid",
                        SocksReplyCode::AddressTypeNotSupported,
                    )
                })?;
                (domain.to_string(), SocksAddressType::Domain)
            }
            4 => {
                let mut octets = [0_u8; 16];
                read_exact_until(stream, &mut octets, deadline, "socks-ipv6").await?;
                (
                    format!("[{}]", Ipv6Addr::from(octets)),
                    SocksAddressType::Ipv6,
                )
            }
            _ => {
                return Err(SocksFailure::reply(
                    "socks-address-type-unsupported",
                    SocksReplyCode::AddressTypeNotSupported,
                ))
            }
        };
        let mut port = [0_u8; 2];
        read_exact_until(stream, &mut port, deadline, "socks-port").await?;
        let port = u16::from_be_bytes(port);
        if head[1] == UDP_ASSOCIATE {
            let client_endpoint = match address_type {
                SocksAddressType::Ipv4 | SocksAddressType::Ipv6 => {
                    let ip = host
                        .trim_matches(['[', ']'])
                        .parse::<IpAddr>()
                        .map_err(|_| {
                            SocksFailure::reply(
                                "socks-udp-client-address-invalid",
                                SocksReplyCode::AddressTypeNotSupported,
                            )
                        })?;
                    if ip.is_unspecified() {
                        (port != 0).then(|| SocketAddr::new(ip, port))
                    } else {
                        Some(SocketAddr::new(ip, port))
                    }
                }
                SocksAddressType::Domain => {
                    return Err(SocksFailure::reply(
                        "socks-udp-client-domain-unsupported",
                        SocksReplyCode::AddressTypeNotSupported,
                    ));
                }
            };
            return Ok(SocksRequest::UdpAssociate(UdpAssociateRequest {
                client_endpoint,
                address_type,
            }));
        }
        if head[1] != CONNECT {
            return Err(SocksFailure::reply(
                "socks-command-unsupported",
                SocksReplyCode::CommandNotSupported,
            ));
        }
        let authority =
            DestinationAuthority::parse(&format!("{host}:{port}")).map_err(|error| {
                SocksFailure::reply(error.code, SocksReplyCode::AddressTypeNotSupported)
            })?;
        Ok(SocksRequest::Connect(ConnectRequest {
            authority,
            address_type,
        }))
    }
    .await;
    result.map_err(|failure| failure.for_request_command(command))
}

struct UdpAssociationContext<'a> {
    limits: &'a ProtocolLimits,
    shutdown: watch::Receiver<bool>,
    session_id: &'a str,
    connection_id: u64,
    peer: SocketAddr,
    local: SocketAddr,
    sink: &'a crate::application::SharedEventSink,
    body_resources: crate::body::SessionBodyResources,
    certificate_authority: std::sync::Arc<crate::SessionCertificateAuthority>,
    leaf_cache: std::sync::Arc<tokio::sync::Mutex<crate::LeafCache>>,
    tls_client_config: std::sync::Arc<rustls::ClientConfig>,
    key_log: Option<std::sync::Arc<crate::SessionKeyLog>>,
    quic_slots: std::sync::Arc<tokio::sync::Semaphore>,
    inspection_decider: Option<std::sync::Arc<dyn crate::InspectionDecider>>,
    inspection_slots: std::sync::Arc<tokio::sync::Semaphore>,
    on_association_inspection: &'a (dyn Fn(crate::InspectionDecision) + Send + Sync),
}

async fn serve_udp_association(
    mut control: TcpStream,
    request: UdpAssociateRequest,
    policy: &DestinationPolicy,
    context: UdpAssociationContext<'_>,
    mut accounting: ProtocolAccounting,
) -> HttpRun {
    let UdpAssociationContext {
        limits,
        mut shutdown,
        session_id,
        connection_id,
        peer,
        local,
        sink,
        body_resources,
        certificate_authority,
        leaf_cache,
        tls_client_config,
        key_log,
        quic_slots,
        inspection_decider,
        inspection_slots,
        on_association_inspection,
    } = context;
    let claimed = request.client_endpoint.map(|address| {
        if address.ip().is_unspecified() {
            SocketAddr::new(peer.ip(), address.port())
        } else {
            crate::upstream::canonical_address(address)
        }
    });
    if claimed.is_some_and(|address| {
        crate::upstream::canonical_address(address).ip()
            != crate::upstream::canonical_address(peer).ip()
    }) {
        accounting.socks_udp_associate_refused = 1;
        let failure = SocksFailure::reply(
            "socks-udp-client-address-refused",
            SocksReplyCode::ConnectionRefused,
        );
        let _ = write_reply(&mut control, failure.reply, None).await;
        emit_udp(
            sink,
            session_id,
            connection_id,
            "association",
            "client-address-refused",
            Some(request.address_type),
            claimed,
            0,
            0,
        );
        return failed(accounting, failure);
    }

    let relay_bind = SocketAddr::new(local.ip(), 0);
    let relay = match UdpSocket::bind(relay_bind).await {
        Ok(socket) => socket,
        Err(error) => {
            accounting.socks_udp_associate_refused = 1;
            let failure = SocksFailure::new("socks-udp-bind-failed", error.to_string());
            let _ = write_reply(&mut control, failure.reply, None).await;
            return failed(accounting, failure);
        }
    };
    let upstream_v4 = match UdpSocket::bind("0.0.0.0:0").await {
        Ok(socket) => socket,
        Err(error) => {
            accounting.socks_udp_associate_refused = 1;
            let failure = SocksFailure::new("socks-udp-ipv4-bind-failed", error.to_string());
            let _ = write_reply(&mut control, failure.reply, None).await;
            return failed(accounting, failure);
        }
    };
    let upstream_v6 = UdpSocket::bind("[::]:0").await.ok();
    let relay_address = match relay.local_addr() {
        Ok(address) => address,
        Err(error) => {
            accounting.socks_udp_associate_refused = 1;
            return failed(
                accounting,
                SocksFailure::new("socks-udp-local-address-failed", error.to_string()),
            );
        }
    };
    if let Err(error) =
        write_reply(&mut control, SocksReplyCode::Succeeded, Some(relay_address)).await
    {
        accounting.socks_udp_associate_refused = 1;
        return failed(
            accounting,
            SocksFailure::new("socks-udp-reply-write-failed", error.to_string()),
        );
    }
    accounting.socks_udp_associate_succeeded = 1;
    emit_udp(
        sink,
        session_id,
        connection_id,
        "association",
        if claimed.is_some_and(|value| value.port() != 0) {
            "declared-client"
        } else {
            "awaiting-client"
        },
        Some(request.address_type),
        Some(relay_address),
        0,
        0,
    );

    let capacity = limits.max_socks_udp_datagram_bytes.saturating_add(1);
    let upstream_capacity = limits
        .max_socks_udp_datagram_bytes
        .saturating_sub(22)
        .saturating_add(1);
    let mut client_buffer = vec![0_u8; capacity];
    let mut upstream_v4_buffer = vec![0_u8; upstream_capacity];
    let mut upstream_v6_buffer = vec![0_u8; upstream_capacity];
    let mut client_endpoint = claimed.filter(|value| value.port() != 0);
    let mut association_inspection = None;
    let mut peers = BTreeSet::new();
    let mut quic = None;
    let mut quic_buffer = vec![0_u8; upstream_capacity];
    let quic_session_retained = std::sync::Arc::clone(&body_resources.retained);
    let mut datagrams = GenericUdpObserver::new(body_resources);
    let muted_sink: crate::application::SharedEventSink = None;
    let muted_limits = ProtocolLimits {
        capture_payloads: false,
        ..limits.clone()
    };
    let idle = tokio::time::sleep(limits.idle_timeout);
    tokio::pin!(idle);
    let terminal = loop {
        let mut control_byte = [0_u8; 1];
        let relay_association =
            association_inspection.is_some_and(|decision: crate::InspectionDecision| {
                decision.action == crate::InspectionAction::Uninspected
            });
        let reply_sink = if relay_association { &muted_sink } else { sink };
        let reply_limits = if relay_association {
            &muted_limits
        } else {
            limits
        };
        tokio::select! {
            biased;
            _ = shutdown.changed() => break Err(SocksFailure::cancelled()),
            result = control.read(&mut control_byte) => match result {
                Ok(0) => break Ok("control-closed"),
                Ok(_) => break Err(SocksFailure::new(
                    "socks-udp-control-data-unexpected",
                    "UDP association control connection carried unexpected data",
                )),
                Err(error) => break Err(SocksFailure::new(
                    "socks-udp-control-read-failed",
                    error.to_string(),
                )),
            },
            result = relay.recv_from(&mut client_buffer) => {
                let (read, source) = match result {
                    Ok(value) => value,
                    Err(error) => {
                        emit_udp_socket_error(
                            sink, session_id, connection_id, GenericUdpDirection::ClientToUpstream,
                            "receive", "socks-udp-client-read-failed", None,
                            io_kind(error.kind()), &mut accounting,
                        );
                        break Err(SocksFailure::new("socks-udp-client-read-failed", error.to_string()));
                    }
                };
                accounting.socks_udp_client_datagrams = accounting.socks_udp_client_datagrams.saturating_add(1);
                if crate::upstream::canonical_address(source).ip()
                    != crate::upstream::canonical_address(peer).ip()
                    || client_endpoint.is_some_and(|expected| {
                        crate::upstream::canonical_address(expected)
                            != crate::upstream::canonical_address(source)
                    })
                {
                    accounting.socks_udp_source_dropped = accounting.socks_udp_source_dropped.saturating_add(1);
                    emit_udp(sink, session_id, connection_id, "drop", "client-source-refused", None, Some(source), 0, peers.len());
                    if let Some(gateway) = quic.as_ref() {
                        accounting.quic_pairs_refused = accounting.quic_pairs_refused.saturating_add(1);
                        accounting.quic_migration_refused = accounting.quic_migration_refused.saturating_add(1);
                        crate::application::emit(
                            sink,
                            crate::QuicEvidenceObserver::new(gateway.plan().clone())
                                .refusal(QuicRefusalCode::MigrationRefused),
                        );
                        break Err(SocksFailure::new(
                            QuicRefusalCode::MigrationRefused.as_str(),
                            "QUIC client endpoint changed after admission",
                        ));
                    }
                    continue;
                }
                if read > limits.max_socks_udp_datagram_bytes {
                    accounting.socks_udp_oversized_dropped = accounting.socks_udp_oversized_dropped.saturating_add(1);
                    emit_udp(sink, session_id, connection_id, "drop", "oversized", None, Some(source), read as u64, peers.len());
                    continue;
                }
                let datagram = match parse_udp_datagram(&client_buffer[..read]) {
                    Ok(value) => value,
                    Err(UdpFrameError::Fragmented) => {
                        accounting.socks_udp_fragment_dropped = accounting.socks_udp_fragment_dropped.saturating_add(1);
                        emit_udp(sink, session_id, connection_id, "drop", "fragmentation-unsupported", None, Some(source), 0, peers.len());
                        continue;
                    }
                    Err(UdpFrameError::Malformed) => {
                        accounting.socks_udp_malformed_dropped = accounting.socks_udp_malformed_dropped.saturating_add(1);
                        emit_udp(sink, session_id, connection_id, "drop", "malformed", None, Some(source), 0, peers.len());
                        continue;
                    }
                };
                if client_endpoint.is_none() {
                    client_endpoint = Some(source);
                }
                if association_inspection.is_none() {
                    let decision = crate::runtime::decide_inspection(
                        inspection_decider.clone(),
                        std::sync::Arc::clone(&inspection_slots),
                        crate::InspectionRequest {
                            connection_id,
                            client_peer: source,
                            proxy_local: relay_address,
                            opened_at_ns: crate::runtime::wall_clock_ns(),
                            transport: "udp",
                        },
                    ).await;
                    on_association_inspection(decision);
                    association_inspection = Some(decision);
                }
                let inspect_association = association_inspection.is_some_and(|decision: crate::InspectionDecision| {
                    decision.action == crate::InspectionAction::Inspect
                });
                let data_sink = if inspect_association { sink } else { &muted_sink };
                let data_limits = if inspect_association { limits } else { &muted_limits };
                let address_type = datagram.address_type;
                let payload_len = datagram.payload.len();
                let client = client_endpoint.expect("accepted client endpoint is pinned");
                let forwarding = tokio::select! {
                    biased;
                    _ = shutdown.changed() => OwnerBound::Shutdown,
                    result = control.read(&mut control_byte) => OwnerBound::Control(result),
                    _ = &mut idle => OwnerBound::Idle,
                    result = forward_client_datagram(
                        &datagram.authority,
                        datagram.payload,
                        policy,
                        limits,
                        &upstream_v4,
                        upstream_v6.as_ref(),
                        &peers,
                        &mut quic,
                        inspect_association,
                        Some(QuicRouteContext {
                            session_id,
                            association_id: connection_id,
                            client,
                            certificate_authority: &certificate_authority,
                            leaf_cache: &leaf_cache,
                            tls_client_config: &tls_client_config,
                            key_log: key_log.as_ref(),
                            sink,
                            session_retained: &quic_session_retained,
                            quic_slots: &quic_slots,
                        }),
                        |selected| datagrams.observe(
                            GenericUdpDirection::ClientToUpstream,
                            client,
                            selected,
                            datagram.payload,
                            data_limits,
                            data_sink,
                            session_id,
                            connection_id,
                            &mut accounting,
                        ),
                    ) => OwnerBound::Completed(result),
                };
                let (selected, written) = match forwarding {
                    OwnerBound::Shutdown => {
                        record_udp_owner_drop(
                            &mut accounting, sink, session_id, connection_id,
                            "cancellation", address_type, payload_len, peers.len(),
                        );
                        break Err(SocksFailure::cancelled());
                    }
                    OwnerBound::Idle => {
                        record_udp_owner_drop(
                            &mut accounting, sink, session_id, connection_id,
                            "timeout", address_type, payload_len, peers.len(),
                        );
                        break Err(SocksFailure::timeout(
                            "socks-udp-idle-timeout",
                            SocksReplyCode::TtlExpired,
                        ));
                    }
                    OwnerBound::Control(result) => {
                        record_udp_owner_drop(
                            &mut accounting, sink, session_id, connection_id,
                            "control-revoked", address_type, payload_len, peers.len(),
                        );
                        match result {
                            Ok(0) => break Ok("control-closed"),
                            Ok(_) => break Err(SocksFailure::new(
                                "socks-udp-control-data-unexpected",
                                "UDP association control connection carried unexpected data",
                            )),
                            Err(error) => break Err(SocksFailure::new(
                                "socks-udp-control-read-failed",
                                error.to_string(),
                            )),
                        }
                    }
                    OwnerBound::Completed(Ok(value)) => value,
                    OwnerBound::Completed(Err(UdpForwardFailure::Policy)) => {
                        accounting.socks_udp_policy_dropped = accounting.socks_udp_policy_dropped.saturating_add(1);
                        emit_udp(sink, session_id, connection_id, "drop", "destination-refused", Some(address_type), None, payload_len as u64, peers.len());
                        continue;
                    }
                    OwnerBound::Completed(Err(UdpForwardFailure::Resolution)) => {
                        accounting.socks_udp_resolution_dropped = accounting.socks_udp_resolution_dropped.saturating_add(1);
                        emit_udp(sink, session_id, connection_id, "drop", "resolution-failed", Some(address_type), None, payload_len as u64, peers.len());
                        continue;
                    }
                    OwnerBound::Completed(Err(UdpForwardFailure::DnsTimeout)) => {
                        accounting.socks_udp_resolution_dropped = accounting.socks_udp_resolution_dropped.saturating_add(1);
                        accounting.timed_out = accounting.timed_out.saturating_add(1);
                        emit_udp(sink, session_id, connection_id, "drop", "timeout", Some(address_type), None, payload_len as u64, peers.len());
                        continue;
                    }
                    OwnerBound::Completed(Err(UdpForwardFailure::Ipv6Unavailable(selected))) => {
                        accounting.socks_udp_resolution_dropped = accounting.socks_udp_resolution_dropped.saturating_add(1);
                        emit_udp(sink, session_id, connection_id, "drop", "ipv6-unavailable", Some(address_type), Some(selected), payload_len as u64, peers.len());
                        continue;
                    }
                    OwnerBound::Completed(Err(UdpForwardFailure::PeerLimit(selected))) => {
                        accounting.socks_udp_peer_limit_dropped = accounting.socks_udp_peer_limit_dropped.saturating_add(1);
                        emit_udp(sink, session_id, connection_id, "drop", "peer-limit", Some(address_type), Some(selected), payload_len as u64, peers.len());
                        continue;
                    }
                    OwnerBound::Completed(Err(UdpForwardFailure::Socket(selected, kind))) => {
                        accounting.socks_udp_transport_dropped = accounting.socks_udp_transport_dropped.saturating_add(1);
                        emit_udp_socket_error(
                            sink, session_id, connection_id, GenericUdpDirection::ClientToUpstream,
                            "send", "socks-udp-upstream-send-failed", Some(selected), kind,
                            &mut accounting,
                        );
                        emit_udp(sink, session_id, connection_id, "drop", "transport-failed", Some(address_type), Some(selected), payload_len as u64, peers.len());
                        continue;
                    }
                    OwnerBound::Completed(Err(UdpForwardFailure::WriteTimeout(selected))) => {
                        accounting.socks_udp_transport_dropped = accounting.socks_udp_transport_dropped.saturating_add(1);
                        accounting.timed_out = accounting.timed_out.saturating_add(1);
                        emit_udp(sink, session_id, connection_id, "drop", "timeout", Some(address_type), Some(selected), payload_len as u64, peers.len());
                        continue;
                    }
                    OwnerBound::Completed(Err(UdpForwardFailure::ShortWrite(selected))) => {
                        accounting.socks_udp_transport_dropped = accounting.socks_udp_transport_dropped.saturating_add(1);
                        emit_udp(sink, session_id, connection_id, "drop", "transport-failed", Some(address_type), Some(selected), payload_len as u64, peers.len());
                        continue;
                    }
                    OwnerBound::Completed(Err(UdpForwardFailure::Quic(selected, code))) => {
                        accounting.quic_pairs_refused = accounting.quic_pairs_refused.saturating_add(1);
                        accounting.quic_zero_rtt_refused = accounting.quic_zero_rtt_refused
                            .saturating_add(u64::from(code == QuicRefusalCode::ZeroRttRefused));
                        accounting.quic_migration_refused = accounting.quic_migration_refused
                            .saturating_add(u64::from(code == QuicRefusalCode::MigrationRefused));
                        let event = quic.as_ref().map_or_else(
                            || ApplicationEvent::now(
                                session_id, connection_id, None, None,
                                ApplicationEventKind::QuicRefusal(crate::QuicRefusalEvent {
                                    pair_id: None,
                                    code: code.as_str(),
                                }),
                            ),
                            |gateway| crate::QuicEvidenceObserver::new(gateway.plan().clone()).refusal(code),
                        );
                        crate::application::emit(sink, event);
                        emit_udp(sink, session_id, connection_id, "drop", code.as_str(), Some(address_type), Some(selected), payload_len as u64, peers.len());
                        if matches!(code, QuicRefusalCode::OriginChanged | QuicRefusalCode::MigrationRefused) {
                            break Err(SocksFailure::new(
                                code.as_str(),
                                "QUIC route changed after immutable admission",
                            ));
                        }
                        continue;
                    }
                    OwnerBound::Completed(Err(UdpForwardFailure::QuicTerminal(selected, outcome))) => {
                        let code = match outcome {
                            QuicGatewayTerminal::Complete => "quic-complete",
                            QuicGatewayTerminal::Refused(code) => code.as_str(),
                        };
                        emit_udp(sink, session_id, connection_id, "drop", code, Some(address_type), Some(selected), payload_len as u64, peers.len());
                        break match outcome {
                            QuicGatewayTerminal::Complete => Ok("quic-complete"),
                            QuicGatewayTerminal::Refused(code) => Err(SocksFailure::new(
                                code.as_str(),
                                "QUIC inspection route reached its terminal state",
                            )),
                        };
                    }
                };
                if quic.as_ref().is_some_and(|gateway| gateway.plan().origin_endpoint() == selected) {
                    accounting.quic_pairs_started = accounting.quic_pairs_started.max(1);
                }
                peers.insert(crate::upstream::canonical_address(selected));
                accounting.socks_udp_peak_peers = accounting.socks_udp_peak_peers.max(peers.len() as u64);
                accounting.socks_udp_client_forwarded = accounting.socks_udp_client_forwarded.saturating_add(1);
                accounting.socks_udp_client_bytes = accounting.socks_udp_client_bytes.saturating_add(written as u64);
                emit_udp(sink, session_id, connection_id, "datagram", "forwarded", Some(address_type), Some(selected), written as u64, peers.len());
                idle.as_mut().reset(Instant::now() + limits.idle_timeout);
            },
            result = upstream_v4.recv_from(&mut upstream_v4_buffer) => {
                let (read, source) = match result {
                    Ok(value) => value,
                    Err(error) => {
                        emit_udp_socket_error(
                            sink, session_id, connection_id, GenericUdpDirection::UpstreamToClient,
                            "receive", "socks-udp-ipv4-read-failed", None,
                            io_kind(error.kind()), &mut accounting,
                        );
                        break Err(SocksFailure::new("socks-udp-ipv4-read-failed", error.to_string()));
                    }
                };
                if handle_upstream_datagram(
                    &upstream_v4_buffer[..read],
                    source,
                    UdpReplyContext {
                        relay: &relay,
                        client_endpoint,
                        peers: &peers,
                        limits: reply_limits,
                        sink: reply_sink,
                        session_id,
                        connection_id,
                        datagrams: &mut datagrams,
                    },
                    &mut accounting,
                ).await {
                    idle.as_mut().reset(Instant::now() + limits.idle_timeout);
                }
            },
            result = recv_optional(upstream_v6.as_ref(), &mut upstream_v6_buffer) => {
                let (read, source) = match result {
                    Ok(value) => value,
                    Err(error) => {
                        emit_udp_socket_error(
                            sink, session_id, connection_id, GenericUdpDirection::UpstreamToClient,
                            "receive", "socks-udp-ipv6-read-failed", None,
                            io_kind(error.kind()), &mut accounting,
                        );
                        break Err(SocksFailure::new("socks-udp-ipv6-read-failed", error.to_string()));
                    }
                };
                if handle_upstream_datagram(
                    &upstream_v6_buffer[..read],
                    source,
                    UdpReplyContext {
                        relay: &relay,
                        client_endpoint,
                        peers: &peers,
                        limits: reply_limits,
                        sink: reply_sink,
                        session_id,
                        connection_id,
                        datagrams: &mut datagrams,
                    },
                    &mut accounting,
                ).await {
                    idle.as_mut().reset(Instant::now() + limits.idle_timeout);
                }
            },
            result = recv_quic_optional(quic.as_ref(), &mut quic_buffer) => {
                let read = match result {
                    Ok(value) => value,
                    Err(QuicGatewayIoError::Terminal(QuicGatewayTerminal::Complete)) => {
                        break Ok("quic-complete");
                    }
                    Err(QuicGatewayIoError::Terminal(QuicGatewayTerminal::Refused(code))) => {
                        break Err(SocksFailure::new(
                            code.as_str(),
                            "QUIC inspection route reached its terminal state",
                        ));
                    }
                    Err(QuicGatewayIoError::Io(error)) => {
                        accounting.quic_transport_losses = accounting.quic_transport_losses.saturating_add(1);
                        emit_udp_socket_error(
                            sink, session_id, connection_id, GenericUdpDirection::UpstreamToClient,
                            "receive", "quic-bridge-read-failed", None,
                            io_kind(error.kind()), &mut accounting,
                        );
                        break Err(SocksFailure::new("quic-bridge-read-failed", error.to_string()));
                    }
                };
                let origin = quic.as_ref().expect("QUIC receive requires a gateway").plan().origin_endpoint();
                if handle_upstream_datagram(
                    &quic_buffer[..read],
                    origin,
                    UdpReplyContext {
                        relay: &relay,
                        client_endpoint,
                        peers: &peers,
                        limits: reply_limits,
                        sink: reply_sink,
                        session_id,
                        connection_id,
                        datagrams: &mut datagrams,
                    },
                    &mut accounting,
                ).await {
                    idle.as_mut().reset(Instant::now() + limits.idle_timeout);
                }
            },
            _ = &mut idle => break Err(SocksFailure::timeout("socks-udp-idle-timeout", SocksReplyCode::TtlExpired)),
        }
    };
    if let Some(gateway) = quic.take() {
        let report = gateway.close().await;
        merge_quic_accounting(&mut accounting, report.accounting);
        accounting.quic_pairs_completed = accounting.quic_pairs_completed.saturating_add(
            u64::from(report.terminal == Some(QuicGatewayTerminal::Complete)),
        );
    }
    if association_inspection.is_some_and(|decision: crate::InspectionDecision| {
        decision.action == crate::InspectionAction::Uninspected
    }) {
        accounting.relay_client_bytes = accounting.socks_udp_client_bytes;
        accounting.relay_upstream_bytes = accounting.socks_udp_upstream_bytes;
        accounting.relay_client_datagrams = accounting.socks_udp_client_forwarded;
        accounting.relay_upstream_datagrams = accounting.socks_udp_upstream_forwarded;
    }
    peers.clear();
    drop(upstream_v6);
    drop(upstream_v4);
    drop(relay);
    emit_udp(
        sink,
        session_id,
        connection_id,
        "terminal",
        udp_terminal_outcome(&terminal),
        None,
        None,
        0,
        0,
    );
    let observation = udp_observation(session_id, connection_id, peer, local);
    match terminal {
        Ok(_) => HttpRun {
            observations: vec![observation],
            accounting,
            failure: None,
        },
        Err(failure) => {
            accounting.timed_out = accounting
                .timed_out
                .saturating_add(u64::from(failure.timed_out));
            failed_with_observation(accounting, failure, observation)
        }
    }
}

fn merge_quic_accounting(accounting: &mut ProtocolAccounting, source: ProtocolAccounting) {
    accounting.quic_pairs_refused = accounting
        .quic_pairs_refused
        .saturating_add(source.quic_pairs_refused);
    accounting.quic_streams = accounting.quic_streams.saturating_add(source.quic_streams);
    accounting.quic_stream_bytes_observed = accounting
        .quic_stream_bytes_observed
        .saturating_add(source.quic_stream_bytes_observed);
    accounting.quic_stream_bytes_retained = accounting
        .quic_stream_bytes_retained
        .saturating_add(source.quic_stream_bytes_retained);
    accounting.quic_stream_bytes_omitted = accounting
        .quic_stream_bytes_omitted
        .saturating_add(source.quic_stream_bytes_omitted);
    accounting.quic_datagrams = accounting
        .quic_datagrams
        .saturating_add(source.quic_datagrams);
    accounting.quic_datagram_bytes_observed = accounting
        .quic_datagram_bytes_observed
        .saturating_add(source.quic_datagram_bytes_observed);
    accounting.quic_datagram_bytes_retained = accounting
        .quic_datagram_bytes_retained
        .saturating_add(source.quic_datagram_bytes_retained);
    accounting.quic_datagram_bytes_omitted = accounting
        .quic_datagram_bytes_omitted
        .saturating_add(source.quic_datagram_bytes_omitted);
    accounting.quic_datagrams_capacity_dropped = accounting
        .quic_datagrams_capacity_dropped
        .saturating_add(source.quic_datagrams_capacity_dropped);
    accounting.quic_transport_losses = accounting
        .quic_transport_losses
        .saturating_add(source.quic_transport_losses);
    accounting.quic_zero_rtt_refused = accounting
        .quic_zero_rtt_refused
        .saturating_add(source.quic_zero_rtt_refused);
    accounting.quic_migration_refused = accounting
        .quic_migration_refused
        .saturating_add(source.quic_migration_refused);
    accounting.metadata_blocks = accounting
        .metadata_blocks
        .saturating_add(source.metadata_blocks);
    accounting.http3_streams = accounting
        .http3_streams
        .saturating_add(source.http3_streams);
    accounting.http3_streams_completed = accounting
        .http3_streams_completed
        .saturating_add(source.http3_streams_completed);
    accounting.http3_streams_reset = accounting
        .http3_streams_reset
        .saturating_add(source.http3_streams_reset);
}

enum OwnerBound<T> {
    Completed(T),
    Shutdown,
    Idle,
    Control(io::Result<usize>),
}

enum UdpForwardFailure {
    Policy,
    Resolution,
    DnsTimeout,
    Ipv6Unavailable(SocketAddr),
    PeerLimit(SocketAddr),
    Socket(SocketAddr, &'static str),
    WriteTimeout(SocketAddr),
    ShortWrite(SocketAddr),
    Quic(SocketAddr, QuicRefusalCode),
    QuicTerminal(SocketAddr, QuicGatewayTerminal),
}

struct QuicRouteContext<'a> {
    session_id: &'a str,
    association_id: u64,
    client: SocketAddr,
    certificate_authority: &'a std::sync::Arc<crate::SessionCertificateAuthority>,
    leaf_cache: &'a std::sync::Arc<tokio::sync::Mutex<crate::LeafCache>>,
    tls_client_config: &'a std::sync::Arc<rustls::ClientConfig>,
    key_log: Option<&'a std::sync::Arc<crate::SessionKeyLog>>,
    sink: &'a crate::application::SharedEventSink,
    session_retained: &'a std::sync::Arc<AtomicU64>,
    quic_slots: &'a std::sync::Arc<tokio::sync::Semaphore>,
}

#[expect(
    clippy::too_many_arguments,
    reason = "the pre-send observation callback must share the exact validated forwarding inputs"
)]
async fn forward_client_datagram<F>(
    authority: &DestinationAuthority,
    payload: &[u8],
    policy: &DestinationPolicy,
    limits: &ProtocolLimits,
    upstream_v4: &UdpSocket,
    upstream_v6: Option<&UdpSocket>,
    peers: &BTreeSet<SocketAddr>,
    quic: &mut Option<QuicAssociationGateway>,
    inspect_quic: bool,
    quic_context: Option<QuicRouteContext<'_>>,
    observe: F,
) -> Result<(SocketAddr, usize), UdpForwardFailure>
where
    F: FnOnce(SocketAddr),
{
    let candidates = crate::resolve_allowed_udp(authority, policy, limits.upstream.dns)
        .await
        .map_err(|error| match (error.stage, error.code) {
            (UpstreamStage::Policy, _) => UdpForwardFailure::Policy,
            (_, "dns-timeout") => UdpForwardFailure::DnsTimeout,
            _ => UdpForwardFailure::Resolution,
        })?;
    let selected = candidates
        .iter()
        .copied()
        .find(|address| peers.contains(&crate::upstream::canonical_address(*address)))
        .or_else(|| candidates.first().copied())
        .ok_or(UdpForwardFailure::Resolution)?;
    if !peers.contains(&crate::upstream::canonical_address(selected))
        && peers.len() >= limits.max_socks_udp_peers
    {
        return Err(UdpForwardFailure::PeerLimit(selected));
    }
    if inspect_quic && (quic.is_some() || crate::is_quic_initial(payload)) {
        observe(selected);
        let quic_context = quic_context.ok_or(UdpForwardFailure::Quic(
            selected,
            QuicRefusalCode::RouteUnscoped,
        ))?;
        if quic.is_none() {
            let plan = QuicInspectionPlan::new(
                quic_context.session_id,
                quic_context.association_id,
                quic_context.client,
                selected,
                authority,
                true,
            )
            .map_err(|code| UdpForwardFailure::Quic(selected, code))?;
            let gateway = QuicAssociationGateway::start(
                plan,
                authority.clone(),
                std::sync::Arc::clone(quic_context.certificate_authority),
                std::sync::Arc::clone(quic_context.leaf_cache),
                std::sync::Arc::clone(quic_context.tls_client_config),
                quic_context.key_log.cloned(),
                limits.clone(),
                quic_context.sink.clone(),
                std::sync::Arc::clone(quic_context.session_retained),
                std::sync::Arc::clone(quic_context.quic_slots),
            )
            .await
            .map_err(|code| UdpForwardFailure::Quic(selected, code))?;
            *quic = Some(gateway);
        }
        let gateway = quic.as_ref().expect("gateway was initialized");
        gateway
            .admits(quic_context.client, selected, authority)
            .map_err(|code| UdpForwardFailure::Quic(selected, code))?;
        let send = timeout(limits.upstream.write, gateway.send(payload)).await;
        return match send {
            Ok(Ok(written)) if written == payload.len() => Ok((selected, written)),
            Ok(Ok(_)) => Err(UdpForwardFailure::ShortWrite(selected)),
            Ok(Err(QuicGatewayIoError::Terminal(outcome))) => {
                Err(UdpForwardFailure::QuicTerminal(selected, outcome))
            }
            Ok(Err(QuicGatewayIoError::Io(error))) => {
                Err(UdpForwardFailure::Socket(selected, io_kind(error.kind())))
            }
            Err(_) => Err(UdpForwardFailure::WriteTimeout(selected)),
        };
    }
    let socket = match selected {
        SocketAddr::V4(_) => upstream_v4,
        SocketAddr::V6(_) => upstream_v6.ok_or(UdpForwardFailure::Ipv6Unavailable(selected))?,
    };
    observe(selected);
    let send = timeout(limits.upstream.write, socket.send_to(payload, selected)).await;
    match send {
        Ok(Ok(written)) if written == payload.len() => Ok((selected, written)),
        Ok(Ok(_)) => Err(UdpForwardFailure::ShortWrite(selected)),
        Ok(Err(error)) => Err(UdpForwardFailure::Socket(selected, io_kind(error.kind()))),
        Err(_) => Err(UdpForwardFailure::WriteTimeout(selected)),
    }
}

fn udp_terminal_outcome(terminal: &Result<&'static str, SocksFailure>) -> &'static str {
    match terminal {
        Ok(outcome) => outcome,
        Err(failure) if failure.timed_out => "timed-out",
        Err(failure) if failure.code == "connection-cancelled" => "cancelled",
        Err(failure) => failure.code,
    }
}

async fn recv_optional(
    socket: Option<&UdpSocket>,
    buffer: &mut [u8],
) -> io::Result<(usize, SocketAddr)> {
    match socket {
        Some(socket) => socket.recv_from(buffer).await,
        None => pending().await,
    }
}

async fn recv_quic_optional(
    gateway: Option<&QuicAssociationGateway>,
    buffer: &mut [u8],
) -> Result<usize, QuicGatewayIoError> {
    match gateway {
        Some(gateway) => gateway.recv(buffer).await,
        None => pending().await,
    }
}

struct UdpReplyContext<'a> {
    relay: &'a UdpSocket,
    client_endpoint: Option<SocketAddr>,
    peers: &'a BTreeSet<SocketAddr>,
    limits: &'a ProtocolLimits,
    sink: &'a crate::application::SharedEventSink,
    session_id: &'a str,
    connection_id: u64,
    datagrams: &'a mut GenericUdpObserver,
}

async fn handle_upstream_datagram(
    payload: &[u8],
    source: SocketAddr,
    context: UdpReplyContext<'_>,
    accounting: &mut ProtocolAccounting,
) -> bool {
    let UdpReplyContext {
        relay,
        client_endpoint,
        peers,
        limits,
        sink,
        session_id,
        connection_id,
        datagrams,
    } = context;
    accounting.socks_udp_upstream_datagrams =
        accounting.socks_udp_upstream_datagrams.saturating_add(1);
    if payload.len() > limits.max_socks_udp_datagram_bytes.saturating_sub(22) {
        accounting.socks_udp_oversized_dropped =
            accounting.socks_udp_oversized_dropped.saturating_add(1);
        emit_udp(
            sink,
            session_id,
            connection_id,
            "drop",
            "oversized",
            None,
            Some(source),
            payload.len() as u64,
            peers.len(),
        );
        return false;
    }
    if !peers.contains(&crate::upstream::canonical_address(source)) || client_endpoint.is_none() {
        accounting.socks_udp_unsolicited_dropped =
            accounting.socks_udp_unsolicited_dropped.saturating_add(1);
        emit_udp(
            sink,
            session_id,
            connection_id,
            "drop",
            "unsolicited-peer",
            None,
            Some(source),
            payload.len() as u64,
            peers.len(),
        );
        return false;
    }
    let mut framed = encode_udp_response(source, payload);
    let client_endpoint = client_endpoint.expect("checked above");
    datagrams.observe(
        GenericUdpDirection::UpstreamToClient,
        client_endpoint,
        source,
        payload,
        limits,
        sink,
        session_id,
        connection_id,
        accounting,
    );
    let send = timeout(
        limits.upstream.write,
        relay.send_to(&framed, client_endpoint),
    )
    .await;
    match send {
        Ok(Ok(written)) if written == framed.len() => {
            accounting.socks_udp_upstream_forwarded =
                accounting.socks_udp_upstream_forwarded.saturating_add(1);
            accounting.socks_udp_upstream_bytes = accounting
                .socks_udp_upstream_bytes
                .saturating_add(payload.len() as u64);
            emit_udp(
                sink,
                session_id,
                connection_id,
                "datagram",
                "forwarded",
                Some(address_type(source)),
                Some(source),
                payload.len() as u64,
                peers.len(),
            );
            framed.fill(0);
            return true;
        }
        outcome => {
            accounting.socks_udp_transport_dropped =
                accounting.socks_udp_transport_dropped.saturating_add(1);
            if let Ok(Err(error)) = &outcome {
                emit_udp_socket_error(
                    sink,
                    session_id,
                    connection_id,
                    GenericUdpDirection::UpstreamToClient,
                    "send",
                    "socks-udp-client-send-failed",
                    Some(client_endpoint),
                    io_kind(error.kind()),
                    accounting,
                );
            }
            if outcome.is_err() {
                accounting.timed_out = accounting.timed_out.saturating_add(1);
            }
            emit_udp(
                sink,
                session_id,
                connection_id,
                "drop",
                "client-send-failed",
                Some(address_type(source)),
                Some(source),
                payload.len() as u64,
                peers.len(),
            );
        }
    }
    framed.fill(0);
    false
}

#[expect(
    clippy::too_many_arguments,
    reason = "socket error provenance and its accounting must be emitted atomically"
)]
fn emit_udp_socket_error(
    sink: &crate::application::SharedEventSink,
    session_id: &str,
    connection_id: u64,
    direction: GenericUdpDirection,
    operation: &'static str,
    failure_code: &'static str,
    endpoint: Option<SocketAddr>,
    error_kind: &'static str,
    accounting: &mut ProtocolAccounting,
) {
    accounting.generic_udp_socket_errors = accounting.generic_udp_socket_errors.saturating_add(1);
    crate::application::emit(
        sink,
        ApplicationEvent::now(
            session_id,
            connection_id,
            None,
            None,
            ApplicationEventKind::UdpSocketError(UdpSocketError {
                direction,
                operation,
                failure_code,
                endpoint,
                error_kind,
                visibility: "platform-observed",
            }),
        ),
    );
}

fn io_kind(kind: io::ErrorKind) -> &'static str {
    match kind {
        io::ErrorKind::NotFound => "not-found",
        io::ErrorKind::PermissionDenied => "permission-denied",
        io::ErrorKind::ConnectionRefused => "connection-refused",
        io::ErrorKind::ConnectionReset => "connection-reset",
        io::ErrorKind::HostUnreachable => "host-unreachable",
        io::ErrorKind::NetworkUnreachable => "network-unreachable",
        io::ErrorKind::ConnectionAborted => "connection-aborted",
        io::ErrorKind::NotConnected => "not-connected",
        io::ErrorKind::AddrInUse => "address-in-use",
        io::ErrorKind::AddrNotAvailable => "address-unavailable",
        io::ErrorKind::NetworkDown => "network-down",
        io::ErrorKind::BrokenPipe => "broken-pipe",
        io::ErrorKind::AlreadyExists => "already-exists",
        io::ErrorKind::WouldBlock => "would-block",
        io::ErrorKind::InvalidInput => "invalid-input",
        io::ErrorKind::InvalidData => "invalid-data",
        io::ErrorKind::TimedOut => "timed-out",
        io::ErrorKind::WriteZero => "write-zero",
        io::ErrorKind::Interrupted => "interrupted",
        io::ErrorKind::Unsupported => "unsupported",
        io::ErrorKind::UnexpectedEof => "unexpected-eof",
        io::ErrorKind::OutOfMemory => "out-of-memory",
        _ => "other",
    }
}

struct GenericUdpObserver {
    client_sequence: u64,
    upstream_sequence: u64,
    connection_retained: AtomicU64,
    session_resources: crate::body::SessionBodyResources,
}

impl GenericUdpObserver {
    fn new(session_resources: crate::body::SessionBodyResources) -> Self {
        Self {
            client_sequence: 0,
            upstream_sequence: 0,
            connection_retained: AtomicU64::new(0),
            session_resources,
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "datagram identity, retention, emission, and accounting must remain one operation"
    )]
    fn observe(
        &mut self,
        direction: GenericUdpDirection,
        client_endpoint: SocketAddr,
        remote_endpoint: SocketAddr,
        payload: &[u8],
        limits: &ProtocolLimits,
        sink: &crate::application::SharedEventSink,
        session_id: &str,
        connection_id: u64,
        accounting: &mut ProtocolAccounting,
    ) {
        let sequence = match direction {
            GenericUdpDirection::ClientToUpstream => {
                let value = self.client_sequence;
                self.client_sequence = self.client_sequence.saturating_add(1);
                value
            }
            GenericUdpDirection::UpstreamToClient => {
                let value = self.upstream_sequence;
                self.upstream_sequence = self.upstream_sequence.saturating_add(1);
                value
            }
        };
        let retained_len = if limits.capture_payloads {
            let connection_grant = crate::body::claim_retention(
                &self.connection_retained,
                limits.max_body_bytes,
                payload.len(),
            );
            let session_grant = crate::body::claim_retention(
                &self.session_resources.retained,
                limits.max_session_body_bytes,
                connection_grant,
            );
            if session_grant < connection_grant {
                self.connection_retained
                    .fetch_sub((connection_grant - session_grant) as u64, Ordering::Relaxed);
            }
            session_grant
        } else {
            0
        };
        let outcome = if !limits.capture_payloads {
            GenericUdpOutcome::IntentionallyOmitted
        } else if retained_len < payload.len() {
            GenericUdpOutcome::RetentionLimit
        } else {
            GenericUdpOutcome::Complete
        };
        accounting.generic_udp_datagrams_observed =
            accounting.generic_udp_datagrams_observed.saturating_add(1);
        accounting.generic_udp_bytes_observed = accounting
            .generic_udp_bytes_observed
            .saturating_add(payload.len() as u64);
        accounting.generic_udp_bytes_retained = accounting
            .generic_udp_bytes_retained
            .saturating_add(retained_len as u64);
        accounting.generic_udp_bytes_omitted = accounting
            .generic_udp_bytes_omitted
            .saturating_add(payload.len().saturating_sub(retained_len) as u64);
        if outcome == GenericUdpOutcome::RetentionLimit {
            accounting.generic_udp_datagrams_truncated =
                accounting.generic_udp_datagrams_truncated.saturating_add(1);
        }
        crate::application::emit(
            sink,
            ApplicationEvent::now(
                session_id,
                connection_id,
                None,
                None,
                ApplicationEventKind::GenericUdpDatagram(GenericUdpDatagram {
                    direction,
                    sequence,
                    client_endpoint,
                    remote_endpoint,
                    observed_len: payload.len() as u64,
                    bytes: bytes::Bytes::copy_from_slice(&payload[..retained_len]),
                    outcome,
                }),
            ),
        );
    }
}

#[derive(Debug)]
pub(crate) struct ParsedUdpDatagram<'a> {
    authority: DestinationAuthority,
    address_type: SocksAddressType,
    payload: &'a [u8],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum UdpFrameError {
    Fragmented,
    Malformed,
}

pub(crate) fn parse_udp_datagram(bytes: &[u8]) -> Result<ParsedUdpDatagram<'_>, UdpFrameError> {
    if bytes.get(2).is_some_and(|fragment| *fragment != 0) {
        return Err(UdpFrameError::Fragmented);
    }
    if bytes.len() < 7 || bytes[0..2] != [0, 0] {
        return Err(UdpFrameError::Malformed);
    }
    let mut cursor = 4;
    let (host, address_type) = match bytes[3] {
        1 if bytes.len() >= cursor + 4 + 2 => {
            let ip = Ipv4Addr::new(
                bytes[cursor],
                bytes[cursor + 1],
                bytes[cursor + 2],
                bytes[cursor + 3],
            );
            cursor += 4;
            (ip.to_string(), SocksAddressType::Ipv4)
        }
        4 if bytes.len() >= cursor + 16 + 2 => {
            let octets: [u8; 16] = bytes[cursor..cursor + 16]
                .try_into()
                .map_err(|_| UdpFrameError::Malformed)?;
            cursor += 16;
            (
                format!("[{}]", Ipv6Addr::from(octets)),
                SocksAddressType::Ipv6,
            )
        }
        3 if bytes.len() > cursor => {
            let length = usize::from(bytes[cursor]);
            cursor += 1;
            if length == 0 || bytes.len() < cursor + length + 2 {
                return Err(UdpFrameError::Malformed);
            }
            let domain = std::str::from_utf8(&bytes[cursor..cursor + length])
                .map_err(|_| UdpFrameError::Malformed)?;
            cursor += length;
            (domain.to_string(), SocksAddressType::Domain)
        }
        _ => return Err(UdpFrameError::Malformed),
    };
    if bytes.len() < cursor + 2 {
        return Err(UdpFrameError::Malformed);
    }
    let port = u16::from_be_bytes([bytes[cursor], bytes[cursor + 1]]);
    cursor += 2;
    let authority = DestinationAuthority::parse(&format!("{host}:{port}"))
        .map_err(|_| UdpFrameError::Malformed)?;
    Ok(ParsedUdpDatagram {
        authority,
        address_type,
        payload: &bytes[cursor..],
    })
}

fn encode_udp_response(source: SocketAddr, payload: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0, 0, 0];
    match source {
        SocketAddr::V4(address) => {
            bytes.push(1);
            bytes.extend_from_slice(&address.ip().octets());
            bytes.extend_from_slice(&address.port().to_be_bytes());
        }
        SocketAddr::V6(address) => {
            bytes.push(4);
            bytes.extend_from_slice(&address.ip().octets());
            bytes.extend_from_slice(&address.port().to_be_bytes());
        }
    }
    bytes.extend_from_slice(payload);
    bytes
}

fn address_type(address: SocketAddr) -> SocksAddressType {
    match address {
        SocketAddr::V4(_) => SocksAddressType::Ipv4,
        SocketAddr::V6(_) => SocksAddressType::Ipv6,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "owner revocation must update accounting and emit the matching loss fact together"
)]
fn record_udp_owner_drop(
    accounting: &mut ProtocolAccounting,
    sink: &crate::application::SharedEventSink,
    session_id: &str,
    connection_id: u64,
    outcome: &'static str,
    address_type: SocksAddressType,
    payload_bytes: usize,
    active_peers: usize,
) {
    accounting.socks_udp_owner_dropped = accounting.socks_udp_owner_dropped.saturating_add(1);
    emit_udp(
        sink,
        session_id,
        connection_id,
        "drop",
        outcome,
        Some(address_type),
        None,
        payload_bytes as u64,
        active_peers,
    );
}

#[expect(
    clippy::too_many_arguments,
    reason = "the typed UDP evidence fields remain explicit at each security decision"
)]
fn emit_udp(
    sink: &crate::application::SharedEventSink,
    session_id: &str,
    connection_id: u64,
    action: &'static str,
    outcome: &'static str,
    address_type: Option<SocksAddressType>,
    remote: Option<SocketAddr>,
    payload_bytes: u64,
    active_peers: usize,
) {
    crate::application::emit(
        sink,
        ApplicationEvent::now(
            session_id,
            connection_id,
            None,
            None,
            ApplicationEventKind::SocksUdp(SocksUdpEvent {
                action,
                outcome,
                address_type: address_type.map(SocksAddressType::as_str),
                remote,
                payload_bytes,
                active_peers,
            }),
        ),
    );
}

fn udp_observation(
    session_id: &str,
    connection_id: u64,
    peer: SocketAddr,
    local: SocketAddr,
) -> ProxyObservation {
    let mut value = observation(
        session_id,
        connection_id,
        peer,
        local,
        "",
        "udp-association",
    );
    value.method = Some("UDP_ASSOCIATE".to_string());
    value.url = None;
    value
}

async fn read_exact<S>(
    stream: &mut S,
    bytes: &mut [u8],
    budget: Duration,
    stage: &'static str,
) -> Result<(), SocksFailure>
where
    S: AsyncRead + Unpin,
{
    timeout(budget, stream.read_exact(bytes))
        .await
        .map_err(|_| SocksFailure::timeout(stage, SocksReplyCode::TtlExpired))?
        .map(|_| ())
        .map_err(|error| SocksFailure::new(stage, error.to_string()))
}

async fn read_exact_until<S>(
    stream: &mut S,
    bytes: &mut [u8],
    deadline: Instant,
    stage: &'static str,
) -> Result<(), SocksFailure>
where
    S: AsyncRead + Unpin,
{
    read_exact(
        stream,
        bytes,
        deadline.saturating_duration_since(Instant::now()),
        stage,
    )
    .await
}

async fn write_reply(
    stream: &mut TcpStream,
    reply: SocksReplyCode,
    bound: Option<SocketAddr>,
) -> io::Result<()> {
    let bound = bound.unwrap_or_else(|| "0.0.0.0:0".parse().expect("literal address"));
    let mut bytes = vec![SOCKS_VERSION, reply as u8, 0];
    match bound {
        SocketAddr::V4(address) => {
            bytes.push(1);
            bytes.extend_from_slice(&address.ip().octets());
            bytes.extend_from_slice(&address.port().to_be_bytes());
        }
        SocketAddr::V6(address) => {
            bytes.push(4);
            bytes.extend_from_slice(&address.ip().octets());
            bytes.extend_from_slice(&address.port().to_be_bytes());
        }
    }
    stream.write_all(&bytes).await
}

async fn classify_prefix(
    stream: &TcpStream,
    initial_budget: Duration,
    partial_budget: Duration,
) -> SocksClassification {
    let initial_deadline = tokio::time::Instant::now() + initial_budget;
    let mut partial_deadline = None;
    let mut longest_prefix = 0;
    let mut bytes = [0_u8; 256];
    loop {
        let deadline = partial_deadline.unwrap_or(initial_deadline);
        let read = match tokio::time::timeout_at(deadline, stream.peek(&mut bytes)).await {
            Ok(Ok(read)) => read,
            Ok(Err(_)) | Err(_) => return SocksClassification::Undetermined,
        };
        let prefix = &bytes[..read];
        if crate::http1::prefix_is_http_request(prefix) {
            return SocksClassification::Http;
        }
        if prefix.len() >= 3 && prefix[0] == 0x16 && prefix[1] == 0x03 {
            return SocksClassification::Tls;
        }
        if !(crate::http1::prefix_can_be_http_request(prefix)
            || prefix == [0x16]
            || prefix == [0x16, 0x03])
        {
            return SocksClassification::OpaqueTcp;
        }
        if read > longest_prefix {
            longest_prefix = read;
            partial_deadline = Some(tokio::time::Instant::now() + partial_budget);
        }
        if read == 0
            || read == bytes.len()
            || tokio::time::Instant::now() >= partial_deadline.unwrap_or(initial_deadline)
        {
            return SocksClassification::Undetermined;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the event preserves one complete SOCKS connection outcome"
)]
fn emit_connect(
    sink: &crate::application::SharedEventSink,
    session_id: &str,
    connection_id: u64,
    authority: &str,
    address_type: SocksAddressType,
    outcome: &'static str,
    classification: Option<SocksClassification>,
    upstream_local: Option<SocketAddr>,
    selected_peer: Option<SocketAddr>,
) {
    crate::application::emit(
        sink,
        ApplicationEvent::now(
            session_id,
            connection_id,
            None,
            None,
            ApplicationEventKind::SocksConnect(SocksConnectEvent {
                authority: authority.to_string(),
                upstream_local,
                selected_peer,
                address_type: address_type.as_str(),
                dns_owner: if address_type == SocksAddressType::Domain {
                    "proxy"
                } else {
                    "not-required"
                },
                outcome,
                classification,
            }),
        ),
    );
}

fn observation(
    session_id: &str,
    connection_id: u64,
    peer: SocketAddr,
    local: SocketAddr,
    authority: &str,
    classification: &str,
) -> ProxyObservation {
    ProxyObservation {
        session_id: session_id.to_string(),
        connection_id,
        request_ordinal: 1,
        client_peer: peer,
        proxy_local: local,
        timestamp_ns: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            .try_into()
            .unwrap_or(u64::MAX),
        connection_opened_at_ns: 0,
        connection_closed_at_ns: 0,
        protocol: "socks5".to_string(),
        evidence_observed_at_ns: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|elapsed| elapsed.as_nanos().try_into().ok()),
        method: Some("CONNECT".to_string()),
        url: Some(format!("tcp://{authority}")),
        status: Some(0),
        inspectability: "metadata-only",
        reason: Some(classification.to_string()),
        tls: None,
        transformations: Vec::new(),
    }
}

#[derive(Debug)]
pub(crate) struct SocksFailure {
    code: &'static str,
    detail: String,
    reply: SocksReplyCode,
    authentication_refused: bool,
    policy_refused: bool,
    timed_out: bool,
    request_command: Option<u8>,
}

impl SocksFailure {
    fn new(code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
            reply: SocksReplyCode::GeneralFailure,
            authentication_refused: false,
            policy_refused: false,
            timed_out: false,
            request_command: None,
        }
    }

    fn auth(code: &'static str) -> Self {
        let mut failure = Self::new(code, code);
        failure.authentication_refused = true;
        failure
    }

    fn reply(code: &'static str, reply: SocksReplyCode) -> Self {
        let mut failure = Self::new(code, code);
        failure.reply = reply;
        failure
    }

    fn timeout(code: &'static str, reply: SocksReplyCode) -> Self {
        let mut failure = Self::reply(code, reply);
        failure.timed_out = true;
        failure
    }

    fn cancelled() -> Self {
        Self::new("connection-cancelled", "runtime is stopping")
    }

    fn for_request_command(mut self, command: u8) -> Self {
        self.request_command = Some(command);
        self
    }

    fn upstream(error: UpstreamError) -> Self {
        let reply = match error.code {
            "connection-refused" => SocksReplyCode::ConnectionRefused,
            "network-unreachable" => SocksReplyCode::NetworkUnreachable,
            "host-unreachable" => SocksReplyCode::HostUnreachable,
            "dns-failed" | "dns-empty" => SocksReplyCode::HostUnreachable,
            "connect-timeout" | "dns-timeout" => SocksReplyCode::TtlExpired,
            _ if error.stage == UpstreamStage::Policy => SocksReplyCode::ConnectionRefused,
            _ => SocksReplyCode::GeneralFailure,
        };
        let mut failure = Self::reply(error.code, reply);
        failure.detail = error.detail;
        failure.policy_refused = error.stage == UpstreamStage::Policy;
        failure.timed_out = matches!(error.code, "connect-timeout" | "dns-timeout");
        failure
    }
}

fn failed(accounting: ProtocolAccounting, failure: SocksFailure) -> HttpRun {
    failed_with_observation(accounting, failure, Option::<ProxyObservation>::None)
}

fn failed_with_observation(
    accounting: ProtocolAccounting,
    failure: SocksFailure,
    observation: impl Into<Option<ProxyObservation>>,
) -> HttpRun {
    let mut observation = observation.into();
    if let Some(observation) = &mut observation {
        observation.reason = Some(failure.code.to_string());
    }
    let mut error = ProtocolError::new(failure.code, failure.detail);
    error.authentication_refused = failure.authentication_refused;
    error.policy_refused = failure.policy_refused;
    error.timed_out = failure.timed_out;
    HttpRun {
        observations: observation.into_iter().collect(),
        accounting,
        failure: Some(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn absent_and_partial_prefixes_remain_undetermined() {
        for prefix in [&b""[..], &b"\x16"[..], &b"\x16\x03"[..]] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut client = TcpStream::connect(listener.local_addr().unwrap())
                .await
                .unwrap();
            let (server, _) = listener.accept().await.unwrap();
            if !prefix.is_empty() {
                client.write_all(prefix).await.unwrap();
            }
            assert_eq!(
                classify_prefix(&server, Duration::from_millis(5), Duration::from_millis(5),).await,
                SocksClassification::Undetermined
            );
        }
    }

    #[tokio::test]
    async fn positive_prefixes_remain_specific() {
        for (prefix, expected) in [
            (&b"GET / HTTP/1.1\r\n"[..], SocksClassification::Http),
            (&b"\x16\x03\x03"[..], SocksClassification::Tls),
            (&b"\x00\x01\x02"[..], SocksClassification::OpaqueTcp),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut client = TcpStream::connect(listener.local_addr().unwrap())
                .await
                .unwrap();
            let (server, _) = listener.accept().await.unwrap();
            client.write_all(prefix).await.unwrap();
            assert_eq!(
                classify_prefix(
                    &server,
                    Duration::from_millis(25),
                    Duration::from_millis(25)
                )
                .await,
                expected
            );
        }
    }

    #[test]
    fn failed_socks_observation_retains_the_terminal_failure_code() {
        let value = observation(
            "session",
            1,
            "127.0.0.1:1000".parse().unwrap(),
            "127.0.0.1:1080".parse().unwrap(),
            "example.com:443",
            "tls",
        );
        let run = failed_with_observation(
            ProtocolAccounting::default(),
            SocksFailure::new("socks-forward-failed", "failed"),
            value,
        );
        assert_eq!(
            run.observations[0].reason.as_deref(),
            Some("socks-forward-failed")
        );
    }

    #[test]
    fn udp_frames_cover_address_forms_and_refuse_fragmentation() {
        let ipv4 = [0, 0, 0, 1, 127, 0, 0, 1, 0, 53, 1, 2];
        let parsed = parse_udp_datagram(&ipv4).unwrap();
        assert_eq!(parsed.address_type, SocksAddressType::Ipv4);
        assert_eq!(parsed.authority.lookup_host(), "127.0.0.1:53");
        assert_eq!(parsed.payload, [1, 2]);

        let domain = [
            0, 0, 0, 3, 9, b'l', b'o', b'c', b'a', b'l', b'h', b'o', b's', b't', 0, 53,
        ];
        let parsed = parse_udp_datagram(&domain).unwrap();
        assert_eq!(parsed.address_type, SocksAddressType::Domain);
        assert_eq!(parsed.authority.lookup_host(), "localhost:53");

        let mut ipv6 = vec![0, 0, 0, 4];
        ipv6.extend_from_slice(&Ipv6Addr::LOCALHOST.octets());
        ipv6.extend_from_slice(&53_u16.to_be_bytes());
        ipv6.extend_from_slice(b"payload");
        let parsed = parse_udp_datagram(&ipv6).unwrap();
        assert_eq!(parsed.address_type, SocksAddressType::Ipv6);
        assert_eq!(parsed.payload, b"payload");

        let mut fragmented = ipv4;
        fragmented[2] = 1;
        assert_eq!(
            parse_udp_datagram(&fragmented).unwrap_err(),
            UdpFrameError::Fragmented
        );
        for malformed in [&[][..], &[0, 0, 0, 9][..], &[0, 0, 0, 3, 4, b'a'][..]] {
            assert_eq!(
                parse_udp_datagram(malformed).unwrap_err(),
                UdpFrameError::Malformed
            );
        }
    }

    #[test]
    fn udp_response_names_the_observed_source() {
        let source: SocketAddr = "[::1]:4242".parse().unwrap();
        let encoded = encode_udp_response(source, b"reply");
        assert_eq!(&encoded[..4], &[0, 0, 0, 4]);
        assert_eq!(&encoded[4..20], &Ipv6Addr::LOCALHOST.octets());
        assert_eq!(&encoded[20..22], &4242_u16.to_be_bytes());
        assert_eq!(&encoded[22..], b"reply");
    }

    #[test]
    fn udp_peer_ownership_collapses_mapped_and_native_aliases() {
        let mapped: SocketAddr = "[::ffff:192.0.2.1]:4242".parse().unwrap();
        let native: SocketAddr = "192.0.2.1:4242".parse().unwrap();
        let mut peers = BTreeSet::new();
        peers.insert(crate::upstream::canonical_address(mapped));
        peers.insert(crate::upstream::canonical_address(native));
        assert_eq!(peers.len(), 1);
        assert!(peers.contains(&crate::upstream::canonical_address(mapped)));
        assert!(peers.contains(&crate::upstream::canonical_address(native)));
    }

    #[test]
    fn udp_socket_error_kinds_never_claim_icmp_details() {
        assert_eq!(io_kind(io::ErrorKind::HostUnreachable), "host-unreachable");
        assert_eq!(io_kind(io::ErrorKind::ConnectionReset), "connection-reset");
        assert_eq!(io_kind(io::ErrorKind::Other), "other");
        assert!(!matches!(
            UdpForwardFailure::WriteTimeout("127.0.0.1:9".parse().unwrap()),
            UdpForwardFailure::Socket(_, _)
        ));
    }

    #[tokio::test]
    async fn unavailable_ipv6_transport_is_refused_before_observation() {
        let selected: SocketAddr = "[::1]:9".parse().unwrap();
        let authority = DestinationAuthority::parse("[::1]:9").unwrap();
        let upstream_v4 = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let mut policy = DestinationPolicy::new("127.0.0.1:1080".parse().unwrap());
        policy.grant_for_test(selected);
        let mut observed = None;

        let result = forward_client_datagram(
            &authority,
            b"accepted",
            &policy,
            &ProtocolLimits::default(),
            &upstream_v4,
            None,
            &BTreeSet::new(),
            &mut None,
            false,
            None,
            |remote| observed = Some(remote),
        )
        .await;

        assert!(matches!(
            result,
            Err(UdpForwardFailure::Ipv6Unavailable(address)) if address == selected
        ));
        assert_eq!(observed, None);
    }
}
