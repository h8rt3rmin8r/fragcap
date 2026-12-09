// SPDX-License-Identifier: Apache-2.0

//! Bounded diagnostic counts from network ETW events.
//!
//! The Windows decoder validates the live provider schema before calling
//! [`Ledger::observe`]. This ledger does not attribute packets. In particular,
//! a zero-loss ControlTrace QUERY does not establish that every earlier ETW
//! event has reached the callback, so an apparent connection epoch cannot
//! promote a PID 0 close-tail packet to a process owner.

use std::time::{SystemTime, UNIX_EPOCH};

use fragcap_core::flow::{FlowKey, Proto};
use fragcap_core::packet::Timestamp;

/// Network event kinds the ledger can associate with one TCP epoch. S217's
/// native source admits only Connect and Disconnect; Send and Receive remain
/// available for a separately validated source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    Connect,
    Send,
    Receive,
    Disconnect,
}

/// Validated, normalized metadata from one network ETW event.
///
/// `flow.local` is the endpoint on this machine. `connection_id` is the
/// provider's connection identifier, not a pointer to be dereferenced. `None`
/// means the provider gave no usable identifier (including zero on systems
/// that emit zero for every event). It cannot distinguish epochs in that case.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetworkEvent {
    pub kind: EventKind,
    pub flow: FlowKey,
    pub pid: u32,
    pub connection_id: Option<u64>,
    pub at: Timestamp,
}

/// Capacity and timing bounds for diagnostic event correlation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LedgerBounds {
    pub max_epochs: usize,
    /// Maximum time from a disconnect to another event on the same epoch.
    pub disconnect_window_nanos: i64,
    pub history_nanos: i64,
}

impl LedgerBounds {
    pub fn checked(self) -> Option<Self> {
        (self.max_epochs > 0
            && self.disconnect_window_nanos >= 0
            && self.history_nanos >= self.disconnect_window_nanos)
            .then_some(self)
    }
}

/// Diagnostic accounting. None of these counts proves packet ownership.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LedgerCounts {
    pub observed: u64,
    pub connected: u64,
    pub disconnected: u64,
    pub matched_events: u64,
    pub orphan_events: u64,
    pub invalid_events: u64,
    pub overlapping_epochs: u64,
    pub conflicting_events: u64,
    pub capacity_omitted: u64,
    pub provider_lost: u64,
    pub provider_buffers_lost: u64,
    pub provider_queries_verified: u64,
    pub provider_queries_unavailable: u64,
    pub decode_failed: u64,
    pub queue_omitted: u64,
    /// Maximum time from an ETW disconnect's timestamp to ledger ingestion.
    /// Includes both real-time callback delivery and the bounded receiver wait.
    pub disconnect_ingest_lag_max_us: u64,
    pub disconnect_ingest_lag_over_250ms: u64,
    pub disconnect_ingest_lag_over_1000ms: u64,
}

#[derive(Clone, Copy, Debug)]
struct Epoch {
    flow: FlowKey,
    connection_id: Option<u64>,
    pid: u32,
    connected: Timestamp,
    disconnected: Option<Timestamp>,
}

/// Session-local network event diagnostics. The caller serializes access from
/// ETW callbacks; no packet path invokes this ledger or Windows APIs through it.
#[derive(Debug)]
pub struct Ledger {
    bounds: LedgerBounds,
    epochs: Vec<Epoch>,
    counts: LedgerCounts,
}

impl Ledger {
    pub fn new(bounds: LedgerBounds) -> Option<Self> {
        Some(Self {
            bounds: bounds.checked()?,
            epochs: Vec::new(),
            counts: LedgerCounts::default(),
        })
    }

    pub fn counts(&self) -> LedgerCounts {
        self.counts
    }

    pub fn active_len(&self) -> usize {
        self.epochs.len()
    }

    /// Record ETW provider loss counters. A successful query is diagnostic
    /// only: it is not a callback-delivery watermark or packet-owner proof.
    /// The counters are cumulative, so maxima are retained rather than summed.
    pub fn record_provider_counters(&mut self, counters: Option<(u64, u64)>, _as_of: Timestamp) {
        match counters {
            Some((events, buffers)) => {
                self.counts.provider_lost = self.counts.provider_lost.max(events);
                self.counts.provider_buffers_lost = self.counts.provider_buffers_lost.max(buffers);
                self.counts.provider_queries_verified =
                    self.counts.provider_queries_verified.saturating_add(1);
            }
            None => {
                self.counts.provider_queries_unavailable =
                    self.counts.provider_queries_unavailable.saturating_add(1);
            }
        }
    }

    /// Report a relevant provider event that could not be decoded completely.
    pub fn report_decode_failure(&mut self) {
        self.report_decode_failures(1);
    }

    /// Add the exact increase in the watcher's cumulative parser-failure
    /// counter since the previous readback. A zero delta changes nothing.
    pub fn report_decode_failures(&mut self, count: u64) {
        self.counts.decode_failed = self.counts.decode_failed.saturating_add(count);
    }

    /// Add the exact increase in the watcher's cumulative bounded-queue
    /// omission counter since the previous readback.
    pub fn report_queue_omissions(&mut self, count: u64) {
        self.counts.queue_omitted = self.counts.queue_omitted.saturating_add(count);
    }

    /// Record one validated network event. Callback delivery can lag the
    /// packet source, so these events are never used to attribute packets.
    pub fn observe(&mut self, event: NetworkEvent) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|elapsed| i64::try_from(elapsed.as_nanos()).ok())
            .map(Timestamp::from_nanos)
            .unwrap_or(event.at);
        self.observe_at(event, now);
    }

    fn observe_at(&mut self, event: NetworkEvent, received_at: Timestamp) {
        self.counts.observed = self.counts.observed.saturating_add(1);
        if event.kind == EventKind::Disconnect {
            let lag_us = received_at.nanos_since(event.at).max(0) as u64 / 1_000;
            self.counts.disconnect_ingest_lag_max_us =
                self.counts.disconnect_ingest_lag_max_us.max(lag_us);
            self.counts.disconnect_ingest_lag_over_250ms = self
                .counts
                .disconnect_ingest_lag_over_250ms
                .saturating_add(u64::from(lag_us > 250_000));
            self.counts.disconnect_ingest_lag_over_1000ms = self
                .counts
                .disconnect_ingest_lag_over_1000ms
                .saturating_add(u64::from(lag_us > 1_000_000));
        }
        if event.flow.proto != Proto::Tcp {
            self.counts.invalid_events = self.counts.invalid_events.saturating_add(1);
            return;
        }
        let connection_id = event.connection_id;
        self.prune(event.at);

        match event.kind {
            EventKind::Connect => {
                // Report overlapping exact tuples without selecting an owner.
                for epoch in &self.epochs {
                    if epoch.flow == event.flow && epoch.disconnected.is_none() {
                        self.counts.overlapping_epochs =
                            self.counts.overlapping_epochs.saturating_add(1);
                    }
                }
                if self.epochs.len() >= self.bounds.max_epochs {
                    self.counts.capacity_omitted = self.counts.capacity_omitted.saturating_add(1);
                    return;
                }
                self.epochs.push(Epoch {
                    flow: event.flow,
                    connection_id,
                    pid: event.pid,
                    connected: event.at,
                    disconnected: None,
                });
                self.counts.connected = self.counts.connected.saturating_add(1);
            }
            EventKind::Send | EventKind::Receive | EventKind::Disconnect => {
                // Count the events this callback delivered. Missing or delayed
                // callbacks remain possible even with zero provider loss.
                // Avoid a Vec allocation when checking whether the event has
                // one matching diagnostic epoch.
                let mut unique = None;
                let mut competing = false;
                for (index, epoch) in self.epochs.iter().enumerate() {
                    if epoch.flow == event.flow
                        && epoch.connection_id == connection_id
                        && epoch.connected.as_nanos() <= event.at.as_nanos()
                        && epoch.disconnected.is_none_or(|end| {
                            event.at.nanos_since(end) <= self.bounds.disconnect_window_nanos
                        })
                        && unique.replace(index).is_some()
                    {
                        competing = true;
                        break;
                    }
                }
                if competing || unique.is_none() {
                    self.counts.orphan_events = self.counts.orphan_events.saturating_add(1);
                    return;
                }
                let epoch = &mut self.epochs[unique.expect("checked above")];
                if epoch.pid != event.pid {
                    self.counts.conflicting_events =
                        self.counts.conflicting_events.saturating_add(1);
                }
                if event.kind == EventKind::Disconnect {
                    if epoch.disconnected.is_some() {
                        self.counts.conflicting_events =
                            self.counts.conflicting_events.saturating_add(1);
                    } else {
                        epoch.disconnected = Some(event.at);
                        self.counts.disconnected = self.counts.disconnected.saturating_add(1);
                    }
                }
                self.counts.matched_events = self.counts.matched_events.saturating_add(1);
            }
        }
    }

    fn prune(&mut self, now: Timestamp) {
        self.epochs.retain(|epoch| {
            epoch
                .disconnected
                .is_none_or(|end| now.nanos_since(end) <= self.bounds.history_nanos)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;

    fn at(nanos: i64) -> Timestamp {
        Timestamp::from_nanos(nanos)
    }

    fn flow(port: u16) -> FlowKey {
        FlowKey::new(
            Proto::Tcp,
            SocketAddr::from(([127, 0, 0, 1], port)),
            SocketAddr::from(([127, 0, 0, 1], 443)),
        )
    }

    fn event(kind: EventKind, port: u16, pid: u32, at_nanos: i64) -> NetworkEvent {
        NetworkEvent {
            kind,
            flow: flow(port),
            pid,
            connection_id: None,
            at: at(at_nanos),
        }
    }

    fn bounds() -> LedgerBounds {
        LedgerBounds {
            max_epochs: 2,
            disconnect_window_nanos: 1_000_000,
            history_nanos: 2_000_000_000,
        }
    }

    #[test]
    fn bounds_require_capacity_and_nonnegative_windows() {
        assert!(Ledger::new(bounds()).is_some());
        assert!(Ledger::new(LedgerBounds {
            max_epochs: 0,
            ..bounds()
        })
        .is_none());
        assert!(Ledger::new(LedgerBounds {
            disconnect_window_nanos: -1,
            ..bounds()
        })
        .is_none());
        assert!(Ledger::new(LedgerBounds {
            history_nanos: 10,
            disconnect_window_nanos: 11,
            ..bounds()
        })
        .is_none());
    }

    #[test]
    fn connection_and_delivery_lag_are_diagnostics_only() {
        let mut ledger = Ledger::new(bounds()).unwrap();
        ledger.observe_at(
            event(EventKind::Connect, 42000, 7, 1_000_000_000),
            at(1_000_000_100),
        );
        ledger.observe_at(
            event(EventKind::Disconnect, 42000, 7, 2_000_000_000),
            at(3_200_000_000),
        );
        ledger.record_provider_counters(Some((0, 0)), at(3_300_000_000));
        let counts = ledger.counts();
        assert_eq!(counts.observed, 2);
        assert_eq!(counts.connected, 1);
        assert_eq!(counts.disconnected, 1);
        assert_eq!(counts.matched_events, 1);
        assert_eq!(counts.disconnect_ingest_lag_max_us, 1_200_000);
        assert_eq!(counts.disconnect_ingest_lag_over_250ms, 1);
        assert_eq!(counts.disconnect_ingest_lag_over_1000ms, 1);
        assert_eq!(counts.provider_queries_verified, 1);
    }

    #[test]
    fn missing_and_lost_provider_readbacks_remain_visible() {
        let mut ledger = Ledger::new(bounds()).unwrap();
        ledger.record_provider_counters(None, at(10));
        ledger.record_provider_counters(Some((3, 2)), at(20));
        ledger.record_provider_counters(Some((1, 1)), at(30));
        ledger.report_decode_failures(4);
        ledger.report_queue_omissions(5);
        let counts = ledger.counts();
        assert_eq!(counts.provider_queries_unavailable, 1);
        assert_eq!(counts.provider_queries_verified, 2);
        assert_eq!(counts.provider_lost, 3);
        assert_eq!(counts.provider_buffers_lost, 2);
        assert_eq!(counts.decode_failed, 4);
        assert_eq!(counts.queue_omitted, 5);
    }

    #[test]
    fn bounded_epoch_correlation_counts_overlap_conflict_orphan_and_capacity() {
        let mut ledger = Ledger::new(bounds()).unwrap();
        ledger.observe_at(event(EventKind::Connect, 42000, 7, 10), at(10));
        ledger.observe_at(event(EventKind::Connect, 42000, 8, 11), at(11));
        ledger.observe_at(event(EventKind::Connect, 42001, 9, 12), at(12));
        ledger.observe_at(event(EventKind::Send, 42002, 9, 13), at(13));
        ledger.observe_at(event(EventKind::Disconnect, 42000, 7, 20), at(20));
        assert_eq!(ledger.active_len(), 2);
        let counts = ledger.counts();
        assert_eq!(counts.connected, 2);
        assert_eq!(counts.overlapping_epochs, 1);
        assert_eq!(counts.capacity_omitted, 1);
        assert_eq!(counts.orphan_events, 2);

        let mut single = Ledger::new(bounds()).unwrap();
        single.observe_at(event(EventKind::Connect, 42000, 7, 10), at(10));
        single.observe_at(event(EventKind::Send, 42000, 8, 15), at(15));
        single.observe_at(event(EventKind::Disconnect, 42000, 7, 20), at(20));
        assert_eq!(single.counts().conflicting_events, 1);
        assert_eq!(single.counts().disconnected, 1);
    }

    #[test]
    fn completed_epochs_are_pruned_after_diagnostic_history() {
        let mut ledger = Ledger::new(bounds()).unwrap();
        ledger.observe_at(event(EventKind::Connect, 42000, 7, 10), at(10));
        ledger.observe_at(event(EventKind::Disconnect, 42000, 7, 20), at(20));
        ledger.observe_at(
            event(EventKind::Connect, 42001, 8, 2_000_000_021),
            at(2_000_000_021),
        );
        assert_eq!(ledger.active_len(), 1);
        assert_eq!(ledger.counts().connected, 2);
    }

    #[test]
    fn non_tcp_event_is_counted_invalid() {
        let mut ledger = Ledger::new(bounds()).unwrap();
        let mut invalid = event(EventKind::Connect, 42000, 7, 10);
        invalid.flow.proto = Proto::Udp;
        ledger.observe_at(invalid, at(10));
        assert_eq!(ledger.counts().invalid_events, 1);
        assert_eq!(ledger.counts().connected, 0);
    }
}
