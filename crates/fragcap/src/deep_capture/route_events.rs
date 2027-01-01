// SPDX-License-Identifier: Apache-2.0

//! Bounded selected-flow and operator exclusion evidence, separate from broad pass-through.

use std::fs;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::Arc;
use std::thread::JoinHandle;

use fragcap_core::Proto;
use serde_json::{json, Value};

use super::{read_lifecycle_prefix, BypassRule, LifecycleStreamStatus, LifecycleWriter};

pub const ROUTE_LIFECYCLE: &str = "route.jsonl";
const MAX_ROUTE_EVENTS: u64 = 8_192;
const MAX_ROUTE_BYTES: usize = 12 * 1024 * 1024;
const MAX_IDENTITY_BYTES: usize = 128;
pub(super) const OPERATOR_EXCLUDED: &str = "operator-excluded";
const EXCLUSION_REASON: &str = "explicit-proxy-bypass-rule";

#[derive(Debug)]
pub enum RouteEventKind {
    /// One proven candidate returned to the original route or lost during reinjection.
    OperatorExcluded {
        protocol: Proto,
        local: SocketAddr,
        remote: SocketAddr,
        pid: u32,
        process_instance_id: String,
        endpoint_id: u64,
        open_qpc: i64,
        first_packet_at_ns: i64,
        first_packet_clock_error_ns: u64,
        rule: String,
        reinjected: bool,
    },
    Selected {
        protocol: &'static str,
        local: SocketAddr,
        remote: SocketAddr,
        pid: u32,
        process_instance_id: String,
        endpoint_id: u64,
        first_packet_at_ns: i64,
        first_packet_clock_error_ns: u64,
        tcp_flags: Option<u8>,
        packet_flags: u32,
        ip_checksum_valid: bool,
        if_idx: u32,
        sub_if_idx: u32,
        tcp_checksum_valid: bool,
    },
    ProxyAttempt,
    HelperOutcome {
        stage: &'static str,
        elapsed_ms: u64,
        outcome: &'static str,
        error_kind: Option<String>,
    },
    ReceiptConsumed,
    SelectedPacketDisposition {
        disposition: &'static str,
    },
    PacketOmission {
        reason: &'static str,
        disposition: &'static str,
    },
    ProxyConnected {
        helper_local: SocketAddr,
        proxy_local: SocketAddr,
    },
    UdpRelayAssociated {
        relay_local: SocketAddr,
        relay_remote: SocketAddr,
    },
    ProxyRefused {
        reason: &'static str,
    },
    SyntheticReplyGenerated {
        packets: u32,
        if_idx: u32,
        sub_if_idx: u32,
    },
    SyntheticReplySent {
        packets: u32,
    },
    SyntheticReplyFailed {
        reason: &'static str,
    },
    ClientResponse {
        ack: bool,
    },
    ReturnedDataAcknowledged,
    Transfer {
        client_to_upstream: u64,
        upstream_to_client: u64,
    },
    DatagramTransfer {
        client_to_upstream: u64,
        upstream_to_client: u64,
        client_datagrams: u64,
        peer_datagrams: u64,
    },
    Terminal {
        reason: &'static str,
    },
}

impl RouteEventKind {
    fn into_parts(self) -> (&'static str, Value) {
        match self {
            Self::OperatorExcluded {
                protocol,
                local,
                remote,
                pid,
                process_instance_id,
                endpoint_id,
                open_qpc,
                first_packet_at_ns,
                first_packet_clock_error_ns,
                rule,
                reinjected,
            } => (
                OPERATOR_EXCLUDED,
                json!({
                    "evidence_version": 1, "protocol": match protocol { Proto::Tcp => "tcp", Proto::Udp => "udp" },
                    "local": local, "remote": remote,
                    "pid": pid, "process_instance_id": process_instance_id, "endpoint_id": endpoint_id,
                    "open_qpc": open_qpc, "first_packet_at_ns": first_packet_at_ns,
                    "first_packet_clock_error_ns": first_packet_clock_error_ns,
                    "rule": rule, "authority": "operator-policy", "reason": EXCLUSION_REASON,
                    "disposition": if reinjected { "reinjected" } else { "lost" },
                }),
            ),
            Self::Selected {
                protocol,
                local,
                remote,
                pid,
                process_instance_id,
                endpoint_id,
                first_packet_at_ns,
                first_packet_clock_error_ns,
                tcp_flags,
                packet_flags,
                ip_checksum_valid,
                if_idx,
                sub_if_idx,
                tcp_checksum_valid,
            } => (
                "selected",
                json!({"protocol": protocol, "local": local, "remote": remote, "pid": pid,
                    "process_instance_id": process_instance_id, "endpoint_id": endpoint_id,
                    "first_packet_at_ns": first_packet_at_ns, "first_packet_clock_error_ns": first_packet_clock_error_ns, "tcp_flags": tcp_flags,
                    "packet_flags": packet_flags, "ip_checksum_valid": ip_checksum_valid,
                    "if_idx": if_idx, "sub_if_idx": sub_if_idx,
                    "tcp_checksum_valid": tcp_checksum_valid}),
            ),
            Self::ProxyAttempt => ("proxy-attempt", json!({})),
            Self::HelperOutcome {
                stage,
                elapsed_ms,
                outcome,
                error_kind,
            } => (
                "helper-outcome",
                json!({"stage": stage, "elapsed_ms": elapsed_ms, "outcome": outcome, "error_kind": error_kind}),
            ),
            Self::ReceiptConsumed => ("receipt-consumed", json!({"evidence_version": 2})),
            Self::SelectedPacketDisposition { disposition } => (
                "selected-packet-disposition",
                json!({"evidence_version": if disposition == "reinjected" { 3 } else { 2 }, "disposition": disposition}),
            ),
            Self::PacketOmission {
                reason,
                disposition,
            } => (
                "packet-omission",
                json!({"evidence_version": 1, "reason": reason, "disposition": disposition}),
            ),
            Self::ProxyConnected {
                helper_local,
                proxy_local,
            } => (
                "proxy-connected",
                json!({"helper_local": helper_local, "proxy_local": proxy_local}),
            ),
            Self::UdpRelayAssociated {
                relay_local,
                relay_remote,
            } => (
                "udp-relay-associated",
                json!({"relay_local": relay_local, "relay_remote": relay_remote}),
            ),
            Self::ProxyRefused { reason } => ("proxy-refused", json!({"reason": reason})),
            Self::SyntheticReplyGenerated {
                packets,
                if_idx,
                sub_if_idx,
            } => (
                "synthetic-reply-generated",
                json!({"packets": packets, "if_idx": if_idx, "sub_if_idx": sub_if_idx}),
            ),
            Self::SyntheticReplySent { packets } => {
                ("synthetic-reply-sent", json!({"packets": packets}))
            }
            Self::SyntheticReplyFailed { reason } => {
                ("synthetic-reply-failed", json!({"reason": reason}))
            }
            Self::ClientResponse { ack } => ("client-response", json!({"ack": ack})),
            Self::ReturnedDataAcknowledged => ("returned-data-acknowledged", json!({})),
            Self::Transfer {
                client_to_upstream,
                upstream_to_client,
            } => (
                "transfer",
                json!({"client_to_upstream": client_to_upstream, "upstream_to_client": upstream_to_client}),
            ),
            Self::DatagramTransfer {
                client_to_upstream,
                upstream_to_client,
                client_datagrams,
                peer_datagrams,
            } => (
                "datagram-transfer",
                json!({"client_to_upstream": client_to_upstream, "upstream_to_client": upstream_to_client, "client_datagrams": client_datagrams, "peer_datagrams": peer_datagrams}),
            ),
            Self::Terminal { reason } => ("terminal", json!({"reason": reason})),
        }
    }

    fn valid(&self) -> bool {
        match self {
            Self::OperatorExcluded {
                local,
                remote,
                pid,
                process_instance_id,
                endpoint_id,
                open_qpc,
                first_packet_at_ns,
                rule,
                ..
            } => {
                *pid > 0
                    && *endpoint_id > 0
                    && *open_qpc > 0
                    && *first_packet_at_ns >= 0
                    && !process_instance_id.is_empty()
                    && process_instance_id.len() <= MAX_IDENTITY_BYTES
                    && !process_instance_id.chars().any(char::is_control)
                    && local.is_ipv4() == remote.is_ipv4()
                    && local.port() != 0
                    && remote.port() != 0
                    && rule.len() <= MAX_IDENTITY_BYTES
                    && BypassRule::parse(rule).is_ok_and(|parsed| {
                        parsed.matches_socket(*remote) && parsed.to_string() == *rule
                    })
            }
            Self::Selected {
                protocol,
                process_instance_id,
                ..
            } => {
                matches!(*protocol, "tcp" | "udp")
                    && process_instance_id.len() <= MAX_IDENTITY_BYTES
                    && !process_instance_id.is_empty()
            }
            Self::SelectedPacketDisposition { disposition } => {
                matches!(*disposition, "consumed" | "reinjected" | "lost")
            }
            Self::PacketOmission {
                reason,
                disposition,
            } => {
                !reason.is_empty()
                    && reason.len() <= MAX_IDENTITY_BYTES
                    && matches!(*disposition, "reinjected" | "lost")
            }
            Self::HelperOutcome {
                stage,
                outcome,
                error_kind,
                ..
            } => {
                matches!(
                    *stage,
                    "scope"
                        | "proxy-connect"
                        | "helper-register"
                        | "method-write"
                        | "method-reply"
                        | "auth-write"
                        | "auth-reply"
                        | "connect-write"
                        | "connect-reply"
                        | "complete"
                ) && matches!(*outcome, "success" | "refused" | "timeout" | "io-error")
                    && error_kind.as_ref().is_none_or(|kind| kind.len() <= 64)
            }
            _ => true,
        }
    }
}

#[derive(Debug)]
pub struct RouteEvent {
    pub flow_id: u64,
    pub at_ns: u64,
    pub clock_error_ns: Option<u64>,
    pub kind: RouteEventKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RouteRecordDisposition {
    Accepted,
    QueueFull,
    Retired,
    Invalid,
}

#[derive(Default)]
struct RouteAccount {
    accepted: AtomicU64,
    written: AtomicU64,
    dropped: AtomicU64,
    retired: AtomicBool,
    writer_failed: AtomicBool,
}

#[derive(Clone)]
pub struct RouteEventSink {
    sender: SyncSender<RouteMessage>,
    account: Arc<RouteAccount>,
}

impl RouteEventSink {
    pub fn record(&self, event: RouteEvent) -> RouteRecordDisposition {
        if event.flow_id == 0 || !event.kind.valid() {
            self.account.dropped.fetch_add(1, Ordering::Relaxed);
            return RouteRecordDisposition::Invalid;
        }
        if self.account.retired.load(Ordering::Acquire) {
            self.account.dropped.fetch_add(1, Ordering::Relaxed);
            return RouteRecordDisposition::Retired;
        }
        match self.sender.try_send(RouteMessage::Event(event)) {
            Ok(()) => {
                self.account.accepted.fetch_add(1, Ordering::Relaxed);
                RouteRecordDisposition::Accepted
            }
            Err(TrySendError::Full(_)) => {
                self.account.dropped.fetch_add(1, Ordering::Relaxed);
                RouteRecordDisposition::QueueFull
            }
            Err(TrySendError::Disconnected(_)) => {
                self.account.retired.store(true, Ordering::Release);
                self.account.dropped.fetch_add(1, Ordering::Relaxed);
                RouteRecordDisposition::Retired
            }
        }
    }
}

enum RouteMessage {
    Event(RouteEvent),
    Finish,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RouteStreamOutcome {
    pub accepted_events: u64,
    pub written_events: u64,
    pub dropped_events: u64,
    pub writer_failed: bool,
}

pub struct RouteEventLease {
    sink: RouteEventSink,
    worker: Option<JoinHandle<io::Result<()>>>,
}

impl RouteEventLease {
    pub fn open(
        path: impl Into<PathBuf>,
        session_id: impl Into<String>,
        capacity: usize,
    ) -> io::Result<Self> {
        if capacity == 0 || capacity > 4096 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "route queue capacity out of bounds",
            ));
        }
        let writer = LifecycleWriter::create(path, "route", session_id)?;
        let (sender, receiver) = mpsc::sync_channel(capacity);
        let account = Arc::new(RouteAccount::default());
        let worker_account = Arc::clone(&account);
        let worker = std::thread::Builder::new()
            .name("fragcap-route-evidence-writer".into())
            .spawn(move || write_route_events(writer, receiver, worker_account))?;
        Ok(Self {
            sink: RouteEventSink { sender, account },
            worker: Some(worker),
        })
    }

    pub fn sink(&self) -> RouteEventSink {
        self.sink.clone()
    }

    pub fn accounting(&self) -> RouteStreamOutcome {
        RouteStreamOutcome {
            accepted_events: self.sink.account.accepted.load(Ordering::Acquire),
            written_events: self.sink.account.written.load(Ordering::Acquire),
            dropped_events: self.sink.account.dropped.load(Ordering::Acquire),
            writer_failed: self.sink.account.writer_failed.load(Ordering::Acquire),
        }
    }

    pub fn finish(&mut self) -> io::Result<RouteStreamOutcome> {
        let Some(worker) = self.worker.take() else {
            return Ok(self.accounting());
        };
        self.sink.account.retired.store(true, Ordering::Release);
        let _ = self.sink.sender.send(RouteMessage::Finish);
        let result = worker
            .join()
            .map_err(|_| io::Error::other("route writer panicked"))?;
        result?;
        Ok(self.accounting())
    }
}

impl Drop for RouteEventLease {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

fn write_route_events(
    mut writer: LifecycleWriter,
    receiver: mpsc::Receiver<RouteMessage>,
    account: Arc<RouteAccount>,
) -> io::Result<()> {
    let result = (|| {
        let mut bytes = 0usize;
        for message in receiver {
            let RouteMessage::Event(event) = message else {
                break;
            };
            let (kind, fields) = event.kind.into_parts();
            let value = json!({"flow_id": event.flow_id, "at_ns": event.at_ns,
                "clock_error_ns": event.clock_error_ns, "kind": kind, "fields": fields});
            let size = serde_json::to_vec(&value)
                .map_err(io::Error::other)?
                .len()
                .saturating_add(128);
            if account.written.load(Ordering::Relaxed) >= MAX_ROUTE_EVENTS
                || bytes.saturating_add(size) > MAX_ROUTE_BYTES
            {
                account.dropped.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            writer.append("route.event", value)?;
            bytes += size;
            account.written.fetch_add(1, Ordering::Release);
        }
        let dropped = account.dropped.load(Ordering::Acquire);
        if dropped > 0 {
            writer.gap("route", "queue-or-capacity-loss", Some(dropped))?;
        }
        writer.finish()
    })();
    if result.is_err() {
        account.writer_failed.store(true, Ordering::Release);
    }
    result
}

#[derive(Clone, Debug)]
pub struct RouteRecord {
    pub flow_id: u64,
    pub at_ns: u64,
    pub clock_error_ns: Option<u64>,
    pub kind: String,
    pub fields: Value,
}

#[derive(Clone, Debug)]
pub struct RoutePrefix {
    pub session_id: String,
    pub events: Vec<RouteRecord>,
    pub status: LifecycleStreamStatus,
    pub dropped_events: Option<u64>,
}

/// Counts of observed candidate packets, independent of selected flows and proxy outcomes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct OperatorExclusionSummary {
    pub observed: u64,
    pub reinjected: u64,
    pub lost: u64,
    pub tcp: u64,
    pub udp: u64,
}

/// Project a validated, session-matched prefix, or `None` if no such evidence is available.
pub fn operator_exclusion_evidence(route: Option<&RoutePrefix>) -> Value {
    let mut value = json!({
        "evidence_version": 1, "authority": "route.operator-excluded",
        "unit": "candidate-packet", "state": "unavailable"
    });
    let Some(prefix) = route else {
        return value;
    };
    let counts = prefix.operator_exclusions();
    let state = if !prefix.complete() {
        "partial"
    } else if counts.observed == 0 {
        "unobserved"
    } else {
        "observed"
    };
    value["state"] = json!(state);
    value["observed"] = json!(counts.observed);
    value["reinjected"] = json!(counts.reinjected);
    value["lost"] = json!(counts.lost);
    value["tcp"] = json!(counts.tcp);
    value["udp"] = json!(counts.udp);
    if let Some(dropped) = prefix.dropped_events {
        value["dropped_events"] = json!(dropped);
    }
    value
}

// Reuse the producer predicates for the protected journal. Reject extra fields,
// including accidental payloads, and retain the original endpoint on readback.
fn parse_operator_exclusion(body: &Value) -> Option<RouteEventKind> {
    if body.as_object()?.len() != 14
        || body["evidence_version"] != 1
        || body["reason"] != EXCLUSION_REASON
        || body["authority"] != "operator-policy"
    {
        return None;
    }
    let bounded = |key: &str| {
        body[key]
            .as_str()
            .filter(|s| s.len() <= MAX_IDENTITY_BYTES)
            .map(str::to_owned)
    };
    Some(RouteEventKind::OperatorExcluded {
        protocol: match body["protocol"].as_str()? {
            "tcp" => Proto::Tcp,
            "udp" => Proto::Udp,
            _ => return None,
        },
        local: body["local"].as_str()?.parse().ok()?,
        remote: body["remote"].as_str()?.parse().ok()?,
        pid: body["pid"].as_u64()?.try_into().ok()?,
        process_instance_id: bounded("process_instance_id")?,
        endpoint_id: body["endpoint_id"].as_u64()?,
        open_qpc: body["open_qpc"].as_i64()?,
        first_packet_at_ns: body["first_packet_at_ns"].as_i64()?,
        first_packet_clock_error_ns: body["first_packet_clock_error_ns"].as_u64()?,
        rule: bounded("rule")?,
        reinjected: match body["disposition"].as_str()? {
            "reinjected" => true,
            "lost" => false,
            _ => return None,
        },
    })
}

fn valid_route_evidence(kind: &str, body: &Value) -> bool {
    match kind {
        OPERATOR_EXCLUDED => parse_operator_exclusion(body).is_some_and(|event| event.valid()),
        "receipt-consumed" => body["evidence_version"] == 2,
        "selected-packet-disposition" => match body["disposition"].as_str() {
            Some("consumed" | "lost") => body["evidence_version"] == 2,
            Some("reinjected") => body["evidence_version"] == 3,
            _ => false,
        },
        "packet-omission" => {
            body["evidence_version"] == 1
                && body["reason"]
                    .as_str()
                    .is_some_and(|reason| !reason.is_empty() && reason.len() <= MAX_IDENTITY_BYTES)
                && matches!(body["disposition"].as_str(), Some("lost" | "reinjected"))
        }
        _ => true,
    }
}

impl RoutePrefix {
    pub fn operator_exclusions(&self) -> OperatorExclusionSummary {
        let mut counts = OperatorExclusionSummary::default();
        for event in self
            .events
            .iter()
            .filter(|event| event.kind == OPERATOR_EXCLUDED)
        {
            counts.observed += 1;
            counts.tcp += u64::from(event.fields["protocol"] == "tcp");
            counts.udp += u64::from(event.fields["protocol"] == "udp");
            counts.reinjected += u64::from(event.fields["disposition"] == "reinjected");
            counts.lost += u64::from(event.fields["disposition"] == "lost");
        }
        counts
    }

    pub fn complete(&self) -> bool {
        self.status == LifecycleStreamStatus::Complete && self.dropped_events == Some(0)
    }
}

pub fn read_route_prefix(path: &Path) -> io::Result<RoutePrefix> {
    let prefix = read_lifecycle_prefix(path)?;
    if prefix.stream != "route" || prefix.status == LifecycleStreamStatus::UnknownVersion {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a supported route stream",
        ));
    }
    let mut events = Vec::new();
    // The writer emits its gap immediately before the trailer. A crash before
    // that point cannot establish zero writer loss.
    let mut dropped = (prefix.status == LifecycleStreamStatus::Complete).then_some(0u64);
    for record in prefix.records {
        match record.get("type").and_then(Value::as_str) {
            Some("route.event") => {
                let fields = record.get("fields").ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "route event missing fields")
                })?;
                let required = |key| {
                    fields.get(key).and_then(Value::as_u64).ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            "route event missing numeric identity",
                        )
                    })
                };
                let kind = fields.get("kind").and_then(Value::as_str).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "route event missing kind")
                })?;
                let body = fields.get("fields").ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "route event missing body")
                })?;
                let flow_id = required("flow_id")?;
                if (kind == OPERATOR_EXCLUDED && flow_id == 0) || !valid_route_evidence(kind, body)
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "route event has invalid packet evidence",
                    ));
                }
                events.push(RouteRecord {
                    flow_id,
                    at_ns: required("at_ns")?,
                    clock_error_ns: fields.get("clock_error_ns").and_then(Value::as_u64),
                    kind: kind.to_owned(),
                    fields: body.clone(),
                });
            }
            Some("lifecycle.gap") => {
                dropped = record
                    .get("fields")
                    .and_then(|value| value.get("lost_records"))
                    .and_then(Value::as_u64);
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unknown route record",
                ))
            }
        }
    }
    Ok(RoutePrefix {
        session_id: prefix.session_id,
        events,
        status: prefix.status,
        dropped_events: dropped,
    })
}

pub fn route_stream_size(path: &Path) -> io::Result<u64> {
    Ok(fs::metadata(path)?.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exclusion(protocol: Proto, reinjected: bool) -> RouteEventKind {
        RouteEventKind::OperatorExcluded {
            protocol,
            local: "192.0.2.10:49152".parse().unwrap(),
            remote: "198.51.100.20:443".parse().unwrap(),
            pid: 42,
            process_instance_id: "process-42-100".into(),
            endpoint_id: 9,
            open_qpc: 1_234_567,
            first_packet_at_ns: 1_798_761_600_123_456_789,
            first_packet_clock_error_ns: 500,
            rule: "198.51.100.0/24".into(),
            reinjected,
        }
    }

    #[test]
    fn operator_exclusion_is_closed_and_bound_to_the_original_destination() {
        assert!(exclusion(Proto::Tcp, true).valid());
        let (kind, fields) = exclusion(Proto::Udp, false).into_parts();
        assert_eq!(kind, "operator-excluded");
        assert_eq!(fields["reason"], "explicit-proxy-bypass-rule");
        assert!(valid_route_evidence(kind, &fields));
        for (key, value) in [
            ("evidence_version", json!(2)),
            ("authority", json!("ambient")),
            ("reason", json!("helper-self-excluded")),
            ("protocol", json!("icmp")),
            ("pid", json!(0)),
            ("pid", json!(u64::MAX)),
            ("process_instance_id", json!("")),
            (
                "process_instance_id",
                json!("x".repeat(MAX_IDENTITY_BYTES + 1)),
            ),
            ("endpoint_id", json!(0)),
            ("open_qpc", json!(0)),
            ("first_packet_at_ns", json!(-1)),
            ("first_packet_clock_error_ns", json!(-1)),
            ("local", json!("invalid")),
            ("remote", json!("192.0.2.2:443")),
            ("rule", json!("198.51.100.20:8443")),
            ("rule", json!("198.51.100.20:0443")),
            ("rule", json!(".example.invalid")),
            ("disposition", json!("consumed")),
            ("payload", json!("unexpected")),
        ] {
            let mut invalid = fields.clone();
            invalid[key] = value;
            assert!(!valid_route_evidence(kind, &invalid), "{key}");
        }
        for key in fields.as_object().unwrap().keys() {
            let mut missing = fields.clone();
            missing.as_object_mut().unwrap().remove(key);
            assert!(!valid_route_evidence(kind, &missing), "{key}");
        }
    }

    #[test]
    fn operator_exclusion_counts_are_packet_decisions_and_preserve_prefix_loss() {
        let absent = operator_exclusion_evidence(None);
        assert_eq!(absent["state"], "unavailable");
        assert!(absent.get("observed").is_none());
        let mut prefix = RoutePrefix {
            session_id: "session-test".into(),
            events: vec![],
            status: LifecycleStreamStatus::Complete,
            dropped_events: Some(0),
        };
        assert_eq!(
            operator_exclusion_evidence(Some(&prefix))["state"],
            "unobserved"
        );
        for (index, event) in [
            exclusion(Proto::Tcp, true),
            exclusion(Proto::Udp, true),
            exclusion(Proto::Udp, false),
        ]
        .into_iter()
        .enumerate()
        {
            let (kind, fields) = event.into_parts();
            prefix.events.push(RouteRecord {
                flow_id: 1,
                at_ns: 1_798_761_600_123_457_000 + index as u64,
                clock_error_ns: Some(500),
                kind: kind.into(),
                fields,
            });
        }
        let counts = operator_exclusion_evidence(Some(&prefix));
        assert_eq!(counts["authority"], "route.operator-excluded");
        assert_eq!(counts["state"], "observed");
        assert_eq!(counts["unit"], "candidate-packet");
        assert_eq!(counts["observed"], 3);
        assert_eq!(counts["tcp"], 1);
        assert_eq!(counts["udp"], 2);
        assert_eq!(counts["reinjected"], 2);
        assert_eq!(counts["lost"], 1);
        prefix.dropped_events = Some(4);
        let incomplete = operator_exclusion_evidence(Some(&prefix));
        assert_eq!(incomplete["state"], "partial");
        assert_eq!(incomplete["observed"], 3);
        assert_eq!(incomplete["dropped_events"], 4);
        prefix.status = LifecycleStreamStatus::CrashPrefix;
        prefix.dropped_events = None;
        let crash = operator_exclusion_evidence(Some(&prefix));
        assert_eq!(crash["state"], "partial");
        assert!(crash.get("dropped_events").is_none());
    }

    #[test]
    fn packet_omission_schema_rejects_invalid_dispositions() {
        let (kind, fields) = RouteEventKind::PacketOmission {
            reason: "selected-route-generation-retired",
            disposition: "lost",
        }
        .into_parts();
        assert_eq!(kind, "packet-omission");
        assert!(valid_route_evidence(kind, &fields));
        let mut invalid = fields.clone();
        invalid["disposition"] = serde_json::json!("unknown");
        assert!(!valid_route_evidence(kind, &invalid));
        invalid = fields;
        invalid["reason"] = serde_json::json!("");
        assert!(!valid_route_evidence(kind, &invalid));
        invalid =
            serde_json::json!({"reason":"selected-route-generation-retired", "disposition":"lost"});
        assert!(!valid_route_evidence(kind, &invalid));
        assert!(!RouteEventKind::PacketOmission {
            reason: "",
            disposition: "lost",
        }
        .valid());
        assert!(!RouteEventKind::PacketOmission {
            reason: "selected-route-generation-retired",
            disposition: "unknown",
        }
        .valid());
    }
}
