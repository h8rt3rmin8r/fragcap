// SPDX-License-Identifier: Apache-2.0

//! The [`ProcessWatcher`] itself: session, consumer, snapshot, in that order.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use fragcap_core::packet::Timestamp;
use fragcap_core::process::{ProcessEvent, ProcessRecord, WatcherReport};
use fragcap_core::traits::ProcessWatcher;

use super::consumer::{Consumer, Fanout};
use super::network_owner::NetworkEvent;
use super::session::Session;
use super::snapshot;
use super::WatcherError;

/// Observes process creation and exit through an ETW session of its own.
pub struct EtwWatcher {
    fanout: Arc<Fanout>,
    session: Session,
    /// Kept attached through owned-session STOP, then closed and joined so
    /// the final ETW buffer contributes to the report and parser counters.
    consumer: Option<Consumer>,
    snapshot: Vec<ProcessRecord>,
    /// The instant the snapshot reflects, for the tree to bound reconciliation
    /// with. See [`snapshot_taken_at`](Self::snapshot_taken_at).
    snapshot_at: Option<Timestamp>,
    network_enabled: bool,
}

#[derive(Clone, Copy)]
enum NetworkRequest {
    Disabled,
    Required,
    Optional,
}

/// A successful ETW controller loss query, stamped after the call returned.
/// A prior cached zero or a failed query never produces this value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProviderLossStatus {
    pub events_lost: u64,
    pub buffers_lost: u64,
    pub as_of: Timestamp,
}

/// Separate network-provider diagnostics. These counters do not establish
/// callback delivery order or packet ownership.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetworkEventStatus {
    pub provider_loss: Option<ProviderLossStatus>,
    pub parse_failed: u64,
    pub queue_omitted: u64,
    /// True only after owned STOP and the consumer's final buffer drain.
    pub finalized: bool,
}

/// Monotonic ETW shutdown spans and counters after the consumer has drained.
pub struct EtwStopTiming {
    /// Zero: final STOP already returns the loss counters, so shutdown does
    /// not make a separate pre-stop QUERY.
    pub report_query_us: u64,
    pub session_stop_us: u64,
    pub consumer_close_us: u64,
    pub consumer_join_us: u64,
    pub final_unparsed_events: u64,
    pub final_rundown_ignored: u64,
    pub complete: bool,
}

fn elapsed_us(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX)
}

impl EtwWatcher {
    /// Probe whether a process trace session can be opened, without starting
    /// the full watcher machinery.
    ///
    /// This is for readiness diagnostics that need the runtime session answer
    /// but do not need a consumer thread, event fanout, or startup process
    /// snapshot. Dropping the owned session stops the trace before returning.
    pub fn probe_session(session_name: &str) -> Result<(), WatcherError> {
        let _session = Session::start(session_name)?;
        Ok(())
    }

    /// Start watching.
    ///
    /// The order here is load-bearing and is not an implementation detail.
    /// Consuming begins before snapshotting, so a process created during
    /// startup appears in the event stream, in the snapshot, or in both, and
    /// the tree reconciles a duplicate into a single node. Snapshotting first
    /// would leave a window in which a process created after the snapshot and
    /// before consumption is reported by neither source, and nothing downstream
    /// could detect that it is missing. A duplicate is visible and fixable; a
    /// gap in a launcher chain is neither, and it is the failure this whole
    /// slice exists to prevent.
    ///
    /// The events consumed before any caller subscribes are held in the
    /// consumer's backlog and delivered to the first subscriber, so the window
    /// between consumption starting and the caller subscribing does not lose
    /// them either. See [`consumer`](super::consumer).
    pub fn start(session_name: &str) -> Result<Self, WatcherError> {
        Ok(Self::start_inner(session_name, NetworkRequest::Disabled)?.0)
    }

    /// Start the ordinary process watcher and a bounded, loss-accounted
    /// network event receiver on the same owned system-logger session.
    pub fn start_with_network(
        session_name: &str,
    ) -> Result<(Self, Receiver<NetworkEvent>), WatcherError> {
        let (watcher, receiver) = Self::start_inner(session_name, NetworkRequest::Required)?;
        Ok((
            watcher,
            receiver.expect("network mode constructs its receiver"),
        ))
    }

    /// Request network events on the same owned process trace, while keeping
    /// process watching available if only the supplementary provider refuses
    /// to enable. `None` means no network-event diagnostics are available. The exact
    /// Windows code remains available through `network_enable_error_code`.
    pub fn start_with_optional_network(
        session_name: &str,
    ) -> Result<(Self, Option<Receiver<NetworkEvent>>), WatcherError> {
        Self::start_inner(session_name, NetworkRequest::Optional)
    }

    /// The optional network provider failed while the process watcher stayed
    /// active. Network-event diagnostics are unavailable for this session.
    pub fn network_enable_error_code(&self) -> Option<u32> {
        self.session.network_enable_error_code()
    }

    fn start_inner(
        session_name: &str,
        network: NetworkRequest,
    ) -> Result<(Self, Option<Receiver<NetworkEvent>>), WatcherError> {
        let session = match network {
            NetworkRequest::Disabled => Session::start(session_name)?,
            NetworkRequest::Required => Session::start_with_network(session_name)?,
            NetworkRequest::Optional => Session::start_with_optional_network(session_name)?,
        };
        let network_enabled = session.network_enabled();
        let (fanout, network_rx) = if network_enabled {
            let (fanout, receiver) = Fanout::with_network();
            (Arc::new(fanout), Some(receiver))
        } else {
            (Arc::new(Fanout::new()), None)
        };

        // Consuming from here on. Events are held in the backlog until the
        // first subscriber attaches.
        let consumer = Consumer::open(session.name(), Arc::clone(&fanout)).ok_or(
            WatcherError::SessionUnavailable {
                code: 0,
                detail: "the session started but could not be opened for reading.".into(),
            },
        )?;

        let snapshot = snapshot::take();
        // Stamped after the snapshot returns, so every process in it was alive
        // at or before this instant. The tree uses it to tell a process's own
        // late start event from a different process that later reused its
        // identifier. The wall clock is the same one the event timestamps come
        // from, both being system time.
        let snapshot_at = now();

        Ok((
            EtwWatcher {
                fanout,
                session,
                consumer: Some(consumer),
                snapshot,
                snapshot_at,
                network_enabled,
            },
            network_rx,
        ))
    }

    /// Start one loss query on a disposable thread. The caller owns the
    /// receiver and must allow at most one query in flight. A Windows QUERY
    /// can stall, so neither capture nor shutdown waits for this thread.
    pub fn start_network_loss_query(&self) -> Option<Receiver<Option<ProviderLossStatus>>> {
        if !self.network_enabled {
            return None;
        }
        let name = self.session.name().to_vec();
        let (sender, receiver) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("fragcap-etw-loss-query".into())
            .spawn(move || {
                let result = Session::query_lost_by_name(&name).and_then(|(events, buffers)| {
                    Some(ProviderLossStatus {
                        events_lost: events,
                        buffers_lost: buffers,
                        as_of: now()?,
                    })
                });
                let _ = sender.send(result);
            })
            .ok()?;
        Some(receiver)
    }

    /// Nonblocking callback counters paired with a completed controller
    /// query. A pending or failed query passes `None`. Even a successful query
    /// is not a callback-delivery watermark or packet-owner proof.
    pub fn network_event_status(
        &self,
        provider_loss: Option<ProviderLossStatus>,
    ) -> Option<NetworkEventStatus> {
        if !self.network_enabled {
            return None;
        }
        if let Some(loss) = provider_loss {
            self.session.cache_lost(loss.events_lost, loss.buffers_lost);
        }
        Some(NetworkEventStatus {
            provider_loss,
            parse_failed: self.fanout.network_unparsed.load(Ordering::Relaxed),
            queue_omitted: self.fanout.network_queue_omitted.load(Ordering::Relaxed),
            finalized: false,
        })
    }

    /// The instant the startup snapshot reflects, when it could be read.
    ///
    /// A consumer folding [`snapshot`](Self::snapshot) into a
    /// [`ProcessTree`](fragcap_core::ProcessTree) should pass this to
    /// `apply_snapshot_at` rather than `apply_snapshot`, so that a later start
    /// event reusing a snapshot process's identifier is recorded as a distinct
    /// process rather than merged into the snapshot node.
    pub fn snapshot_taken_at(&self) -> Option<Timestamp> {
        self.snapshot_at
    }

    /// What the watcher has observed about its own operation.
    ///
    /// This live read is nonblocking. It uses the highest successfully queried
    /// counters seen so far; the final owned STOP supplies definitive counters.
    /// Parser failures are added to the kernel's event losses because both
    /// are events fragcap did not get to observe.
    pub fn report(&self) -> WatcherReport {
        // Live status must never issue a synchronous ETW control call. Final
        // STOP supplies the definitive counters after the consumer drains.
        let (events, buffers) = self.session.cached_lost();
        WatcherReport {
            events_lost: events + self.fanout.unparsed.load(Ordering::Relaxed),
            buffers_lost: buffers,
            running: self.consumer.is_some(),
        }
    }

    /// Rundown events seen and deliberately not published.
    ///
    /// The kernel emits these at session start to describe processes that were
    /// already running. They are not published because the startup snapshot
    /// already covers those processes, and because a rundown record carries the
    /// same stale parent identifier a running process does, so treating one as
    /// a creation event would claim creation-time ancestry it does not have.
    /// Counted rather than silently dropped, per P-4.
    pub fn rundown_ignored(&self) -> u64 {
        self.fanout.rundown_ignored.load(Ordering::Relaxed)
    }

    /// Events received from ETW but refused by the bounded parser.
    ///
    /// [`Self::report`] includes these in `events_lost` for backward
    /// compatibility. Lifecycle evidence reads this value as well so parser
    /// loss remains distinguishable from kernel-reported event loss.
    pub fn unparsed_events(&self) -> u64 {
        self.fanout.unparsed.load(Ordering::Relaxed)
    }

    /// Stop the owned producer first, then drain and join its real-time consumer.
    /// Keeping the consumer attached through STOP retains the final ETW buffer.
    pub fn stop_with_timings(self) -> (WatcherReport, EtwStopTiming) {
        self.stop_with_phases(|_| {})
    }

    /// Emit each ETW shutdown boundary before and after its blocking call.
    /// This lets a caller retain the last reached phase even if Windows never
    /// returns from STOP, CloseTrace, or the consumer join.
    pub fn stop_with_phases(
        self,
        mut phase: impl FnMut(&'static str),
    ) -> (WatcherReport, EtwStopTiming) {
        self.stop_with_control_phases(|label, _| phase(label))
    }

    /// Like `stop_with_phases`, also supply each ETW control call's returned
    /// Windows code. The callback runs after the call, so the last start marker
    /// identifies a call that never returned.
    pub fn stop_with_control_phases(
        self,
        phase: impl FnMut(&'static str, Option<u32>),
    ) -> (WatcherReport, EtwStopTiming) {
        let (report, timing, _) = self.stop_with_network_control_phases(phase);
        (report, timing)
    }

    /// Include final network-provider loss and callback omission status after
    /// the owned session has stopped and its consumer has drained.
    pub fn stop_with_network_control_phases(
        mut self,
        mut phase: impl FnMut(&'static str, Option<u32>),
    ) -> (WatcherReport, EtwStopTiming, Option<NetworkEventStatus>) {
        // STOP returns the final kernel loss counts. A separate QUERY before
        // STOP is redundant and can prevent this owned trace from being
        // stopped if the query itself stalls under load.
        let report_query_us = 0;
        phase("etw_session_stop_start", None);
        let started = Instant::now();
        let stopped = self.session.stop_owned_with_phases(&mut phase).is_ok();
        let session_stop_us = elapsed_us(started);
        phase("etw_session_stop_complete", None);
        let mut consumer_phase = |label| phase(label, None);
        let consumer = self
            .consumer
            .as_mut()
            .map(|consumer| consumer.close_and_join_with_phases(&mut consumer_phase));
        self.consumer = None;
        let (events, buffers) = self.session.cached_lost();
        let report = WatcherReport {
            events_lost: events + self.fanout.unparsed.load(Ordering::Relaxed),
            buffers_lost: buffers,
            running: false,
        };
        let timing = EtwStopTiming {
            report_query_us,
            session_stop_us,
            consumer_close_us: consumer.as_ref().map_or(0, |timing| timing.close_us),
            consumer_join_us: consumer.as_ref().map_or(0, |timing| timing.join_us),
            // The consumer can parse its final ETW buffer during join. These
            // values must describe that completed drain, not the pre-stop view.
            final_unparsed_events: self.fanout.unparsed.load(Ordering::Relaxed),
            final_rundown_ignored: self.fanout.rundown_ignored.load(Ordering::Relaxed),
            complete: stopped && consumer.as_ref().is_none_or(|timing| timing.complete),
        };
        let network_status = self.network_enabled.then(|| NetworkEventStatus {
            provider_loss: if timing.complete {
                now().map(|as_of| {
                    let (events_lost, buffers_lost) = self.session.cached_lost();
                    ProviderLossStatus {
                        events_lost,
                        buffers_lost,
                        as_of,
                    }
                })
            } else {
                None
            },
            parse_failed: self.fanout.network_unparsed.load(Ordering::Relaxed),
            queue_omitted: self.fanout.network_queue_omitted.load(Ordering::Relaxed),
            finalized: timing.complete,
        });
        (report, timing, network_status)
    }

    /// Stop, and report what was observed.
    pub fn stop(self) -> WatcherReport {
        self.stop_with_timings().0
    }
}

impl ProcessWatcher for EtwWatcher {
    fn subscribe(&self) -> Receiver<ProcessEvent> {
        self.fanout.subscribe()
    }

    fn snapshot(&self) -> Vec<ProcessRecord> {
        self.snapshot.clone()
    }
}

/// The wall clock as nanoseconds since the Unix epoch.
///
/// `SystemTime` reads the operating system's system time, the same clock the
/// ETW event timestamps are derived from, so the snapshot instant and the event
/// timestamps are comparable. `None` only if the clock is set before the Unix
/// epoch, which is not a real configuration and costs nothing to tolerate.
fn now() -> Option<Timestamp> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some(Timestamp::from_nanos(nanos as i64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_session_uses_session_validation_without_full_watcher_startup() {
        let long = "x".repeat(512);

        match EtwWatcher::probe_session(&long) {
            Err(WatcherError::SessionUnavailable { code, .. }) => assert_eq!(code, 0),
            other => panic!("expected local session-name validation failure, got {other:?}"),
        }
    }
}
