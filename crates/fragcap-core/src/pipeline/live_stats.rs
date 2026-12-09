// SPDX-License-Identifier: Apache-2.0

//! A live-readable mirror of the counters [`super::output_loop`] otherwise
//! keeps as local variables until the run ends (slice S069).
//!
//! `sink_dropped` and the per-image holder tally are, before this module,
//! plain locals inside the output loop's single-threaded function, folded
//! into [`crate::stats::CaptureStats`] only once the loop returns. A caller
//! that wants to show them while the run is still active (the live capture
//! status display) has nowhere to read them from. [`LiveStats`] is the
//! `Arc`-shared handle that closes that gap, mirroring the split
//! [`crate::traits::WriteGate`]'s facade implementation already uses between
//! a gate and its driver-side handle: one side is written from inside the
//! pipeline, the other is cloned out and read from elsewhere, and neither
//! side blocks the other beyond an ordinary lock or atomic operation.
//!
//! `buffer_dropped` is mirrored the same way, but from a value the output
//! loop already had free access to (`Consumer::next_and_evicted`), not a new
//! counter.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::attribution::Fidelity;
use crate::flow::FlowKey;
use crate::interface::InterfaceId;
use crate::packet::CapturedPacket;
use crate::traits::GateDecision;

const FILTER_OBSERVATION_LIMIT: usize = 256;
const PACKET_TRACE_LIMIT: usize = 512;

/// One selected frame's acquisition and final output-gate disposition. Only a
/// full-frame fingerprint and metadata are retained; frame bytes never enter
/// this diagnostic history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PacketTraceRecord {
    pub interface: InterfaceId,
    pub observed_unix_ns: i64,
    pub frame_fingerprint: String,
    pub flow: Option<FlowKey>,
    pub tcp_flags: Option<u8>,
    pub acquisition_owner_pid: Option<u32>,
    pub acquisition_fidelity: Option<Fidelity>,
    pub output_owner_pid: Option<u32>,
    pub output_fidelity: Option<Fidelity>,
    /// Absent when the buffer evicted this frame before the output gate.
    pub final_decision: Option<GateDecision>,
}

/// Bounded trace readback. `omitted` includes displaced acquisition records
/// and final decisions whose acquisition row was no longer retained.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PacketTraceSnapshot {
    pub records: Vec<PacketTraceRecord>,
    pub omitted: u64,
}

#[derive(Debug, Default)]
struct PacketTraceHistory {
    records: VecDeque<PacketTraceRecord>,
    omitted: u64,
}

fn frame_fingerprint(frame: &[u8]) -> String {
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let forward = frame.iter().fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(PRIME)
    });
    let reverse = frame
        .iter()
        .rev()
        .fold(0x8422_2325_cbf2_9ce4u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(PRIME)
        });
    format!("{forward:016x}{reverse:016x}")
}

#[derive(Debug, Default)]
struct FilterHistory {
    observations: VecDeque<FilterObservation>,
    first_sequence: usize,
    next_sequence: usize,
}

/// One observed driver-filter installation or rejected maintenance attempt.
/// The expression is local diagnostic evidence and can contain endpoint
/// addresses, so public reports must use synthetic fixture expressions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterObservation {
    pub interface: InterfaceId,
    /// Successful installs advance the generation; a failed attempt repeats
    /// the currently effective generation and never claims a new one.
    pub generation: u64,
    pub expression: String,
    pub installed: bool,
    /// When fragcap observed the successful install or rejection, as Unix ns.
    pub observed_unix_ns: u64,
}

/// Bounded pending-queue evidence. The snapshot is final after the output
/// thread drains; during capture it may still be the previous completed value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QueueSnapshot {
    pub high_water_packets: usize,
    pub high_water_payload_bytes: usize,
    pub dropped: u64,
    pub evicted: u64,
    pub oversized: u64,
    pub dropped_payload_bytes: u64,
    pub first_drop_after: Option<Duration>,
    pub last_drop_after: Option<Duration>,
    pub dequeue_age_samples: u64,
    pub dequeue_age_total_ns: u64,
    pub dequeue_age_max_ns: u64,
    pub dropped_by_interface: BTreeMap<InterfaceId, u64>,
    pub unlocalized_interface_drops: u64,
}

/// A capture backend could not return its final driver counters. This is a
/// diagnostic, never a substitute zero-valued SourceStats row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceStatsFailure {
    pub interface: InterfaceId,
    pub detail: String,
}

/// Accumulated processing time by stage. These values are measurements of
/// fragcap's work, not proof that a particular sink caused a queue eviction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StageTimingSnapshot {
    /// Packets whose link and flow parsing was timed.
    pub parse_samples: u64,
    /// Total time spent deriving packet flow keys from captured frames.
    pub parse_ns: u64,
    /// Packets whose acquisition attribution lookup was timed.
    pub attribution_samples: u64,
    /// Total time spent resolving packet ownership on acquisition threads.
    pub attribution_ns: u64,
    /// Packets whose output gate decision was timed.
    pub gate_samples: u64,
    /// Total time spent in the output gate decision.
    pub gate_ns: u64,
    /// Packets whose flow bookkeeping was timed.
    pub flow_samples: u64,
    /// Total time spent recording admitted flow evidence.
    pub flow_ns: u64,
    /// Sink fan-outs whose writes were timed.
    pub sink_samples: u64,
    /// Total time spent writing to all attached sinks.
    pub sink_ns: u64,
    /// Deferred ownership retries whose work was timed.
    pub deferred_samples: u64,
    /// Total time spent reconsidering deferred ownership.
    pub deferred_ns: u64,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Stage {
    Parse,
    Attribution,
    Gate,
    Flow,
    Sink,
    Deferred,
}

#[derive(Debug, Default)]
struct StageTiming {
    parse_samples: AtomicU64,
    parse_ns: AtomicU64,
    attribution_samples: AtomicU64,
    attribution_ns: AtomicU64,
    gate_samples: AtomicU64,
    gate_ns: AtomicU64,
    flow_samples: AtomicU64,
    flow_ns: AtomicU64,
    sink_samples: AtomicU64,
    sink_ns: AtomicU64,
    deferred_samples: AtomicU64,
    deferred_ns: AtomicU64,
}

fn saturating_add(counter: &AtomicU64, amount: u64) {
    let _ = counter.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
        Some(old.saturating_add(amount))
    });
}

/// A live-readable clone of three pipeline counters. Cheap to clone: every
/// field is an `Arc`.
///
/// Obtained from [`super::Pipeline::live_stats`] any time after construction,
/// including before [`super::Pipeline::run`] consumes the pipeline by value.
/// Reading a field never blocks the output loop for longer than an atomic
/// store or a `Mutex` held for a `BTreeMap` insert; see the S069
/// `research.md` decision R-2 for why a plain `Mutex` is the right tool for
/// the holder tally here (a coarse, infrequent read) rather than the
/// lock-free structure the per-packet attribution snapshot needs.
#[derive(Clone, Debug, Default)]
pub struct LiveStats {
    sink_dropped: Arc<AtomicU64>,
    holder_tally: Arc<Mutex<BTreeMap<Arc<str>, u64>>>,
    buffer_dropped: Arc<AtomicU64>,
    timing: Arc<StageTiming>,
    filter_observations: Arc<Mutex<FilterHistory>>,
    queue_snapshot: Arc<Mutex<QueueSnapshot>>,
    source_stats_failures: Arc<Mutex<Vec<SourceStatsFailure>>>,
    selected_sources: Arc<Mutex<Vec<InterfaceId>>>,
    packet_trace_port: Arc<AtomicU16>,
    packet_trace_history: Arc<Mutex<PacketTraceHistory>>,
}

impl LiveStats {
    /// A fresh handle, every counter at zero.
    pub(crate) fn new() -> Self {
        LiveStats::default()
    }

    /// Enable one fixture port before the pipeline starts. Zero disables the
    /// trace. The disabled packet path does no hashing or locking.
    pub(crate) fn enable_packet_trace(&self, port: u16) {
        *self
            .packet_trace_history
            .lock()
            .expect("packet trace mutex") = PacketTraceHistory::default();
        self.packet_trace_port.store(port, Ordering::Release);
    }

    pub(crate) fn record_packet_received(&self, packet: &CapturedPacket) {
        let port = self.packet_trace_port.load(Ordering::Acquire);
        if port == 0
            || packet
                .flow
                .is_some_and(|flow| flow.local.port() != port && flow.remote.port() != port)
        {
            return;
        }
        let fingerprint = frame_fingerprint(packet.data.as_ref());
        let mut history = self
            .packet_trace_history
            .lock()
            .expect("packet trace mutex");
        if history.records.len() == PACKET_TRACE_LIMIT {
            history.records.pop_front();
            history.omitted = history.omitted.saturating_add(1);
        }
        history.records.push_back(PacketTraceRecord {
            interface: packet.interface,
            observed_unix_ns: packet.ts.as_nanos(),
            frame_fingerprint: fingerprint,
            flow: packet.flow,
            tcp_flags: packet.tcp_flags,
            acquisition_owner_pid: packet.attribution.as_ref().map(|owner| owner.pid),
            acquisition_fidelity: packet.attribution.as_ref().map(|owner| owner.fidelity),
            output_owner_pid: None,
            output_fidelity: None,
            final_decision: None,
        });
    }

    pub(crate) fn record_packet_final_decision(
        &self,
        packet: &CapturedPacket,
        decision: GateDecision,
    ) {
        let port = self.packet_trace_port.load(Ordering::Acquire);
        if port == 0
            || packet
                .flow
                .is_some_and(|flow| flow.local.port() != port && flow.remote.port() != port)
        {
            return;
        }
        // The full-frame fingerprint disambiguates equal timestamps on one source.
        let fingerprint = frame_fingerprint(packet.data.as_ref());
        let mut history = self
            .packet_trace_history
            .lock()
            .expect("packet trace mutex");
        if let Some(row) = history.records.iter_mut().find(|row| {
            row.interface == packet.interface
                && row.observed_unix_ns == packet.ts.as_nanos()
                && row.frame_fingerprint == fingerprint
                && row.final_decision.is_none()
        }) {
            row.output_owner_pid = packet.attribution.as_ref().map(|owner| owner.pid);
            row.output_fidelity = packet.attribution.as_ref().map(|owner| owner.fidelity);
            row.final_decision = Some(decision);
        } else {
            history.omitted = history.omitted.saturating_add(1);
        }
    }

    /// Read the selected packet trace after the capture joins.
    pub fn packet_trace(&self) -> Option<PacketTraceSnapshot> {
        (self.packet_trace_port.load(Ordering::Acquire) != 0).then(|| {
            let history = self
                .packet_trace_history
                .lock()
                .expect("packet trace mutex");
            PacketTraceSnapshot {
                records: history.records.iter().cloned().collect(),
                omitted: history.omitted,
            }
        })
    }

    /// Record one sink refusal. Called from the output loop at the same
    /// three sites that already advance a local `sink_dropped: u64`.
    pub(crate) fn record_sink_dropped(&self) {
        self.sink_dropped.fetch_add(1, Ordering::Relaxed);
    }

    /// Record one admitted packet's socket-holding image. Called from the
    /// output loop at the same site that already updates a local
    /// `holder_tally: BTreeMap<Arc<str>, u64>`.
    pub(crate) fn record_holder(&self, image: &Arc<str>) {
        let mut tally = self
            .holder_tally
            .lock()
            .expect("the holder tally mutex is never poisoned");
        let slot = tally.entry(Arc::clone(image)).or_insert(0);
        *slot = slot.saturating_add(1);
    }

    /// Mirror the buffer's current eviction count. Called from the output
    /// loop on every `Consumer::next_and_evicted` return, per research R-2.
    pub(crate) fn set_buffer_dropped(&self, evicted: u64) {
        self.buffer_dropped.store(evicted, Ordering::Relaxed);
    }

    /// Record one stage duration without logging on the packet path. The
    /// acquisition stage can be recorded concurrently from several interfaces.
    pub(crate) fn record_stage(&self, stage: Stage, elapsed: Duration) {
        let nanos = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
        let (count, total) = match stage {
            Stage::Parse => (&self.timing.parse_samples, &self.timing.parse_ns),
            Stage::Attribution => (
                &self.timing.attribution_samples,
                &self.timing.attribution_ns,
            ),
            Stage::Gate => (&self.timing.gate_samples, &self.timing.gate_ns),
            Stage::Flow => (&self.timing.flow_samples, &self.timing.flow_ns),
            Stage::Sink => (&self.timing.sink_samples, &self.timing.sink_ns),
            Stage::Deferred => (&self.timing.deferred_samples, &self.timing.deferred_ns),
        };
        saturating_add(total, nanos);
        saturating_add(count, 1);
    }

    /// A final or in-progress snapshot of measured stage durations.
    pub fn stage_timing(&self) -> StageTimingSnapshot {
        StageTimingSnapshot {
            parse_samples: self.timing.parse_samples.load(Ordering::Relaxed),
            parse_ns: self.timing.parse_ns.load(Ordering::Relaxed),
            attribution_samples: self.timing.attribution_samples.load(Ordering::Relaxed),
            attribution_ns: self.timing.attribution_ns.load(Ordering::Relaxed),
            gate_samples: self.timing.gate_samples.load(Ordering::Relaxed),
            gate_ns: self.timing.gate_ns.load(Ordering::Relaxed),
            flow_samples: self.timing.flow_samples.load(Ordering::Relaxed),
            flow_ns: self.timing.flow_ns.load(Ordering::Relaxed),
            sink_samples: self.timing.sink_samples.load(Ordering::Relaxed),
            sink_ns: self.timing.sink_ns.load(Ordering::Relaxed),
            deferred_samples: self.timing.deferred_samples.load(Ordering::Relaxed),
            deferred_ns: self.timing.deferred_ns.load(Ordering::Relaxed),
        }
    }

    pub(crate) fn record_filter_observation(&self, observation: FilterObservation) {
        let mut history = self
            .filter_observations
            .lock()
            .expect("the filter observation mutex is never poisoned");
        if history.observations.len() == FILTER_OBSERVATION_LIMIT {
            history.observations.pop_front();
            history.first_sequence = history.first_sequence.saturating_add(1);
        }
        history.observations.push_back(observation);
        history.next_sequence = history.next_sequence.saturating_add(1);
    }

    /// Observed installed programs and rejected attempts after `cursor`.
    /// The absolute cursor is stable while capture threads append. If a caller
    /// falls behind the bounded history, `omitted` says how many observations
    /// were displaced before it could read them.
    pub fn filter_observations_since(
        &self,
        cursor: usize,
    ) -> (usize, Vec<FilterObservation>, usize) {
        let history = self
            .filter_observations
            .lock()
            .expect("the filter observation mutex is never poisoned");
        let omitted = history.first_sequence.saturating_sub(cursor);
        let start = cursor
            .max(history.first_sequence)
            .min(history.next_sequence)
            - history.first_sequence;
        (
            history.next_sequence,
            history.observations.iter().skip(start).cloned().collect(),
            omitted,
        )
    }

    pub(crate) fn set_queue_snapshot(&self, snapshot: QueueSnapshot) {
        *self
            .queue_snapshot
            .lock()
            .expect("the queue snapshot mutex is never poisoned") = snapshot;
    }

    /// Final queue occupancy, age, and omission metrics after the output thread
    /// drains. The queue's own counter is the authority for `buffer_dropped`.
    pub fn queue_snapshot(&self) -> QueueSnapshot {
        self.queue_snapshot
            .lock()
            .expect("the queue snapshot mutex is never poisoned")
            .clone()
    }

    pub(crate) fn record_source_stats_failure(&self, failure: SourceStatsFailure) {
        self.source_stats_failures
            .lock()
            .expect("the source-stat failure mutex is never poisoned")
            .push(failure);
    }

    /// Exact selected interfaces whose final driver counter read failed.
    pub fn source_stats_failures(&self) -> Vec<SourceStatsFailure> {
        self.source_stats_failures
            .lock()
            .expect("the source-stat failure mutex is never poisoned")
            .clone()
    }

    pub(crate) fn set_selected_sources(&self, sources: &[InterfaceId]) {
        *self
            .selected_sources
            .lock()
            .expect("the selected-source mutex is never poisoned") = sources.to_vec();
    }

    /// Exact selected source identifiers; they need not be consecutive.
    pub fn selected_sources(&self) -> Vec<InterfaceId> {
        self.selected_sources
            .lock()
            .expect("the selected-source mutex is never poisoned")
            .clone()
    }

    /// The current sink-dropped count.
    pub fn sink_dropped(&self) -> u64 {
        self.sink_dropped.load(Ordering::Relaxed)
    }

    /// The current buffer-dropped (eviction) count.
    pub fn buffer_dropped(&self) -> u64 {
        self.buffer_dropped.load(Ordering::Relaxed)
    }

    /// A snapshot of the holder tally, sorted by count descending then image
    /// name ascending: a total order, so a caller renders the same top
    /// contributors on every read of an unchanged tally, the same tiebreak
    /// discipline [`crate::stats::CaptureStats::dominant_holder`] already
    /// uses.
    pub fn holder_tally_snapshot(&self) -> Vec<(Arc<str>, u64)> {
        // Copy under the lock, then sort outside it (Copilot review of PR
        // #196): `record_holder` takes the same mutex on every admitted
        // packet, so holding it through an O(n log n) sort here would
        // contend with the output loop's hot path for longer than a plain
        // copy needs to.
        let mut entries: Vec<(Arc<str>, u64)> = {
            let tally = self
                .holder_tally
                .lock()
                .expect("the holder tally mutex is never poisoned");
            tally.iter().map(|(k, v)| (Arc::clone(k), *v)).collect()
        };
        entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        entries
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::Proto;
    use crate::packet::{RawPacket, Timestamp};

    fn traced_packet(time: i64, bytes: &'static [u8]) -> CapturedPacket {
        let mut packet = CapturedPacket::from_raw(
            RawPacket::new(
                Timestamp::from_nanos(time),
                bytes.into(),
                bytes.len() as u32,
            ),
            InterfaceId::default(),
        );
        packet.flow = Some(FlowKey {
            proto: Proto::Tcp,
            local: "127.0.0.1:42000".parse().unwrap(),
            remote: "127.0.0.1:65535".parse().unwrap(),
        });
        packet
    }

    #[test]
    fn packet_trace_is_off_until_an_exact_port_is_selected() {
        let live = LiveStats::new();
        live.record_packet_received(&traced_packet(1, b"frame"));
        assert!(live.packet_trace().is_none());
        live.enable_packet_trace(65534);
        live.record_packet_received(&traced_packet(1, b"frame"));
        assert!(live.packet_trace().unwrap().records.is_empty());
    }

    #[test]
    fn packet_trace_correlates_duplicate_hashes_to_separate_final_decisions() {
        let live = LiveStats::new();
        live.enable_packet_trace(65535);
        let packet = traced_packet(7, b"same frame");
        live.record_packet_received(&packet);
        live.record_packet_received(&packet);
        live.record_packet_final_decision(&packet, GateDecision::Admit);
        live.record_packet_final_decision(
            &packet,
            GateDecision::Reject(crate::traits::GateRejection::OutOfScope),
        );
        let snapshot = live.packet_trace().unwrap();
        assert_eq!(snapshot.omitted, 0);
        assert_eq!(snapshot.records.len(), 2);
        assert_eq!(
            snapshot.records[0].final_decision,
            Some(GateDecision::Admit)
        );
        assert_eq!(
            snapshot.records[1].final_decision,
            Some(GateDecision::Reject(
                crate::traits::GateRejection::OutOfScope
            ))
        );
        assert_eq!(
            snapshot.records[0].frame_fingerprint,
            frame_fingerprint(b"same frame")
        );
        assert_eq!(
            snapshot.records[0].frame_fingerprint,
            "9886bd534edb84f20e772da9eae3dbd9"
        );
        assert!(!format!("{snapshot:?}").contains("same frame"));
    }

    #[test]
    fn packet_trace_caps_records_and_counts_displaced_rows() {
        let live = LiveStats::new();
        live.enable_packet_trace(65535);
        for time in 0..PACKET_TRACE_LIMIT as i64 + 3 {
            live.record_packet_received(&traced_packet(time, b"frame"));
        }
        let snapshot = live.packet_trace().unwrap();
        assert_eq!(snapshot.records.len(), PACKET_TRACE_LIMIT);
        assert_eq!(snapshot.omitted, 3);
        assert_eq!(snapshot.records[0].observed_unix_ns, 3);
    }

    #[test]
    fn a_fresh_handle_reports_zero_and_an_empty_tally() {
        let live = LiveStats::new();
        assert_eq!(live.sink_dropped(), 0);
        assert_eq!(live.buffer_dropped(), 0);
        assert!(live.holder_tally_snapshot().is_empty());
    }

    #[test]
    fn a_clone_observes_writes_made_through_another_clone() {
        let live = LiveStats::new();
        let writer = live.clone();

        writer.record_sink_dropped();
        writer.record_sink_dropped();
        writer.set_buffer_dropped(5);
        writer.record_holder(&Arc::from("game.exe"));
        writer.record_holder(&Arc::from("game.exe"));
        writer.record_holder(&Arc::from("launcher.exe"));

        assert_eq!(live.sink_dropped(), 2);
        assert_eq!(live.buffer_dropped(), 5);
        assert_eq!(
            live.holder_tally_snapshot(),
            vec![(Arc::from("game.exe"), 2), (Arc::from("launcher.exe"), 1),]
        );
    }

    #[test]
    fn the_holder_tally_snapshot_breaks_ties_by_name_ascending() {
        let live = LiveStats::new();
        live.record_holder(&Arc::from("zzz.exe"));
        live.record_holder(&Arc::from("aaa.exe"));
        assert_eq!(
            live.holder_tally_snapshot(),
            vec![(Arc::from("aaa.exe"), 1), (Arc::from("zzz.exe"), 1)]
        );
    }

    #[test]
    fn a_clone_accumulates_stage_durations_without_packet_logs() {
        let live = LiveStats::new();
        let recorder = live.clone();
        recorder.record_stage(Stage::Parse, Duration::from_nanos(5));
        recorder.record_stage(Stage::Attribution, Duration::from_nanos(7));
        recorder.record_stage(Stage::Gate, Duration::from_nanos(11));
        recorder.record_stage(Stage::Gate, Duration::from_nanos(13));
        recorder.record_stage(Stage::Flow, Duration::from_nanos(17));
        recorder.record_stage(Stage::Sink, Duration::from_nanos(19));
        recorder.record_stage(Stage::Deferred, Duration::from_nanos(23));
        assert_eq!(
            live.stage_timing(),
            StageTimingSnapshot {
                parse_samples: 1,
                parse_ns: 5,
                attribution_samples: 1,
                attribution_ns: 7,
                gate_samples: 2,
                gate_ns: 24,
                flow_samples: 1,
                flow_ns: 17,
                sink_samples: 1,
                sink_ns: 19,
                deferred_samples: 1,
                deferred_ns: 23,
            }
        );
    }

    #[test]
    fn filter_observations_keep_effective_and_rejected_generations_distinct() {
        let live = LiveStats::new();
        let writer = live.clone();
        writer.record_filter_observation(FilterObservation {
            interface: InterfaceId::default(),
            generation: 0,
            expression: "ip or ip6".to_string(),
            installed: true,
            observed_unix_ns: 1,
        });
        let (cursor, first, omitted) = live.filter_observations_since(0);
        assert_eq!(cursor, 1);
        assert_eq!(omitted, 0);
        assert_eq!(first[0].generation, 0);
        writer.record_filter_observation(FilterObservation {
            interface: InterfaceId::default(),
            generation: 0,
            expression: "tcp and port 7".to_string(),
            installed: false,
            observed_unix_ns: 2,
        });
        let (next, later, omitted) = live.filter_observations_since(cursor);
        assert_eq!(next, 2);
        assert_eq!(omitted, 0);
        assert_eq!(later.len(), 1);
        assert!(!later[0].installed);
        assert_eq!(later[0].generation, 0);
    }

    #[test]
    fn filter_observation_history_bounds_retention_and_counts_missed_updates() {
        let live = LiveStats::new();
        for sequence in 0..FILTER_OBSERVATION_LIMIT + 3 {
            live.record_filter_observation(FilterObservation {
                interface: InterfaceId::default(),
                generation: sequence as u64,
                expression: "ip or ip6".to_string(),
                installed: true,
                observed_unix_ns: sequence as u64,
            });
        }
        let (cursor, observations, omitted) = live.filter_observations_since(0);
        assert_eq!(cursor, FILTER_OBSERVATION_LIMIT + 3);
        assert_eq!(observations.len(), FILTER_OBSERVATION_LIMIT);
        assert_eq!(omitted, 3);
        assert_eq!(observations[0].generation, 3);
        assert_eq!(live.filter_observations_since(cursor).2, 0);
    }
}
