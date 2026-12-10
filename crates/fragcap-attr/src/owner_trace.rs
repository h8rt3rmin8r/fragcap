// SPDX-License-Identifier: Apache-2.0

//! Bounded, opt-in socket-owner evidence for one diagnostic port.
//!
//! Refreshes record matching live and no-longer-live retained rows. Packet
//! resolution records use bounded atomic slots, so the capture thread takes
//! no application mutex held by the refresh thread or diagnostic reader.
//! Unresolved records allocate one small diagnostic value. Nothing here
//! retains packet bytes or changes an attribution decision.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use arc_swap::ArcSwapOption;
use fragcap_core::attribution::Attribution;
use fragcap_core::flow::FlowKey;
use fragcap_core::packet::Timestamp;

use crate::index::{AttributionIndex, OwnerResolutionCause, RetainedKey};
use crate::table::SocketTableEntry;

const REFRESH_LIMIT: usize = 512;
const ROWS_PER_SOURCE_LIMIT: usize = 32;
// Pending packets can be resolved repeatedly while their gate waits. A native
// saturated fixture made 917 successful lookup calls for only 62 captured
// packets. Retain each exact call, including snapshot changes, with a bounded
// margin; report any excess rather than silently dropping diagnostic evidence.
const SUCCESS_LIMIT: usize = 4_096;
// A saturated native short-flow fixture retried 1,066 unresolved decisions
// before its close tail. Keep the diagnostic bounded with room for timing
// variation while retaining the full sequence for independent readback.
const MISS_LIMIT: usize = 4_096;

/// One socket row as observed at a refresh. A retained row's `last_seen` is
/// when it last appeared live, not when it disappeared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnerTraceRow {
    pub entry: SocketTableEntry,
    pub last_seen: Option<Timestamp>,
}

/// A refresh is recorded even when neither source has a matching row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnerRefreshSnapshot {
    pub taken_at: Timestamp,
    pub live_rows: Vec<OwnerTraceRow>,
    pub retained_rows: Vec<OwnerTraceRow>,
    pub live_omitted: usize,
    pub retained_omitted: usize,
}

/// One packet-time socket resolution against one immutable published table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnerResolutionObservation {
    pub flow: FlowKey,
    pub packet_at: Timestamp,
    pub snapshot_at: Timestamp,
    pub owner_pid: Option<u32>,
    pub cause: OwnerResolutionCause,
}

#[derive(Debug)]
struct SequencedMiss {
    sequence: usize,
    observation: OwnerResolutionObservation,
}

/// Windows TCP state sampled from the same owning-module table read as the
/// corresponding socket row. It is diagnostic only, never used to pick owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnerTcpStateObservation {
    pub taken_at: Timestamp,
    pub entry: SocketTableEntry,
    pub state_code: u32,
    pub state_name: &'static str,
}

/// Bounded diagnostic readback after capture threads have stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnerTraceRead {
    pub port: u16,
    pub refreshes: Vec<OwnerRefreshSnapshot>,
    pub refresh_omitted: usize,
    pub resolutions: Vec<OwnerResolutionObservation>,
    pub resolution_omitted: usize,
    pub tcp_states: Vec<OwnerTcpStateObservation>,
    pub tcp_states_omitted: usize,
}

/// One-port observation owned by an attributor and cloned by the CLI.
#[derive(Debug)]
pub struct OwnerTrace {
    port: u16,
    refreshes: Mutex<Vec<OwnerRefreshSnapshot>>,
    refresh_omitted: AtomicUsize,
    success_next: AtomicUsize,
    successes: Box<[OnceLock<OwnerResolutionObservation>]>,
    miss_next: AtomicUsize,
    recent_misses: Box<[ArcSwapOption<SequencedMiss>]>,
    tcp_states: Mutex<Vec<OwnerTcpStateObservation>>,
    tcp_states_omitted: AtomicUsize,
}

impl OwnerTrace {
    pub(crate) const fn tcp_state_limit() -> usize {
        REFRESH_LIMIT * ROWS_PER_SOURCE_LIMIT
    }

    pub fn new(port: u16) -> Self {
        assert_ne!(port, 0, "an owner trace must select one nonzero port");
        Self {
            port,
            refreshes: Mutex::new(Vec::with_capacity(REFRESH_LIMIT)),
            refresh_omitted: AtomicUsize::new(0),
            success_next: AtomicUsize::new(0),
            successes: (0..SUCCESS_LIMIT)
                .map(|_| OnceLock::new())
                .collect::<Vec<_>>()
                .into_boxed_slice(),
            miss_next: AtomicUsize::new(0),
            recent_misses: (0..MISS_LIMIT)
                .map(|_| ArcSwapOption::from(None))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
            tcp_states: Mutex::new(Vec::new()),
            tcp_states_omitted: AtomicUsize::new(0),
        }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    fn selected(&self, local: SocketAddr, remote: Option<SocketAddr>) -> bool {
        local.port() == self.port || remote.is_some_and(|peer| peer.port() == self.port)
    }

    /// Called by the Windows table source on its refresh thread. The state is
    /// not added to the public socket row, which preserves that API's shape.
    pub fn record_tcp_state(
        &self,
        taken_at: Timestamp,
        entry: SocketTableEntry,
        state_code: u32,
        state_name: &'static str,
    ) {
        if !self.selected(entry.local, entry.remote) {
            return;
        }
        let mut states = self.tcp_states.lock().expect("owner TCP state trace lock");
        if states.len() < Self::tcp_state_limit() {
            states.push(OwnerTcpStateObservation {
                taken_at,
                entry,
                state_code,
                state_name,
            });
        } else {
            self.tcp_states_omitted.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[cfg(all(windows, feature = "socket-table"))]
    pub(crate) fn record_tcp_state_omitted(&self, count: usize) {
        self.tcp_states_omitted.fetch_add(count, Ordering::Relaxed);
    }

    /// Called on the refresh thread only. Its mutex never enters packet lookup.
    pub(crate) fn record_refresh(&self, index: &AttributionIndex) {
        let mut refreshes = self.refreshes.lock().expect("owner trace refresh lock");
        if refreshes.len() == REFRESH_LIMIT {
            self.refresh_omitted.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let mut snapshot = OwnerRefreshSnapshot {
            taken_at: index.table().taken_at(),
            live_rows: Vec::new(),
            retained_rows: Vec::new(),
            live_omitted: 0,
            retained_omitted: 0,
        };
        for entry in index.table().entries() {
            if !self.selected(entry.local, entry.remote) {
                continue;
            }
            if snapshot.live_rows.len() < ROWS_PER_SOURCE_LIMIT {
                snapshot.live_rows.push(OwnerTraceRow {
                    entry: *entry,
                    last_seen: None,
                });
            } else {
                snapshot.live_omitted += 1;
            }
        }
        for retained in index.retained().values() {
            let entry = &retained.entry;
            if !self.selected(entry.local, entry.remote)
                || index
                    .table()
                    .entries()
                    .iter()
                    .any(|live| RetainedKey::of(live) == retained.key())
            {
                continue;
            }
            if snapshot.retained_rows.len() < ROWS_PER_SOURCE_LIMIT {
                snapshot.retained_rows.push(OwnerTraceRow {
                    entry: *entry,
                    last_seen: Some(retained.last_seen),
                });
            } else {
                snapshot.retained_omitted += 1;
            }
        }
        let order = |row: &OwnerTraceRow| {
            (
                row.entry.proto,
                row.entry.local,
                row.entry.remote,
                row.entry.pid,
                row.entry.created,
            )
        };
        snapshot.live_rows.sort_by_key(order);
        snapshot.retained_rows.sort_by_key(order);
        refreshes.push(snapshot);
    }

    /// Called only for the selected port, after one immutable index was loaded.
    /// Keep the first successful answers and the most recent misses for
    /// close-path diagnosis. An overflow is always counted in readback.
    pub(crate) fn record_resolution(
        &self,
        index: &AttributionIndex,
        flow: &FlowKey,
        packet_at: Timestamp,
        resolved: Option<&Attribution>,
    ) {
        if !self.selected(flow.local, Some(flow.remote)) {
            return;
        }
        if let Some(owner) = resolved {
            let slot = self.success_next.fetch_add(1, Ordering::Relaxed);
            if let Some(destination) = self.successes.get(slot) {
                let _ = destination.set(OwnerResolutionObservation {
                    flow: *flow,
                    packet_at,
                    snapshot_at: index.table().taken_at(),
                    owner_pid: Some(owner.pid),
                    cause: index.resolution_cause(flow, packet_at, resolved),
                });
            }
            return;
        }
        let sequence = self.miss_next.fetch_add(1, Ordering::Relaxed);
        self.store_miss(
            sequence,
            OwnerResolutionObservation {
                flow: *flow,
                packet_at,
                snapshot_at: index.table().taken_at(),
                owner_pid: None,
                cause: index.resolution_cause(flow, packet_at, resolved),
            },
        );
    }

    fn store_miss(&self, sequence: usize, observation: OwnerResolutionObservation) {
        let candidate = Arc::new(SequencedMiss {
            sequence,
            observation,
        });
        // Multiple capture interfaces can resolve concurrently. A delayed old
        // writer must not overwrite a later close-tail observation that wraps
        // to the same slot.
        self.recent_misses[sequence % MISS_LIMIT].rcu(|current| {
            if current
                .as_ref()
                .is_some_and(|existing| existing.sequence >= sequence)
            {
                current.clone()
            } else {
                Some(Arc::clone(&candidate))
            }
        });
    }

    /// Read after the packet pipeline joins. Refreshes are cloned so a caller
    /// cannot hold the refresh mutex while formatting or writing JSON.
    pub fn read(&self) -> OwnerTraceRead {
        let refreshes = self
            .refreshes
            .lock()
            .expect("owner trace refresh lock")
            .clone();
        let successes = self.success_next.load(Ordering::Acquire);
        let misses = self.miss_next.load(Ordering::Acquire);
        let mut resolutions: Vec<_> = self.successes[..successes.min(SUCCESS_LIMIT)]
            .iter()
            .filter_map(|entry| entry.get().copied())
            .collect();
        for sequence in misses.saturating_sub(MISS_LIMIT)..misses {
            if let Some(miss) = self.recent_misses[sequence % MISS_LIMIT].load_full() {
                if miss.sequence == sequence {
                    resolutions.push(miss.observation);
                }
            }
        }
        resolutions.sort_by_key(|record| record.packet_at);
        OwnerTraceRead {
            port: self.port,
            refreshes,
            refresh_omitted: self.refresh_omitted.load(Ordering::Relaxed),
            resolutions,
            resolution_omitted: successes.saturating_sub(SUCCESS_LIMIT)
                + misses.saturating_sub(MISS_LIMIT),
            tcp_states: self
                .tcp_states
                .lock()
                .expect("owner TCP state trace lock")
                .clone(),
            tcp_states_omitted: self.tcp_states_omitted.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::RetentionMap;
    use crate::table::SocketTable;
    use fragcap_core::attribution::Fidelity;
    use fragcap_core::flow::Proto;
    use std::collections::HashMap;

    fn at(ns: i64) -> Timestamp {
        Timestamp::from_nanos(ns)
    }

    #[test]
    fn records_zero_row_refresh_and_selected_resolution_without_payload() {
        let trace = OwnerTrace::new(443);
        let index = AttributionIndex::new(
            SocketTable::empty(at(10)),
            HashMap::new(),
            RetentionMap::new(),
            30,
        );
        trace.record_refresh(&index);
        let flow = FlowKey::new(
            Proto::Tcp,
            "127.0.0.1:50000".parse().unwrap(),
            "127.0.0.1:443".parse().unwrap(),
        );
        trace.record_resolution(&index, &flow, at(11), None);
        let read = trace.read();
        assert_eq!(read.refreshes.len(), 1);
        assert!(read.refreshes[0].live_rows.is_empty());
        assert_eq!(read.resolutions.len(), 1);
        assert_eq!(
            read.resolutions[0].cause,
            OwnerResolutionCause::NoMatchingRow
        );
        assert_eq!(read.resolution_omitted, 0);
    }

    #[test]
    fn unresolved_burst_keeps_the_close_tail_after_its_trace_bound() {
        let trace = OwnerTrace::new(443);
        let index = AttributionIndex::new(
            SocketTable::empty(at(10)),
            HashMap::new(),
            RetentionMap::new(),
            30,
        );
        let flow = FlowKey::new(
            Proto::Tcp,
            "127.0.0.1:50000".parse().unwrap(),
            "127.0.0.1:443".parse().unwrap(),
        );
        for n in 0..MISS_LIMIT + 3 {
            trace.record_resolution(&index, &flow, at(n as i64), None);
        }
        let read = trace.read();
        assert_eq!(read.resolution_omitted, 3);
        assert_eq!(read.resolutions.len(), MISS_LIMIT);
        assert_eq!(read.resolutions.first().unwrap().packet_at, at(3));
        assert_eq!(
            read.resolutions.last().unwrap().packet_at,
            at((MISS_LIMIT + 2) as i64)
        );
    }

    #[test]
    fn saturated_native_fixture_lookup_load_remains_complete() {
        let trace = OwnerTrace::new(443);
        let index = AttributionIndex::new(
            SocketTable::empty(at(10)),
            HashMap::new(),
            RetentionMap::new(),
            30,
        );
        let flow = FlowKey::new(
            Proto::Tcp,
            "[::1]:50000".parse().unwrap(),
            "[::1]:443".parse().unwrap(),
        );
        for n in 0..1_066 {
            trace.record_resolution(&index, &flow, at(n), None);
        }
        let read = trace.read();
        assert_eq!(read.resolutions.len(), 1_066);
        assert_eq!(read.resolution_omitted, 0);
        assert_eq!(read.resolutions.first().unwrap().packet_at, at(0));
        assert_eq!(read.resolutions.last().unwrap().packet_at, at(1_065));
    }

    #[test]
    fn repeated_successes_above_the_native_fixture_load_remain_complete() {
        let trace = OwnerTrace::new(443);
        let index = AttributionIndex::new(
            SocketTable::empty(at(10)),
            HashMap::new(),
            RetentionMap::new(),
            30,
        );
        let flow = FlowKey::new(
            Proto::Tcp,
            "[::1]:50000".parse().unwrap(),
            "[::1]:443".parse().unwrap(),
        );
        let owner = Attribution::new(42, "fixture.exe", Fidelity::Live);
        for n in 0..1_200 {
            trace.record_resolution(&index, &flow, at(n), Some(&owner));
        }
        let read = trace.read();
        assert_eq!(read.resolutions.len(), 1_200);
        assert_eq!(read.resolution_omitted, 0);
        assert_eq!(read.resolutions.first().unwrap().packet_at, at(0));
        assert_eq!(read.resolutions.last().unwrap().packet_at, at(1_199));
    }

    #[test]
    fn successful_resolution_overflow_is_explicit() {
        let trace = OwnerTrace::new(443);
        let index = AttributionIndex::new(
            SocketTable::empty(at(10)),
            HashMap::new(),
            RetentionMap::new(),
            30,
        );
        let flow = FlowKey::new(
            Proto::Tcp,
            "127.0.0.1:50000".parse().unwrap(),
            "127.0.0.1:443".parse().unwrap(),
        );
        let owner = Attribution::new(42, "fixture.exe", Fidelity::Live);
        for n in 0..SUCCESS_LIMIT + 3 {
            trace.record_resolution(&index, &flow, at(n as i64), Some(&owner));
        }
        let read = trace.read();
        assert_eq!(read.resolutions.len(), SUCCESS_LIMIT);
        assert_eq!(read.resolution_omitted, 3);
        assert_eq!(read.resolutions.first().unwrap().packet_at, at(0));
        assert_eq!(
            read.resolutions.last().unwrap().packet_at,
            at((SUCCESS_LIMIT - 1) as i64)
        );
    }

    #[test]
    fn an_old_writer_cannot_overwrite_a_newer_miss_after_ring_wrap() {
        let trace = OwnerTrace::new(443);
        let index = AttributionIndex::new(
            SocketTable::empty(at(10)),
            HashMap::new(),
            RetentionMap::new(),
            30,
        );
        let flow = FlowKey::new(
            Proto::Tcp,
            "127.0.0.1:50000".parse().unwrap(),
            "127.0.0.1:443".parse().unwrap(),
        );
        for n in 0..=MISS_LIMIT {
            trace.record_resolution(&index, &flow, at(n as i64), None);
        }
        let delayed = OwnerResolutionObservation {
            flow,
            packet_at: at(-1),
            snapshot_at: at(10),
            owner_pid: None,
            cause: OwnerResolutionCause::NoMatchingRow,
        };
        trace.store_miss(0, delayed);
        let read = trace.read();
        assert_eq!(read.resolution_omitted, 1);
        assert!(!read
            .resolutions
            .iter()
            .any(|record| record.packet_at == at(-1)));
        assert!(read
            .resolutions
            .iter()
            .any(|record| record.packet_at == at(MISS_LIMIT as i64)));
    }
}
