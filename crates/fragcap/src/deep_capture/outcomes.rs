// SPDX-License-Identifier: Apache-2.0

//! Independent, session-bound Deep Capture outcomes.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use super::{
    compatibility_owner_role, ApplicationPrefix, ApplicationStreamStatus,
    ClassificationStreamStatus, CompatibilityObservation, CorrelationState, EvidenceWindow,
    InspectabilityState, LifecycleStreamStatus, ProcessTraceSummary, RoutePrefix, RouteRecord,
};
use crate::targets::CompatibilityRouteIdentity;

// Keep the spelling used by the CLI and by the manifest reader in one place.
macro_rules! states {
    ($name:ident { $($case:ident => $label:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name {
            Unknown,
            $($case),+
        }
        impl $name {
            pub fn as_str(self) -> &'static str {
                match self {
                    Self::Unknown => "unknown",
                    $(Self::$case => $label),+
                }
            }

            fn accepts(value: &Value) -> bool {
                matches!(value.as_str(), Some("unknown" $(| $label)+))
            }
        }
    }
}

states!(DispatchOutcome {
    NotApplicable => "not-applicable", NotAttempted => "not-attempted",
    Withheld => "withheld", Failed => "failed", Issued => "issued",
});
states!(AcquisitionOutcome { NotAcquired => "not-acquired", Acquired => "acquired" });
states!(RouteOutcome { Selected => "selected", Refused => "refused", Excluded => "excluded", Mixed => "mixed" });
states!(TransferOutcome { Verified => "verified" });
states!(TlsOutcome { Negotiated => "negotiated", Refused => "refused", Mixed => "mixed" });
states!(CaAcceptanceOutcome { Accepted => "accepted", Refused => "refused", Mixed => "mixed" });
states!(InspectionOutcome {
    Inspected => "inspected", DecryptedUnknown => "decrypted-unknown",
    Opaque => "opaque", Refused => "refused", Mixed => "mixed",
});
states!(CorrelationOutcome { Partial => "partial", Complete => "complete" });
states!(GameplayOutcome { Observed => "observed", NotObserved => "not-observed" });
states!(CleanupOutcome {
    NotNeeded => "not-needed", Succeeded => "succeeded", Failed => "failed", Partial => "partial",
});

/// All in-memory inputs belong to this attempt. Persisted streams are checked
/// against its session ID before use. Absent loss telemetry is not a zero.
#[derive(Clone, Copy)]
pub struct OutcomeInput<'a> {
    pub session_id: &'a str,
    pub controlled: bool,
    pub dispatch: DispatchOutcome,
    pub acquisition: AcquisitionOutcome,
    pub route_identity: &'a str,
    pub route: Option<&'a RoutePrefix>,
    pub application: Option<&'a ApplicationPrefix>,
    pub observations: &'a [CompatibilityObservation],
    pub windows: &'a [EvidenceWindow],
    /// Inclusive wall-clock boundary of the observation phase. Per-connection
    /// ownership alone cannot date an application or routing event.
    pub observation_ended_at: Option<SystemTime>,
    pub process_trace: Option<&'a ProcessTraceSummary>,
    pub packet_loss: Option<bool>,
    pub cleanup: CleanupOutcome,
    pub gameplay: Option<bool>,
}

/// Each column counts distinct eligible proxy connections. A connection can
/// contribute to multiple columns, for example inspection followed by refusal.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct OutcomeConnections {
    pub eligible: u64,
    pub inspected: u64,
    pub decrypted_unknown: u64,
    pub opaque: u64,
    pub refused: u64,
}

impl OutcomeConnections {
    fn inspection(self) -> InspectionOutcome {
        match (
            self.inspected,
            self.decrypted_unknown,
            self.opaque,
            self.refused,
        ) {
            (0, 0, 0, 0) => InspectionOutcome::Unknown,
            (_, 0, 0, 0) => InspectionOutcome::Inspected,
            (0, _, 0, 0) => InspectionOutcome::DecryptedUnknown,
            (0, 0, _, 0) => InspectionOutcome::Opaque,
            (0, 0, 0, _) => InspectionOutcome::Refused,
            _ => InspectionOutcome::Mixed,
        }
    }

    fn parse(value: &Value) -> Option<Self> {
        let counts = value.as_object()?;
        let eligible = counts.get("eligible")?.as_u64()?;
        if counts.len() != 5 || eligible > CONNECTION_LIMIT as u64 {
            return None;
        }
        let count = |key: &str| counts.get(key)?.as_u64().filter(|n| *n <= eligible);
        Some(Self {
            eligible,
            inspected: count("inspected")?,
            decrypted_unknown: count("decrypted_unknown")?,
            opaque: count("opaque")?,
            refused: count("refused")?,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutcomeSummary {
    // Used for advisory history only, after conflicting connections are removed.
    exact_receipt: bool,
    pub dispatch: DispatchOutcome,
    pub acquisition: AcquisitionOutcome,
    pub route_identity: &'static str,
    pub route: RouteOutcome,
    pub transfer: TransferOutcome,
    pub client_tls: TlsOutcome,
    pub upstream_tls: TlsOutcome,
    pub ca_acceptance: CaAcceptanceOutcome,
    pub inspection: InspectionOutcome,
    pub correlation: CorrelationOutcome,
    pub gameplay: GameplayOutcome,
    pub cleanup: CleanupOutcome,
    pub connections: OutcomeConnections,
    pub application_evidence: CorrelationOutcome,
    pub route_evidence: CorrelationOutcome,
}

impl OutcomeSummary {
    pub fn as_json(&self) -> Value {
        json!({
            "schema_version": 1, "dispatch":self.dispatch.as_str(),
            "acquisition":self.acquisition.as_str(),"route_identity":self.route_identity,
            "route":self.route.as_str(),"transfer":self.transfer.as_str(),
            "client_tls":self.client_tls.as_str(),"upstream_tls":self.upstream_tls.as_str(),
            "ca_acceptance":self.ca_acceptance.as_str(),"inspection":self.inspection.as_str(),
            "correlation":self.correlation.as_str(),"gameplay":self.gameplay.as_str(),
            "cleanup":self.cleanup.as_str(),"application_evidence":self.application_evidence.as_str(),
            "route_evidence":self.route_evidence.as_str(),
            "connections":{
                "eligible":self.connections.eligible,"inspected":self.connections.inspected,
                "decrypted_unknown":self.connections.decrypted_unknown,
                "opaque":self.connections.opaque,"refused":self.connections.refused,
            }
        })
    }

    /// At least one inspected exchange or retained decrypted application chunk.
    pub fn inspection_succeeded(&self) -> bool {
        self.connections.inspected > 0 || self.connections.decrypted_unknown > 0
    }

    pub fn transfer_proven(&self) -> bool {
        self.transfer == TransferOutcome::Verified
    }

    pub fn exact_receipt_proven(&self) -> bool {
        self.exact_receipt || self.transfer_proven()
    }
}

pub(super) fn valid_outcomes(value: &Value) -> bool {
    let Some(counts) = OutcomeConnections::parse(&value["connections"]) else {
        return false;
    };
    value.as_object().is_some_and(|object| object.len() == 16)
        && value["schema_version"] == 1
        && value["route_identity"].as_str().is_some_and(|identity| {
            identity == "unknown" || CompatibilityRouteIdentity::parse(identity).is_ok()
        })
        && DispatchOutcome::accepts(&value["dispatch"])
        && AcquisitionOutcome::accepts(&value["acquisition"])
        && RouteOutcome::accepts(&value["route"])
        && TransferOutcome::accepts(&value["transfer"])
        && TlsOutcome::accepts(&value["client_tls"])
        && TlsOutcome::accepts(&value["upstream_tls"])
        && CaAcceptanceOutcome::accepts(&value["ca_acceptance"])
        && InspectionOutcome::accepts(&value["inspection"])
        && value["inspection"] == counts.inspection().as_str()
        && (counts.eligible == 0 || value["acquisition"] == "acquired")
        && (counts.eligible > 0
            || ["client_tls", "upstream_tls", "ca_acceptance"]
                .iter()
                .all(|field| value[*field] == "unknown"))
        && (value["transfer"] == "unknown"
            || (value["acquisition"] == "acquired"
                && !matches!(
                    value["route_identity"].as_str(),
                    Some("unknown" | "child-environment-v1")
                )
                && (counts.eligible > 0
                    || (value["route_evidence"] == "complete"
                        && value["application_evidence"] == "complete"))))
        && GameplayOutcome::accepts(&value["gameplay"])
        && CleanupOutcome::accepts(&value["cleanup"])
        && ["correlation", "route_evidence", "application_evidence"]
            .iter()
            .all(|field| CorrelationOutcome::accepts(&value[*field]))
}

// The application writer retains at most 65,536 connection windows. The
// reducer keeps only counters, flags and references to the retained owners.
const CONNECTION_LIMIT: usize = 65_536;

#[derive(Default)]
struct Connection<'a> {
    owner: Option<&'a CompatibilityObservation>,
    conflicted: bool,
    client_tls: bool,
    upstream_tls: bool,
    trust_refused: bool,
    client_refused: bool,
    upstream_refused: bool,
    inspected: bool,
    opaque: bool,
    decrypted: bool,
}

impl<'a> Connection<'a> {
    fn observe(&mut self, obs: &'a CompatibilityObservation) {
        if let Some(owner) = self.owner {
            self.conflicted |= owner.process_id != obs.process_id
                || owner.flow_id != obs.flow_id
                || owner.direct_route.as_ref().map(|r| &r.process_instance_id)
                    != obs.direct_route.as_ref().map(|r| &r.process_instance_id);
        } else {
            self.owner = Some(obs);
        }
        self.opaque |= obs.classification.inspectability() == InspectabilityState::EncryptedOpaque;
        if let Some(reason) = &obs.reason {
            self.refusal(reason);
        }
    }

    // The native producer sets "transferred" only after a two-way exchange
    // with the required transport-specific acknowledgement. A selection,
    // proxy connection or the independent packet claim cannot substitute.
    fn has_transfer(owner: &CompatibilityObservation) -> bool {
        owner.attribution.as_deref() == Some("direct-route-receipt")
            && owner.direct_route.as_ref().is_some_and(|r| {
                r.schema_version == 2
                    && r.route_state == "transferred"
                    && r.receipt_state == "consumed"
                    && r.selected_packet_disposition == "consumed"
                    && r.process_instance_id
                        .as_deref()
                        .is_some_and(|s| !s.is_empty())
            })
    }

    fn refusal(&mut self, code: &str) {
        match code {
            "client-trust-rejection" | "quic-client-trust-rejected" => {
                self.trust_refused = true;
                self.client_refused = true;
            }
            "client-tls-alpn-unsupported" | "client-tls-sni-mismatch" | "certificate-pinned" => {
                self.client_refused = true;
            }
            "client-certificate-required"
            | "client-certificate-rejected"
            | "quic-client-certificate-required"
            | "quic-upstream-validation-failed"
            | "certificate-validation" => {
                self.upstream_refused = true;
            }
            // EOF, transport failure and inactivity do not prove rejection.
            _ => {}
        }
    }

    fn application_record(&mut self, record: &Value, cutoff_ns: Option<u64>) {
        let Some(owner) = self.owner else { return };
        // Correlation is attached during finalization. It can expose a
        // conflicting owner, but cannot itself establish an exchange.
        if record["type"] != "application.correlation"
            && !in_window(record["event_time_ns"].as_u64(), cutoff_ns)
        {
            return;
        }
        let binding = &record["connection_owner"];
        for proof in [record, binding] {
            let pid = proof["process_id"]
                .as_u64()
                .or_else(|| proof["pid"].as_u64());
            self.conflicted |= pid.is_some_and(|pid| Some(pid) != owner.process_id.map(u64::from))
                || proof["role"]
                    .as_str()
                    .is_some_and(|role| compatibility_owner_role(role) != Some("client"));
        }
        if let (Some(flow), Some(id)) = (owner.flow_id, record["flow_id"].as_str()) {
            self.conflicted |= flow.to_string() != id;
        }
        match record["type"].as_str() {
            Some("application.correlation") => {
                self.conflicted |=
                    record["correlation_state"] == "ambiguous" || binding["state"] == "ambiguous";
                if let Some(expected) = owner
                    .direct_route
                    .as_ref()
                    .and_then(|r| r.process_instance_id.as_deref())
                {
                    self.conflicted |= [binding, &record["direct_route"]].iter().any(|proof| {
                        proof["process_instance_id"]
                            .as_str()
                            .is_some_and(|id| id != expected)
                    });
                }
            }
            Some("tls.negotiation")
                if matches!(record["tls_version"].as_str(), Some("TLS1.2" | "TLS1.3")) =>
            {
                self.client_tls |= record["boundary"] == "client";
                self.upstream_tls |= record["boundary"] == "upstream";
            }
            Some("quic.connection") if record["outcome"] == "established" => {
                self.client_tls |= record["half"] == "client";
                self.upstream_tls |= record["half"] == "upstream";
            }
            Some("application.error" | "quic.refusal") => {
                if let Some(code) = record["code"].as_str() {
                    self.refusal(code);
                }
            }
            Some("http.metadata") => {
                self.inspected |= matches!(record["kind"].as_str(), Some("request" | "response"));
            }
            Some("generic.stream_chunk")
                if record["observed_len"].as_u64().is_some_and(|n| n > 0) =>
            {
                self.opaque |= record["provenance"] == "tls-encrypted";
                self.decrypted |= record["provenance"] == "tls-decrypted"
                    && record["retained_len"].as_u64().is_some_and(|n| n > 0);
            }
            _ => {}
        }
    }
}

fn qualified(observation: &CompatibilityObservation, controlled: bool) -> bool {
    observation.process_id.is_some_and(|pid| pid != 0)
        && observation
            .role
            .as_deref()
            .and_then(compatibility_owner_role)
            == Some("client")
        && if controlled {
            observation.attribution.as_deref() == Some("controlled-harness")
        } else {
            observation.correlation_state == CorrelationState::Matched
                && super::observation_is_correlated_to_final_client(observation)
        }
}

fn in_window(event_ns: Option<u64>, cutoff_ns: Option<u64>) -> bool {
    matches!((event_ns, cutoff_ns), (Some(at), Some(end)) if at > 0 && at <= end)
}

impl ApplicationPrefix {
    /// Nonzero counters are separate measurements, some of which overlap.
    /// Do not sum them or report them as lossless when a trailer is absent.
    pub fn loss_counters(&self) -> impl Iterator<Item = (&'static str, u64)> + '_ {
        let end = self
            .records
            .last()
            .filter(|record| record["type"] == "application.trailer");
        [
            "dropped_records",
            "writer_failures",
            "body_bytes_truncated",
            "streaming_bytes_truncated",
            "generic_stream_bytes_omitted",
            "generic_udp_bytes_omitted",
            "generic_udp_datagrams_truncated",
            "quic_stream_bytes_omitted",
            "quic_datagram_bytes_omitted",
            "quic_datagrams_capacity_dropped",
            "correlation_connections_unretained",
            "classification_records_lost",
            "proxy_observations_dropped_oldest",
        ]
        .into_iter()
        .filter_map(move |key| Some((key, end?[key].as_u64().filter(|n| *n > 0)?)))
    }
}

fn application_state(app: &ApplicationPrefix) -> CorrelationOutcome {
    let Some(end) = app.records.last() else {
        return CorrelationOutcome::Unknown;
    };
    if app.status != ApplicationStreamStatus::Complete
        || end["type"] != "application.trailer"
        || end["dropped_records"] != 0
        || end["writer_failures"] != 0
        || app.loss_counters().next().is_some()
    {
        CorrelationOutcome::Partial
    } else {
        CorrelationOutcome::Complete
    }
}

fn tls_state(negotiated: bool, refused: bool) -> TlsOutcome {
    match (negotiated, refused) {
        (true, true) => TlsOutcome::Mixed,
        (true, false) => TlsOutcome::Negotiated,
        (false, true) => TlsOutcome::Refused,
        _ => TlsOutcome::Unknown,
    }
}

impl OutcomeSummary {
    pub fn derive(input: OutcomeInput<'_>) -> Self {
        let cutoff_ns = input
            .observation_ended_at
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .and_then(|elapsed| u64::try_from(elapsed.as_nanos()).ok());
        let applicable =
            !input.session_id.is_empty() && input.acquisition == AcquisitionOutcome::Acquired;
        let identity = CompatibilityRouteIdentity::parse(input.route_identity).ok();
        let direct =
            identity.is_some_and(|value| value != CompatibilityRouteIdentity::ChildEnvironmentV1);
        let route = input.route.filter(|prefix| {
            direct
                && !input.session_id.is_empty()
                && prefix.session_id == input.session_id
                && prefix.status != LifecycleStreamStatus::UnknownVersion
        });
        let app = input.application.filter(|prefix| {
            !input.session_id.is_empty()
                && prefix.schema_version == 2
                && prefix.status != ApplicationStreamStatus::UnknownVersion
                && prefix.classification_status != ClassificationStreamStatus::UnknownVersion
                && prefix
                    .records
                    .first()
                    .is_some_and(|r| r["type"] == "application.header")
                && prefix.records.iter().enumerate().all(|(index, record)| {
                    record["session_id"] == input.session_id
                        && record["schema_version"] == 2
                        && record["sequence"].as_u64() == Some(index as u64)
                })
        });
        let mut application_evidence = app.map_or(CorrelationOutcome::Unknown, application_state);
        let mut connections = BTreeMap::<u64, Connection<'_>>::new();
        let trace = input
            .process_trace
            .filter(|p| applicable && !input.controlled && p.completeness != "unavailable");
        let mut incomplete = input.packet_loss == Some(true)
            || trace.is_some_and(|p| p.completeness != "complete" || p.finalization != "complete");
        let mut correlated = false;
        if applicable {
            for (index, obs) in input.observations.iter().enumerate() {
                if input.windows.get(index) != Some(&EvidenceWindow::Observation) {
                    continue;
                }
                if !qualified(obs, input.controlled) {
                    incomplete |= obs.correlation_state != CorrelationState::Matched;
                    continue;
                }
                let Ok(id) = obs.proxy_connection_id.parse::<u64>() else {
                    incomplete = true;
                    continue;
                };
                if connections.len() >= CONNECTION_LIMIT && !connections.contains_key(&id) {
                    application_evidence = CorrelationOutcome::Partial;
                    incomplete = true;
                    continue;
                }
                connections.entry(id).or_default().observe(obs);
                correlated |= obs.packet_observations > 0 && obs.flow_id.is_some();
                incomplete |= obs.packet_observations_unretained > 0
                    || obs.direct_route.as_ref().is_some_and(|r| {
                        r.packet_history_state != "complete"
                            || r.original_packet_state != "observed-owned"
                    });
            }
            // Application records carry a connection ID, but no observation
            // window. Do not attribute them if the ID spans two owners or
            // windows, in either order.
            for (index, obs) in input.observations.iter().enumerate() {
                if input.windows.get(index) != Some(&EvidenceWindow::Observation)
                    || !qualified(obs, input.controlled)
                {
                    if let Some(connection) = obs
                        .proxy_connection_id
                        .parse::<u64>()
                        .ok()
                        .and_then(|id| connections.get_mut(&id))
                    {
                        connection.conflicted = true;
                    }
                }
            }
        }
        if let Some(app) = app {
            for record in &app.records {
                if let Some(connection) = record["proxy_connection_id"]
                    .as_u64()
                    .and_then(|id| connections.get_mut(&id))
                {
                    connection.application_record(record, cutoff_ns);
                }
            }
        }
        let mut counts = OutcomeConnections::default();
        let mut exact_receipt = false;
        let mut transfer = TransferOutcome::Unknown;
        let (mut client, mut upstream) = (false, false);
        let (mut client_refused, mut upstream_refused, mut trust_refused) = (false, false, false);
        for connection in connections.values() {
            if connection.conflicted {
                incomplete = true;
                continue;
            }
            counts.eligible += 1;
            counts.inspected += u64::from(connection.inspected);
            counts.decrypted_unknown += u64::from(connection.decrypted);
            counts.opaque += u64::from(connection.opaque);
            counts.refused += u64::from(connection.client_refused || connection.upstream_refused);
            client |= connection.client_tls;
            upstream |= connection.upstream_tls;
            client_refused |= connection.client_refused;
            upstream_refused |= connection.upstream_refused;
            trust_refused |= connection.trust_refused;
            exact_receipt |= direct
                && !input.controlled
                && connection.owner.is_some_and(|owner| {
                    owner.attribution.as_deref() == Some("direct-route-receipt")
                        && owner.flow_id.is_some()
                        && owner.packet_observations > 0
                });
            if direct && !input.controlled && connection.owner.is_some_and(Connection::has_transfer)
            {
                transfer = TransferOutcome::Verified;
            }
        }
        let route_evidence = match route {
            None => CorrelationOutcome::Unknown,
            Some(prefix) if prefix.complete() => CorrelationOutcome::Complete,
            Some(_) => CorrelationOutcome::Partial,
        };
        if applicable
            && !input.controlled
            && transfer == TransferOutcome::Unknown
            && route_evidence == CorrelationOutcome::Complete
            && application_evidence == CorrelationOutcome::Complete
        {
            if let Some(owner) = route
                .zip(app)
                .and_then(|(route, app)| transfer_before_close(input, route, app, cutoff_ns))
            {
                transfer = TransferOutcome::Verified;
                incomplete |= owner.packet_observations_unretained > 0
                    || owner.direct_route.as_ref().is_some_and(|r| {
                        r.packet_history_state != "complete"
                            || r.original_packet_state != "observed-owned"
                    });
            }
        }
        let routed = transfer == TransferOutcome::Verified
            || (counts.eligible > 0
                && matches!(
                    identity,
                    Some(
                        CompatibilityRouteIdentity::ChildEnvironmentV1
                            | CompatibilityRouteIdentity::ChildEnvironmentDirectSocketV1
                            | CompatibilityRouteIdentity::SocksOnlyDirectSocketV1
                    )
                ));
        let route = route_outcome(route.filter(|_| applicable), routed, cutoff_ns);
        Self {
            exact_receipt,
            dispatch: input.dispatch,
            acquisition: input.acquisition,
            route_identity: identity.map_or("unknown", |i| i.as_str()),
            route,
            transfer,
            client_tls: tls_state(client, client_refused),
            upstream_tls: tls_state(upstream, upstream_refused),
            // These client-facing handshakes used the session authority.
            // Acceptance on this connection is independent of HTTP classification
            // and says nothing about trust on another connection.
            ca_acceptance: match (client, trust_refused) {
                (true, true) => CaAcceptanceOutcome::Mixed,
                (true, false) => CaAcceptanceOutcome::Accepted,
                (false, true) => CaAcceptanceOutcome::Refused,
                _ => CaAcceptanceOutcome::Unknown,
            },
            inspection: counts.inspection(),
            correlation: if incomplete {
                CorrelationOutcome::Partial
            } else if correlated && trace.is_some() && input.packet_loss == Some(false) {
                CorrelationOutcome::Complete
            } else {
                CorrelationOutcome::Unknown
            },
            gameplay: match input.gameplay.filter(|_| !input.session_id.is_empty()) {
                Some(true) => GameplayOutcome::Observed,
                Some(false) => GameplayOutcome::NotObserved,
                None => GameplayOutcome::Unknown,
            },
            cleanup: input.cleanup,
            connections: counts,
            application_evidence,
            route_evidence,
        }
    }
}

// A SOCKS association can close during owner release. Its final observation
// can bind a receipt to a process, but cannot date traffic. Require the
// exchange itself in the earlier, complete route journal. Neither the close
// nor any application records on this connection count as inspection.
fn transfer_before_close<'a>(
    input: OutcomeInput<'a>,
    route: &RoutePrefix,
    app: &ApplicationPrefix,
    cutoff_ns: Option<u64>,
) -> Option<&'a CompatibilityObservation> {
    let mut owners = BTreeMap::new();
    for (i, obs) in input.observations.iter().enumerate() {
        let Ok(id) = obs.proxy_connection_id.parse::<u64>() else {
            continue;
        };
        if owners.len() >= CONNECTION_LIMIT {
            return None;
        }
        let candidate = input.windows.get(i) == Some(&EvidenceWindow::OwnerRelease)
            && qualified(obs, false)
            && Connection::has_transfer(obs);
        owners
            .entry(id)
            .and_modify(|owner| *owner = None)
            .or_insert(candidate.then_some(obs));
    }
    if !owners.values().any(Option::is_some) {
        return None;
    }
    let mut bindings = BTreeMap::new();
    for record in &app.records {
        if record["type"] == "application.correlation" {
            let id = record["proxy_connection_id"].as_u64()?;
            if owners.contains_key(&id) {
                bindings
                    .entry(id)
                    .and_modify(|binding| *binding = None)
                    .or_insert(Some(record));
            }
        }
    }
    let mut flows = BTreeMap::<u64, Vec<&RouteRecord>>::new();
    for event in &route.events {
        if in_window(Some(event.at_ns), cutoff_ns)
            && event.kind != super::route_events::OPERATOR_EXCLUDED
        {
            flows.entry(event.flow_id).or_default().push(event);
        }
    }
    let mut pairs = BTreeMap::new();
    for events in flows.values() {
        if let Some((pair, selected)) = timed_exchange(events) {
            pairs
                .entry(pair)
                .and_modify(|v| *v = None)
                .or_insert(Some(selected));
        }
    }
    owners.into_iter().find_map(|(id, owner)| {
        let owner = owner?;
        let selected = pairs
            .get(&(owner.client_peer?, owner.proxy_local?))?
            .as_ref()?;
        let binding = bindings.get(&id)?.as_ref()?;
        let identity = &binding["connection_owner"];
        let direct = &binding["direct_route"];
        let receipt = owner.direct_route.as_ref()?;
        let pid = u64::from(owner.process_id?);
        let generation = receipt.process_instance_id.as_deref()?;
        let tuple = format!(
            "{}:{}->{}",
            selected["protocol"].as_str()?,
            selected["local"].as_str()?,
            selected["remote"].as_str()?
        );
        (identity["state"] == "exact"
            && identity["role"] == "client"
            && binding["role"] == "client"
            && binding["correlation_state"] == "matched"
            && binding["attribution"] == "direct-route-receipt"
            && binding["process_id"] == pid
            && identity["pid"] == pid
            && selected["pid"] == pid
            && identity["process_instance_id"] == generation
            && selected["process_instance_id"] == generation
            && direct["process_instance_id"] == generation
            && direct["schema_version"] == 2
            && direct["receipt_state"] == "consumed"
            && direct["selected_packet_disposition"] == "consumed"
            && direct["route_state"] == "transferred"
            && direct["original_tuple"] == tuple
            && receipt.original_tuple.as_deref() == Some(tuple.as_str()))
        .then_some(owner)
    })
}

type HelperPair = (SocketAddr, SocketAddr);

fn timed_exchange<'a>(events: &[&'a RouteRecord]) -> Option<(HelperPair, &'a Value)> {
    let unique = |kind: &str| {
        let mut records = events.iter().filter(|e| e.kind == kind);
        let fields = &records.next()?.fields;
        records.next().is_none().then_some(fields)
    };
    let selected = unique("selected")?;
    let connected = unique("proxy-connected")?;
    let pair = (
        connected["helper_local"].as_str()?.parse().ok()?,
        connected["proxy_local"].as_str()?.parse().ok()?,
    );
    if unique("receipt-consumed")?["evidence_version"] != 2
        || unique("selected-packet-disposition")?["disposition"] != "consumed"
        || events
            .iter()
            .any(|e| matches!(e.kind.as_str(), "proxy-refused" | "synthetic-reply-failed"))
    {
        return None;
    }
    let positive = |kind: &str, field: &str| {
        events
            .iter()
            .any(|e| e.kind == kind && e.fields[field].as_u64().is_some_and(|n| n > 0))
    };
    let transfer = match selected["protocol"].as_str()? {
        "tcp"
            if events
                .iter()
                .any(|e| e.kind == "client-response" && e.fields["ack"] == true)
                && events
                    .iter()
                    .any(|e| e.kind == "returned-data-acknowledged") =>
        {
            "transfer"
        }
        "udp"
            if positive("datagram-transfer", "client_datagrams")
                && positive("datagram-transfer", "peer_datagrams") =>
        {
            "datagram-transfer"
        }
        _ => return None,
    };
    (positive("synthetic-reply-sent", "packets")
        && positive(transfer, "client_to_upstream")
        && positive(transfer, "upstream_to_client"))
    .then_some((pair, selected))
}

fn route_outcome(
    prefix: Option<&RoutePrefix>,
    has_client: bool,
    cutoff_ns: Option<u64>,
) -> RouteOutcome {
    let mut selected = BTreeMap::new();
    let mut excluded = false;
    if let Some(prefix) = prefix {
        for record in &prefix.events {
            if !in_window(Some(record.at_ns), cutoff_ns) {
                continue;
            }
            match record.kind.as_str() {
                super::route_events::OPERATOR_EXCLUDED => excluded = true,
                "selected"
                    if record.flow_id != 0
                        && record.fields["pid"].as_u64().is_some_and(|pid| pid > 0)
                        && record.fields["process_instance_id"]
                            .as_str()
                            .is_some_and(|s| !s.is_empty())
                        && matches!(record.fields["protocol"].as_str(), Some("tcp" | "udp")) =>
                {
                    selected.entry(record.flow_id).or_insert(false);
                }
                "proxy-refused" => {
                    if let Some(refused) = selected.get_mut(&record.flow_id) {
                        *refused = true;
                    }
                }
                _ => {}
            }
        }
    }
    let routed = has_client || selected.values().any(|refused| !refused);
    match (routed, selected.values().any(|refused| *refused), excluded) {
        (true, false, false) => RouteOutcome::Selected,
        (false, true, false) => RouteOutcome::Refused,
        (false, false, true) => RouteOutcome::Excluded,
        (false, false, false) => RouteOutcome::Unknown,
        _ => RouteOutcome::Mixed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deep_capture::{
        DetectionState, DirectRouteCorrelation, Inspectability, ProtocolClassification,
        TrafficFamily,
    };

    fn client(id: u64) -> CompatibilityObservation {
        CompatibilityObservation {
            flow_id: crate::FlowId::new(id),
            proxy_connection_id: id.to_string(),
            client_peer: None,
            proxy_local: None,
            observed_at: "110".into(),
            process_id: Some(7),
            process_image: Some("client.exe".into()),
            role: Some("client".into()),
            attribution: Some("live".into()),
            packet_observations: 1,
            packet_observations_unretained: 0,
            correlation_state: CorrelationState::Matched,
            correlation_reason: "exact-flow-and-owner".into(),
            direct_route: None,
            protocol: "https".into(),
            inspectability: Inspectability::Full,
            method: Some("GET".into()),
            url: None,
            status: Some(200),
            reason: None,
            classification: ProtocolClassification::new(
                TrafficFamily::Https,
                DetectionState::Identified,
                InspectabilityState::Full,
                None,
            )
            .unwrap(),
        }
    }

    fn input(observations: &[CompatibilityObservation]) -> OutcomeInput<'_> {
        OutcomeInput {
            session_id: "current",
            controlled: false,
            dispatch: DispatchOutcome::Issued,
            acquisition: AcquisitionOutcome::Acquired,
            route_identity: "child-environment-v1",
            route: None,
            application: None,
            observations,
            windows: &[EvidenceWindow::Observation; 4],
            observation_ended_at: Some(UNIX_EPOCH + std::time::Duration::from_nanos(200)),
            process_trace: None,
            packet_loss: None,
            cleanup: CleanupOutcome::Succeeded,
            gameplay: None,
        }
    }

    fn application(items: Vec<Value>) -> ApplicationPrefix {
        let mut records = vec![json!({"type":"application.header"})];
        records.extend(items);
        records.push(json!({"type":"application.trailer","dropped_records":0,"writer_failures":0}));
        for (index, record) in records.iter_mut().enumerate() {
            record["session_id"] = json!("current");
            record["sequence"] = json!(index);
            record["schema_version"] = json!(2);
            record["event_time_ns"] = json!(110);
        }
        ApplicationPrefix {
            schema_version: 2,
            classification_schema_version: Some(1),
            classification_status: ClassificationStreamStatus::Supported,
            records,
            status: ApplicationStreamStatus::Complete,
        }
    }

    fn handshake() -> Vec<Value> {
        vec![
            json!({"type":"tls.negotiation","proxy_connection_id":1,"tls_version":"TLS1.3","boundary":"client"}),
            json!({"type":"tls.negotiation","proxy_connection_id":1,"tls_version":"TLS1.3","boundary":"upstream"}),
        ]
    }

    #[test]
    fn client_handshake_records_acceptance_without_an_https_exchange() {
        let mut generic = client(1);
        generic.protocol = "tls".into();
        generic.classification = ProtocolClassification::new(
            TrafficFamily::NonHttpTls,
            DetectionState::Identified,
            InspectabilityState::MetadataOnly,
            None,
        )
        .unwrap();
        let observations = [generic];
        let app = application(vec![handshake().remove(0)]);
        let summary = OutcomeSummary::derive(OutcomeInput {
            application: Some(&app),
            ..input(&observations)
        });
        assert_eq!(summary.client_tls, TlsOutcome::Negotiated);
        assert_eq!(summary.ca_acceptance, CaAcceptanceOutcome::Accepted);
        assert_eq!(summary.upstream_tls, TlsOutcome::Unknown);
        assert_eq!(summary.inspection, InspectionOutcome::Unknown);
    }

    #[test]
    fn only_timely_established_quic_halves_prove_their_respective_tls_legs() {
        let mut http3 = client(1);
        http3.protocol = "http3".into();
        http3.classification = ProtocolClassification::new(
            TrafficFamily::Http3,
            DetectionState::Identified,
            InspectabilityState::Full,
            None,
        )
        .unwrap();
        let mut launcher = client(2);
        launcher.role = Some("launcher".into());
        let observations = [http3, launcher];
        let mut app = application(vec![
            json!({"type":"quic.connection","proxy_connection_id":1,"half":"client","outcome":"established"}),
            json!({"type":"quic.connection","proxy_connection_id":1,"half":"upstream","outcome":"established"}),
            json!({"type":"quic.connection","proxy_connection_id":2,"half":"client","outcome":"established"}),
        ]);
        let derive = |app: &ApplicationPrefix| {
            OutcomeSummary::derive(OutcomeInput {
                application: Some(app),
                ..input(&observations)
            })
        };
        let both = derive(&app);
        assert_eq!(both.client_tls, TlsOutcome::Negotiated);
        assert_eq!(both.upstream_tls, TlsOutcome::Negotiated);
        assert_eq!(both.ca_acceptance, CaAcceptanceOutcome::Accepted);
        assert!(!both.inspection_succeeded());
        app.records[1]["event_time_ns"] = json!(201);
        let upstream = derive(&app);
        assert_eq!(upstream.client_tls, TlsOutcome::Unknown);
        assert_eq!(upstream.ca_acceptance, CaAcceptanceOutcome::Unknown);
        assert_eq!(upstream.upstream_tls, TlsOutcome::Negotiated);
        app.records[2]["outcome"] = json!("attempted");
        assert_eq!(derive(&app).upstream_tls, TlsOutcome::Unknown);
    }

    #[test]
    fn tls_legs_alone_do_not_prove_application_inspection() {
        let observations = [client(1)];
        let mut input = input(&observations);
        let tls = application(handshake());
        input.application = Some(&tls);
        let summary = OutcomeSummary::derive(input);
        assert_eq!(summary.client_tls, TlsOutcome::Negotiated);
        assert_eq!(summary.upstream_tls, TlsOutcome::Negotiated);
        assert!(!summary.inspection_succeeded());
        assert_eq!(summary.gameplay, GameplayOutcome::Unknown);
        assert_eq!(summary.cleanup, CleanupOutcome::Succeeded);
        assert_eq!(summary.correlation, CorrelationOutcome::Unknown);
    }

    #[test]
    fn a_timely_connection_does_not_date_late_application_events() {
        let observations = [client(1)];
        let mut events = handshake();
        events.push(json!({"type":"http.metadata","kind":"request","proxy_connection_id":1}));
        let mut app = application(events);
        app.records[1]["event_time_ns"] = json!(200);
        app.records[2]["event_time_ns"] = json!(201);
        app.records[3]["event_time_ns"] = json!(201);
        let mut input = OutcomeInput {
            application: Some(&app),
            ..input(&observations)
        };
        let result = OutcomeSummary::derive(input);
        assert_eq!(result.client_tls, TlsOutcome::Negotiated);
        assert_eq!(result.upstream_tls, TlsOutcome::Unknown);
        assert_eq!(result.inspection, InspectionOutcome::Unknown);
        input.observation_ended_at = None;
        assert_eq!(
            OutcomeSummary::derive(input).client_tls,
            TlsOutcome::Unknown
        );
    }

    #[test]
    fn route_requires_current_session_and_timely_selected_or_excluded_packets() {
        let event = |kind: &str, at_ns| super::super::RouteRecord {
            at_ns,
            kind: kind.into(),
            flow_id: 1,
            clock_error_ns: None,
            fields: json!({"pid":7,"process_instance_id":"client-7","protocol":"tcp"}),
        };
        let mut route = RoutePrefix {
            events: vec![
                event("selected", 100),
                event("proxy-refused", 110),
                event("operator-excluded", 201),
            ],
            session_id: "previous".into(),
            status: LifecycleStreamStatus::Complete,
            dropped_events: Some(0),
        };
        let assess = |route: &RoutePrefix| {
            OutcomeSummary::derive(OutcomeInput {
                route: Some(route),
                route_identity: "direct-socket-v1",
                ..input(&[])
            })
        };
        assert_eq!(assess(&route).route_evidence, CorrelationOutcome::Unknown);
        route.session_id = "current".into();
        assert_eq!(assess(&route).route, RouteOutcome::Refused);
        route.events[2].at_ns = 200;
        assert_eq!(assess(&route).route, RouteOutcome::Mixed);
        route.events.drain(0..2);
        route.dropped_events = Some(1);
        let result = assess(&route);
        assert_eq!(result.route, RouteOutcome::Excluded);
        assert_eq!(result.route_evidence, CorrelationOutcome::Partial);
        assert!(!result.transfer_proven());
    }

    #[test]
    fn controlled_exchange_is_distinct_from_packet_and_transfer_proof() {
        let mut obs = client(1);
        obs.flow_id = None;
        obs.attribution = Some("controlled-harness".into());
        obs.correlation_state = CorrelationState::Unavailable;
        obs.packet_observations = 0;
        let observations = [obs];
        let mut records = handshake();
        records.push(json!({"type":"http.metadata","kind":"request","proxy_connection_id":1}));
        let app = application(records);
        let mut input = input(&observations);
        input.controlled = true;
        input.application = Some(&app);
        input.gameplay = Some(false);
        let result = OutcomeSummary::derive(input);
        assert!(result.inspection_succeeded());
        assert_eq!(result.ca_acceptance, CaAcceptanceOutcome::Accepted);
        assert_eq!(result.correlation, CorrelationOutcome::Unknown);
        assert!(!result.transfer_proven());
        assert_eq!(result.gameplay, GameplayOutcome::NotObserved);
        assert!(valid_outcomes(&result.as_json()));
    }

    #[test]
    fn transferred_client_can_have_incomplete_packet_history_and_no_inspection() {
        let mut obs = client(1);
        obs.attribution = Some("direct-route-receipt".into());
        obs.direct_route = Some(DirectRouteCorrelation {
            schema_version: 2,
            receipt_state: "consumed",
            selected_packet_disposition: "consumed",
            route_state: "transferred",
            original_packet_state: "unavailable",
            packet_history_state: "incomplete",
            process_instance_id: Some("client-7".into()),
            original_tuple: Some("tcp:192.0.2.1:4000->192.0.2.2:443".into()),
        });
        let observations = [obs];
        let mut input = input(&observations);
        input.route_identity = "direct-socket-v1";
        input.packet_loss = Some(true);
        let result = OutcomeSummary::derive(input);
        assert_eq!(result.route, RouteOutcome::Selected);
        assert!(result.transfer_proven());
        assert!(!result.inspection_succeeded());
        assert_eq!(result.correlation, CorrelationOutcome::Partial);
        assert_eq!(result.cleanup, CleanupOutcome::Succeeded);
    }

    #[test]
    fn late_udp_close_only_confirms_the_earlier_complete_transfer() {
        let mut obs = client(1);
        obs.observed_at = "230".into();
        obs.client_peer = Some("127.0.0.1:3100".parse().unwrap());
        obs.proxy_local = Some("127.0.0.1:3200".parse().unwrap());
        obs.attribution = Some("direct-route-receipt".into());
        obs.direct_route = Some(DirectRouteCorrelation {
            schema_version: 2,
            receipt_state: "consumed",
            selected_packet_disposition: "consumed",
            route_state: "transferred",
            original_packet_state: "unavailable",
            packet_history_state: "incomplete",
            process_instance_id: Some("process-7-1".into()),
            original_tuple: Some("udp:192.0.2.1:4000->192.0.2.2:443".into()),
        });
        let observations = [obs];
        let mut app = application(vec![
            json!({"type":"application.correlation","proxy_connection_id":1,
                "process_id":7,"role":"client","attribution":"direct-route-receipt",
                "correlation_state":"matched",
                "connection_owner":{"pid":7,"state":"exact","role":"client",
                    "process_instance_id":"process-7-1"},
                "direct_route":{"schema_version":2,"receipt_state":"consumed",
                    "selected_packet_disposition":"consumed","route_state":"transferred",
                    "process_instance_id":"process-7-1",
                    "original_tuple":"udp:192.0.2.1:4000->192.0.2.2:443"}}),
            json!({"type":"http.metadata","kind":"request","proxy_connection_id":1}),
        ]);
        let events = [
            (
                "selected",
                json!({"pid":7,"process_instance_id":"process-7-1",
                "protocol":"udp","local":"192.0.2.1:4000","remote":"192.0.2.2:443"}),
            ),
            ("receipt-consumed", json!({"evidence_version":2})),
            (
                "proxy-connected",
                json!({"helper_local":"127.0.0.1:3100","proxy_local":"127.0.0.1:3200"}),
            ),
            (
                "selected-packet-disposition",
                json!({"disposition":"consumed","evidence_version":2}),
            ),
            (
                "datagram-transfer",
                json!({"client_to_upstream":6,"client_datagrams":1}),
            ),
            ("synthetic-reply-sent", json!({"packets":1})),
            (
                "datagram-transfer",
                json!({"upstream_to_client":5,"peer_datagrams":1}),
            ),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (kind, fields))| super::super::RouteRecord {
            at_ns: 100 + i as u64,
            kind: kind.into(),
            flow_id: 1,
            clock_error_ns: None,
            fields,
        })
        .collect();
        let mut route = RoutePrefix {
            session_id: "current".into(),
            events,
            status: LifecycleStreamStatus::Complete,
            dropped_events: Some(0),
        };
        let assess = |route: &RoutePrefix, app: &ApplicationPrefix| {
            OutcomeSummary::derive(OutcomeInput {
                route: Some(route),
                application: Some(app),
                route_identity: "direct-socket-v1",
                windows: &[EvidenceWindow::OwnerRelease],
                ..input(&observations)
            })
        };
        let result = assess(&route, &app);
        assert!(result.transfer_proven());
        assert_eq!(result.connections.eligible, 0);
        assert_eq!(result.inspection, InspectionOutcome::Unknown);
        assert_eq!(result.correlation, CorrelationOutcome::Partial);
        assert!(valid_outcomes(&result.as_json()));
        route.events[6].at_ns = 201;
        assert!(!assess(&route, &app).transfer_proven());
        route.events[6].at_ns = 106;
        route.events[6].flow_id = 2;
        assert!(!assess(&route, &app).transfer_proven());
        route.events[6].flow_id = 1;
        route.dropped_events = Some(1);
        assert!(!assess(&route, &app).transfer_proven());
        route.dropped_events = Some(0);
        app.records[1]["connection_owner"]["role"] = json!("launcher");
        assert!(!assess(&route, &app).transfer_proven());
        app.records[1]["connection_owner"]["role"] = json!("client");
        app.records[1]["connection_owner"]["process_instance_id"] = json!("process-7-2");
        assert!(!assess(&route, &app).transfer_proven());
    }

    #[test]
    fn mixed_connections_count_each_class_once_without_importing_launcher_evidence() {
        let mut launcher = client(4);
        launcher.role = Some("launcher".into());
        let observations = [client(1), client(2), client(3), launcher];
        let app = application(vec![
            json!({"type":"http.metadata","kind":"request","proxy_connection_id":1}),
            json!({"type":"http.metadata","kind":"response","proxy_connection_id":1}),
            json!({"type":"generic.stream_chunk","proxy_connection_id":2,"provenance":"tls-encrypted","observed_len":10}),
            json!({"type":"application.error","proxy_connection_id":3,"code":"client-trust-rejection"}),
            json!({"type":"tls.negotiation","proxy_connection_id":4,"boundary":"upstream","tls_version":"TLS1.3"}),
        ]);
        let mut input = input(&observations);
        input.application = Some(&app);
        let result = OutcomeSummary::derive(input);
        assert_eq!(result.inspection, InspectionOutcome::Mixed);
        assert_eq!(result.connections.eligible, 3);
        assert_eq!(result.connections.inspected, 1);
        assert_eq!(result.connections.opaque, 1);
        assert_eq!(result.connections.refused, 1);
        assert_eq!(result.client_tls, TlsOutcome::Refused);
        assert_eq!(result.upstream_tls, TlsOutcome::Unknown);
        assert_eq!(result.ca_acceptance, CaAcceptanceOutcome::Refused);
    }

    #[test]
    fn late_foreign_or_missing_evidence_cannot_prove_game_outcomes() {
        let observations = [client(1)];
        let mut app = application(handshake());
        let mut input = input(&observations);
        input.application = Some(&app);
        input.windows = &[EvidenceWindow::OwnerRelease];
        assert_eq!(
            OutcomeSummary::derive(input).client_tls,
            TlsOutcome::Unknown
        );
        app.records[1]["session_id"] = json!("previous");
        let mut input = OutcomeInput {
            application: Some(&app),
            ..self::input(&observations)
        };
        assert_eq!(
            OutcomeSummary::derive(input).application_evidence,
            CorrelationOutcome::Unknown
        );
        input.acquisition = AcquisitionOutcome::NotAcquired;
        input.cleanup = CleanupOutcome::Unknown;
        let result = OutcomeSummary::derive(input);
        assert_eq!(result.route, RouteOutcome::Unknown);
        assert_eq!(result.gameplay, GameplayOutcome::Unknown);
        assert_eq!(result.cleanup, CleanupOutcome::Unknown);
    }

    #[test]
    fn the_same_connection_cannot_borrow_another_process_or_window() {
        let mut launcher = client(1);
        launcher.role = Some("launcher".into());
        let mut observations = [client(1), launcher];
        let app = application(handshake());
        let summary = OutcomeSummary::derive(OutcomeInput {
            application: Some(&app),
            ..input(&observations)
        });
        assert_eq!(summary.connections.eligible, 0);
        assert_eq!(summary.client_tls, TlsOutcome::Unknown);
        observations[1] = client(1);
        let summary = OutcomeSummary::derive(OutcomeInput {
            application: Some(&app),
            windows: &[EvidenceWindow::Observation, EvidenceWindow::OwnerRelease],
            ..input(&observations)
        });
        assert_eq!(summary.connections.eligible, 0);
        assert!(!summary.inspection_succeeded());
        for binding in [
            json!({"role":"launcher"}),
            json!({"flow_id":"flow-00000002"}),
            json!({"connection_owner":{"pid":99}}),
        ] {
            let mut records = handshake();
            let mut correlation = binding;
            correlation["type"] = json!("application.correlation");
            correlation["proxy_connection_id"] = json!(1);
            records.push(correlation);
            let app = application(records);
            let summary = OutcomeSummary::derive(OutcomeInput {
                application: Some(&app),
                ..input(&observations)
            });
            assert_eq!(summary.connections.eligible, 0);
            assert_eq!(summary.client_tls, TlsOutcome::Unknown);
        }
    }

    #[test]
    fn retained_evidence_is_distinct_from_stream_completeness() {
        let observations = [client(1)];
        for (record, status, success) in [
            (
                json!({"type":"generic.stream_chunk","provenance":"tls-encrypted","observed_len":8}),
                InspectionOutcome::Opaque,
                false,
            ),
            (
                json!({"type":"generic.stream_chunk","provenance":"tls-decrypted","observed_len":8,"retained_len":8}),
                InspectionOutcome::DecryptedUnknown,
                true,
            ),
            (
                json!({"type":"generic.stream_chunk","provenance":"tls-decrypted","observed_len":8,"retained_len":0}),
                InspectionOutcome::Unknown,
                false,
            ),
            (
                json!({"type":"application.error","code":"client-trust-rejection"}),
                InspectionOutcome::Refused,
                false,
            ),
            (
                json!({"type":"application.error","code":"timeout"}),
                InspectionOutcome::Unknown,
                false,
            ),
        ] {
            let mut event = record;
            event["proxy_connection_id"] = json!(1);
            let mut app = application(vec![event]);
            app.records.pop();
            app.status = ApplicationStreamStatus::Incomplete;
            let summary = OutcomeSummary::derive(OutcomeInput {
                application: Some(&app),
                cleanup: CleanupOutcome::Failed,
                ..input(&observations)
            });
            assert_eq!(summary.inspection, status);
            assert_eq!(summary.inspection_succeeded(), success);
            assert_eq!(summary.application_evidence, CorrelationOutcome::Partial);
            assert_eq!(summary.cleanup, CleanupOutcome::Failed);
        }
    }

    #[test]
    fn only_complete_packet_and_process_evidence_can_prove_correlation() {
        let observations = [client(1)];
        let mut trace = ProcessTraceSummary {
            finalization: "complete",
            completeness: "unavailable",
            records: 0,
            process_instances: 0,
            flow_owner_intervals: 0,
            limitations: 0,
            events_lost: 0,
            unparseable_events: 0,
            buffers_lost: 0,
            rundown_ignored: 0,
            events_unretained: 0,
            stage_transitions_unretained: 0,
            unresolved_flow_owners: 0,
            post_exit_reset_tails: 0,
            post_exit_contiguous_tails: 0,
        };
        let assess = |trace: &ProcessTraceSummary| {
            OutcomeSummary::derive(OutcomeInput {
                process_trace: Some(trace),
                packet_loss: Some(false),
                ..input(&observations)
            })
            .correlation
        };
        assert_eq!(assess(&trace), CorrelationOutcome::Unknown);
        trace.process_instances = 1;
        trace.flow_owner_intervals = 1;
        trace.records = 3;
        trace.completeness = "partial";
        assert_eq!(assess(&trace), CorrelationOutcome::Partial);
        trace.completeness = "complete";
        assert_eq!(assess(&trace), CorrelationOutcome::Complete);
    }
}
