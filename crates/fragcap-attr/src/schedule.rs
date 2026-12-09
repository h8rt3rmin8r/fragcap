// SPDX-License-Identifier: Apache-2.0

//! When to read the socket table again. Specification section 11.2.
//!
//! Three rules, and the interesting part is that two of them are recorded on a
//! thread that cannot act on them.
//!
//! The default interval is one second, set by measurement rather than caution:
//! Appendix D found a snapshot costs one to three milliseconds against roughly
//! 1800 sockets through the table interface, so the cadence is bounded by what
//! is useful rather than by what is affordable.
//!
//! A process start matching a profile stage triggers an immediate refresh,
//! because a newly matched process is about to open sockets.
//!
//! An unattributed packet on a previously unseen endpoint triggers one too,
//! rate limited to one per two hundred milliseconds. That one arrives on the
//! acquisition path, where [`fragcap_core::traits::FlowAttributor::resolve`]
//! holds only `&self` and where reading a table is exactly what section 11.6
//! forbids. So it records a request rather than performing a refresh, through
//! atomics, and whoever drives the cadence acts on it.

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use fragcap_core::flow::FlowKey;
use fragcap_core::packet::Timestamp;

/// A sentinel meaning "never", distinguishable from any real instant.
///
/// `i64::MIN` rather than zero, because zero is the Unix epoch and is a
/// perfectly good instant for a test to use.
const NEVER: i64 = i64::MIN;

/// Maximum unseen-flow trigger decisions retained per optional local diagnostic
/// drain, and maximum distinct rejected flows remembered across a diagnostic
/// run. Accepted limiter claims are never deduplicated, including later claims
/// on a previously seen flow. Decisions beyond either bound count as omissions.
const TRIGGER_TRACE_LIMIT: usize = 8_192;

/// One unseen-flow request observed on an acquisition thread. The timestamp
/// uses the same clock as the 200 ms limiter, not the captured packet's time.
/// The flow key can contain private addresses and must stay in local reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TriggerObservation {
    pub flow: FlowKey,
    pub requested_at: Timestamp,
    pub accepted: bool,
}

/// Decisions taken since the prior drain and the number not retained.
/// A native timing witness is inconclusive if `omitted` is nonzero.
#[derive(Debug, Default)]
pub struct TriggerTraceRead {
    pub observations: Vec<TriggerObservation>,
    pub omitted: u64,
    pub overflowed: u64,
    pub contended: u64,
    /// Requests saved in fallback slots after a busy diagnostic mutex;
    /// duplicate flows may be included in this count.
    pub contention_recovered: u64,
    pub duplicates_suppressed: u64,
}

#[derive(Debug, Default)]
struct TriggerTraceState {
    observations: VecDeque<TriggerObservation>,
    seen_rejected: HashSet<FlowKey>,
    fallback_drained: usize,
}

/// The refresh cadence and its two triggers.
///
/// `Send + Sync` and shared behind an `Arc`, because the unseen-endpoint
/// trigger is recorded on a capture thread and read by whoever owns the
/// attributor.
#[derive(Debug)]
pub struct RefreshSchedule {
    last_refresh: AtomicI64,
    last_request: AtomicI64,
    requested: AtomicBool,
    trace_enabled: AtomicBool,
    trace: Mutex<TriggerTraceState>,
    // Each failed try_lock reserves a distinct slot. Slots are allocated only
    // when diagnostics are enabled, before packet threads start.
    trace_fallback: OnceLock<Box<[OnceLock<TriggerObservation>]>>,
    trace_fallback_next: AtomicUsize,
    trace_overflowed: AtomicU64,
    trace_contended: AtomicU64,
    trace_contention_recovered: AtomicU64,
    trace_duplicates_suppressed: AtomicU64,
}

impl Default for RefreshSchedule {
    fn default() -> Self {
        RefreshSchedule {
            last_refresh: AtomicI64::new(NEVER),
            last_request: AtomicI64::new(NEVER),
            requested: AtomicBool::new(false),
            trace_enabled: AtomicBool::new(false),
            trace: Mutex::new(TriggerTraceState::default()),
            trace_fallback: OnceLock::new(),
            trace_fallback_next: AtomicUsize::new(0),
            trace_overflowed: AtomicU64::new(0),
            trace_contended: AtomicU64::new(0),
            trace_contention_recovered: AtomicU64::new(0),
            trace_duplicates_suppressed: AtomicU64::new(0),
        }
    }
}

impl RefreshSchedule {
    pub fn new() -> Self {
        RefreshSchedule::default()
    }

    /// Whether the interval has elapsed since the last refresh.
    ///
    /// True before any refresh has happened, because a schedule that has never
    /// read the table is as due as one can be.
    pub fn is_due(&self, now: Timestamp, interval: Duration) -> bool {
        let last = self.last_refresh.load(Ordering::SeqCst);
        if last == NEVER {
            return true;
        }
        elapsed_at_least(last, now, interval)
    }

    /// Record that a refresh completed at `now`. Clears any pending request,
    /// because the refresh it was asking for has happened.
    pub fn mark_refreshed(&self, now: Timestamp) {
        self.last_refresh.store(now.as_nanos(), Ordering::SeqCst);
        self.requested.store(false, Ordering::SeqCst);
    }

    /// Ask for a refresh because a packet arrived on an endpoint the current
    /// snapshot does not carry. Rate limited.
    ///
    /// Returns whether the request was recorded. Reporting that rather than
    /// silently dropping it is what makes the rate limit observable in a test
    /// without reading private state, and it is the only way a caller can tell
    /// a refused request from an accepted one.
    ///
    /// The limit bounds how often fragcap reads the platform's table, which is
    /// why it is measured against `now` and not against the packet's instant: a
    /// replay of an hour of traffic in one second would otherwise request
    /// thousands of refreshes, and a quiet interface would request none.
    /// # Claiming the window
    ///
    /// The rate-limit window is claimed with a compare-and-exchange rather than
    /// a load followed by a store. Specification section 12.1 puts one capture
    /// thread on every interface and all of them share this schedule, so two
    /// threads can read the same eligible `last_request` before either writes.
    /// With a plain store both would be accepted, and if the owner consumed the
    /// first request in between, the second would produce a second actionable
    /// refresh inside a window that is supposed to permit one. Exactly one
    /// caller wins the exchange; the loser re-reads and finds the window taken.
    /// Found by review of pull request 13.
    pub fn request_triggered(&self, now: Timestamp, limit: Duration) -> bool {
        loop {
            let last = self.last_request.load(Ordering::SeqCst);
            if last != NEVER && !elapsed_at_least(last, now, limit) {
                return false;
            }
            if self
                .last_request
                .compare_exchange(last, now.as_nanos(), Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                self.requested.store(true, Ordering::SeqCst);
                return true;
            }
            // Another thread claimed it between the load and the exchange. Go
            // round again; the reloaded value is that thread's, so this caller
            // now measures against a window that has just been taken.
        }
    }

    /// Record every accepted limiter claim and the first rejected decision for
    /// each flow when optional local diagnostics have been enabled. The limiter
    /// behavior is exactly `request_triggered`, including for suppressed
    /// diagnostic duplicates.
    /// The hot path uses `try_lock`: if another writer or reader holds the
    /// trace mutex, a preallocated fallback slot retains the exact decision
    /// without delaying packet capture. Exhausting that fallback is explicit.
    pub fn request_triggered_for(&self, now: Timestamp, limit: Duration, flow: &FlowKey) -> bool {
        let accepted = self.request_triggered(now, limit);
        if self.trace_enabled.load(Ordering::Acquire) {
            if let Ok(mut trace) = self.trace.try_lock() {
                if !accepted && trace.seen_rejected.contains(flow) {
                    self.trace_duplicates_suppressed
                        .fetch_add(1, Ordering::Relaxed);
                } else if trace.observations.len() >= TRIGGER_TRACE_LIMIT
                    || (!accepted && trace.seen_rejected.len() >= TRIGGER_TRACE_LIMIT)
                {
                    self.trace_overflowed.fetch_add(1, Ordering::Relaxed);
                } else {
                    if !accepted {
                        trace.seen_rejected.insert(*flow);
                    }
                    trace.observations.push_back(TriggerObservation {
                        flow: *flow,
                        requested_at: now,
                        accepted,
                    });
                }
            } else if let Some(slots) = self.trace_fallback.get() {
                let index = self.trace_fallback_next.fetch_add(1, Ordering::AcqRel);
                if let Some(slot) = slots.get(index) {
                    // The atomic reservation gives each writer sole ownership
                    // of its slot. A reader runs after capture threads join.
                    let result = slot.set(TriggerObservation {
                        flow: *flow,
                        requested_at: now,
                        accepted,
                    });
                    if result.is_ok() {
                        self.trace_contention_recovered
                            .fetch_add(1, Ordering::Relaxed);
                    } else {
                        self.trace_contended.fetch_add(1, Ordering::Relaxed);
                    }
                } else {
                    self.trace_contended.fetch_add(1, Ordering::Relaxed);
                }
            } else {
                self.trace_contended.fetch_add(1, Ordering::Relaxed);
            }
        }
        accepted
    }

    /// Start retaining bounded trigger decisions for a local diagnostic run.
    /// Call this before the first relevant packet. The default stays disabled.
    pub fn enable_trigger_trace(&self) {
        let mut trace = self.trace.lock().expect("trigger trace lock");
        if trace.observations.capacity() < TRIGGER_TRACE_LIMIT {
            let additional = TRIGGER_TRACE_LIMIT - trace.observations.len();
            trace.observations.reserve(additional);
        }
        let seen_remaining = TRIGGER_TRACE_LIMIT.saturating_sub(trace.seen_rejected.len());
        trace.seen_rejected.reserve(seen_remaining);
        self.trace_fallback.get_or_init(|| {
            (0..TRIGGER_TRACE_LIMIT)
                .map(|_| OnceLock::new())
                .collect::<Vec<_>>()
                .into_boxed_slice()
        });
        drop(trace);
        self.trace_enabled.store(true, Ordering::Release);
    }

    /// Start a fresh diagnostic interval without changing the refresh limiter.
    /// While the trace is disabled, pre-interval packets can still request a
    /// refresh but cannot contaminate the new interval's first-flow decisions.
    /// Call only while acquisition threads are stopped; the live run does not
    /// reset its trace after starting those threads.
    pub fn reset_trigger_trace(&self) {
        self.trace_enabled.store(false, Ordering::Release);
        let mut trace = self.trace.lock().expect("trigger trace lock");
        trace.observations.clear();
        trace.seen_rejected.clear();
        trace.fallback_drained = self
            .trace_fallback_next
            .load(Ordering::Acquire)
            .min(TRIGGER_TRACE_LIMIT);
        self.trace_overflowed.store(0, Ordering::Relaxed);
        self.trace_contended.store(0, Ordering::Relaxed);
        self.trace_contention_recovered.store(0, Ordering::Relaxed);
        self.trace_duplicates_suppressed.store(0, Ordering::Relaxed);
        drop(trace);
        self.trace_enabled.store(true, Ordering::Release);
    }

    /// Read and clear decisions while capture is still running. A fallback
    /// writer may have reserved its slot without filling it yet, so leave that
    /// slot and every later one for the next drain. Packet acquisition never
    /// waits for this reader: it uses `try_lock` and a preallocated fallback.
    pub fn drain_trigger_trace_live(&self) -> TriggerTraceRead {
        self.drain_trigger_trace_inner(false)
    }

    /// Read and clear the bounded diagnostic window after acquisition threads
    /// have joined. Any still-unfilled reserved fallback slot is incomplete
    /// evidence and must be counted rather than silently skipped.
    pub fn drain_trigger_trace(&self) -> TriggerTraceRead {
        self.drain_trigger_trace_inner(true)
    }

    fn drain_trigger_trace_inner(&self, final_read: bool) -> TriggerTraceRead {
        let mut trace = self.trace.lock().expect("trigger trace lock");
        let mut observations: Vec<_> = trace.observations.drain(..).collect();
        let current_main_rejected: HashSet<_> = observations
            .iter()
            .filter(|entry| !entry.accepted)
            .map(|entry| entry.flow)
            .collect();
        if let Some(slots) = self.trace_fallback.get() {
            let end = self
                .trace_fallback_next
                .load(Ordering::Acquire)
                .min(slots.len());
            let mut drained = trace.fallback_drained;
            for slot in &slots[drained..end] {
                if let Some(entry) = slot.get() {
                    observations.push(*entry);
                    drained += 1;
                } else if final_read {
                    self.trace_contended.fetch_add(1, Ordering::Relaxed);
                    drained += 1;
                } else {
                    // The writer has reserved this slot but may still fill it.
                    // Do not advance past it or report a false omission.
                    break;
                }
            }
            trace.fallback_drained = drained;
        }
        observations.sort_by_key(|entry| entry.requested_at.as_nanos());
        let mut current_rejected_seen = HashSet::new();
        observations.retain(|entry| {
            if entry.accepted {
                return true;
            }
            let first_in_window = current_rejected_seen.insert(entry.flow);
            let not_previously_emitted = current_main_rejected.contains(&entry.flow)
                || !trace.seen_rejected.contains(&entry.flow);
            if !first_in_window || !not_previously_emitted {
                self.trace_duplicates_suppressed
                    .fetch_add(1, Ordering::Relaxed);
                return false;
            }
            // Main-queue rejections were remembered before this drain. A
            // fallback rejection could not take that lock, so account for its
            // distinct flow here without letting the lifetime dedupe set grow.
            if !trace.seen_rejected.contains(&entry.flow) {
                if trace.seen_rejected.len() >= TRIGGER_TRACE_LIMIT {
                    self.trace_overflowed.fetch_add(1, Ordering::Relaxed);
                    return false;
                }
                trace.seen_rejected.insert(entry.flow);
            }
            true
        });
        let overflowed = self.trace_overflowed.swap(0, Ordering::AcqRel);
        let contended = self.trace_contended.swap(0, Ordering::AcqRel);
        let contention_recovered = self.trace_contention_recovered.swap(0, Ordering::AcqRel);
        let duplicates_suppressed = self.trace_duplicates_suppressed.swap(0, Ordering::AcqRel);
        TriggerTraceRead {
            observations,
            omitted: overflowed.saturating_add(contended),
            overflowed,
            contended,
            contention_recovered,
            duplicates_suppressed,
        }
    }

    /// Ask for a refresh because a process matching a profile stage started.
    ///
    /// Not rate limited. Specification section 11.2 rate limits the
    /// unattributed-packet trigger and not this one, and the reason is in the
    /// asymmetry between them: an unattributed packet can arrive thousands of
    /// times a second from traffic fragcap will never attribute, while a
    /// matched process start is a rare event that is always followed by sockets
    /// worth catching.
    pub fn request_immediate(&self) {
        self.requested.store(true, Ordering::SeqCst);
    }

    /// Whether a refresh has been requested, clearing the request.
    pub fn take_request(&self) -> bool {
        self.requested.swap(false, Ordering::SeqCst)
    }

    /// Whether a refresh has been requested, without clearing it.
    pub fn is_requested(&self) -> bool {
        self.requested.load(Ordering::SeqCst)
    }
}

/// Whether at least `d` has elapsed from `from` to `now`, in nanoseconds.
///
/// Saturating, and false for a `now` before `from`. Time going backwards is not
/// a reason to read the table.
fn elapsed_at_least(from: i64, now: Timestamp, d: Duration) -> bool {
    let elapsed = now.as_nanos().saturating_sub(from);
    if elapsed < 0 {
        return false;
    }
    let want = i64::try_from(d.as_nanos()).unwrap_or(i64::MAX);
    elapsed >= want
}

#[cfg(test)]
mod tests {
    use super::*;
    use fragcap_core::flow::Proto;

    fn at(n: i64) -> Timestamp {
        Timestamp::from_nanos(n)
    }

    const SECOND: Duration = Duration::from_secs(1);
    const LIMIT: Duration = Duration::from_millis(200);

    fn flow(port: u16) -> FlowKey {
        FlowKey::new(
            Proto::Tcp,
            format!("127.0.0.1:{port}").parse().unwrap(),
            "127.0.0.1:5055".parse().unwrap(),
        )
    }

    #[test]
    fn optional_trace_records_the_exact_flow_and_limiter_outcome() {
        let s = RefreshSchedule::new();
        assert!(s.request_triggered_for(at(0), LIMIT, &flow(40001)));
        assert!(s.drain_trigger_trace().observations.is_empty());

        s.enable_trigger_trace();
        assert!(s.trace.lock().unwrap().observations.capacity() >= TRIGGER_TRACE_LIMIT);
        assert!(!s.request_triggered_for(at(100_000_000), LIMIT, &flow(40002)));
        assert!(s.request_triggered_for(at(200_000_000), LIMIT, &flow(40003)));
        let read = s.drain_trigger_trace();
        assert_eq!(read.omitted, 0);
        assert_eq!(read.observations.len(), 2);
        assert_eq!(read.observations[0].flow, flow(40002));
        assert_eq!(read.observations[0].requested_at, at(100_000_000));
        assert!(!read.observations[0].accepted);
        assert_eq!(read.observations[1].flow, flow(40003));
        assert!(read.observations[1].accepted);
        assert!(s.drain_trigger_trace().observations.is_empty());
    }

    #[test]
    fn live_drain_waits_for_reserved_fallback_slot_without_losing_or_duplicating_it() {
        let s = RefreshSchedule::new();
        s.enable_trigger_trace();
        let slots = s.trace_fallback.get().unwrap();
        let reserved = s.trace_fallback_next.fetch_add(1, Ordering::AcqRel);
        let first = s.drain_trigger_trace_live();
        assert!(first.observations.is_empty());
        assert_eq!(first.omitted, 0);
        assert_eq!(s.trace.lock().unwrap().fallback_drained, reserved);

        let claim = TriggerObservation {
            flow: flow(40_001),
            requested_at: at(42),
            accepted: true,
        };
        slots[reserved].set(claim).unwrap();
        let second = s.drain_trigger_trace_live();
        assert_eq!(second.observations, vec![claim]);
        assert_eq!(second.omitted, 0);
        let final_read = s.drain_trigger_trace();
        assert!(final_read.observations.is_empty());
        assert_eq!(final_read.omitted, 0);
    }

    #[test]
    fn repeated_live_drains_bound_rejection_memory_and_report_missing_decisions() {
        let s = RefreshSchedule::new();
        s.enable_trigger_trace();
        let first = flow(10_000);
        assert!(s.request_triggered_for(at(0), LIMIT, &first));
        assert_eq!(s.drain_trigger_trace_live().observations.len(), 1);

        for i in 0..TRIGGER_TRACE_LIMIT {
            let rejected = flow(10_001 + i as u16);
            assert!(!s.request_triggered_for(at(i as i64 + 1), LIMIT, &rejected));
            let read = s.drain_trigger_trace_live();
            assert_eq!(read.observations.len(), 1);
            assert_eq!(read.omitted, 0);
        }
        assert_eq!(
            s.trace.lock().unwrap().seen_rejected.len(),
            TRIGGER_TRACE_LIMIT
        );

        assert!(!s.request_triggered_for(at(10_000), LIMIT, &flow(10_001)));
        let duplicate = s.drain_trigger_trace_live();
        assert!(duplicate.observations.is_empty());
        assert_eq!(duplicate.duplicates_suppressed, 1);
        assert_eq!(duplicate.omitted, 0);

        let extra = flow(10_001 + TRIGGER_TRACE_LIMIT as u16);
        assert!(!s.request_triggered_for(at(10_001), LIMIT, &extra));
        let omitted = s.drain_trigger_trace_live();
        assert!(omitted.observations.is_empty());
        assert_eq!(omitted.overflowed, 1);
        assert_eq!(omitted.omitted, 1);
        assert_eq!(
            s.trace.lock().unwrap().seen_rejected.len(),
            TRIGGER_TRACE_LIMIT
        );

        // Fallback writers cannot inspect the dedupe set; the live drain must
        // enforce the same bound and report its omitted rejection too.
        let held = s.trace.lock().unwrap();
        assert!(!s.request_triggered_for(at(10_002), LIMIT, &extra));
        drop(held);
        let fallback = s.drain_trigger_trace_live();
        assert!(fallback.observations.is_empty());
        assert_eq!(fallback.omitted, 1);
        assert_eq!(fallback.overflowed, 1);
        assert_eq!(fallback.contention_recovered, 1);
        assert_eq!(
            s.trace.lock().unwrap().seen_rejected.len(),
            TRIGGER_TRACE_LIMIT
        );

        assert!(s.request_triggered_for(at(200_000_000), LIMIT, &extra));
        let accepted = s.drain_trigger_trace_live();
        assert_eq!(accepted.observations.len(), 1);
        assert!(accepted.observations[0].accepted);
        assert_eq!(accepted.omitted, 0);
    }

    #[test]
    fn noisy_trace_window_preserves_fixture_decisions_without_overflow() {
        let s = RefreshSchedule::new();
        s.enable_trigger_trace();
        let target = flow(40_001);
        let control = flow(40_002);
        assert!(s.request_triggered_for(at(0), LIMIT, &target));
        for i in 0..512 {
            let unrelated = flow(10_000 + i);
            assert!(!s.request_triggered_for(at(i64::from(i) + 1), LIMIT, &unrelated));
        }
        assert!(!s.request_triggered_for(at(100_000_000), LIMIT, &control));
        let read = s.drain_trigger_trace();
        assert_eq!(read.omitted, 0);
        assert_eq!(read.observations.len(), 514);
        assert_eq!(read.observations.first().unwrap().flow, target);
        assert!(read.observations.first().unwrap().accepted);
        assert_eq!(read.observations.last().unwrap().flow, control);
        assert!(!read.observations.last().unwrap().accepted);
    }

    #[test]
    fn trace_overflow_and_reader_contention_are_explicit_and_never_block_capture() {
        let s = RefreshSchedule::new();
        s.enable_trigger_trace();
        for i in 0..=TRIGGER_TRACE_LIMIT {
            s.request_triggered_for(at(i as i64), LIMIT, &flow(10_000 + i as u16));
        }
        let read = s.drain_trigger_trace();
        assert_eq!(read.observations.len(), TRIGGER_TRACE_LIMIT);
        assert_eq!(read.observations[0].flow, flow(10_000));
        assert_eq!(read.omitted, 1);
        assert_eq!(read.overflowed, 1);
        assert_eq!(read.contended, 0);

        let held = s.trace.lock().unwrap();
        s.request_triggered_for(at(1_000_000_000), LIMIT, &flow(20_000));
        drop(held);
        let read = s.drain_trigger_trace();
        assert_eq!(read.observations.len(), 1);
        assert_eq!(read.observations[0].flow, flow(20_000));
        assert_eq!(read.omitted, 0);
        assert_eq!(read.overflowed, 0);
        assert_eq!(read.contended, 0);
        assert_eq!(read.contention_recovered, 1);
    }

    #[test]
    fn contended_accepted_claim_survives_a_later_uncontended_rejection() {
        let s = RefreshSchedule::new();
        s.enable_trigger_trace();
        let target = flow(40_001);
        let held = s.trace.lock().unwrap();
        assert!(s.request_triggered_for(at(0), LIMIT, &target));
        drop(held);
        assert!(!s.request_triggered_for(at(1), LIMIT, &target));
        let read = s.drain_trigger_trace();
        assert_eq!(read.omitted, 0);
        assert_eq!(read.contention_recovered, 1);
        assert_eq!(read.observations.len(), 2);
        assert_eq!(read.observations[0].requested_at, at(0));
        assert!(read.observations[0].accepted);
        assert_eq!(read.observations[1].requested_at, at(1));
        assert!(!read.observations[1].accepted);
    }

    #[test]
    fn exhausted_contention_fallback_reports_an_incomplete_trace() {
        let s = RefreshSchedule::new();
        s.enable_trigger_trace();
        let held = s.trace.lock().unwrap();
        for i in 0..=TRIGGER_TRACE_LIMIT {
            s.request_triggered_for(at(i as i64), LIMIT, &flow(10_000 + i as u16));
        }
        drop(held);
        let read = s.drain_trigger_trace();
        assert_eq!(read.observations.len(), TRIGGER_TRACE_LIMIT);
        assert_eq!(read.contention_recovered, TRIGGER_TRACE_LIMIT as u64);
        assert_eq!(read.contended, 1);
        assert_eq!(read.omitted, 1);
    }

    #[test]
    fn first_decision_survives_retries_and_intermediate_drains_until_reset() {
        let s = RefreshSchedule::new();
        s.enable_trigger_trace();
        let target = flow(40_001);
        assert!(s.request_triggered_for(at(0), LIMIT, &target));
        let first = s.drain_trigger_trace();
        assert_eq!(first.observations.len(), 1);
        assert!(first.observations[0].accepted);
        assert!(!s.request_triggered_for(at(1), LIMIT, &target));
        assert!(!s.request_triggered_for(at(2), LIMIT, &target));
        let second = s.drain_trigger_trace();
        assert_eq!(second.observations.len(), 1);
        assert_eq!(second.observations[0].requested_at, at(1));
        assert!(!second.observations[0].accepted);
        assert_eq!(second.duplicates_suppressed, 1);
        assert_eq!(second.omitted, 0);
        assert!(s.request_triggered_for(at(200_000_000), LIMIT, &target));
        let third = s.drain_trigger_trace();
        assert_eq!(third.observations.len(), 1);
        assert_eq!(third.observations[0].requested_at, at(200_000_000));
        assert!(third.observations[0].accepted);
        assert_eq!(third.duplicates_suppressed, 0);
        s.reset_trigger_trace();
        assert!(s.request_triggered_for(at(400_000_000), LIMIT, &target));
        let fresh = s.drain_trigger_trace();
        assert_eq!(fresh.observations.len(), 1);
        assert_eq!(fresh.observations[0].requested_at, at(400_000_000));
        assert_eq!(fresh.duplicates_suppressed, 0);
    }

    #[test]
    fn repeated_accepted_claims_survive_even_with_a_recorded_rejection() {
        let s = RefreshSchedule::new();
        s.enable_trigger_trace();
        let active = flow(40_001);
        assert!(s.request_triggered_for(at(0), LIMIT, &active));
        assert!(!s.request_triggered_for(at(10_000_000), LIMIT, &active));
        assert!(s.request_triggered_for(at(200_000_000), LIMIT, &active));
        let read = s.drain_trigger_trace();
        assert_eq!(read.omitted, 0);
        assert_eq!(read.observations.len(), 3);
        assert_eq!(
            read.observations
                .iter()
                .map(|row| row.accepted)
                .collect::<Vec<_>>(),
            vec![true, false, true]
        );
        assert_eq!(read.duplicates_suppressed, 0);
    }

    // FR-011, FR-012. The interval, against declared instants. Nothing here
    // sleeps, which is the whole reason the clock is injected.
    #[test]
    fn a_schedule_that_has_never_refreshed_is_due() {
        let s = RefreshSchedule::new();
        assert!(s.is_due(at(0), SECOND));
    }

    #[test]
    fn the_interval_governs_when_the_next_refresh_is_due() {
        let s = RefreshSchedule::new();
        s.mark_refreshed(at(1_000_000_000));
        assert!(!s.is_due(at(1_500_000_000), SECOND), "half a second later");
        assert!(
            s.is_due(at(2_000_000_000), SECOND),
            "exactly one second later"
        );
        assert!(s.is_due(at(9_000_000_000), SECOND));
    }

    #[test]
    fn time_going_backwards_does_not_make_a_refresh_due() {
        let s = RefreshSchedule::new();
        s.mark_refreshed(at(5_000_000_000));
        assert!(!s.is_due(at(1_000_000_000), SECOND));
    }

    // FR-014, FR-015. The trigger and its rate limit. SC-005.
    #[test]
    fn the_unseen_endpoint_trigger_is_rate_limited() {
        let s = RefreshSchedule::new();
        assert!(s.request_triggered(at(0), LIMIT), "the first is accepted");
        assert!(
            !s.request_triggered(at(100_000_000), LIMIT),
            "100 ms later, inside the limit"
        );
        assert!(
            !s.request_triggered(at(199_999_999), LIMIT),
            "just inside the limit"
        );
        assert!(
            s.request_triggered(at(200_000_000), LIMIT),
            "exactly 200 ms later"
        );
        assert!(
            s.request_triggered(at(400_000_000), LIMIT),
            "and again after another 200 ms"
        );
    }

    #[test]
    fn a_burst_of_unattributable_traffic_records_one_request() {
        // The property the limit exists for. Ten thousand unattributed packets
        // inside one interval must not become ten thousand table reads.
        let s = RefreshSchedule::new();
        let mut accepted = 0;
        for i in 0..10_000i64 {
            if s.request_triggered(at(i * 10_000), LIMIT) {
                accepted += 1;
            }
        }
        // 10,000 packets spread over 100 ms of declared time.
        assert_eq!(accepted, 1, "one request per 200 ms, no matter the volume");
    }

    // FR-013, FR-016.
    #[test]
    fn a_matched_process_start_ignores_the_rate_limit() {
        let s = RefreshSchedule::new();
        assert!(s.request_triggered(at(0), LIMIT));
        assert!(s.take_request());

        // Inside the limit, so a triggered request would be refused.
        assert!(!s.request_triggered(at(50_000_000), LIMIT));
        assert!(!s.is_requested());

        s.request_immediate();
        assert!(
            s.take_request(),
            "a matched process start is not rate limited"
        );
    }

    #[test]
    fn taking_a_request_clears_it() {
        let s = RefreshSchedule::new();
        s.request_immediate();
        assert!(s.take_request());
        assert!(!s.take_request(), "a request is taken once");
    }

    // Checklist CHK024. A trigger arriving just before the interval elapses
    // must not produce two reads.
    #[test]
    fn refreshing_clears_a_pending_request() {
        let s = RefreshSchedule::new();
        s.mark_refreshed(at(0));

        // A trigger just before the interval is up.
        assert!(s.request_triggered(at(990_000_000), LIMIT));
        assert!(s.is_requested());

        // Whoever drives the cadence refreshes, for whichever reason.
        s.mark_refreshed(at(1_000_000_000));
        assert!(
            !s.take_request(),
            "the refresh satisfied the request; a second read would be for nothing"
        );
        assert!(!s.is_due(at(1_000_000_000), SECOND));
    }

    // Review of pull request 13. Many threads racing for one rate-limit
    // window: exactly one may claim it. A load followed by a store lets two
    // callers both pass, and if the owner consumes the first request in
    // between, the second becomes a second actionable refresh inside a window
    // that permits one.
    #[test]
    fn exactly_one_of_many_racing_threads_claims_a_rate_limit_window() {
        use std::sync::atomic::{AtomicU32, Ordering as O};
        use std::sync::{Arc, Barrier};
        use std::thread;

        // Repeated, because a race that is lost once is not proof of anything.
        for round in 0..200i64 {
            let s = Arc::new(RefreshSchedule::new());
            // Put the schedule just past a window boundary so every thread
            // sees the window as available.
            s.request_triggered(at(round * 1_000_000_000), LIMIT);
            let now = at(round * 1_000_000_000 + 500_000_000);

            let accepted = Arc::new(AtomicU32::new(0));
            let gate = Arc::new(Barrier::new(8));
            let threads: Vec<_> = (0..8)
                .map(|_| {
                    let s = Arc::clone(&s);
                    let accepted = Arc::clone(&accepted);
                    let gate = Arc::clone(&gate);
                    thread::spawn(move || {
                        gate.wait();
                        if s.request_triggered(now, LIMIT) {
                            accepted.fetch_add(1, O::SeqCst);
                        }
                    })
                })
                .collect();
            for t in threads {
                t.join().expect("a requester finishes");
            }
            assert_eq!(
                accepted.load(O::SeqCst),
                1,
                "round {round}: one window, one claim"
            );
        }
    }

    #[test]
    fn a_schedule_is_shareable_across_threads() {
        use std::sync::Arc;
        use std::thread;

        let s = Arc::new(RefreshSchedule::new());
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let s = Arc::clone(&s);
                thread::spawn(move || {
                    for i in 0..1_000i64 {
                        s.request_triggered(at(i), LIMIT);
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().expect("a recorder finishes");
        }
        // The only claim: recording from several threads is sound and the
        // schedule survives it. Which requests won is deliberately not asserted,
        // because it depends on interleaving and asserting it would be a flaky
        // test dressed as a strict one.
        assert!(s.is_requested());
    }
}
