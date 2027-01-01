// SPDX-License-Identifier: Apache-2.0

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fragcap_proxy::{
    ApplicationEvent, ApplicationEventKind, ApplicationEventSink, DestinationPolicy,
    EventDisposition, InspectionAction, InspectionDecider, InspectionDecision, InspectionReason,
    InspectionRequest, NativeProxyBackend, NativeProxyConfig, ProtocolLimits, StreamTerminal,
};

struct DirectOwner;

impl InspectionDecider for DirectOwner {
    fn decide(&self, _request: InspectionRequest, _budget: Duration) -> InspectionDecision {
        InspectionDecision::verified_direct_route(0)
    }
}

struct UninspectedDirectOwner;

impl InspectionDecider for UninspectedDirectOwner {
    fn decide(&self, _request: InspectionRequest, _budget: Duration) -> InspectionDecision {
        let mut decision = InspectionDecision::verified_direct_route(0);
        decision.action = InspectionAction::Uninspected;
        decision.reason = InspectionReason::KnownMiddleware;
        decision
    }
}

#[derive(Default)]
struct Collector(Mutex<Vec<ApplicationEvent>>);

impl ApplicationEventSink for Collector {
    fn try_emit(&self, event: ApplicationEvent) -> EventDisposition {
        self.0.lock().unwrap().push(event);
        EventDisposition::Accepted
    }
}

fn start_proxy(origin: SocketAddr) -> fragcap_proxy::NativeProxyLease {
    start_proxy_with(origin, ProtocolLimits::default(), None)
}

fn start_proxy_with(
    origin: SocketAddr,
    limits: ProtocolLimits,
    collector: Option<Arc<Collector>>,
) -> fragcap_proxy::NativeProxyLease {
    let config = NativeProxyConfig::new(
        "127.0.0.1:0".parse().unwrap(),
        4,
        1024,
        Duration::from_secs(2),
    )
    .unwrap()
    .with_session_id("s114-socks-test")
    .unwrap()
    .with_protocol_limits(limits);
    let mut policy = DestinationPolicy::new(config.listen());
    policy.grant_for_test(origin);
    let backend = NativeProxyBackend::new(config)
        .with_destination_policy(policy)
        .with_tls_client_config(support::isolated_tls_client_config());
    let mut backend = match collector {
        Some(collector) => backend.with_application_event_sink(collector),
        None => backend,
    };
    backend.start(Duration::from_secs(2)).unwrap()
}

fn authenticate(client: &mut TcpStream, password: &[u8]) {
    client.write_all(&[5, 1, 2]).unwrap();
    let mut selection = [0_u8; 2];
    client.read_exact(&mut selection).unwrap();
    assert_eq!(selection, [5, 2]);
    let mut request = vec![1, 7];
    request.extend_from_slice(b"fragcap");
    request.push(password.len().try_into().unwrap());
    request.extend_from_slice(password);
    client.write_all(&request).unwrap();
    let mut response = [0_u8; 2];
    client.read_exact(&mut response).unwrap();
    assert_eq!(response, [1, 0]);
}

fn connect_ipv4(client: &mut TcpStream, destination: SocketAddr) {
    let SocketAddr::V4(destination) = destination else {
        panic!("test requires IPv4");
    };
    let mut request = vec![5, 1, 0, 1];
    request.extend_from_slice(&destination.ip().octets());
    request.extend_from_slice(&destination.port().to_be_bytes());
    client.write_all(&request).unwrap();
    let mut reply = [0_u8; 10];
    client.read_exact(&mut reply).unwrap();
    assert_eq!(&reply[..4], &[5, 0, 0, 1]);
}

fn read_reply(client: &mut TcpStream) -> (u8, SocketAddr) {
    let mut head = [0_u8; 4];
    client.read_exact(&mut head).unwrap();
    assert_eq!(head[0], 5);
    let address = match head[3] {
        1 => {
            let mut tail = [0_u8; 6];
            client.read_exact(&mut tail).unwrap();
            SocketAddr::from((
                std::net::Ipv4Addr::new(tail[0], tail[1], tail[2], tail[3]),
                u16::from_be_bytes([tail[4], tail[5]]),
            ))
        }
        4 => {
            let mut tail = [0_u8; 18];
            client.read_exact(&mut tail).unwrap();
            let mut octets = [0_u8; 16];
            octets.copy_from_slice(&tail[..16]);
            SocketAddr::from((
                std::net::Ipv6Addr::from(octets),
                u16::from_be_bytes([tail[16], tail[17]]),
            ))
        }
        value => panic!("unexpected reply address type {value}"),
    };
    (head[1], address)
}

#[test]
fn direct_owner_socks_http_uses_native_http_engine() {
    let origin = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = origin.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = origin.accept().unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        assert!(head.starts_with(b"GET /direct HTTP/1.1\r\n"));
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK")
            .unwrap();
    });
    let collector = Arc::new(Collector::default());
    let config = NativeProxyConfig::new(
        "127.0.0.1:0".parse().unwrap(),
        4,
        1024,
        Duration::from_secs(2),
    )
    .unwrap()
    .with_protocol_limits(ProtocolLimits::default());
    let mut policy = DestinationPolicy::new(config.listen());
    policy.grant_for_test(address);
    let mut lease = NativeProxyBackend::new(config)
        .with_destination_policy(policy)
        .with_inspection_decider(Arc::new(DirectOwner))
        .with_application_event_sink(collector.clone())
        .start(Duration::from_secs(2))
        .unwrap();
    let mut client = TcpStream::connect(lease.endpoint()).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    authenticate(
        &mut client,
        lease.capability_proof().proxy_password().as_bytes(),
    );
    connect_ipv4(&mut client, address);
    std::thread::sleep(Duration::from_millis(80));
    write!(
        client,
        "GET /direct HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        address.port()
    )
    .unwrap();
    let mut response = Vec::new();
    client.read_to_end(&mut response).unwrap();
    assert!(response.starts_with(b"HTTP/1.1 200 OK\r\n"));
    assert!(response.ends_with(b"OK"));
    server.join().unwrap();
    let report = lease.cleanup(Duration::from_secs(2));
    assert_eq!(report.observation.protocol.requests, 1);
    assert_eq!(report.observation.protocol.http1_exchanges_completed, 1);
    assert_eq!(report.observation.protocol.socks_connect_succeeded, 1);
    assert_eq!(report.observation.protocol.socks_http, 1);
    assert!(collector
        .0
        .lock()
        .unwrap()
        .iter()
        .any(|event| { matches!(&event.kind, ApplicationEventKind::HttpStreamOpen) }));
}

#[test]
fn direct_owner_raw_token_stream_is_relayed_after_finite_classification() {
    let origin = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = origin.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = origin.accept().unwrap();
        let mut request = Vec::new();
        stream.read_to_end(&mut request).unwrap();
        assert_eq!(request, b"runtime-client-request");
        stream.write_all(b"runtime-origin-reply").unwrap();
    });
    let config = NativeProxyConfig::new(
        "127.0.0.1:0".parse().unwrap(),
        4,
        1024,
        Duration::from_secs(2),
    )
    .unwrap();
    let mut policy = DestinationPolicy::new(config.listen());
    policy.grant_for_test(address);
    let mut lease = NativeProxyBackend::new(config)
        .with_destination_policy(policy)
        .with_inspection_decider(Arc::new(DirectOwner))
        .start(Duration::from_secs(2))
        .unwrap();
    let mut client = TcpStream::connect(lease.endpoint()).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    authenticate(
        &mut client,
        lease.capability_proof().proxy_password().as_bytes(),
    );
    connect_ipv4(&mut client, address);
    client.write_all(b"runtime-client-request").unwrap();
    client.shutdown(Shutdown::Write).unwrap();
    let mut response = Vec::new();
    client.read_to_end(&mut response).unwrap();
    assert_eq!(response, b"runtime-origin-reply");
    server.join().unwrap();
    let report = lease.cleanup(Duration::from_secs(2));
    assert_eq!(report.observation.protocol.socks_connect_succeeded, 1);
    assert_eq!(report.observation.protocol.generic_streams_unknown, 1);
    assert_eq!(report.observation.protocol.requests, 0);
}

#[test]
fn uninspected_direct_owner_tls_stays_opaque_and_reaches_origin() {
    use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName};

    let generated = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
    let certificate = CertificateDer::from(generated.cert);
    let key = PrivatePkcs8KeyDer::from(generated.signing_key.serialize_der());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let origin_config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate.clone()], key.into())
        .unwrap();
    let origin = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = origin.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (tcp, _) = origin.accept().unwrap();
        let connection = rustls::ServerConnection::new(Arc::new(origin_config)).unwrap();
        let mut tls = rustls::StreamOwned::new(connection, tcp);
        let mut request = [0u8; 6];
        tls.read_exact(&mut request).unwrap();
        assert_eq!(&request, b"opaque");
        tls.write_all(b"reply").unwrap();
        tls.flush().unwrap();
    });
    let config = NativeProxyConfig::new(
        "127.0.0.1:0".parse().unwrap(),
        4,
        1024,
        Duration::from_secs(3),
    )
    .unwrap();
    let mut policy = DestinationPolicy::new(config.listen());
    policy.grant_for_test(address);
    let mut lease = NativeProxyBackend::new(config)
        .with_destination_policy(policy)
        .with_inspection_decider(Arc::new(UninspectedDirectOwner))
        .start(Duration::from_secs(3))
        .unwrap();
    let mut tcp = TcpStream::connect(lease.endpoint()).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    authenticate(
        &mut tcp,
        lease.capability_proof().proxy_password().as_bytes(),
    );
    connect_ipv4(&mut tcp, address);
    let mut roots = rustls::RootCertStore::empty();
    roots.add(certificate).unwrap();
    let client_config = fragcap_proxy::tls_client_config_with_roots(roots).unwrap();
    let connection =
        rustls::ClientConnection::new(client_config, ServerName::IpAddress(address.ip().into()))
            .unwrap();
    let mut tls = rustls::StreamOwned::new(connection, tcp);
    tls.write_all(b"opaque").unwrap();
    let mut response = [0u8; 5];
    tls.read_exact(&mut response).unwrap();
    assert_eq!(&response, b"reply");
    server.join().unwrap();
    let report = lease.cleanup(Duration::from_secs(3));
    assert_eq!(report.observation.protocol.socks_tls, 1);
    assert_eq!(report.observation.protocol.generic_streams_tls_opaque, 1);
    assert_eq!(report.observation.protocol.client_tls_completed, 0);
    assert_eq!(report.observation.protocol.upstream_tls_completed, 0);
    assert_eq!(report.observation.protocol.http1_exchanges_completed, 0);
}

#[test]
fn direct_owner_socks_tls_reconnects_to_original_ip_with_dns_identity() {
    direct_owner_tls_exchange(Duration::ZERO);
}

#[test]
fn direct_owner_tls_can_start_after_the_short_general_classification_window() {
    // This fixture supplies the direct owner decision. Acquiring that decision
    // from a platform-launched game under both inspection scopes is separate.
    direct_owner_tls_exchange(Duration::from_millis(75));
}

fn direct_owner_tls_exchange(first_byte_delay: Duration) {
    use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName};

    let generated = rcgen::generate_simple_self_signed(vec!["game.invalid".to_string()]).unwrap();
    let origin_certificate = CertificateDer::from(generated.cert);
    let origin_key = PrivatePkcs8KeyDer::from(generated.signing_key.serialize_der());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut origin_config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![origin_certificate.clone()], origin_key.into())
        .unwrap();
    origin_config.alpn_protocols = vec![b"http/1.1".to_vec()];
    let origin = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = origin.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let config = Arc::new(origin_config);
        for ordinal in 1..=2 {
            let (tcp, _) = origin.accept().unwrap();
            let connection = rustls::ServerConnection::new(Arc::clone(&config)).unwrap();
            let mut tls = rustls::StreamOwned::new(connection, tcp);
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                tls.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            assert!(head.starts_with(format!("GET /direct-tls-{ordinal} HTTP/1.1\r\n").as_bytes()));
            assert!(head
                .windows(b"Host: game.invalid".len())
                .any(|part| part == b"Host: game.invalid"));
            let connection = if ordinal == 2 { "close" } else { "keep-alive" };
            write!(
                tls,
                "HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: {connection}\r\n\r\nTLS"
            )
            .unwrap();
            tls.flush().unwrap();
        }
    });
    let collector = Arc::new(Collector::default());
    let config = NativeProxyConfig::new(
        "127.0.0.1:0".parse().unwrap(),
        4,
        1024,
        Duration::from_secs(3),
    )
    .unwrap();
    let mut policy = DestinationPolicy::new(config.listen());
    policy.grant_for_test(address);
    let mut origin_roots = rustls::RootCertStore::empty();
    origin_roots.add(origin_certificate).unwrap();
    let mut lease = NativeProxyBackend::new(config)
        .with_destination_policy(policy)
        .with_inspection_decider(Arc::new(DirectOwner))
        .with_tls_client_config(fragcap_proxy::tls_client_config_with_roots(origin_roots).unwrap())
        .with_application_event_sink(collector.clone())
        .start(Duration::from_secs(3))
        .unwrap();
    let mut tcp = TcpStream::connect(lease.endpoint()).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    authenticate(
        &mut tcp,
        lease.capability_proof().proxy_password().as_bytes(),
    );
    connect_ipv4(&mut tcp, address);
    if !first_byte_delay.is_zero() {
        std::thread::sleep(first_byte_delay);
    }
    let mut client_roots = rustls::RootCertStore::empty();
    client_roots
        .add(CertificateDer::from(lease.ca_der().to_vec()))
        .unwrap();
    let mut client_config = fragcap_proxy::tls_client_config_with_roots(client_roots).unwrap();
    Arc::make_mut(&mut client_config).alpn_protocols = vec![b"http/1.1".to_vec()];
    let server_name = ServerName::try_from("game.invalid").unwrap();
    let connection = rustls::ClientConnection::new(client_config, server_name).unwrap();
    let mut tls = rustls::StreamOwned::new(connection, tcp);
    write!(
        tls,
        "GET /direct-tls-1 HTTP/1.1\r\nHost: game.invalid:{}\r\nConnection: keep-alive\r\n\r\nGET /direct-tls-2 HTTP/1.1\r\nHost: game.invalid:{}\r\nConnection: close\r\n\r\n",
        address.port(),
        address.port()
    )
    .unwrap();
    let mut response = Vec::new();
    tls.read_to_end(&mut response).unwrap();
    assert!(response.starts_with(b"HTTP/1.1 200 OK\r\n"));
    assert!(response.ends_with(b"TLS"));
    assert_eq!(
        response
            .windows(b"HTTP/1.1 200 OK".len())
            .filter(|part| *part == b"HTTP/1.1 200 OK")
            .count(),
        2
    );
    server.join().unwrap();
    let report = lease.cleanup(Duration::from_secs(3));
    assert_eq!(report.observation.protocol.socks_connect_succeeded, 1);
    assert_eq!(report.observation.protocol.socks_tls, 1);
    assert_eq!(report.observation.protocol.client_tls_completed, 1);
    assert_eq!(report.observation.protocol.upstream_tls_completed, 1);
    assert_eq!(report.observation.protocol.http1_exchanges_completed, 2);
    assert!(collector
        .0
        .lock()
        .unwrap()
        .iter()
        .any(|event| { matches!(&event.kind, ApplicationEventKind::HttpStreamOpen) }));
}

#[test]
fn authenticated_ipv4_connect_preserves_bytes_and_half_close() {
    let origin = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = origin.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = origin.accept().unwrap();
        let mut request = Vec::new();
        stream.read_to_end(&mut request).unwrap();
        assert_eq!(request, b"opaque request");
        stream.write_all(b"opaque response").unwrap();
    });
    let collector = Arc::new(Collector::default());
    let mut lease = start_proxy_with(address, ProtocolLimits::default(), Some(collector.clone()));
    let endpoint = lease.endpoint();
    let password = lease.capability_proof().proxy_password();
    let mut client = TcpStream::connect(endpoint).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    authenticate(&mut client, password.as_bytes());
    connect_ipv4(&mut client, address);
    std::thread::sleep(Duration::from_millis(150));
    client.write_all(b"opaque request").unwrap();
    client.shutdown(Shutdown::Write).unwrap();
    let mut response = Vec::new();
    client.read_to_end(&mut response).unwrap();
    assert_eq!(response, b"opaque response");
    server.join().unwrap();
    let report = lease.cleanup(Duration::from_secs(2));
    let diagnostic = &report.observation.connection_diagnostics[0];
    let terminal_ms = diagnostic
        .stages
        .iter()
        .find(|record| record.stage == fragcap_proxy::ConnectionStage::Terminal)
        .unwrap()
        .reached_ms;
    for stage in [
        fragcap_proxy::ConnectionStage::Authentication,
        fragcap_proxy::ConnectionStage::Authority,
        fragcap_proxy::ConnectionStage::Protocol,
        fragcap_proxy::ConnectionStage::TunnelResponse,
    ] {
        let completed_ms = diagnostic
            .stages
            .iter()
            .find(|record| record.stage == stage)
            .unwrap()
            .completed_ms
            .unwrap();
        assert!(terminal_ms.saturating_sub(completed_ms) >= 100, "{stage:?}");
    }
    assert_eq!(report.observation.protocol.socks_connect_succeeded, 1);
    assert_eq!(report.observation.protocol.socks_tcp_undetermined, 1);
    assert_eq!(report.observation.protocol.socks_client_bytes, 14);
    assert_eq!(report.observation.protocol.socks_upstream_bytes, 15);
    assert_eq!(report.observation.protocol.generic_streams_unknown, 1);
    assert_eq!(
        report.observation.protocol.generic_stream_bytes_observed,
        29
    );
    assert_eq!(
        report.observation.protocol.generic_stream_bytes_retained,
        29
    );
    assert!(collector.0.lock().unwrap().iter().any(|event| {
        matches!(
            &event.kind,
            ApplicationEventKind::SocksConnect(connection)
                if connection.upstream_local.is_some_and(|local| local.is_ipv4())
                    && connection.selected_peer == Some(address)
        )
    }));
    assert!(collector.0.lock().unwrap().iter().any(|event| {
        matches!(
            &event.kind,
            ApplicationEventKind::GenericStreamChunk(chunk)
                if chunk.provenance == fragcap_proxy::GenericStreamProvenance::Unknown
                    && chunk.direction == fragcap_proxy::GenericStreamDirection::ClientToUpstream
                    && chunk.bytes.as_ref() == b"opaque request"
        )
    }));
}

#[test]
fn wrong_password_is_refused_before_origin_accept() {
    let origin = TcpListener::bind("127.0.0.1:0").unwrap();
    origin.set_nonblocking(true).unwrap();
    let address = origin.local_addr().unwrap();
    let mut lease = start_proxy(address);
    let mut client = TcpStream::connect(lease.endpoint()).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    client.write_all(&[5, 1, 2]).unwrap();
    let mut selection = [0_u8; 2];
    client.read_exact(&mut selection).unwrap();
    client
        .write_all(&[
            1, 7, b'f', b'r', b'a', b'g', b'c', b'a', b'p', 5, b'w', b'r', b'o', b'n', b'g',
        ])
        .unwrap();
    let mut auth = [0_u8; 2];
    client.read_exact(&mut auth).unwrap();
    assert_eq!(auth, [1, 1]);
    std::thread::sleep(Duration::from_millis(50));
    assert!(origin.accept().is_err());
    let report = lease.cleanup(Duration::from_secs(2));
    assert_eq!(report.observation.authentication_refused, 1);
    assert_eq!(report.observation.protocol.socks_auth_refused, 1);
}

#[test]
fn domain_connect_is_proxy_resolved_and_http_classified() {
    let origin = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = origin.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = origin.accept().unwrap();
        let mut bytes = [0_u8; 18];
        stream.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"GET / HTTP/1.1\r\n\r\n");
    });
    let mut lease = start_proxy(address);
    let password = lease.capability_proof().proxy_password();
    let mut client = TcpStream::connect(lease.endpoint()).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    authenticate(&mut client, password.as_bytes());
    let mut request = vec![5, 1, 0, 3, 9];
    request.extend_from_slice(b"localhost");
    request.extend_from_slice(&address.port().to_be_bytes());
    client.write_all(&request).unwrap();
    assert_eq!(read_reply(&mut client).0, 0);
    client.write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();
    client.shutdown(Shutdown::Write).unwrap();
    server.join().unwrap();
    let report = lease.cleanup(Duration::from_secs(2));
    assert_eq!(report.observation.protocol.socks_domain, 1);
    assert_eq!(report.observation.protocol.socks_dns_owned, 1);
    assert_eq!(report.observation.protocol.socks_http, 1);
}

#[test]
fn tls_prefix_is_classified_without_consuming_it() {
    let origin = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = origin.local_addr().unwrap();
    let payload = [0x16, 0x03, 0x03, 0, 2, 1, 0];
    let server = std::thread::spawn(move || {
        let (mut stream, _) = origin.accept().unwrap();
        let mut received = [0_u8; 7];
        stream.read_exact(&mut received).unwrap();
        assert_eq!(received, payload);
    });
    let collector = Arc::new(Collector::default());
    let mut lease = start_proxy_with(address, ProtocolLimits::default(), Some(collector.clone()));
    let password = lease.capability_proof().proxy_password();
    let mut client = TcpStream::connect(lease.endpoint()).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    authenticate(&mut client, password.as_bytes());
    connect_ipv4(&mut client, address);
    client.write_all(&payload[..1]).unwrap();
    std::thread::sleep(Duration::from_millis(5));
    client.write_all(&payload[1..]).unwrap();
    client.shutdown(Shutdown::Write).unwrap();
    server.join().unwrap();
    let report = lease.cleanup(Duration::from_secs(2));
    assert_eq!(report.observation.protocol.socks_tls, 1);
    assert_eq!(report.observation.protocol.socks_client_bytes, 7);
    assert_eq!(report.observation.protocol.generic_streams_tls_opaque, 1);
    assert!(collector.0.lock().unwrap().iter().any(|event| {
        matches!(
            &event.kind,
            ApplicationEventKind::GenericStreamChunk(chunk)
                if chunk.provenance == fragcap_proxy::GenericStreamProvenance::TlsEncrypted
                    && chunk.bytes.as_ref() == payload
        )
    }));
}

#[test]
fn no_auth_method_and_unsupported_command_are_finite_refusals() {
    let origin = TcpListener::bind("127.0.0.1:0").unwrap();
    origin.set_nonblocking(true).unwrap();
    let collector = Arc::new(Collector::default());
    let mut lease = start_proxy_with(
        origin.local_addr().unwrap(),
        ProtocolLimits::default(),
        Some(collector.clone()),
    );
    let mut unauthenticated = TcpStream::connect(lease.endpoint()).unwrap();
    unauthenticated
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    unauthenticated.write_all(&[5, 1, 0]).unwrap();
    let mut refused = [0_u8; 2];
    unauthenticated.read_exact(&mut refused).unwrap();
    assert_eq!(refused, [5, 0xff]);

    let password = lease.capability_proof().proxy_password();
    let mut unsupported = TcpStream::connect(lease.endpoint()).unwrap();
    unsupported
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    authenticate(&mut unsupported, password.as_bytes());
    unsupported
        .write_all(&[5, 2, 0, 1, 127, 0, 0, 1, 0, 53])
        .unwrap();
    assert_eq!(read_reply(&mut unsupported).0, 7);
    assert!(origin.accept().is_err());
    let report = lease.cleanup(Duration::from_secs(2));
    assert_eq!(report.observation.authentication_refused, 1);
    assert_eq!(report.observation.protocol.socks_connect_refused, 1);
    assert!(collector.0.lock().unwrap().iter().any(|event| {
        matches!(
            event.kind,
            ApplicationEventKind::Error {
                code: "socks-command-unsupported"
            }
        )
    }));
}

#[test]
fn ipv6_connect_uses_ipv6_reply_when_loopback_is_available() {
    let Ok(origin) = TcpListener::bind("[::1]:0") else {
        return;
    };
    let address = origin.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = origin.accept().unwrap();
        let mut value = [0_u8; 4];
        stream.read_exact(&mut value).unwrap();
        assert_eq!(&value, b"ipv6");
    });
    let mut lease = start_proxy(address);
    let password = lease.capability_proof().proxy_password();
    let mut client = TcpStream::connect(lease.endpoint()).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    authenticate(&mut client, password.as_bytes());
    let SocketAddr::V6(destination) = address else {
        unreachable!();
    };
    let mut request = vec![5, 1, 0, 4];
    request.extend_from_slice(&destination.ip().octets());
    request.extend_from_slice(&destination.port().to_be_bytes());
    client.write_all(&request).unwrap();
    assert_eq!(read_reply(&mut client).0, 0);
    client.write_all(b"ipv6").unwrap();
    client.shutdown(Shutdown::Write).unwrap();
    server.join().unwrap();
    let report = lease.cleanup(Duration::from_secs(2));
    assert_eq!(report.observation.protocol.socks_ipv6, 1);
}

#[test]
fn malformed_truncated_and_policy_refusals_are_finite_and_distinct() {
    let origin = TcpListener::bind("127.0.0.1:0").unwrap();
    origin.set_nonblocking(true).unwrap();
    let limits = ProtocolLimits {
        header_timeout: Duration::from_millis(50),
        ..ProtocolLimits::default()
    };
    let mut lease = start_proxy_with(origin.local_addr().unwrap(), limits, None);

    let mut truncated = TcpStream::connect(lease.endpoint()).unwrap();
    truncated
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    truncated.write_all(&[5, 1]).unwrap();
    let mut terminal = [0_u8; 1];
    assert_eq!(truncated.read(&mut terminal).unwrap(), 0);

    let password = lease.capability_proof().proxy_password();
    let mut unsupported_address = TcpStream::connect(lease.endpoint()).unwrap();
    unsupported_address
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    authenticate(&mut unsupported_address, password.as_bytes());
    unsupported_address.write_all(&[5, 1, 0, 9]).unwrap();
    assert_eq!(read_reply(&mut unsupported_address).0, 8);

    let mut refused = TcpStream::connect(lease.endpoint()).unwrap();
    refused
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    authenticate(&mut refused, password.as_bytes());
    refused
        .write_all(&[5, 1, 0, 1, 127, 0, 0, 1, 0, 9])
        .unwrap();
    assert_eq!(read_reply(&mut refused).0, 5);
    assert!(origin.accept().is_err());

    let report = lease.cleanup(Duration::from_secs(2));
    assert_eq!(report.observation.authentication_refused, 0);
    assert_eq!(report.observation.protocol.parse_refused, 2);
    assert_eq!(report.observation.protocol.policy_refused, 1);
    assert_eq!(report.observation.protocol.timed_out, 1);
    assert_eq!(report.observation.protocol.socks_connect_refused, 2);
}

#[test]
fn cancellation_is_terminal_and_typed_events_share_connection_identity() {
    let origin = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = origin.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = origin.accept().unwrap();
        let mut byte = [0_u8; 1];
        let _ = stream.read(&mut byte);
    });
    let collector = Arc::new(Collector::default());
    let mut lease = start_proxy_with(address, ProtocolLimits::default(), Some(collector.clone()));
    let password = lease.capability_proof().proxy_password();
    let mut client = TcpStream::connect(lease.endpoint()).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    authenticate(&mut client, password.as_bytes());
    connect_ipv4(&mut client, address);

    let report = lease.cleanup(Duration::from_secs(2));
    drop(client);
    server.join().unwrap();
    assert_eq!(
        report.observation.accepted_connections,
        report.observation.completed_connections
            + report.observation.failed_connections
            + report.observation.forced_connections
    );
    let events = collector.0.lock().unwrap();
    let connection_id = events
        .iter()
        .find(|event| matches!(event.kind, ApplicationEventKind::SocksNegotiation(_)))
        .unwrap()
        .connection_id;
    assert!(events.iter().any(|event| {
        event.connection_id == connection_id
            && matches!(event.kind, ApplicationEventKind::SocksConnect(_))
    }));
    assert!(events.iter().any(|event| {
        event.connection_id == connection_id
            && matches!(
                event.kind,
                ApplicationEventKind::ConnectionTerminal(StreamTerminal::Shutdown)
            )
    }));
}

#[test]
fn cancellation_during_authentication_is_a_shutdown_terminal() {
    let origin = TcpListener::bind("127.0.0.1:0").unwrap();
    let collector = Arc::new(Collector::default());
    let mut lease = start_proxy_with(
        origin.local_addr().unwrap(),
        ProtocolLimits::default(),
        Some(collector.clone()),
    );
    let mut client = TcpStream::connect(lease.endpoint()).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    client.write_all(&[5, 1, 2]).unwrap();
    let mut selection = [0_u8; 2];
    client.read_exact(&mut selection).unwrap();
    assert_eq!(selection, [5, 2]);

    let report = lease.cleanup(Duration::from_secs(2));
    assert_eq!(report.observation.protocol.socks_auth_succeeded, 0);
    assert!(collector.0.lock().unwrap().iter().any(|event| {
        matches!(
            event.kind,
            ApplicationEventKind::ConnectionTerminal(StreamTerminal::Shutdown)
        )
    }));
}

#[test]
fn bounded_relay_preserves_a_payload_larger_than_its_buffers() {
    let origin = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = origin.local_addr().unwrap();
    let payload = vec![0x5a_u8; 128 * 1024];
    let expected = payload.clone();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = origin.accept().unwrap();
        let mut received = Vec::new();
        stream.read_to_end(&mut received).unwrap();
        assert_eq!(received, expected);
        stream.write_all(&received).unwrap();
    });
    let mut lease = start_proxy(address);
    let password = lease.capability_proof().proxy_password();
    let mut client = TcpStream::connect(lease.endpoint()).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    authenticate(&mut client, password.as_bytes());
    connect_ipv4(&mut client, address);
    client.write_all(&payload).unwrap();
    client.shutdown(Shutdown::Write).unwrap();
    let mut echoed = Vec::new();
    client.read_to_end(&mut echoed).unwrap();
    assert_eq!(echoed, payload);
    server.join().unwrap();
    let report = lease.cleanup(Duration::from_secs(2));
    assert_eq!(report.observation.protocol.socks_client_bytes, 128 * 1024);
    assert_eq!(report.observation.protocol.socks_upstream_bytes, 128 * 1024);
}

#[test]
fn relay_idle_deadline_resets_while_traffic_progresses() {
    let origin = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = origin.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = origin.accept().unwrap();
        let mut byte = [0_u8; 1];
        while stream.read_exact(&mut byte).is_ok() {
            stream.write_all(&byte).unwrap();
        }
    });
    let limits = ProtocolLimits {
        idle_timeout: Duration::from_millis(60),
        ..ProtocolLimits::default()
    };
    let mut lease = start_proxy_with(address, limits, None);
    let password = lease.capability_proof().proxy_password();
    let mut client = TcpStream::connect(lease.endpoint()).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    authenticate(&mut client, password.as_bytes());
    connect_ipv4(&mut client, address);
    for value in 0_u8..4 {
        client.write_all(&[value]).unwrap();
        let mut echoed = [0_u8; 1];
        client.read_exact(&mut echoed).unwrap();
        assert_eq!(echoed, [value]);
        std::thread::sleep(Duration::from_millis(35));
    }
    client.shutdown(Shutdown::Write).unwrap();
    let mut terminal = [0_u8; 1];
    assert_eq!(client.read(&mut terminal).unwrap(), 0);
    server.join().unwrap();
    let report = lease.cleanup(Duration::from_secs(2));
    assert_eq!(report.observation.protocol.timed_out, 0);
    assert_eq!(report.observation.protocol.socks_client_bytes, 4);
    assert_eq!(report.observation.protocol.socks_upstream_bytes, 4);
}

#[test]
fn idle_timeout_retains_directional_progress() {
    let origin = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = origin.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = origin.accept().unwrap();
        let mut bytes = [0_u8; 4];
        stream.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"sent");
        std::thread::sleep(Duration::from_millis(150));
    });
    let limits = ProtocolLimits {
        idle_timeout: Duration::from_millis(60),
        ..ProtocolLimits::default()
    };
    let mut lease = start_proxy_with(address, limits, None);
    let password = lease.capability_proof().proxy_password();
    let mut client = TcpStream::connect(lease.endpoint()).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    authenticate(&mut client, password.as_bytes());
    connect_ipv4(&mut client, address);
    client.write_all(b"sent").unwrap();
    let mut terminal = [0_u8; 1];
    let _ = client.read(&mut terminal);
    server.join().unwrap();
    let report = lease.cleanup(Duration::from_secs(2));
    assert_eq!(report.observation.protocol.timed_out, 1);
    assert_eq!(report.observation.protocol.socks_client_bytes, 4);
    assert_eq!(report.observation.protocol.socks_upstream_bytes, 0);
}

#[test]
fn authentication_fields_share_one_deadline() {
    let origin = TcpListener::bind("127.0.0.1:0").unwrap();
    origin.set_nonblocking(true).unwrap();
    let limits = ProtocolLimits {
        header_timeout: Duration::from_millis(80),
        ..ProtocolLimits::default()
    };
    let mut lease = start_proxy_with(origin.local_addr().unwrap(), limits, None);
    let mut client = TcpStream::connect(lease.endpoint()).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    client.write_all(&[5, 1]).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    client.write_all(&[2]).unwrap();
    let mut selection = [0_u8; 2];
    client.read_exact(&mut selection).unwrap();
    assert_eq!(selection, [5, 2]);
    std::thread::sleep(Duration::from_millis(50));
    let _ = client.write_all(&[1, 7]);
    let mut terminal = [0_u8; 1];
    assert!(matches!(client.read(&mut terminal), Ok(0) | Err(_)));
    assert!(origin.accept().is_err());
    let report = lease.cleanup(Duration::from_secs(2));
    assert_eq!(report.observation.protocol.timed_out, 1);
    assert_eq!(report.observation.protocol.socks_auth_succeeded, 0);
}
mod support;
