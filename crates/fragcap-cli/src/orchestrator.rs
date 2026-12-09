// SPDX-License-Identifier: Apache-2.0

//! The capture engine shared by `run` and `tap`.
//!
//! The pipeline owns the packet threads and the shared attributor; a session
//! driver owns the [`CaptureSession`], and the two connect through a
//! [`StopHandle`] and a published binding snapshot rather than by routing
//! packets through the session (slice S14 research D-c). A [`SessionGate`]
//! attached to the pipeline (slice 017) decides, synchronously on the write
//! path, whether each packet reaches the sinks: it admits only while the session
//! is capturing and within the bound, discards and counts everything else, and
//! forwards each admitted packet's length and instant to the driver. That makes a
//! volume bound produce an exactly-bounded file and lets the live path read and
//! count watch-time frames from arm, reversing S14's D-e observe-only tee for
//! those two cases while keeping the offline unbounded run a pass-through.
//!
//! # The offline shape is deterministic in two phases
//!
//! Acquisition runs first: process events are folded until a non-service stage
//! matches, the bindings are published, and only then does the pipeline start,
//! so every packet the pipeline attributes sees the role and stage already
//! published. That ordering is what makes the stamped output a stable golden
//! rather than a race between the publish and the resolve. The remaining events,
//! chiefly the exits that decide the stop reason, are folded during capture,
//! interleaved with the tee's packets by timestamp. A live capture reaches the
//! same driver with events arriving on a channel instead of pre-collected.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Once};
#[cfg(all(feature = "etw", windows))]
use std::time::{Duration, Instant};

#[cfg(all(feature = "etw", windows))]
use fragcap::attr::network_owner::{Ledger as NetworkOwnerLedger, NetworkEvent};
use fragcap::core::CaptureStats;
// The stamper's active_endpoints (profiled-filtered, slice 015) is read for the
// filter-narrowed event; the trait brings the method into scope.
use fragcap::core::FlowAttributor;
use fragcap::deep_capture::{CaptureProcessEvidence, StageTransition, StageTransitionKind};
#[cfg(all(feature = "etw", windows))]
use fragcap::RoleBindingInterval;
use fragcap::{
    BindingPublisher, CaptureScope, CaptureSession, GateHandle, LiveStats, Pipeline,
    PipelineConfig, PipelineReport, ProcessEvent, Profile, SessionGate, SessionState, StopHandle,
    StopReason, Timestamp,
};

use crate::assemble::{self, CaptureComponents, EffectiveConfig, EventStream, ARMED_AT};
use crate::emit::Emitter;
#[cfg(all(feature = "etw", windows))]
use crate::emit::{Format, Verbosity};
use crate::events::Event;
use crate::exit::{CliError, Exit};
#[cfg(all(feature = "etw", windows))]
use crate::live_status;
use crate::output::CompletionSummary;

/// The process-global operator-interrupt flag.
///
/// A console interrupt handler sets it; the driver observes it and drives the
/// session to a clean `StopReason::Interrupt`. Process-global rather than
/// per-run because a console handler can be installed at most once per process,
/// which [`install_interrupt_handler`] enforces with a `Once`.
pub static INTERRUPT: AtomicBool = AtomicBool::new(false);

static INSTALL: Once = Once::new();

/// Install the console-interrupt handler, at most once per process.
///
/// A repeated call is a no-op, so `run` and `tap` may each ask for it without
/// the second failing. In a tier-1 test the interrupt is fired through the
/// hidden `fire_interrupt` path instead, so this handler is never triggered.
pub fn install_interrupt_handler() {
    INSTALL.call_once(|| {
        let _ = ctrlc::set_handler(|| INTERRUPT.store(true, Ordering::Relaxed));
    });
}

/// What a capture run reports back to its caller (slice S059).
///
/// `exit` is the run's exit result, what `capture` returned before this type
/// existed. `observed_holder` is the dominant socket-holding image the run
/// attributed the most packets to, or `None` when nothing was attributed. The
/// `capture` command uses it to promote an unresolved target after the run; the
/// `extcap` path ignores it. It is deliberately not on the golden-pinned
/// completion summary, so a nondeterministic image list never churns a golden.
pub struct CaptureOutcome {
    /// The run's exit result.
    pub exit: Exit,
    /// The dominant observed socket-holder, or `None` if nothing was attributed.
    pub observed_holder: Option<Arc<str>>,
    /// The terminal session reason, retained for composed commands that need to
    /// distinguish a clean operator interruption from ordinary completion.
    pub stop_reason: Option<StopReason>,
    /// Bounded process authority observed by this run.
    pub process_evidence: CaptureProcessEvidence,
    /// Retained ETW authority for Deep Capture route-owner release.
    pub process_release_watch: Option<ProcessReleaseWatch>,
    /// Packets retained by every capture sink, if sink delivery was complete.
    pub retained_packets: Option<u64>,
    /// Monotonic live-driver intervals, absent for offline replay.
    pub capture_prepare_elapsed: Option<std::time::Duration>,
    pub acquisition_elapsed: Option<std::time::Duration>,
    pub observation_elapsed: Option<std::time::Duration>,
    pub capture_return_elapsed: Option<std::time::Duration>,
}

#[derive(Default)]
pub struct CaptureTiming {
    pub capture_prepare_elapsed: Option<std::time::Duration>,
    pub capture_prepare_completed: bool,
    pub acquisition_elapsed: Option<std::time::Duration>,
    pub observation_elapsed: Option<std::time::Duration>,
    pub capture_return_elapsed: Option<std::time::Duration>,
    pub acquisition_status: Option<&'static str>,
    pub observation_status: Option<&'static str>,
    pub capture_return_status: Option<&'static str>,
}

impl CaptureTiming {
    pub fn intervals(&self) -> [Option<std::time::Duration>; 4] {
        [
            self.capture_prepare_elapsed,
            self.acquisition_elapsed,
            self.observation_elapsed,
            self.capture_return_elapsed,
        ]
    }

    pub fn phase_statuses(&self) -> [Option<&'static str>; 3] {
        [
            self.acquisition_status,
            self.observation_status,
            self.capture_return_status,
        ]
    }

    fn record_outcome(&mut self, outcome: &CaptureOutcome) {
        self.acquisition_elapsed = outcome.acquisition_elapsed;
        self.observation_elapsed = outcome.observation_elapsed;
        self.capture_return_elapsed = outcome.capture_return_elapsed;
        self.acquisition_status = None;
        self.observation_status = None;
        self.capture_return_status = None;
        if outcome.acquisition_elapsed.is_some() {
            self.acquisition_status = Some(if outcome.observation_elapsed.is_some() {
                "completed"
            } else if outcome.stop_reason == Some(StopReason::Interrupt) {
                "interrupted"
            } else {
                "failed"
            });
        }
        if outcome.observation_elapsed.is_some() {
            self.observation_status = Some(if outcome.exit != Exit::SUCCESS {
                "failed"
            } else if outcome.stop_reason == Some(StopReason::Interrupt) {
                "interrupted"
            } else {
                "completed"
            });
        }
        if outcome.capture_return_elapsed.is_some() {
            self.capture_return_status = Some("completed");
        }
    }
}

impl CaptureOutcome {
    /// A run that acquired no target and observed nothing, carrying only its
    /// exit. The no-target-acquired paths return this.
    fn bare(exit: Exit) -> Self {
        CaptureOutcome {
            exit,
            observed_holder: None,
            stop_reason: None,
            process_evidence: CaptureProcessEvidence::default(),
            process_release_watch: None,
            retained_packets: None,
            capture_prepare_elapsed: None,
            acquisition_elapsed: None,
            observation_elapsed: None,
            capture_return_elapsed: None,
        }
    }
}

/// Keeps the capture's ETW session and event receiver alive until the managed
/// route is released. Ordinary Capture never retains this lease.
pub struct ProcessReleaseWatch {
    #[cfg(all(feature = "etw", windows))]
    watcher: Option<fragcap::EtwWatcher>,
    #[cfg(all(feature = "etw", windows))]
    receiver: Receiver<DriverMsg>,
    #[cfg(all(feature = "etw", windows))]
    forwarder: Option<std::thread::JoinHandle<()>>,
    #[cfg(all(feature = "etw", windows))]
    packet_capture: Option<PacketReleaseCapture>,
    release_timings: Vec<ReleasePhaseTiming>,
}

/// Monotonic duration of one managed-release step, retained with cleanup evidence.
pub struct ReleasePhaseTiming {
    pub phase: &'static str,
    pub elapsed_us: u64,
}

#[cfg(all(feature = "etw", windows))]
fn elapsed_us(started: std::time::Instant) -> u64 {
    u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX)
}

#[cfg(all(feature = "etw", windows))]
struct PacketReleaseCapture {
    handle: std::thread::JoinHandle<PipelineReport>,
    stop: StopHandle,
    packet_forward: Option<std::thread::JoinHandle<()>>,
    gate: GateHandle,
    session: CaptureSession,
    acquired: bool,
    publisher: BindingPublisher,
    stream_reports: Vec<assemble::StreamReports>,
    ring_evicted: Option<Arc<AtomicU64>>,
    live: LiveStats,
    filter_cursor: usize,
    owner_trace: Option<Arc<fragcap::attr::OwnerTrace>>,
}

impl ProcessReleaseWatch {
    #[cfg(all(feature = "etw", windows))]
    fn from_process_receiver(watcher: fragcap::EtwWatcher, rx: Receiver<ProcessEvent>) -> Self {
        let (tx, receiver) = mpsc::channel();
        let forwarder = std::thread::spawn(move || forward_process_events(rx, tx));
        Self {
            watcher: Some(watcher),
            receiver,
            forwarder: Some(forwarder),
            packet_capture: None,
            release_timings: Vec::new(),
        }
    }

    #[cfg(all(test, feature = "etw", windows))]
    pub(crate) fn test_receiver(rx: Receiver<ProcessEvent>) -> Self {
        let (tx, receiver) = mpsc::channel();
        let forwarder = std::thread::spawn(move || forward_process_events(rx, tx));
        Self {
            watcher: None,
            receiver,
            forwarder: Some(forwarder),
            packet_capture: None,
            release_timings: Vec::new(),
        }
    }

    pub fn take_release_timings(&mut self) -> Vec<ReleasePhaseTiming> {
        std::mem::take(&mut self.release_timings)
    }

    pub fn drain_into(&mut self, evidence: &mut CaptureProcessEvidence) {
        #[cfg(all(feature = "etw", windows))]
        {
            while let Ok(message) = self.receiver.try_recv() {
                match message {
                    DriverMsg::Proc(event) => {
                        evidence.observe(&event);
                    }
                    DriverMsg::WatcherLost => evidence.watcher_ended = true,
                    DriverMsg::Packet(_, _) => {}
                }
            }
            if let Some(watcher) = &self.watcher {
                evidence.unparseable_events = watcher.unparsed_events();
                evidence.watcher_report = Some(watcher.report());
                evidence.rundown_ignored = watcher.rundown_ignored();
            }
            if let Some(capture) = &self.packet_capture {
                publish_managed_bindings(&capture.session, evidence, &capture.publisher);
            }
        }
        #[cfg(not(all(feature = "etw", windows)))]
        let _ = evidence;
    }

    /// Stop observation only after every known route-capable descendant has
    /// exited, then consume queued ETW events before the final release proof.
    pub fn finish_into(&mut self, evidence: &mut CaptureProcessEvidence) {
        #[cfg(all(feature = "etw", windows))]
        {
            self.drain_into(evidence);
            if let Some(watcher) = self.watcher.take() {
                let started = std::time::Instant::now();
                let (report, timing) = watcher.stop_with_timings();
                evidence.watcher_report = Some(report);
                evidence.unparseable_events = timing.final_unparsed_events;
                evidence.rundown_ignored = timing.final_rundown_ignored;
                evidence.watcher_ended |= !timing.complete;
                for (phase, elapsed_us) in [
                    ("etw-session-stop", timing.session_stop_us),
                    ("etw-consumer-close", timing.consumer_close_us),
                    ("etw-consumer-join", timing.consumer_join_us),
                ] {
                    self.release_timings
                        .push(ReleasePhaseTiming { phase, elapsed_us });
                }
                self.release_timings.push(ReleasePhaseTiming {
                    phase: "etw-stop",
                    elapsed_us: elapsed_us(started),
                });
            }
            if let Some(forwarder) = self.forwarder.take() {
                let started = std::time::Instant::now();
                let _ = forwarder.join();
                self.release_timings.push(ReleasePhaseTiming {
                    phase: "event-forwarder-join",
                    elapsed_us: elapsed_us(started),
                });
            }
            // WatcherLost is expected after our deliberate stop.
            while let Ok(message) = self.receiver.try_recv() {
                if let DriverMsg::Proc(event) = message {
                    evidence.observe(&event);
                }
            }
            if let Some(capture) = &self.packet_capture {
                publish_managed_bindings(&capture.session, evidence, &capture.publisher);
            }
        }
        #[cfg(not(all(feature = "etw", windows)))]
        let _ = evidence;
    }

    /// Finalize the single packet pipeline only after route-owner release.
    /// Return the final owner-unknown admission count alongside the report so
    /// the managed manifest cannot mistake it for proven target traffic.
    pub fn finish_packet_capture(
        &mut self,
        emitter: &mut Emitter,
    ) -> Option<(PipelineReport, u64)> {
        #[cfg(all(feature = "etw", windows))]
        {
            let lease = self.packet_capture.take()?;
            lease.stop.stop();
            let started = std::time::Instant::now();
            let report = lease
                .handle
                .join()
                .expect("the packet pipeline did not panic");
            let mut filter_cursor = lease.filter_cursor;
            FilterNarration::emit_filter_observations(&lease.live, &mut filter_cursor, emitter);
            self.release_timings.push(ReleasePhaseTiming {
                phase: "packet-pipeline-join",
                elapsed_us: elapsed_us(started),
            });
            if let Some(forwarder) = lease.packet_forward {
                let started = std::time::Instant::now();
                let _ = forwarder.join();
                self.release_timings.push(ReleasePhaseTiming {
                    phase: "packet-forwarder-join",
                    elapsed_us: elapsed_us(started),
                });
            }
            emit_stream_reports(&lease.stream_reports, emitter);
            emit_ring_report(&lease.ring_evicted, emitter);
            emit_source_stats_unavailable(&report, &lease.live, emitter);
            emit_pipeline_diagnostics(&lease.live, emitter);
            emit_packet_trace(&lease.live, emitter);
            emit_owner_trace(lease.owner_trace.as_deref(), emitter);
            emitter.summary(&build_summary(
                lease.acquired,
                &lease.session,
                &report.stats,
                Some(&lease.gate),
                !report.sink_failures.is_empty(),
            ));
            Some((report, lease.gate.scope_unresolved_admitted()))
        }
        #[cfg(not(all(feature = "etw", windows)))]
        {
            let _ = emitter;
            None
        }
    }
}

impl Drop for ProcessReleaseWatch {
    fn drop(&mut self) {
        #[cfg(all(feature = "etw", windows))]
        if let Some(lease) = self.packet_capture.take() {
            lease.stop.stop();
            let _ = lease.handle.join();
            if let Some(forwarder) = lease.packet_forward {
                let _ = forwarder.join();
            }
        }
    }
}

fn verify_existing_platform_root(
    platform: &fragcap::managed_launch::PlatformClientLaunch,
) -> Result<(), CliError> {
    let fragcap::managed_launch::PlatformRootMode::Existing { pid, created_ns } =
        platform.root_mode()
    else {
        return Ok(());
    };
    let identity = fragcap::managed_shutdown::ProcessIdentity::observe(pid)
        .map_err(|error| CliError::failure(format!("cannot query existing platform: {error}")))?;
    let current = fragcap::managed_shutdown::ProcessIdentity::current().map_err(|error| {
        CliError::failure(format!(
            "cannot verify current account and session: {error}"
        ))
    })?;
    if identity.created_unix_nanos() != created_ns
        || !identity.same_user_session(&current)
        || !identity
            .path
            .to_string_lossy()
            .eq_ignore_ascii_case(&platform.root().executable().to_string_lossy())
        || identity.exited().unwrap_or(true)
    {
        return Err(CliError::failure(
            "existing platform identity changed or exited",
        ));
    }
    Ok(())
}

/// Run a capture to completion and report its outcome.
///
/// The single entry both `capture` and `extcap` reach, once each has resolved or
/// synthesized a profile and built the effective configuration. The armed
/// session and the operator-facing preamble are shared; the event source then
/// decides which driver runs. An offline timeline drives the deterministic
/// two-phase path; a live ETW stream drives the streaming merged-channel path.
#[allow(clippy::too_many_arguments)]
pub fn capture(
    profile: Profile,
    config: &EffectiveConfig,
    mut components: CaptureComponents,
    emitter: &mut Emitter,
    interrupt: &AtomicBool,
    fire_interrupt: bool,
    allowed_roles: Option<Vec<String>>,
    sink_failure_is_clean: bool,
    timing: Option<&mut CaptureTiming>,
) -> Result<CaptureOutcome, CliError> {
    let mut session_config = config.session_config();
    session_config.managed_client_handoff =
        config.launch.is_some() && !config.shutdown_scope.is_empty();
    if session_config.managed_client_handoff {
        session_config.exact_stage_ownership = true;
    }
    let mut session = CaptureSession::new_scoped(profile, session_config, allowed_roles);
    if let Some(fragcap::managed_launch::ManagedLaunch::Platform(platform)) = &config.launch {
        session.require_owned_platform_root(&platform.root().executable().to_string_lossy());
        if let fragcap::managed_launch::PlatformRootMode::Existing { pid, created_ns } =
            platform.root_mode()
        {
            verify_existing_platform_root(platform)?;
            let created = i64::try_from(created_ns)
                .map_err(|_| CliError::failure("existing platform creation time is invalid"))?;
            session.arm_existing_platform_root(pid, Timestamp::from_nanos(created));
        }
        if platform.direct_alternate().is_some()
            || matches!(
                platform.root_mode(),
                fragcap::managed_launch::PlatformRootMode::Existing { .. }
            )
        {
            let current =
                fragcap::managed_shutdown::ProcessIdentity::current().map_err(|error| {
                    CliError::failure(format!(
                        "cannot verify current account and session: {error}"
                    ))
                })?;
            for record in &components.startup_snapshot {
                if platform.stages().iter().any(|stage| {
                    stage.is_terminal()
                        && record
                            .image
                            .rsplit(['\\', '/'])
                            .next()
                            .is_some_and(|image| {
                                image.eq_ignore_ascii_case(&stage.image_name().to_string_lossy())
                            })
                }) {
                    if let Ok(candidate) =
                        fragcap::managed_shutdown::ProcessIdentity::observe(record.pid)
                    {
                        if candidate.same_user_session(&current)
                            && platform.stages().iter().any(|stage| {
                                stage.is_terminal()
                                    && candidate
                                        .path
                                        .to_string_lossy()
                                        .eq_ignore_ascii_case(&stage.executable().to_string_lossy())
                            })
                            && !candidate.exited().unwrap_or(true)
                        {
                            return Err(CliError::failure("final game was already running before the associated platform dispatch"));
                        }
                    }
                }
            }
        }
    }
    session.attach(ARMED_AT);
    let mut process_evidence = CaptureProcessEvidence {
        startup_snapshot: components.startup_snapshot.clone(),
        snapshot_at: components.snapshot_at,
        shutdown_scope: config.shutdown_scope.clone(),
        ..CaptureProcessEvidence::default()
    };

    // Attach-to-running (section 15.7): fold the startup snapshot the watcher took
    // at arm, so a target already running when the session armed acquires now,
    // without a later start event. Empty when no watcher took one, which makes
    // this a no-op and keeps a run with no already-running target byte-identical.
    if !components.startup_snapshot.is_empty() {
        session.apply_snapshot(
            &components.startup_snapshot,
            components.snapshot_at.unwrap_or(ARMED_AT),
        );
        for (pid, role, stage) in session.role_bindings() {
            process_evidence.observe_stage(
                StageTransition {
                    kind: StageTransitionKind::Matched,
                    pid,
                    role: role.map_or_else(String::new, |value| value.to_string()),
                    stage: stage.map(|value| value.as_str().to_string()),
                    at: components.snapshot_at.unwrap_or(ARMED_AT),
                },
                true,
            );
        }
    }

    let interface_names = config.interface_names();
    emitter.event(&Event::SessionArmed {
        interfaces: interface_names.clone(),
    });
    emitter.progress(&format!("session armed on {}", interface_names.join(", ")));

    // Since slice S064 the roles claim is true of what the file contains, not
    // only of which stages trigger acquisition: under the target scope the write
    // gate consults the same role set. It said `(enforced)` before that was true
    // of retention, which is the kind of claim P-9 exists to stop (issue #184).
    // The word is now attached to the scope, which is what actually enforces.
    let roles = config
        .roles
        .as_ref()
        .map(|r| r.join(","))
        .unwrap_or_else(|| "all".to_string());
    let scope = match config.scope {
        CaptureScope::Target => "target",
        CaptureScope::All => "all",
    };
    emitter.progress(&format!(
        "scope: writing {} traffic, direction {}, roles {}, loopback {}",
        scope,
        config.direction.as_str(),
        roles,
        config.loopback
    ));

    // The event source decides the driver. Taking it out by replacement leaves
    // the rest of the components (sources, stamper, publisher) in place for the
    // chosen driver to consume.
    let events = std::mem::replace(&mut components.events, EventStream::Prerecorded(Vec::new()));
    match events {
        EventStream::Prerecorded(events) => {
            let result = capture_prerecorded(
                session,
                config,
                components,
                events,
                emitter,
                interrupt,
                fire_interrupt,
                sink_failure_is_clean,
                &mut process_evidence,
            );
            if let (Some(timing), Ok(outcome)) = (timing, &result) {
                timing.record_outcome(outcome);
            }
            result
        }
        #[cfg(all(feature = "etw", windows))]
        EventStream::Live(rx) => capture_live(
            session,
            config,
            components,
            rx,
            emitter,
            interrupt,
            fire_interrupt,
            sink_failure_is_clean,
            &mut process_evidence,
            timing,
        ),
    }
}

/// Decide the run's exit from whether a sink failed.
///
/// A run that ended with no sink failure is a success. An unrecoverable sink
/// failure normally ends the run at `Exit::FAILURE` (specification FR-005a). For
/// an extcap capture, though, the single sink is the analyzer's FIFO and the
/// analyst closing it is the defined clean stop, so `sink_failure_is_clean`
/// reinterprets that end as a success while the summary still carries the loss
/// accounting (constitution P-4). The FIFO is opened before capture starts (a bad
/// path fails at assembly), so a mid-capture failure is a consumer disconnect
/// rather than a broken destination.
fn final_exit(
    had_sink_failure: bool,
    sink_failure_is_clean: bool,
    stop_reason: Option<StopReason>,
) -> Exit {
    if matches!(
        stop_reason,
        Some(
            StopReason::AcquisitionTimeout
                | StopReason::HandoffIncomplete
                | StopReason::AmbiguousStageMatch
                | StopReason::PlatformExitedBeforeClient
                | StopReason::EscapedPlatformClient
                | StopReason::PlatformDispatchFailed
                | StopReason::PlatformStartFailed
                | StopReason::ProcessWatcherLost
        )
    ) {
        return Exit::new(1);
    }
    if !had_sink_failure || sink_failure_is_clean {
        Exit::SUCCESS
    } else {
        Exit::FAILURE
    }
}

fn process_terminal_state(stop_reason: Option<StopReason>) -> &'static str {
    match stop_reason {
        Some(StopReason::Interrupt) => "partial",
        Some(
            StopReason::AcquisitionTimeout
            | StopReason::HandoffIncomplete
            | StopReason::AmbiguousStageMatch
            | StopReason::PlatformExitedBeforeClient
            | StopReason::EscapedPlatformClient
            | StopReason::PlatformDispatchFailed
            | StopReason::PlatformStartFailed
            | StopReason::ProcessWatcherLost,
        ) => "failed",
        _ => "complete",
    }
}

/// The offline, deterministic two-phase driver.
///
/// Acquisition folds the pre-collected timeline until a terminal stage matches,
/// then the pipeline starts and the remaining events are folded during capture,
/// interleaved with the tee's packets by timestamp. This is the path every
/// tier-1 test and every committed golden exercises; its observable behavior is
/// unchanged from before the live path existed.
#[allow(clippy::too_many_arguments)]
fn capture_prerecorded(
    mut session: CaptureSession,
    config: &EffectiveConfig,
    mut components: CaptureComponents,
    events: Vec<ProcessEvent>,
    emitter: &mut Emitter,
    interrupt: &AtomicBool,
    fire_interrupt: bool,
    sink_failure_is_clean: bool,
    process_evidence: &mut CaptureProcessEvidence,
) -> Result<CaptureOutcome, CliError> {
    // The pid to role map, so a new binding is detected as a match and an exit
    // of a bound pid is detected as a stage exit.
    let mut bound: HashMap<u32, String> = session
        .role_binding_intervals()
        .into_iter()
        .filter(|binding| binding.exited.is_none())
        .filter_map(|binding| binding.role.map(|role| (binding.pid, role.to_string())))
        .collect();
    let publisher = components.publisher.clone();

    // Acquisition: fold events until a non-service stage acquires the target.
    let mut cursor = 0usize;
    while cursor < events.len() && !session.acquired() {
        let event = events[cursor].clone();
        cursor += 1;
        apply_event(event, &mut session, &mut bound, emitter, process_evidence);
        publisher.publish_exact(session.role_binding_intervals());
    }

    let acquired = session.acquired();
    if !acquired {
        // No target was acquired. If an acquisition timeout was set, fire it so
        // the summary names it; either way the run captured nothing and exits 1.
        if let Some(timeout) = config.acquisition_timeout {
            session.on_tick(Timestamp::from_nanos(
                ARMED_AT.as_nanos() + timeout.as_nanos() as i64,
            ));
        }
        let summary = build_summary(false, &session, &CaptureStats::default(), None, false);
        emitter.summary(&summary);
        let mut outcome = CaptureOutcome::bare(Exit::FAILURE);
        outcome.stop_reason = session.stop_reason();
        process_evidence.terminal_state = "failed".to_string();
        process_evidence.stop_reason = session
            .stop_reason()
            .map(|reason| format!("{reason:?}").to_ascii_lowercase());
        outcome.process_evidence = process_evidence.clone();
        return Ok(outcome);
    }

    publisher.publish_exact(session.role_binding_intervals());
    // Drive an initial refresh so the count reflects the first real snapshot.
    // On the live socket-table path the pipeline control thread performs the
    // refreshes during the run, but it has not started yet at this point, so
    // without this the attributor still holds its empty initial publication and
    // the count would always be reported as zero (found in review of pull
    // request 24). Offline the scripted attributor reports it wants no refresh,
    // so this is a no-op and the count is unchanged.
    if let Some(s) = components.stamper.as_ref() {
        if s.wants_refresh() {
            let _ = s.refresh();
        }
    }
    // The count of endpoints actually narrowed to: the stamper reports only
    // endpoints owned by profiled processes (slice 015), not the full
    // socket-table set the inner attributor holds. Offline this is the scripted
    // set unchanged (those endpoints carry no owner and are kept); live it is
    // the profiled subset.
    let mut narration = FilterNarration::new(components.stamper.clone(), None, None);
    narration.announce_watching(emitter);
    narration.poll(emitter);

    // The events not consumed during acquisition, folded during capture.
    let mut pending: Vec<ProcessEvent> = events[cursor..].to_vec();

    // Build the gate and run the pipeline on its own thread. Offline is
    // two-phase: acquisition has already reached Capturing above, so the gate's
    // window is opened before the pipeline starts and it never sees a watch-time
    // packet. For an unbounded run the gate then admits every packet, a
    // pass-through that keeps the committed goldens byte-identical (slice 017,
    // decision D-6).
    let (tx, rx) = mpsc::channel::<(u32, Timestamp)>();
    let (gate, gate_handle) = SessionGate::new_replay(&config.session_config(), tx);
    components.sources = std::mem::take(&mut components.sources)
        .into_iter()
        .map(|binding| {
            fragcap::core::SourceBinding::new(
                binding.id,
                gate_handle.wrap_replay_source(binding.source),
                binding.addrs,
            )
        })
        .collect();
    // Offline is two-phase: acquisition is already complete, so the window admits
    // every replayed frame from the earliest instant and there is no watch-time
    // frame; the bound alone does the bounding.
    gate_handle.open_from(Timestamp::from_nanos(i64::MIN));
    // A zero volume bound is met before any packet is retained, so no on_packet
    // fires it; stop for it now so the reason is volume-reached (review of PR #26).
    if zero_volume_bound(config) {
        session.on_volume_reached();
    }
    // The offline driver has no long-silence problem to solve (research R-1)
    // and does not read the live counters.
    let (handle, stop, stream_reports, ring_evicted, _live) =
        spawn_pipeline(config, &mut components, gate)?;

    drive(
        &rx,
        &mut session,
        &mut bound,
        &mut pending,
        &publisher,
        emitter,
        interrupt,
        &stop,
        &mut narration,
        process_evidence,
    );

    let report: PipelineReport = handle.join().expect("the pipeline thread did not panic");
    emit_stream_reports(&stream_reports, emitter);
    emit_ring_report(&ring_evicted, emitter);

    // A replay source can outrun the tee driver. The write gate has already
    // excluded packets beyond its virtual deadline; fold only earlier process
    // evidence before deciding the corresponding session stop cause.
    let replay_deadline = gate_handle.replay_deadline_at();
    let replay_tick = replay_deadline.and_then(|_| {
        config.duration.map(|duration| {
            Timestamp::from_nanos(i64::try_from(duration.as_nanos()).unwrap_or(i64::MAX))
        })
    });
    for event in pending {
        if let Some(tick) = replay_tick
            .filter(|_| replay_deadline.is_some_and(|at| event.at().as_nanos() > at.as_nanos()))
        {
            if is_active(&session) {
                session.on_tick(tick);
            }
        }
        apply_event(event, &mut session, &mut bound, emitter, process_evidence);
        publisher.publish_exact(session.role_binding_intervals());
    }
    if let Some(tick) = replay_tick.filter(|_| is_active(&session)) {
        session.on_tick(tick);
    }

    // An interrupt fired for the whole run is a clean stop once everything has
    // been captured (specification FR-005).
    if (fire_interrupt || interrupt.load(Ordering::Relaxed)) && is_active(&session) {
        session.on_interrupt();
    }
    session.finalize();

    let summary = build_summary(
        true,
        &session,
        &report.stats,
        Some(&gate_handle),
        !report.sink_failures.is_empty(),
    );
    emitter.summary(&summary);

    // An unrecoverable sink failure ended the run; the output may be partial
    // (specification FR-005a). Not a usage error. For an extcap capture, the
    // analyzer closing its FIFO is the defined clean stop, so that end is a
    // success (the summary still carries the accounting).
    process_evidence.terminal_state = process_terminal_state(summary.stop_reason).to_string();
    process_evidence.stop_reason = summary
        .stop_reason
        .map(|reason| format!("{reason:?}").to_ascii_lowercase());
    process_evidence.watcher_ended = summary.stop_reason == Some(StopReason::ProcessWatcherLost);
    Ok(CaptureOutcome {
        exit: final_exit(
            !report.sink_failures.is_empty(),
            sink_failure_is_clean,
            summary.stop_reason,
        ),
        observed_holder: report.stats.dominant_holder(),
        stop_reason: summary.stop_reason,
        process_evidence: process_evidence.clone(),
        process_release_watch: None,
        retained_packets: summary.retained,
        capture_prepare_elapsed: None,
        acquisition_elapsed: None,
        observation_elapsed: None,
        capture_return_elapsed: None,
    })
}

/// Build the sinks, attach the write gate, and spawn the pipeline on its own
/// thread. Shared by both drivers so the two construct the output path
/// identically and the offline bytes cannot drift from the live ones.
///
/// The gate is the synchronous authority for what reaches the sinks: the output
/// loop consults it before the fan-out (slice 017). It forwards each admitted
/// packet's length and instant to the driver over the gate's own channel, which
/// is what feeds `CaptureSession::on_packet` so `VolumeReached` and the duration
/// bound still fire in the session.
/// What [`spawn_pipeline`] hands back: the pipeline thread's join handle, its stop
/// handle, the streaming sinks' per-consumer report handles, the ring sink's
/// eviction counter (present only in ring mode), and a live-readable clone of
/// the pipeline's `sink_dropped`/holder-tally/`buffer_dropped` counters (slice
/// S069), safe to read while the pipeline thread is still running.
type SpawnedPipeline = (
    std::thread::JoinHandle<PipelineReport>,
    StopHandle,
    Vec<assemble::StreamReports>,
    Option<Arc<AtomicU64>>,
    LiveStats,
);

fn spawn_pipeline(
    config: &EffectiveConfig,
    components: &mut CaptureComponents,
    gate: SessionGate,
) -> Result<SpawnedPipeline, CliError> {
    let built = assemble::build_sinks(config, &components.interfaces)?;
    let stamper = components
        .stamper
        .take()
        .expect("the stamper is taken exactly once");

    // Managed capture reserves 258 maximum-sized packet payloads for the
    // deferred lane, ready head, and writer head. The shared queue may hold
    // 33,423,618 more payload bytes, so all pending payload stays within
    // 48 MiB at Npcap's 65,535-byte snap length, even at its 1,024-packet cap.
    let ordinary_broad = config.scope == CaptureScope::Target && config.shutdown_scope.is_empty();
    let pipeline_config = if ordinary_broad {
        // Broad driver admission includes unrelated machine traffic until the
        // process gate runs. Bound that queue independently of packet count.
        PipelineConfig {
            capacity: 4_096,
            ..PipelineConfig::default()
        }
    } else if config.shutdown_scope.is_empty() {
        PipelineConfig::default()
    } else {
        PipelineConfig {
            capacity: 1_024,
            ..PipelineConfig::default()
        }
    };
    let tcp_sender_stamper = ordinary_broad.then(|| stamper.clone());
    let mut pipeline = Pipeline::new(
        std::mem::take(&mut components.sources),
        Box::new(stamper),
        pipeline_config,
    )?;
    // Internal, exact-port packet-path diagnosis is off in ordinary sessions.
    // The bounded trace stores frame digests and decisions, never payloads.
    if let Some(port) = std::env::var("FRAGCAP_PACKET_TRACE_PORT")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|port| *port != 0)
    {
        pipeline.enable_packet_trace(port);
    }
    if !config.shutdown_scope.is_empty() {
        pipeline.set_pending_payload_budget(33_423_618);
    }
    if ordinary_broad {
        pipeline.set_pending_payload_budget(67_108_864);
        pipeline.set_filter_admission_mode(fragcap::FilterAdmissionMode::BroadIp);
        let sender = tcp_sender_stamper.expect("ordinary target has sender stamper");
        pipeline
            .set_tcp_sender_attributor(Arc::new(move |packet| sender.resolve_tcp_sender(packet)));
    }
    components.configure_pipeline_filters(&mut pipeline);
    #[cfg(all(windows, feature = "direct-route"))]
    if let Some(context) = components.inspection_context.clone() {
        pipeline.set_packet_attributor(Arc::new(move |packet| {
            context.attest_direct_original(packet)
        }));
    }
    if let Some(registry) = components.flow_registry.take() {
        pipeline.set_flow_registry(registry);
    }
    pipeline.set_write_gate(Arc::new(gate));
    for sink in built.sinks {
        pipeline.add_sink(sink);
    }
    let stop = pipeline.stop_handle();
    // Taken before the pipeline moves into the spawned thread: `live_stats()`
    // only needs `&self`, and `run(self)` below consumes it by value.
    let live = pipeline.live_stats();
    let handle = std::thread::spawn(move || pipeline.run());
    Ok((handle, stop, built.stream_reports, built.ring_evicted, live))
}

/// Surface each streaming consumer's per-consumer accounting after the run, so
/// a dropped or disconnected consumer is reported (specification 14.4, P-4).
/// The streaming sink owns these counters, distinct from the capture-wide
/// `sink_dropped`.
fn emit_stream_reports(reports: &[assemble::StreamReports], emitter: &mut Emitter) {
    for stream in reports {
        let consumers = stream.handle.lock().expect("reports mutex not poisoned");
        for consumer in consumers.iter() {
            // A structured event so a `--json` consumer sees the per-consumer
            // loss, and a progress line for the human summary. `progress` is a
            // no-op in JSON mode and `event` a no-op in human mode, so exactly
            // one shape is emitted.
            emitter.event(&Event::StreamConsumer {
                transport: stream.transport.clone(),
                id: consumer.id.clone(),
                written: consumer.written,
                dropped: consumer.dropped,
                reason: consumer.reason.as_str().to_string(),
            });
            emitter.progress(&format!(
                "stream {} consumer {}: {} written, {} dropped, {}",
                stream.transport,
                consumer.id,
                consumer.written,
                consumer.dropped,
                consumer.reason.as_str()
            ));
        }
    }
}

/// Report missing final source statistics against the selected source inventory.
/// A missing row never means the driver measured zero loss.
#[cfg(all(feature = "etw", windows))]
fn emit_source_stats_unavailable(report: &PipelineReport, live: &LiveStats, emitter: &mut Emitter) {
    let interfaces: Vec<String> = live
        .selected_sources()
        .into_iter()
        .filter(|id| report.stats.source_for(*id).is_none())
        .map(|id| id.to_string())
        .collect();
    if interfaces.is_empty() {
        return;
    }
    let errors = live
        .source_stats_failures()
        .into_iter()
        .map(|failure| (failure.interface.to_string(), failure.detail))
        .collect();
    emitter.event(&Event::SourceStatsUnavailable {
        interfaces: interfaces.clone(),
        errors,
    });
    emitter.warn(&format!(
        "capture source packet-loss statistics unavailable for {}; zero driver loss cannot be inferred",
        interfaces.join(", ")
    ));
}

#[cfg(all(feature = "etw", windows))]
fn emit_pipeline_diagnostics(live: &LiveStats, emitter: &mut Emitter) {
    emitter.event(&Event::CapturePipelineDiagnostics {
        queue: live.queue_snapshot(),
        stages: live.stage_timing(),
    });
}

#[cfg(all(feature = "etw", windows))]
fn emit_packet_trace(live: &LiveStats, emitter: &mut Emitter) {
    let Some(snapshot) = live.packet_trace() else {
        return;
    };
    let retained = snapshot.records.len();
    for record in snapshot.records {
        emitter.event(&Event::CapturePacketTrace { record });
    }
    emitter.event(&Event::CapturePacketTraceSummary {
        retained,
        omitted: snapshot.omitted,
    });
}

#[cfg(all(feature = "etw", windows))]
fn emit_owner_trace(trace: Option<&fragcap::attr::OwnerTrace>, emitter: &mut Emitter) {
    let Some(trace) = trace else {
        return;
    };
    let read = trace.read();
    for refresh in &read.refreshes {
        emitter.event(&Event::CaptureOwnerRefresh {
            port: read.port,
            taken_at_ns: refresh.taken_at.as_nanos(),
            live_rows: refresh.live_rows.len(),
            retained_rows: refresh.retained_rows.len(),
            live_omitted: refresh.live_omitted,
            retained_omitted: refresh.retained_omitted,
        });
        for row in &refresh.live_rows {
            emitter.event(&Event::CaptureOwnerRow {
                taken_at_ns: refresh.taken_at.as_nanos(),
                source: "live",
                row: *row,
            });
        }
        for row in &refresh.retained_rows {
            emitter.event(&Event::CaptureOwnerRow {
                taken_at_ns: refresh.taken_at.as_nanos(),
                source: "retained",
                row: *row,
            });
        }
    }
    for record in &read.tcp_states {
        emitter.event(&Event::CaptureOwnerTcpState { record: *record });
    }
    for record in &read.resolutions {
        emitter.event(&Event::CaptureOwnerResolution { record: *record });
    }
    emitter.event(&Event::CaptureOwnerTraceSummary {
        port: read.port,
        refreshes: read.refreshes.len(),
        refresh_omitted: read.refresh_omitted,
        resolutions: read.resolutions.len(),
        resolution_omitted: read.resolution_omitted,
        tcp_states: read.tcp_states.len(),
        tcp_states_omitted: read.tcp_states_omitted,
    });
}

/// Mark only the ordinary Capture shutdown boundaries. These events are
/// sparse, so they remain useful when the product is stopped before its final
/// summary and add no work to packet handling.
#[cfg(all(feature = "etw", windows))]
fn emit_capture_shutdown_phase(
    emitter: &mut Emitter,
    return_started: std::time::Instant,
    phase: &'static str,
) {
    emit_capture_shutdown_control_phase(emitter, return_started, phase, None);
}

#[cfg(all(feature = "etw", windows))]
fn emit_capture_shutdown_control_phase(
    emitter: &mut Emitter,
    return_started: std::time::Instant,
    phase: &'static str,
    code: Option<u32>,
) {
    emitter.event(&Event::CaptureShutdownPhase {
        phase,
        elapsed_us: u64::try_from(return_started.elapsed().as_micros()).unwrap_or(u64::MAX),
        code,
    });
}

/// Surface the ring sink's eviction count after the run, so a ring capture that
/// rolled its window reports how many packets it dropped from the tail rather than
/// reporting zero loss (specification section 7.2, constitution P-4). The ring
/// sink owns this counter, distinct from the capture-wide `sink_dropped`: an
/// eviction is the operator's declared window scope, not a capture loss, but it is
/// still surfaced so the omission is never silent. `None` outside ring mode.
fn emit_ring_report(evicted: &Option<Arc<AtomicU64>>, emitter: &mut Emitter) {
    if let Some(handle) = evicted {
        let evicted = handle.load(Ordering::Relaxed);
        // A structured event for a `--json` consumer and a progress line for the
        // human summary; exactly one shape is emitted (the other call is a no-op
        // for the active output mode).
        emitter.event(&Event::RingEvicted { evicted });
        emitter.progress(&format!(
            "ring mode: {evicted} packet(s) evicted from the rolling window"
        ));
    }
}

/// The driver loop over the tee's packets, interleaving the pending events by
/// timestamp and honoring the interrupt flag.
#[allow(clippy::too_many_arguments)]
fn drive(
    rx: &Receiver<(u32, Timestamp)>,
    session: &mut CaptureSession,
    bound: &mut HashMap<u32, String>,
    pending: &mut Vec<ProcessEvent>,
    publisher: &BindingPublisher,
    emitter: &mut Emitter,
    interrupt: &AtomicBool,
    stop: &StopHandle,
    narration: &mut FilterNarration,
    process_evidence: &mut CaptureProcessEvidence,
) {
    let mut folded = 0usize;
    let mut replay_clock = ReplayClock::default();
    while let Ok((len, ts)) = rx.recv() {
        while folded < pending.len() && pending[folded].at().as_nanos() <= ts.as_nanos() {
            let event = pending[folded].clone();
            folded += 1;
            apply_event(event, session, bound, emitter, process_evidence);
            publisher.publish_exact(session.role_binding_intervals());
        }
        session.on_packet(len);
        // Packet and process instants above are absolute evidence. A deadline
        // tick is elapsed replay time, never a Unix epoch value (#484).
        session.on_tick(replay_clock.advance(ts));
        // Report the narrowing from the transition, not from a sample taken at
        // acquisition. Rate-limited inside `poll`.
        narration.poll(emitter);
        if interrupt.load(Ordering::Relaxed) && is_active(session) {
            session.on_interrupt();
        }
        if !is_active(session) {
            stop.stop();
        }
    }
    // Leave the unfolded events for the post-run drain.
    pending.drain(0..folded);
}

/// Map replay packet instants onto a nondecreasing arm-relative clock.
///
/// Offline acquisition occurs before the replay source runs, so its first
/// packet is the replay clock's zero. Absolute packet timestamps remain intact
/// for process ordering, gate windows, pcapng, and correlation.
#[derive(Default)]
struct ReplayClock {
    first: Option<i64>,
    elapsed: i64,
}

impl ReplayClock {
    fn advance(&mut self, packet_at: Timestamp) -> Timestamp {
        let first = *self.first.get_or_insert(packet_at.as_nanos());
        let delta = (i128::from(packet_at.as_nanos()) - i128::from(first))
            .clamp(0, i128::from(i64::MAX)) as i64;
        self.elapsed = self.elapsed.max(delta);
        Timestamp::from_nanos(ARMED_AT.as_nanos().saturating_add(self.elapsed))
    }
}

/// A message on the live driver's merged channel.
///
/// A live capture has no pre-collected timeline to read ahead through, and its
/// packets and its process events arrive on two independent channels. Merging
/// them into one totally ordered stream is what lets the driver stop on a
/// terminal-stage exit even while no further packets arrive: the exit is a
/// `Proc` message that reaches the driver regardless of the packet path.
#[cfg(all(feature = "etw", windows))]
enum DriverMsg {
    /// A packet the pipeline retained, by length and observed instant.
    Packet(u32, Timestamp),
    /// A process start or exit the ETW watcher observed.
    Proc(ProcessEvent),
    /// The ETW watcher ended, so process ownership can no longer be maintained.
    WatcherLost,
}

/// One-shot authority gate for the title dispatch of an owned platform launch.
///
/// The retained title action is authorized only after the watcher has bound the
/// exact process created for the platform root to the `platform` role. Repeated
/// snapshots cannot authorize a second dispatch.
#[derive(Default)]
#[cfg(any(test, all(feature = "etw", windows)))]
struct PlatformDispatchGate {
    root_pid: Option<u32>,
    issued: bool,
}

#[cfg(any(test, all(feature = "etw", windows)))]
type RoleBinding = (u32, Option<Arc<str>>, Option<fragcap::StageId>);

#[cfg(any(test, all(feature = "etw", windows)))]
impl PlatformDispatchGate {
    fn arm(&mut self, root_pid: Option<u32>) {
        self.root_pid = root_pid;
    }

    fn observe(&mut self, bindings: &[RoleBinding]) -> bool {
        if self.issued {
            return false;
        }
        let Some(root_pid) = self.root_pid else {
            return false;
        };
        if bindings.iter().any(|(pid, role, _)| {
            *pid == root_pid && role.as_deref().is_some_and(|role| role == "platform")
        }) {
            self.issued = true;
            return true;
        }
        false
    }
}

#[cfg(all(feature = "etw", windows))]
fn dispatch_prepared_platform(
    config: &EffectiveConfig,
    session: &mut CaptureSession,
    emitter: &mut Emitter,
) {
    if let Some(fragcap::managed_launch::ManagedLaunch::Platform(platform)) = &config.launch {
        if let Err(error) = verify_existing_platform_root(platform) {
            emitter.progress(&format!("platform title dispatch withheld: {error}"));
            session.on_platform_dispatch_failure();
            return;
        }
        let client_image = platform
            .stages()
            .iter()
            .find(|stage| stage.is_terminal())
            .map(|stage| stage.image_name().to_string_lossy().into_owned());
        let current = crate::commands::deep_capture::process_image_snapshot();
        match (client_image, current) {
            (Some(client), Ok(images))
                if images
                    .iter()
                    .any(|image| image.eq_ignore_ascii_case(&client)) =>
            {
                emitter.progress("platform title dispatch withheld because a game-image process is already running");
                session.on_platform_dispatch_failure();
                return;
            }
            (Some(_), Ok(_)) => {}
            _ => {
                emitter.progress("platform title dispatch withheld because current game process state is unavailable");
                session.on_platform_dispatch_failure();
                return;
            }
        }
        if let Err(error) = platform.dispatch_title() {
            emitter.progress(&format!("platform title dispatch failed: {error}"));
            session.on_platform_dispatch_failure();
        }
    }
}

/// The live, streaming driver. Distinct from the offline two-phase path because
/// a live stream has no end the driver can read ahead to.
///
/// Acquisition folds live process events until a terminal stage matches or the
/// acquisition timeout elapses in real time. Capture then builds the same
/// pipeline the offline path does, merges the tee's packets and the live events
/// into one channel, and folds them in arrival order, honoring the interrupt and
/// the session's own bounds. When the session leaves an active state, the
/// pipeline is stopped and the run finalizes exactly as offline.
#[cfg(all(feature = "etw", windows))]
#[allow(clippy::too_many_arguments)]
fn capture_live(
    mut session: CaptureSession,
    config: &EffectiveConfig,
    mut components: CaptureComponents,
    rx: Receiver<ProcessEvent>,
    emitter: &mut Emitter,
    interrupt: &AtomicBool,
    fire_interrupt: bool,
    sink_failure_is_clean: bool,
    process_evidence: &mut CaptureProcessEvidence,
    timing: Option<&mut CaptureTiming>,
) -> Result<CaptureOutcome, CliError> {
    use std::time::{Duration, Instant};

    let inspection_context = components.inspection_context.clone();
    if let Some(watcher) = components.watcher.as_ref() {
        process_evidence.watcher_report = Some(watcher.report());
        if let Some(code) = watcher.network_enable_error_code() {
            emitter.warn(&format!(
                "network event owner proof unavailable (Windows error {code}); capture continues with counted unresolved ownership"
            ));
        }
    }
    if let Some(context) = &inspection_context {
        context.record_live_process_evidence(process_evidence);
    }

    let mut bound: HashMap<u32, String> = HashMap::new();
    // Image names by pid, for the live status display's header line (slice
    // S069). `apply_event`'s own `bound` map carries only the role, since
    // that is all its two existing callers (`drive` and `drive_live`) ever
    // needed; this is a second, `capture_live`-local map so `drive`
    // (research R-1: not touched by this slice) keeps its existing type.
    let mut bound_images: HashMap<u32, String> = HashMap::new();

    // Attach-to-running (Codex review of PR #196): `capture()` applied the
    // watcher's startup snapshot to `session` before this function was
    // called, so a target already running when the session armed may
    // already be `SessionState::Capturing` here, before the acquisition
    // loop below ever runs (that loop's first check breaks immediately when
    // the session is already capturing). That loop is the only other place
    // `bound`/`bound_images` are populated, so without this seeding step the
    // live status display would show "waiting for a target" for the whole
    // of an attach-to-running run despite a target actively being captured.
    for binding in session.role_binding_intervals() {
        if binding.exited.is_none() {
            if let Some(role) = binding.role {
                bound.insert(binding.pid, role.to_string());
            }
        }
    }
    for record in &components.startup_snapshot {
        let image = record
            .image
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(&record.image)
            .to_string();
        if !image.is_empty() {
            bound_images.insert(record.pid, image);
        }
    }

    let publisher = components.publisher.clone();

    // Elapsed time is real and monotonic, converted onto the session clock from
    // ARMED_AT so the session's tick-driven bounds see wall time pass.
    let started = Instant::now();
    if config.launch.is_some() && !config.shutdown_scope.is_empty() {
        let wall_at_arm = wall_timestamp().ok_or_else(|| {
            CliError::failure("system wall clock is unavailable for managed observation timing")
        })?;
        session.set_event_clock_origin(wall_at_arm);
    }
    let tick = Duration::from_millis(200);

    // Run from arm (slice 017, C2). The live capture handle is open from arm, so
    // the pipeline is spawned before acquisition and its pre-acquisition frames
    // are read. The gate starts in its Watching window, so those frames are
    // discarded and counted rather than never observed. Keep an endpoint reader
    // clone of the stamper, since the stamper itself is moved into the pipeline
    // here and the filter-narrowed count is read after acquisition.
    let (tee_tx, tee_rx) = mpsc::channel::<(u32, Timestamp)>();
    #[cfg(all(windows, feature = "direct-route"))]
    let direct_original_proof = components
        .inspection_context
        .as_ref()
        .is_some_and(|context| context.direct_original_attestation_active());
    #[cfg(not(all(windows, feature = "direct-route")))]
    let direct_original_proof = false;
    let (gate, gate_handle) = if config.shutdown_scope.is_empty() {
        SessionGate::new_capture_with_pending(&config.session_config(), tee_tx)
    } else {
        SessionGate::new_managed_scoped_with_direct_original(
            &config.session_config(),
            tee_tx,
            publisher.clone(),
            config.retained_packet_roles.clone(),
            direct_original_proof,
        )
    };
    let stamper_reader = components.stamper.clone();
    let refresh_schedule = components.refresh_schedule.clone();
    let owner_trace = components.owner_trace.clone();
    let (handle, stop, stream_reports, ring_evicted, live) =
        spawn_pipeline(config, &mut components, gate)?;
    let mut platform_dispatch = PlatformDispatchGate::default();

    // Managed launch (S17, specification 16.4): the session is already Watching
    // (attached before this function) and the sinks are open (spawn_pipeline above),
    // so starting the title now means every process in its launch chain produces a
    // start event the acquisition loop below observes, including a launcher whose
    // whole lifetime is shorter than any poll interval. This is the tier-2 path and
    // is never asserted as run in CI.
    if let Some(request) = &config.launch {
        let description = match request {
            fragcap::managed_launch::ManagedLaunch::Steam(request) => {
                format!("{} through Steam", request.url)
            }
            fragcap::managed_launch::ManagedLaunch::Direct(request) => {
                request.executable().display().to_string()
            }
            fragcap::managed_launch::ManagedLaunch::Publisher(request) => format!(
                "{} through publisher chain",
                request.root().executable().display()
            ),
            fragcap::managed_launch::ManagedLaunch::Platform(request) => format!(
                "{} as an owned platform root",
                request.root().executable().display()
            ),
        };
        emitter.progress(&format!("launching {description}"));
        let launch_earliest = wall_timestamp();
        if !config.shutdown_scope.is_empty() {
            if let Some(at) = launch_earliest {
                gate_handle.open_from(at);
            }
        }
        let first_attempt =
            request.execute_with_shutdown_receipt(!config.shutdown_scope.is_empty());
        let launch_result = match (request, first_attempt) {
            (fragcap::managed_launch::ManagedLaunch::Platform(platform), Err(first_failure))
                if matches!(
                    platform.root_mode(),
                    fragcap::managed_launch::PlatformRootMode::Created
                ) && platform.direct_alternate().is_some() =>
            {
                let client = platform.direct_alternate().expect("alternate checked");
                let client_image = client
                    .executable()
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy();
                match crate::commands::deep_capture::process_image_snapshot() {
                    Ok(images)
                        if !images
                            .iter()
                            .any(|image| image.eq_ignore_ascii_case(&client_image)) =>
                    {
                        emitter.progress("cold platform root could not start; issuing the preauthorized direct client alternate");
                        platform.execute_direct_alternate(
                            !config.shutdown_scope.is_empty(),
                            &first_failure.to_string(),
                        )
                    }
                    Ok(_) => {
                        emitter.progress(
                            "direct alternate withheld because a game-image process is now present",
                        );
                        Err(first_failure)
                    }
                    Err(_) => {
                        emitter.progress("direct alternate withheld because current game process state is unavailable");
                        Err(first_failure)
                    }
                }
            }
            (_, result) => result,
        };
        match launch_result {
            Ok(receipt) => {
                let existing_platform = matches!(
                    request,
                    fragcap::managed_launch::ManagedLaunch::Platform(platform)
                        if matches!(platform.root_mode(), fragcap::managed_launch::PlatformRootMode::Existing { .. })
                );
                process_evidence.launch_pid = receipt.process_id();
                process_evidence.launch_identity = receipt.identity().cloned();
                process_evidence.existing_platform_root = existing_platform;
                process_evidence.direct_alternate_used = receipt.fallback_used();
                process_evidence.associated_root_failure =
                    receipt.first_failure().map(str::to_string);
                process_evidence.launch_earliest_at = if existing_platform {
                    receipt
                        .identity()
                        .and_then(|identity| i64::try_from(identity.created_unix_nanos()).ok())
                        .map(Timestamp::from_nanos)
                } else {
                    launch_earliest
                };
                let launch_latest = wall_timestamp();
                process_evidence.launch_at = if existing_platform {
                    process_evidence.launch_earliest_at
                } else {
                    launch_latest
                };
                // The exact managed-root receipt is available before ETW
                // publishes the start event. Let the direct route use that
                // generation proof for a cold client's first SYN.
                if let Some(context) = &inspection_context {
                    context.record_live_process_evidence(process_evidence);
                    #[cfg(feature = "direct-route")]
                    if receipt.fallback_used()
                        || matches!(request, fragcap::managed_launch::ManagedLaunch::Direct(_))
                    {
                        if let Some(pid) = receipt.process_id() {
                            context.record_direct_managed_root_pid(pid);
                        }
                    }
                }
                if receipt.fallback_used() {
                    if let (
                        Some(pid),
                        Some(earliest),
                        Some(latest),
                        fragcap::managed_launch::ManagedLaunch::Platform(platform),
                    ) = (
                        receipt.process_id(),
                        launch_earliest,
                        launch_latest,
                        request,
                    ) {
                        let alternate = platform
                            .direct_alternate()
                            .expect("fallback receipt has declared alternate");
                        session.arm_direct_alternate_root(
                            &alternate.executable().to_string_lossy(),
                            pid,
                            std::process::id(),
                            earliest,
                            latest,
                        );
                    }
                } else if matches!(request, fragcap::managed_launch::ManagedLaunch::Platform(_)) {
                    platform_dispatch.arm(receipt.process_id());
                    if !existing_platform {
                        if let (Some(pid), Some(earliest), Some(latest)) =
                            (receipt.process_id(), launch_earliest, launch_latest)
                        {
                            session.arm_owned_platform_root(
                                pid,
                                std::process::id(),
                                earliest,
                                latest,
                            );
                        }
                    }
                    if existing_platform && platform_dispatch.observe(&session.role_bindings()) {
                        dispatch_prepared_platform(config, &mut session, emitter);
                    }
                }
            }
            Err(e) => {
                let acquisition_elapsed = started.elapsed();
                let capture_return_started = Instant::now();
                // The pipeline is already running from arm. Stop and join it so the
                // sinks finalize and no output file is left unclosed, drop the watcher
                // to end the live receiver, and surface the run's loss accounting,
                // before returning the launch failure (Codex review of PR #31). The
                // window was never opened, so every frame read is a watch-time discard
                // already in the gate's tallies.
                stop.stop();
                let _ = components.watcher.take();
                let report: PipelineReport =
                    handle.join().expect("the pipeline thread did not panic");
                let mut filter_cursor = 0;
                FilterNarration::emit_filter_observations(&live, &mut filter_cursor, emitter);
                emit_stream_reports(&stream_reports, emitter);
                emit_ring_report(&ring_evicted, emitter);
                emit_source_stats_unavailable(&report, &live, emitter);
                emit_pipeline_diagnostics(&live, emitter);
                emit_packet_trace(&live, emitter);
                emit_owner_trace(owner_trace.as_deref(), emitter);
                if matches!(request, fragcap::managed_launch::ManagedLaunch::Platform(_)) {
                    session.on_platform_start_failure();
                }
                session.finalize();
                let summary = build_summary(
                    false,
                    &session,
                    &report.stats,
                    Some(&gate_handle),
                    !report.sink_failures.is_empty(),
                );
                emitter.summary(&summary);
                if let Some(timing) = timing {
                    timing.acquisition_elapsed = Some(acquisition_elapsed);
                    timing.capture_return_elapsed = Some(capture_return_started.elapsed());
                    timing.acquisition_status = Some("failed");
                    timing.capture_return_status = Some("completed");
                }
                return Err(CliError::failure(e.to_string()));
            }
        }
    }

    // Acquisition: fold live events until a terminal stage acquires the target,
    // or acquisition ends for another reason (the acquisition timeout, a
    // duration bound reached while still watching, an operator interrupt, the
    // watcher disconnecting, or the pipeline itself ending). The pipeline is
    // already running; watch-time frames are discarded and counted by the gate as
    // this loop turns. `acquired_at` records the capture instant of the acquiring
    // event, so the gate can classify a buffered pre-acquisition frame by its own
    // instant rather than by the window state at write time (review of PR #26).
    let mut acquired_at: Option<Timestamp> = None;
    loop {
        if stop_on_managed_volume_bound(
            &mut session,
            &gate_handle,
            !config.shutdown_scope.is_empty(),
        ) {
            break;
        }
        if session.acquired() {
            break;
        }
        // The pipeline was spawned from arm, so it can end before a target is
        // acquired: the sole capture interface may close or fail. Its tee channel
        // disconnects when the output thread ends, which is the signal that no
        // source remains; without observing it here the command would wait forever
        // on a still-running watcher (review of PR #26). No receipt is ever sent
        // while watching, so this only ever observes empty or disconnected.
        if let Err(mpsc::TryRecvError::Disconnected) = tee_rx.try_recv() {
            break;
        }
        // An operator interrupt during acquisition is a clean cancellation, not
        // a failure to acquire: stop the session cleanly and leave the loop.
        if (fire_interrupt || interrupt.load(Ordering::Relaxed)) && is_active(&session) {
            session.on_interrupt();
            break;
        }
        // A tick may have moved the session out of an active state (a --duration
        // bound reached while still watching); nothing more can be acquired.
        if !is_active(&session) {
            break;
        }
        if let Some(timeout) = config.acquisition_timeout {
            if started.elapsed() >= timeout {
                break;
            }
        }
        match rx.recv_timeout(tick) {
            Ok(event) => {
                let event_at = event.at();
                record_bound_image(&event, &mut bound_images);
                apply_live_event(event, &mut session, &mut bound, emitter, process_evidence);
                if let Some(watcher) = components.watcher.as_ref() {
                    process_evidence.watcher_report = Some(watcher.report());
                    process_evidence.unparseable_events = watcher.unparsed_events();
                }
                if let Some(context) = &inspection_context {
                    context.record_live_process_evidence(process_evidence);
                }
                let bindings = session.role_bindings();
                if config.shutdown_scope.is_empty() {
                    publisher.publish_exact(session.role_binding_intervals());
                } else {
                    publish_managed_bindings(&session, process_evidence, &publisher);
                }
                if is_active(&session) && platform_dispatch.observe(&bindings) {
                    dispatch_prepared_platform(config, &mut session, emitter);
                }
                if session.acquired() {
                    acquired_at = Some(event_at);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // The watcher is gone; no target can now be acquired.
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                session.on_process_watcher_lost();
                break;
            }
        }
        // A busy watcher can keep this loop from timing out. Apply the same
        // monotonic deadline after both process events and idle wakeups.
        if !session.acquired() {
            advance_live_deadline(&mut session, started);
        }
    }

    let acquisition_elapsed = started.elapsed();
    if !session.acquired() {
        // No target was acquired. The pipeline has been running from arm, so it
        // is stopped and joined before reporting; its watch-time frames are in
        // the gate's tallies and surface in the summary. A managed Deep Capture
        // retains its watcher for route-owner release even without acquisition.
        let managed_route = !config.shutdown_scope.is_empty();
        if !managed_route {
            stop.stop();
        }
        let mut release_watch = if managed_route {
            components
                .watcher
                .take()
                .map(|watcher| ProcessReleaseWatch::from_process_receiver(watcher, rx))
        } else {
            if let Some(watcher) = components.watcher.take() {
                process_evidence.unparseable_events = watcher.unparsed_events();
                process_evidence.watcher_report = Some(watcher.report());
                process_evidence.rundown_ignored = watcher.rundown_ignored();
            }
            None
        };
        if let Some(watch) = &mut release_watch {
            watch.drain_into(process_evidence);
        }
        let mut handle = Some(handle);
        let report = if managed_route {
            None
        } else {
            let report: PipelineReport = handle
                .take()
                .unwrap()
                .join()
                .expect("the pipeline thread did not panic");
            let mut filter_cursor = 0;
            FilterNarration::emit_filter_observations(&live, &mut filter_cursor, emitter);
            emit_stream_reports(&stream_reports, emitter);
            emit_ring_report(&ring_evicted, emitter);
            emit_source_stats_unavailable(&report, &live, emitter);
            emit_pipeline_diagnostics(&live, emitter);
            emit_packet_trace(&live, emitter);
            emit_owner_trace(owner_trace.as_deref(), emitter);
            Some(report)
        };
        // Fire the acquisition timeout, if set and the session is still watching,
        // so the summary can name it; an interrupt or a duration bound has
        // already stopped the session and set its reason.
        if is_active(&session) {
            if let Some(timeout) = config.acquisition_timeout {
                session.on_tick(Timestamp::from_nanos(
                    ARMED_AT.as_nanos() + timeout.as_nanos() as i64,
                ));
            }
        }
        // The window was never opened (admit_from stayed at its watching sentinel),
        // so every frame the pipeline read is already a watch-time discard in the
        // gate's tallies; there is nothing to close.
        session.finalize();
        let provisional_stats = CaptureStats::default();
        let summary = build_summary(
            false,
            &session,
            report
                .as_ref()
                .map_or(&provisional_stats, |report| &report.stats),
            Some(&gate_handle),
            report
                .as_ref()
                .is_some_and(|report| !report.sink_failures.is_empty()),
        );
        if !managed_route {
            emitter.summary(&summary);
        }
        // A clean operator interrupt exits zero; every other way of capturing
        // nothing (timeout, duration, disconnect) is the target-never-acquired
        // failure that exits one. Nothing was captured, so nothing was observed.
        process_evidence.watcher_ended =
            session.stop_reason() == Some(StopReason::ProcessWatcherLost);
        process_evidence.terminal_state = "failed".to_string();
        process_evidence.stop_reason = session
            .stop_reason()
            .map(|reason| format!("{reason:?}").to_ascii_lowercase());
        let mut outcome =
            CaptureOutcome::bare(if session.stop_reason() == Some(StopReason::Interrupt) {
                Exit::SUCCESS
            } else {
                Exit::FAILURE
            });
        outcome.stop_reason = session.stop_reason();
        if managed_route {
            if let Some(watch) = release_watch.as_mut() {
                let packet_forward = std::thread::spawn(move || while tee_rx.recv().is_ok() {});
                watch.packet_capture = Some(PacketReleaseCapture {
                    handle: handle.take().unwrap(),
                    stop,
                    packet_forward: Some(packet_forward),
                    gate: gate_handle.clone(),
                    session,
                    acquired: false,
                    publisher,
                    stream_reports,
                    ring_evicted,
                    live: live.clone(),
                    filter_cursor: 0,
                    owner_trace: owner_trace.clone(),
                });
                if let Some(capture) = &watch.packet_capture {
                    publish_managed_bindings(
                        &capture.session,
                        process_evidence,
                        &capture.publisher,
                    );
                }
            } else {
                stop.stop();
                let _ = handle.take().unwrap().join();
            }
        }
        outcome.process_evidence = process_evidence.clone();
        outcome.process_release_watch = release_watch;
        outcome.acquisition_elapsed = Some(acquisition_elapsed);
        outcome.capture_return_elapsed =
            Some(started.elapsed().saturating_sub(acquisition_elapsed));
        if let Some(timing) = timing {
            timing.record_outcome(&outcome);
        }
        return Ok(outcome);
    }

    let observation_started = Instant::now();
    // Acquired: open the window from the acquiring event's capture instant, so a
    // frame captured before it (a buffered pre-acquisition frame) stays a
    // watch-time discard even though the window is now open (review of PR #26).
    // The acquiring event set `acquired_at`; fall back to the arm instant if it is
    // somehow unset (it never is once the session is Capturing).
    if config.shutdown_scope.is_empty() {
        gate_handle.open_from(acquired_at.unwrap_or(ARMED_AT));
    }
    // A zero volume bound is met before any packet is retained; stop for it now so
    // the reason is volume-reached (review of PR #26). drive_live observes the
    // inactive session and stops the pipeline within a tick.
    if zero_volume_bound(config) {
        session.on_volume_reached();
    } else {
        let _ = stop_on_managed_volume_bound(
            &mut session,
            &gate_handle,
            !config.shutdown_scope.is_empty(),
        );
    }

    if config.shutdown_scope.is_empty() {
        publisher.publish_exact(session.role_binding_intervals());
    } else {
        publish_managed_bindings(&session, process_evidence, &publisher);
    }
    // Drive an initial refresh so the count reflects the first real snapshot.
    // The pipeline's control thread also drives refreshes, but reading the count
    // through the retained stamper reader here keeps the filter-narrowed event
    // meaningful at the moment of acquisition. An attributor with nothing to
    // re-read reports it wants no refresh, so this is a no-op there.
    if let Some(s) = stamper_reader.as_ref() {
        if s.wants_refresh() {
            let _ = s.refresh();
        }
    }
    // The count of endpoints actually narrowed to: the stamper reports only
    // endpoints owned by profiled processes (slice 015), not the full
    // socket-table set the inner attributor holds. Read through the retained
    // reader, since the stamper itself is now inside the pipeline.
    let mut narration =
        FilterNarration::new(stamper_reader.clone(), Some(live.clone()), refresh_schedule);
    narration.begin_refresh_trace(emitter);
    narration.announce_watching(emitter);
    narration.poll(emitter);

    // The merged channel. Two forwarders fold the two source channels into it so
    // the driver reads one totally ordered stream.
    let (merged_tx, merged_rx) = mpsc::channel::<DriverMsg>();
    let forward_packet_events = Arc::new(AtomicBool::new(true));
    let packet_forward = {
        let merged_tx = merged_tx.clone();
        let forward_packet_events = Arc::clone(&forward_packet_events);
        std::thread::spawn(move || {
            while let Ok((len, ts)) = tee_rx.recv() {
                if !forward_packet_events.load(Ordering::Relaxed) {
                    continue;
                }
                if merged_tx.send(DriverMsg::Packet(len, ts)).is_err() {
                    break;
                }
            }
        })
    };
    let event_forward = {
        let merged_tx = merged_tx.clone();
        std::thread::spawn(move || forward_process_events(rx, merged_tx))
    };
    // The two forwarders hold the only remaining senders, so the merged channel
    // disconnects once both have ended.
    drop(merged_tx);

    // extcap drives a real live capture through this same function (Codex
    // review of PR #196: `assemble::components` selects `EventStream::Live`
    // whenever the run is not an offline `--offline` replay, which includes
    // a genuine Wireshark-driven extcap session). `sink_failure_is_clean` is
    // `true` only for `extcap` (`crates/fragcap-cli/src/commands/extcap.rs`
    // passes the literal `true`; the ordinary `capture` command passes
    // `false`), so it doubles as the one marker available here for "this
    // capture must stay byte-identical to before this slice" (FR-008): the
    // live status display, including the non-terminal heartbeat, is
    // suppressed entirely for it.
    let mut display = LiveStatusDisplay::new(std::time::Instant::now(), sink_failure_is_clean);
    let mut network_pump = NetworkPumpState::new();
    drive_live(
        &merged_rx,
        &mut session,
        &mut bound,
        &mut bound_images,
        &publisher,
        &gate_handle,
        &live,
        stamper_reader.as_ref(),
        config.max_bytes,
        config.max_packets,
        emitter,
        interrupt,
        &stop,
        started,
        tick,
        &mut narration,
        &mut display,
        process_evidence,
        inspection_context.as_ref(),
        components.watcher.as_ref(),
        components.network_events.as_ref(),
        components.network_owner.as_ref(),
        &mut network_pump,
        !config.shutdown_scope.is_empty(),
    );
    let observation_elapsed = observation_started.elapsed();
    let return_started = Instant::now();

    // The pipeline observed the stop and returns; its tee channel closes and the
    // packet forwarder ends. A terminal-stage exit closed the window at its own
    // capture instant inside drive_live, so a post-stop frame still draining is out
    // of window; an interrupt or duration stop left the window open, keeping what
    // was captured before it (specification FR-005).
    let managed_route = !config.shutdown_scope.is_empty();
    let mut handle = Some(handle);
    let mut packet_forward = Some(packet_forward);
    if managed_route {
        forward_packet_events.store(false, Ordering::Relaxed);
    }
    let report = if managed_route {
        None
    } else {
        // The output lane can still hold a closing packet for up to 250 ms
        // after the session stops. Keep the independent ETW receiver and its
        // fresh loss check moving until that lane finishes; joining the
        // pipeline without pumping here strands exactly the final close tail.
        if let (Some(events), Some(ledger), Some(watcher)) = (
            components.network_events.as_ref(),
            components.network_owner.as_ref(),
            components.watcher.as_ref(),
        ) {
            while !handle.as_ref().expect("pipeline handle").is_finished() {
                network_pump.poll(
                    events,
                    ledger,
                    |loss| watcher.network_event_status(loss),
                    || watcher.start_network_loss_query(),
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            network_pump.poll(
                events,
                ledger,
                |loss| watcher.network_event_status(loss),
                || watcher.start_network_loss_query(),
            );
        }
        emit_capture_shutdown_phase(emitter, return_started, "pipeline_join_start");
        let report: PipelineReport = handle
            .take()
            .unwrap()
            .join()
            .expect("the pipeline thread did not panic");
        emit_capture_shutdown_phase(emitter, return_started, "pipeline_join_complete");
        narration.poll(emitter);
        narration.finish_refresh_trace(emitter);
        emit_stream_reports(&stream_reports, emitter);
        emit_ring_report(&ring_evicted, emitter);
        emit_source_stats_unavailable(&report, &live, emitter);
        emit_pipeline_diagnostics(&live, emitter);
        emit_packet_trace(&live, emitter);
        emit_owner_trace(owner_trace.as_deref(), emitter);
        Some(report)
    };

    // Slice 015: the socket-table refresh is driven by the pipeline's own
    // section 8.6 control thread and ends with the pipeline, so there is no
    // separate refresh thread to stop here.

    if !managed_route {
        emit_capture_shutdown_phase(emitter, return_started, "packet_forward_join_start");
        let _ = packet_forward.take().unwrap().join();
        emit_capture_shutdown_phase(emitter, return_started, "packet_forward_join_complete");
    }
    let process_release_watch = if !config.shutdown_scope.is_empty() {
        components.watcher.take().map(|watcher| {
            let mut release_watch = ProcessReleaseWatch {
                watcher: Some(watcher),
                receiver: merged_rx,
                forwarder: Some(event_forward),
                packet_capture: None,
                release_timings: Vec::new(),
            };
            release_watch.drain_into(process_evidence);
            release_watch
        })
    } else {
        // Ordinary Capture ends its process watcher with the capture run.
        emit_capture_shutdown_phase(emitter, return_started, "watcher_stop_start");
        let mut final_network_status = None;
        if let Some(watcher) = components.watcher.take() {
            let (report, timing, status) =
                watcher.stop_with_network_control_phases(|phase, code| {
                    emit_capture_shutdown_control_phase(emitter, return_started, phase, code);
                });
            final_network_status = status;
            process_evidence.unparseable_events = timing.final_unparsed_events;
            process_evidence.watcher_report = Some(report);
            process_evidence.rundown_ignored = timing.final_rundown_ignored;
            process_evidence.watcher_ended |= !timing.complete;
        }
        emit_capture_shutdown_phase(emitter, return_started, "watcher_stop_complete");
        emit_capture_shutdown_phase(emitter, return_started, "event_forward_join_start");
        let _ = event_forward.join();
        emit_capture_shutdown_phase(emitter, return_started, "event_forward_join_complete");
        drain_queued_process_evidence(&merged_rx, process_evidence);
        if let (Some(events), Some(ledger)) = (
            components.network_events.as_ref(),
            components.network_owner.as_ref(),
        ) {
            let mut owner = ledger.lock().expect("network owner ledger");
            // STOP and consumer join have ended delivery. Drain the finite
            // receiver before reporting its final network-event counts.
            for event in events.try_iter() {
                owner.observe(event);
            }
            let counts = owner.counts();
            drop(owner);
            emitter.event(&Event::CaptureNetworkOwnerSummary {
                counts,
                final_status: final_network_status,
            });
        }
        None
    };

    if (fire_interrupt || interrupt.load(Ordering::Relaxed)) && is_active(&session) {
        session.on_interrupt();
    }
    session.finalize();

    let provisional_stats = CaptureStats::default();
    let summary = build_summary(
        true,
        &session,
        report
            .as_ref()
            .map_or(&provisional_stats, |report| &report.stats),
        Some(&gate_handle),
        report
            .as_ref()
            .is_some_and(|report| !report.sink_failures.is_empty()),
    );
    if !managed_route {
        emitter.summary(&summary);
    }
    let mut process_release_watch = process_release_watch;
    if managed_route {
        if let Some(watch) = process_release_watch.as_mut() {
            watch.packet_capture = Some(PacketReleaseCapture {
                handle: handle.take().unwrap(),
                stop,
                packet_forward: Some(packet_forward.take().unwrap()),
                gate: gate_handle.clone(),
                session,
                acquired: true,
                publisher,
                stream_reports,
                ring_evicted,
                live: live.clone(),
                filter_cursor: narration.filter_cursor,
                owner_trace,
            });
        } else {
            stop.stop();
            let _ = handle.take().unwrap().join();
            let _ = packet_forward.take().unwrap().join();
        }
    }

    process_evidence.terminal_state = process_terminal_state(summary.stop_reason).to_string();
    process_evidence.stop_reason = summary
        .stop_reason
        .map(|reason| format!("{reason:?}").to_ascii_lowercase());
    process_evidence.watcher_ended |= summary.stop_reason == Some(StopReason::ProcessWatcherLost);
    let outcome = CaptureOutcome {
        exit: final_exit(
            report
                .as_ref()
                .is_some_and(|report| !report.sink_failures.is_empty()),
            sink_failure_is_clean,
            summary.stop_reason,
        ),
        observed_holder: report
            .as_ref()
            .and_then(|report| report.stats.dominant_holder()),
        stop_reason: summary.stop_reason,
        process_evidence: process_evidence.clone(),
        process_release_watch,
        retained_packets: summary.retained,
        capture_prepare_elapsed: None,
        acquisition_elapsed: Some(acquisition_elapsed),
        observation_elapsed: Some(observation_elapsed),
        capture_return_elapsed: Some(return_started.elapsed()),
    };
    if let Some(timing) = timing {
        timing.record_outcome(&outcome);
    }
    Ok(outcome)
}

/// Finite ETW network-event diagnostics shared by the active driver and its
/// packet drain. These events do not prove ownership of individual packets.
#[cfg(all(feature = "etw", windows))]
struct NetworkPumpState {
    parse_seen: u64,
    queue_seen: u64,
    disconnect_verified: u64,
    disconnect_pending: u64,
    disconnect_seen_at: Instant,
    query_at: Instant,
    pending_query: Option<Receiver<Option<fragcap::attr::ProviderLossStatus>>>,
    query_generation: u64,
}

#[cfg(all(feature = "etw", windows))]
impl NetworkPumpState {
    fn new() -> Self {
        Self {
            parse_seen: 0,
            queue_seen: 0,
            disconnect_verified: 0,
            disconnect_pending: 0,
            disconnect_seen_at: Instant::now(),
            query_at: Instant::now() - Duration::from_millis(20),
            pending_query: None,
            query_generation: 0,
        }
    }

    fn poll(
        &mut self,
        events: &Receiver<NetworkEvent>,
        ledger: &Arc<std::sync::Mutex<NetworkOwnerLedger>>,
        status: impl FnOnce(
            Option<fragcap::attr::ProviderLossStatus>,
        ) -> Option<fragcap::attr::NetworkEventStatus>,
        start_query: impl FnOnce() -> Option<Receiver<Option<fragcap::attr::ProviderLossStatus>>>,
    ) {
        let mut drained = false;
        for _ in 0..512 {
            match events.try_recv() {
                Ok(event) => ledger.lock().expect("network owner ledger").observe(event),
                Err(_) => {
                    drained = true;
                    break;
                }
            }
        }
        let disconnected = ledger
            .lock()
            .expect("network owner ledger")
            .counts()
            .disconnected;
        if disconnected > self.disconnect_pending {
            self.disconnect_pending = disconnected;
            self.disconnect_seen_at = Instant::now();
        }
        let query_result =
            self.pending_query
                .as_ref()
                .and_then(|pending| match pending.try_recv() {
                    Ok(result) => Some(result),
                    Err(mpsc::TryRecvError::Disconnected) => Some(None),
                    Err(mpsc::TryRecvError::Empty) => None,
                });
        if query_result.is_some() {
            self.pending_query = None;
        }
        // A query requested before a later disconnect cannot certify the
        // later connection generation, even if Windows returns afterward.
        let current_result = query_result.filter(|_| self.query_generation == disconnected);
        if let Some(status) = status(current_result.flatten()) {
            let mut owner = ledger.lock().expect("network owner ledger");
            owner.report_decode_failures(status.parse_failed.saturating_sub(self.parse_seen));
            owner.report_queue_omissions(status.queue_omitted.saturating_sub(self.queue_seen));
            self.parse_seen = status.parse_failed;
            self.queue_seen = status.queue_omitted;
            if current_result.is_some() {
                match status.provider_loss {
                    Some(loss) => {
                        owner.record_provider_counters(
                            Some((loss.events_lost, loss.buffers_lost)),
                            loss.as_of,
                        );
                        self.disconnect_verified = disconnected;
                    }
                    None => owner.record_provider_counters(None, Timestamp::from_nanos(0)),
                }
            }
        }
        if drained
            && self.pending_query.is_none()
            && disconnected > self.disconnect_verified
            && self.disconnect_seen_at.elapsed() >= Duration::from_millis(5)
            && self.query_at.elapsed() >= Duration::from_millis(20)
        {
            self.query_at = Instant::now();
            self.query_generation = disconnected;
            self.pending_query = start_query();
            if self.pending_query.is_none() {
                ledger
                    .lock()
                    .expect("network owner ledger")
                    .record_provider_counters(None, Timestamp::from_nanos(0));
            }
        }
    }
}

/// The live driver loop over the merged channel.
///
/// Folds process events, counts packets and advances the session clock, honors
/// the interrupt, and stops the pipeline the moment the session leaves an active
/// state, which is what makes a terminal-stage exit end the run even when no
/// further packets arrive.
#[cfg(all(feature = "etw", windows))]
#[allow(clippy::too_many_arguments)]
fn drive_live(
    rx: &Receiver<DriverMsg>,
    session: &mut CaptureSession,
    bound: &mut HashMap<u32, String>,
    bound_images: &mut HashMap<u32, String>,
    publisher: &BindingPublisher,
    gate_handle: &GateHandle,
    live: &LiveStats,
    stamper: Option<&fragcap::RoleStampingAttributor>,
    byte_bound: Option<u64>,
    packet_bound: Option<u64>,
    emitter: &mut Emitter,
    interrupt: &AtomicBool,
    stop: &StopHandle,
    started: std::time::Instant,
    tick: std::time::Duration,
    narration: &mut FilterNarration,
    display: &mut LiveStatusDisplay,
    process_evidence: &mut CaptureProcessEvidence,
    inspection_context: Option<&fragcap::deep_capture::NativeObservationContext>,
    watcher: Option<&fragcap::EtwWatcher>,
    network_events: Option<&Receiver<NetworkEvent>>,
    network_owner: Option<&Arc<std::sync::Mutex<NetworkOwnerLedger>>>,
    network_pump: &mut NetworkPumpState,
    managed_route: bool,
) {
    // Network events arrive on their own channel, not the merged packet and
    // process channel. Keep diagnostics current without blocking capture.
    let receive_tick = if network_events.is_some() {
        tick.min(std::time::Duration::from_millis(10))
    } else {
        tick
    };
    loop {
        let now = std::time::Instant::now();
        let progress_before = emitter.progress_written();
        let mut process_evidence_changed = false;
        // Every wakeup, including the idle timeout. The idle case is the whole
        // point: on a `--launch` run the target is silent for tens of seconds
        // before it opens its first socket, and a narrator driven only by packet
        // arrivals would miss the transition it exists to report.
        narration.poll(emitter);
        match rx.recv_timeout(receive_tick) {
            Ok(DriverMsg::Packet(len, _ts)) => {
                session.on_packet(len);
            }
            Ok(DriverMsg::Proc(event)) => {
                // A process event carries its own capture instant. If applying it
                // stops the session (a terminal-stage or all-processes exit), close
                // the window at that instant, so a frame captured at or after the
                // exit is out of window even while the pipeline drains (review of
                // PR #26). An interrupt or duration stop has no such instant and
                // does not close the window, keeping what was captured before it.
                let event_at = event.at();
                let was_active = is_active(session);
                record_bound_image(&event, bound_images);
                apply_live_event(event, session, bound, emitter, process_evidence);
                process_evidence_changed = true;
                if managed_route {
                    publish_managed_bindings(session, process_evidence, publisher);
                } else {
                    publisher.publish_exact(session.role_binding_intervals());
                }
                if was_active && !is_active(session) && !managed_route {
                    gate_handle.close_at(event_at);
                }
            }
            Ok(DriverMsg::WatcherLost) => {
                process_evidence.watcher_ended = true;
                session.on_process_watcher_lost();
                process_evidence_changed = true;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // Both forwarders ended: the pipeline is done and the watcher is
            // gone. Nothing more can arrive.
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if let (Some(events), Some(ledger), Some(watcher)) =
            (network_events, network_owner, watcher)
        {
            // Drain bounded diagnostic evidence. A provider query reports
            // ETW loss, but cannot establish packet-level owner proof.
            network_pump.poll(
                events,
                ledger,
                |loss| watcher.network_event_status(loss),
                || watcher.start_network_loss_query(),
            );
        }
        if let Some(watcher) = watcher {
            let report = watcher.report();
            let unparseable = watcher.unparsed_events();
            process_evidence_changed |= process_evidence.watcher_report != Some(report)
                || process_evidence.unparseable_events != unparseable;
            process_evidence.watcher_report = Some(report);
            process_evidence.unparseable_events = unparseable;
        }
        if process_evidence_changed {
            if let Some(context) = inspection_context {
                context.record_live_process_evidence(process_evidence);
            }
        }
        // A busy queue may never time out. Tick after every kind of message,
        // using the same monotonic clock as a silent capture.
        advance_live_deadline(session, started);
        let _ = stop_on_managed_volume_bound(session, gate_handle, managed_route);
        let progress_happened = emitter.progress_written() != progress_before;
        if progress_happened {
            // A real progress line (a stage match/exit, a filter-narrowing
            // announcement) just fired; the non-terminal heartbeat's whole
            // purpose is to substitute for exactly this, so it resets rather
            // than firing on top of real output (S069 Clarifications
            // session, 2026-08-22). The terminal redraw's tracked frame is
            // also forgotten, not erased, here: the progress line just
            // written sits below it now, and erasing against the old line
            // count would land the cursor in the wrong place and corrupt
            // both (Codex review of PR #196).
            display.note_progress(now);
        }
        if interrupt.load(Ordering::Relaxed) && is_active(session) {
            session.on_interrupt();
        }
        if !is_active(session) {
            if !managed_route {
                stop.stop();
            }
            break;
        }
        // Rate-limited independent of how often a message arrives (Codex
        // review of PR #196): `rx.recv_timeout(tick)` returns immediately,
        // not on the `tick` cadence, whenever a packet is already queued, so
        // a busy capture would otherwise redraw or emit a JSON event once
        // per packet rather than at the intended cadence, flooding stderr
        // and contending with the merged channel. A progress line having
        // just fired forces an out-of-cycle redraw too, so the frame
        // reappears right below it immediately rather than leaving a gap
        // until the next due tick.
        if progress_happened || display.tick_due(now) {
            let snapshot = build_live_snapshot(
                started.elapsed(),
                bound,
                bound_images,
                gate_handle,
                live,
                stamper,
                byte_bound,
                packet_bound,
            );
            display.tick(emitter, &snapshot, now);
        }
    }
    display.resolve(emitter);
}

#[cfg(all(feature = "etw", windows))]
fn forward_process_events(rx: Receiver<ProcessEvent>, merged_tx: mpsc::Sender<DriverMsg>) {
    while let Ok(event) = rx.recv() {
        if merged_tx.send(DriverMsg::Proc(event)).is_err() {
            return;
        }
    }
    let _ = merged_tx.send(DriverMsg::WatcherLost);
}

#[cfg(all(feature = "etw", windows))]
fn drain_queued_process_evidence(
    rx: &Receiver<DriverMsg>,
    process_evidence: &mut CaptureProcessEvidence,
) {
    while let Ok(message) = rx.try_recv() {
        if let DriverMsg::Proc(event) = message {
            process_evidence.observe(&event);
        }
    }
}

/// Publish profile roles and unprofiled exact descendants through one immutable
/// packet ownership snapshot. A profiled generation keeps its real role.
#[cfg(all(feature = "etw", windows))]
fn publish_managed_bindings(
    session: &CaptureSession,
    evidence: &CaptureProcessEvidence,
    publisher: &BindingPublisher,
) {
    publisher.publish_exact(exact_managed_bindings(
        session.role_binding_intervals(),
        evidence.causal_intervals(),
    ));
}

#[cfg(all(feature = "etw", windows))]
fn exact_managed_bindings(
    profiled: Vec<RoleBindingInterval>,
    causal: Vec<(u32, Timestamp, Option<Timestamp>)>,
) -> Vec<RoleBindingInterval> {
    causal
        .into_iter()
        .map(|(pid, started, exited)| {
            let stage = profiled
                .iter()
                .find(|binding| binding.pid == pid && binding.started == Some(started));
            RoleBindingInterval {
                pid,
                started: Some(started),
                exited,
                role: stage.and_then(|binding| binding.role.clone()),
                stage: stage.and_then(|binding| binding.stage.clone()),
            }
        })
        .collect()
}

/// Everything the live status display needs across a run: which terminal
/// state was decided once at the start (redraw vs. heartbeat vs. neither),
/// and the redraw/heartbeat bookkeeping each needs. Bundled into one type so
/// `drive_live`'s per-tick call is a single line and the three behaviors
/// (redraw, heartbeat, the optional JSON event) stay mutually exclusive by
/// construction (FR-005, FR-006).
#[cfg(all(feature = "etw", windows))]
struct LiveStatusDisplay {
    redraw: live_status::redraw::RedrawState,
    heartbeat: live_status::heartbeat::Heartbeat,
    is_terminal: bool,
    /// `true` for an `extcap` capture (FR-008), which suppresses the whole
    /// display, redraw and heartbeat alike, regardless of format or
    /// verbosity (Codex review of PR #196).
    suppressed: bool,
    /// The next instant a redraw or JSON tick is due. Independent of
    /// `drive_live`'s own `tick` (the 200ms session-clock wakeup): that one
    /// fires on every message, including every packet on a busy capture,
    /// while this one paces the display itself (Codex review of PR #196).
    next_tick_at: std::time::Instant,
}

/// How often the redraw or JSON tick fires on its own cadence, independent
/// of message arrival. Within the 4-10 Hz range the issue itself suggests
/// and comfortably inside FR-001's "at least once per second."
#[cfg(all(feature = "etw", windows))]
const DISPLAY_TICK_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);

#[cfg(all(feature = "etw", windows))]
impl LiveStatusDisplay {
    fn new(now: std::time::Instant, suppressed: bool) -> Self {
        LiveStatusDisplay {
            redraw: live_status::redraw::RedrawState::new(),
            heartbeat: live_status::heartbeat::Heartbeat::new(now),
            is_terminal: live_status::is_terminal(),
            suppressed,
            next_tick_at: now + DISPLAY_TICK_INTERVAL,
        }
    }

    fn note_progress(&mut self, now: std::time::Instant) {
        self.heartbeat.note_progress(now);
        // The frame just drawn (if any) now sits above an ordinary progress
        // line rather than at the cursor; see `RedrawState::forget`'s own
        // documentation for why erasing it from here would corrupt both.
        self.redraw.forget();
    }

    /// Whether the display's own cadence, independent of message arrival,
    /// is due to fire.
    fn tick_due(&self, now: std::time::Instant) -> bool {
        now >= self.next_tick_at
    }

    /// The one call per tick: exactly one of a terminal redraw, a
    /// non-terminal heartbeat, or a JSON `capture.progress` event happens,
    /// gated on `emitter`'s own format and verbosity (FR-005, FR-006,
    /// FR-009), unless this is an extcap capture, which suppresses all
    /// three (FR-008).
    fn tick(
        &mut self,
        emitter: &mut Emitter,
        snapshot: &live_status::LiveStatusSnapshot,
        now: std::time::Instant,
    ) {
        self.next_tick_at = now + DISPLAY_TICK_INTERVAL;
        if self.suppressed {
            return;
        }
        match emitter.format() {
            Format::Json => {
                emitter.event(&capture_progress_event(snapshot));
            }
            Format::Human => {
                if emitter.verbosity() != Verbosity::Normal {
                    return;
                }
                if self.is_terminal {
                    let width = live_status::terminal_width();
                    let (text, lines) = live_status::render_status(
                        snapshot,
                        live_status::use_status_color(),
                        width,
                    );
                    let frame = self.redraw.frame(&text, lines);
                    emitter.live_write(&frame);
                } else if self.heartbeat.due(now) {
                    emitter.progress(&live_status::heartbeat::render_heartbeat(
                        snapshot.elapsed,
                        snapshot.admitted_packets,
                    ));
                    self.heartbeat.note_progress(now);
                }
            }
        }
    }

    /// Clear any outstanding redrawn frame before the completion summary
    /// prints, so the two never interleave (FR-012). A no-op on the
    /// non-terminal path, where nothing was ever drawn in place.
    fn resolve(&mut self, emitter: &mut Emitter) {
        if self.is_terminal {
            let clear = self.redraw.clear();
            if !clear.is_empty() {
                emitter.live_write(&clear);
            }
        }
    }
}

/// Assemble one tick's [`live_status::LiveStatusSnapshot`] from the handles
/// `drive_live` already holds. The one call site this crate has that reads a
/// live pipeline's counters mid-run; everything it reads is already
/// documented as safe to read without blocking the capture or output
/// threads (research R-2).
#[cfg(all(feature = "etw", windows))]
#[allow(clippy::too_many_arguments)]
fn build_live_snapshot(
    elapsed: std::time::Duration,
    bound: &HashMap<u32, String>,
    bound_images: &HashMap<u32, String>,
    gate_handle: &GateHandle,
    live: &LiveStats,
    stamper: Option<&fragcap::RoleStampingAttributor>,
    byte_bound: Option<u64>,
    packet_bound: Option<u64>,
) -> live_status::LiveStatusSnapshot {
    // Prefer the `target` role's binding when one exists, so a run with more
    // than one bound stage (a launcher alongside the target, for example)
    // shows the process an operator actually cares about rather than
    // whichever pid happens to sort lowest (Copilot review of PR #196). The
    // smallest-pid fallback still applies, and stays deterministic, for the
    // rarer case of no `target`-role binding at all.
    let process = bound
        .iter()
        .filter(|(_, role)| role.as_str() == "target")
        .min_by_key(|(pid, _)| **pid)
        .or_else(|| bound.iter().min_by_key(|(pid, _)| **pid))
        .map(|(pid, role)| live_status::BoundProcess {
            name: bound_images.get(pid).cloned(),
            pid: *pid,
            role: role.clone(),
            stage: None,
        });
    let active_endpoints = stamper.map(|s| s.active_endpoints().len()).unwrap_or(0);

    live_status::LiveStatusSnapshot {
        elapsed,
        process,
        admitted_packets: gate_handle.admitted(),
        admitted_bytes: gate_handle.admitted_bytes(),
        byte_bound,
        packet_bound,
        active_endpoints,
        narrowed: active_endpoints > 0,
        watch_discarded: gate_handle.watch_discarded(),
        out_of_window_discarded: gate_handle.out_of_window_discarded(),
        scope_discarded: gate_handle.scope_discarded(),
        scope_unresolved_discarded: gate_handle.scope_unresolved_discarded(),
        scope_unresolved_admitted: gate_handle.scope_unresolved_admitted(),
        direction_discarded: gate_handle.direction_discarded(),
        direction_unknown_discarded: gate_handle.direction_unknown_discarded(),
        buffer_dropped: live.buffer_dropped(),
        sink_dropped: live.sink_dropped(),
        holder_tally: live.holder_tally_snapshot(),
    }
}

/// The optional `capture.progress` JSON event (FR-009), carrying the same
/// scalar counters as the human status block but no holder-tally breakdown
/// (`contracts/capture-progress-event.md`).
#[cfg(all(feature = "etw", windows))]
fn capture_progress_event(snapshot: &live_status::LiveStatusSnapshot) -> Event {
    Event::CaptureProgress {
        elapsed_secs: snapshot.elapsed.as_secs(),
        admitted_packets: snapshot.admitted_packets,
        admitted_bytes: snapshot.admitted_bytes,
        active_endpoints: snapshot.active_endpoints,
        watching_discarded: snapshot.watch_discarded,
        discarded_out_of_window: snapshot.out_of_window_discarded,
        buffer_dropped: snapshot.buffer_dropped,
        sink_dropped: snapshot.sink_dropped,
        scope_discarded: snapshot.scope_discarded,
        scope_unresolved_discarded: snapshot.scope_unresolved_discarded,
        scope_unresolved_admitted: snapshot.scope_unresolved_admitted,
        direction_discarded: snapshot.direction_discarded,
        direction_unknown_discarded: snapshot.direction_unknown_discarded,
    }
}

/// Real elapsed time as a session [`Timestamp`], measured from the arm instant.
#[cfg(any(test, all(feature = "etw", windows)))]
fn elapsed_ts(started: std::time::Instant) -> Timestamp {
    let elapsed = i64::try_from(started.elapsed().as_nanos()).unwrap_or(i64::MAX);
    Timestamp::from_nanos(ARMED_AT.as_nanos().saturating_add(elapsed))
}

#[cfg(any(test, all(feature = "etw", windows)))]
fn advance_live_deadline(session: &mut CaptureSession, started: std::time::Instant) {
    if is_active(session) {
        session.on_tick(elapsed_ts(started));
    }
}

#[cfg(all(feature = "etw", windows))]
fn wall_timestamp() -> Option<Timestamp> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|elapsed| Timestamp::from_nanos(i64::try_from(elapsed.as_nanos()).unwrap_or(i64::MAX)))
}

/// Record a started process's image name by pid, for the live status
/// display's header line (slice S069). A no-op for any other event kind
/// (`image_name` returns an empty string for one, which is never recorded).
#[cfg(all(feature = "etw", windows))]
fn record_bound_image(event: &ProcessEvent, bound_images: &mut HashMap<u32, String>) {
    if let ProcessEvent::Started { pid, .. } = event {
        let image = assemble::image_name(event);
        if !image.is_empty() {
            bound_images.insert(*pid, image);
        }
    }
}

/// Fold one process event and emit the match or exit it produced.
fn apply_event(
    event: ProcessEvent,
    session: &mut CaptureSession,
    bound: &mut HashMap<u32, String>,
    emitter: &mut Emitter,
    process_evidence: &mut CaptureProcessEvidence,
) {
    apply_event_with_path(event, session, bound, emitter, process_evidence, None);
}

/// A live ETW basename needs an independently verified path before an exact
/// stored stage can bind. Offline replay never enters this adapter.
#[cfg(all(feature = "etw", windows))]
fn apply_live_event(
    event: ProcessEvent,
    session: &mut CaptureSession,
    bound: &mut HashMap<u32, String>,
    emitter: &mut Emitter,
    process_evidence: &mut CaptureProcessEvidence,
) {
    let mut verified_path = None;
    if process_evidence.shutdown_scope.is_empty() && session.needs_verified_start_path(&event) {
        match fragcap::attr::verify_live_start(&event) {
            Ok(path) => verified_path = Some(path),
            Err(error) => {
                use fragcap::deep_capture::StagePathLimitation;
                let reason = match error {
                    fragcap::attr::StartPathError::Unavailable => {
                        StagePathLimitation::PathUnavailable
                    }
                    fragcap::attr::StartPathError::CreationMismatch => {
                        StagePathLimitation::CreationMismatch
                    }
                    fragcap::attr::StartPathError::ImageMismatch => {
                        StagePathLimitation::ImageMismatch
                    }
                    fragcap::attr::StartPathError::AccountSessionMismatch => {
                        StagePathLimitation::AccountSessionMismatch
                    }
                };
                process_evidence.note_stage_limitation(reason);
                if process_evidence.stage_path_limitations.get(reason.as_str()) == Some(&1) {
                    emitter.warn(&format!(
                        "stage path could not be verified for pid {}: {}",
                        event.pid(),
                        error.as_str(),
                    ));
                }
            }
        }
    }
    apply_event_with_path(
        event,
        session,
        bound,
        emitter,
        process_evidence,
        verified_path,
    );
}

fn apply_event_with_path(
    event: ProcessEvent,
    session: &mut CaptureSession,
    bound: &mut HashMap<u32, String>,
    emitter: &mut Emitter,
    process_evidence: &mut CaptureProcessEvidence,
    passive_verified_path: Option<Arc<str>>,
) {
    let observation = process_evidence.observe_managed(&event);
    let source_retained = observation.source_retained;
    let event_at = event.at();
    let event_pid = event.pid();
    let event_started = matches!(event, ProcessEvent::Started { .. });
    let exited_pid = match &event {
        ProcessEvent::Exited { pid, .. } => Some(*pid),
        _ => None,
    };
    let image = assemble::image_name(&event);

    let verified_path = observation.verified_path.clone().or(passive_verified_path);
    session.on_process_event_with_verified_path(event, verified_path.clone());

    if event_started && verified_path.is_some() {
        let bound_stage = session
            .tree()
            .resolve(fragcap::ProcessId(event_pid), event_at)
            .and_then(|id| session.tree().node(id))
            .and_then(|node| node.stage());
        if bound_stage.is_none() {
            let reason = fragcap::deep_capture::StagePathLimitation::StageMatchUnverified;
            process_evidence.note_stage_limitation(reason);
            if process_evidence.stage_path_limitations.get(reason.as_str()) == Some(&1) {
                emitter.warn(&format!(
                    "stage identity unverified: {} (pid {event_pid})",
                    reason.as_str()
                ));
            }
        }
    }
    if let Some(reason) = observation.limitation {
        if process_evidence.stage_path_limitations.get(reason.as_str()) == Some(&1) {
            emitter.warn(&format!(
                "stage identity unverified: {} (pid {event_pid})",
                reason.as_str()
            ));
        }
    }

    let bindings = session.role_binding_intervals();
    let current: HashMap<u32, String> = bindings
        .iter()
        .filter(|binding| binding.exited.is_none())
        .map(|binding| {
            (
                binding.pid,
                binding
                    .role
                    .as_ref()
                    .map_or_else(String::new, ToString::to_string),
            )
        })
        .collect();

    for (pid, role) in &current {
        if !bound.contains_key(pid) {
            let stage = bindings
                .iter()
                .find(|binding| binding.pid == *pid && binding.exited.is_none())
                .and_then(|binding| {
                    binding
                        .stage
                        .as_ref()
                        .map(|value| value.as_str().to_string())
                });
            process_evidence.observe_stage(
                StageTransition {
                    kind: StageTransitionKind::Matched,
                    pid: *pid,
                    role: role.clone(),
                    stage,
                    at: event_at,
                },
                source_retained,
            );
            emitter.event(&Event::StageMatched {
                role: role.clone(),
                pid: *pid,
                process: image.clone(),
            });
            emitter.progress(&format!("stage matched: {role} pid {pid} {image}"));
        }
    }

    if let Some(pid) = exited_pid {
        if let Some(role) = bound.get(&pid) {
            let stage = process_evidence
                .stage_transitions
                .iter()
                .rev()
                .find(|transition| {
                    transition.kind == StageTransitionKind::Matched && transition.pid == pid
                })
                .and_then(|transition| transition.stage.clone());
            process_evidence.observe_stage(
                StageTransition {
                    kind: StageTransitionKind::Exited,
                    pid,
                    role: role.clone(),
                    stage,
                    at: event_at,
                },
                source_retained,
            );
            emitter.event(&Event::StageExited {
                role: role.clone(),
                pid,
            });
            emitter.progress(&format!("stage exited: {role} pid {pid}"));
        }
    }

    *bound = current;
}

fn is_active(session: &CaptureSession) -> bool {
    matches!(
        session.state(),
        SessionState::Arming | SessionState::Watching | SessionState::Capturing
    )
}

/// The managed packet gate can meet a bound before the final client acquires.
/// Its exact admitted count is authoritative even while the session is Watching.
#[cfg(any(windows, test))]
fn stop_on_managed_volume_bound(
    session: &mut CaptureSession,
    gate: &GateHandle,
    managed_route: bool,
) -> bool {
    if managed_route && gate.bound_hit() && is_active(session) {
        session.on_volume_reached();
        true
    } else {
        false
    }
}

/// Whether a zero volume bound is configured (`--max-packets 0` or
/// `--max-bytes 0`). Such a bound is met before any packet is retained, so the
/// session's per-packet volume check never fires it; the driver stops for it
/// explicitly after acquisition (review of PR #26).
fn zero_volume_bound(config: &EffectiveConfig) -> bool {
    config.max_packets == Some(0) || config.max_bytes == Some(0)
}

/// Reports attribution endpoint-set changes separately from acknowledged driver
/// filter installations. A set of known endpoints alone cannot prove that a
/// driver filter narrowed; a newly opened short flow may never reach userspace.
///
/// The original count-based narration was sampled once at acquisition and could
/// become stale. A later version sampled continuously but still called the
/// attribution endpoint count `filter.narrowed`; that did not prove an install.
/// S217 keeps the count as `filter.endpoint_set` and reports driver admission
/// only from the source's confirmed initial program or an install acknowledgement.
/// How often the narrator samples the endpoint set. Slow enough to cost nothing
/// on the packet path, fast enough that the transition reads as immediate.
const SAMPLE_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

struct FilterNarration {
    stamper: Option<fragcap::RoleStampingAttributor>,
    live: Option<LiveStats>,
    refresh_schedule: Option<Arc<fragcap::attr::RefreshSchedule>>,
    refresh_omitted: u64,
    refresh_overflowed: u64,
    refresh_contended: u64,
    refresh_contention_recovered: u64,
    refresh_duplicates_suppressed: u64,
    filter_cursor: usize,
    /// The last observed endpoint count, so only set transitions are announced.
    last: usize,
    /// Whether the first endpoint observation has been announced in human output.
    announced: bool,
    /// When the endpoint set was last sampled.
    ///
    /// [`FilterNarration::poll`] is called from the driver loops, which run once
    /// per packet, so the sample is rate-limited here rather than at every call
    /// site. A human-visible transition does not need finer resolution than this
    /// and the packet path must not pay for one.
    last_sampled: Option<std::time::Instant>,
    /// The image the run is capturing, when the caller knows it.
    ///
    /// Left `None` today on both paths. The image is printed on the `stage
    /// matched: <role> pid <n> <image>` line immediately above these, so the
    /// operator has it in view; carrying it here as well would mean threading
    /// the narrator through `apply_event` and its three callers for a second
    /// copy of a name already on screen. The field exists so a caller that does
    /// have it can say it.
    target: Option<String>,
}

impl FilterNarration {
    fn new(
        stamper: Option<fragcap::RoleStampingAttributor>,
        live: Option<LiveStats>,
        refresh_schedule: Option<Arc<fragcap::attr::RefreshSchedule>>,
    ) -> Self {
        FilterNarration {
            stamper,
            live,
            refresh_schedule,
            refresh_omitted: 0,
            refresh_overflowed: 0,
            refresh_contended: 0,
            refresh_contention_recovered: 0,
            refresh_duplicates_suppressed: 0,
            filter_cursor: 0,
            last: 0,
            announced: false,
            target: None,
            last_sampled: None,
        }
    }

    /// Announce that capture is machine-wide until the target opens a socket.
    ///
    /// Said in words that carry their own meaning: an operator should not have
    /// to know what an endpoint is, or that zero of them means the opposite of
    /// what it sounds like.
    fn announce_watching(&self, emitter: &mut Emitter) {
        let what = self.target.as_deref().unwrap_or("the target");
        emitter.progress(&format!(
            "capturing all traffic while {what} opens its first connection"
        ));
    }

    fn emit_filter_observation(observation: &fragcap::FilterObservation, emitter: &mut Emitter) {
        let interface = observation.interface.to_string();
        if observation.installed {
            emitter.event(&Event::FilterEffective {
                interface: interface.clone(),
                generation: observation.generation,
                expression: observation.expression.clone(),
                installed: true,
                observed_unix_ns: observation.observed_unix_ns,
            });
            if observation.expression == "ip or ip6" {
                emitter.progress(&format!(
                    "driver admission on {interface}: all IP traffic (generation {})",
                    observation.generation
                ));
            } else if !observation.expression.is_empty() {
                // Every maintenance program is built from sorted endpoint
                // clauses joined by ` or `. Use the actual installed
                // expression, not a later socket-table sample.
                let endpoints = observation.expression.split(" or ").count();
                emitter.event(&Event::FilterNarrowed { endpoints });
                emitter.progress(&format!(
                    "driver admission on {interface}: {endpoints} installed endpoint clause(s) (generation {})",
                    observation.generation
                ));
            }
        } else {
            emitter.event(&Event::FilterUpdateRejected {
                interface: interface.clone(),
                current_generation: observation.generation,
                attempted_expression: observation.expression.clone(),
                observed_unix_ns: observation.observed_unix_ns,
            });
            emitter.progress(&format!(
                "driver filter update rejected on {interface}; generation {} remains effective",
                observation.generation
            ));
        }
    }

    fn emit_filter_observations(live: &LiveStats, cursor: &mut usize, emitter: &mut Emitter) {
        let (next, observations, omitted) = live.filter_observations_since(*cursor);
        *cursor = next;
        if omitted != 0 {
            emitter.event(&Event::FilterObservationOmitted { count: omitted });
            emitter.warn(&format!(
                "{omitted} driver filter observation(s) were omitted from the bounded diagnostic history"
            ));
        }
        for observation in observations {
            Self::emit_filter_observation(&observation, emitter);
        }
    }

    fn drain_refresh_trace(&mut self, emitter: &mut Emitter, final_read: bool) {
        let Some(schedule) = self.refresh_schedule.as_ref() else {
            return;
        };
        let trace = if final_read {
            schedule.drain_trigger_trace()
        } else {
            schedule.drain_trigger_trace_live()
        };
        self.refresh_omitted = self.refresh_omitted.saturating_add(trace.omitted);
        self.refresh_overflowed = self.refresh_overflowed.saturating_add(trace.overflowed);
        self.refresh_contended = self.refresh_contended.saturating_add(trace.contended);
        self.refresh_contention_recovered = self
            .refresh_contention_recovered
            .saturating_add(trace.contention_recovered);
        self.refresh_duplicates_suppressed = self
            .refresh_duplicates_suppressed
            .saturating_add(trace.duplicates_suppressed);
        for observation in trace.observations {
            emitter.event(&Event::CaptureRefreshTrigger {
                proto: match observation.flow.proto {
                    fragcap::Proto::Tcp => "tcp",
                    fragcap::Proto::Udp => "udp",
                }
                .to_string(),
                local: observation.flow.local.to_string(),
                remote: observation.flow.remote.to_string(),
                request_unix_ns: observation.requested_at.as_nanos(),
                accepted: observation.accepted,
            });
        }
    }

    fn begin_refresh_trace(&mut self, emitter: &mut Emitter) {
        if self.refresh_schedule.is_some() {
            // The trace was armed before packet threads started. Resetting it
            // here would race their nonblocking diagnostic writes and make an
            // otherwise complete native timing witness report contention.
            self.refresh_omitted = 0;
            self.refresh_overflowed = 0;
            self.refresh_contended = 0;
            self.refresh_contention_recovered = 0;
            self.refresh_duplicates_suppressed = 0;
            emitter.event(&Event::CaptureRefreshTraceReady);
        }
    }

    fn finish_refresh_trace(&mut self, emitter: &mut Emitter) {
        if self.refresh_schedule.is_some() {
            self.drain_refresh_trace(emitter, true);
            emitter.event(&Event::CaptureRefreshTriggerSummary {
                omitted: self.refresh_omitted,
                overflowed: self.refresh_overflowed,
                contended: self.refresh_contended,
                contention_recovered: self.refresh_contention_recovered,
                duplicates_suppressed: self.refresh_duplicates_suppressed,
            });
        }
    }

    /// Check for a transition and report one if it happened.
    ///
    /// Called from the driver loops on every packet and, on the live path, on
    /// every idle tick. The idle case is the one that matters: on a `--launch`
    /// run the target is silent for tens of seconds before it opens its first
    /// socket, so a narrator driven only by packet arrivals would not notice the
    /// transition until traffic it was waiting for started flowing.
    fn poll(&mut self, emitter: &mut Emitter) {
        if let Some(live) = self.live.as_ref() {
            Self::emit_filter_observations(live, &mut self.filter_cursor, emitter);
        }
        // Rate-limit the sample, not the transition. Reading the endpoint set is
        // cheap but not free. This control-loop poll also emits diagnostic
        // refresh decisions while the run is active. Packet acquisition never
        // waits on the trace reader: its writers use try_lock and fallback slots.
        let now = std::time::Instant::now();
        if let Some(last) = self.last_sampled {
            if now.duration_since(last) < SAMPLE_INTERVAL {
                return;
            }
        }
        self.last_sampled = Some(now);
        if self.refresh_schedule.is_some() {
            self.drain_refresh_trace(emitter, false);
        }
        if self.stamper.is_none() {
            return;
        }
        let now = self.stamper.as_ref().unwrap().active_endpoints().len();
        if now == self.last {
            return;
        }
        self.last = now;
        // This is the observed attribution endpoint set, not driver admission.
        emitter.event(&Event::FilterEndpointSet { endpoints: now });
        if now > 0 && !self.announced {
            self.announced = true;
            let what = self.target.as_deref().unwrap_or("the target");
            emitter.progress(&format!(
                "{now} {what} connection(s) observed; attribution controls retained output"
            ));
        }
    }
}

fn build_summary(
    acquired: bool,
    session: &CaptureSession,
    stats: &CaptureStats,
    gate: Option<&GateHandle>,
    sink_failed: bool,
) -> CompletionSummary {
    // The gate owns admission and discard causes. Its admission count is file
    // retention only when every sink accepted the packets. The aggregate sink
    // loss counter cannot identify which file missed a packet.
    let (
        retained,
        watching,
        out_of_window,
        out_of_scope,
        scope_unresolved,
        direction_discarded,
        direction_unknown_discarded,
    ) = match gate {
        Some(g) => (
            g.admitted(),
            g.watch_discarded(),
            g.out_of_window_discarded(),
            g.scope_discarded(),
            g.scope_unresolved_discarded(),
            g.direction_discarded(),
            g.direction_unknown_discarded(),
        ),
        None => {
            let s = session.stats();
            (
                s.retained,
                s.watching_discarded,
                s.discarded_out_of_window,
                0,
                0,
                0,
                0,
            )
        }
    };
    // What reached the file, per image, largest first, from the tally the output
    // loop already accumulates over gate-admitted packets (slice S059). Ties break
    // to the earlier image name so two runs over identical traffic report
    // identically (P-9: no coin flip).
    let mut written_by_image: Vec<(String, u64)> = stats
        .holder_tally
        .iter()
        .map(|(image, count)| (image.to_string(), *count))
        .collect();
    written_by_image.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    CompletionSummary {
        acquired,
        stop_reason: session.stop_reason(),
        packets_captured: stats.packets_captured,
        retained: (stats.sink_dropped == 0 && !sink_failed).then_some(retained),
        packets_attributed: stats.packets_attributed,
        packets_unattributed: stats.packets_unattributed,
        watching_discarded: watching,
        discarded_out_of_window: out_of_window,
        buffer_dropped: stats.buffer_dropped,
        sink_dropped: stats.sink_dropped,
        scope_discarded: out_of_scope,
        scope_unresolved_discarded: scope_unresolved,
        scope_unresolved_admitted: gate.map_or(0, |g| g.scope_unresolved_admitted()),
        direction_discarded,
        direction_unknown_discarded,
        written_by_image,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        advance_live_deadline, build_summary, final_exit, process_terminal_state, FilterNarration,
        PlatformDispatchGate, ReplayClock,
    };
    #[cfg(all(feature = "etw", windows))]
    use super::{drain_queued_process_evidence, forward_process_events, DriverMsg};
    #[cfg(all(feature = "etw", windows))]
    use fragcap::deep_capture::CaptureProcessEvidence;
    #[cfg(all(feature = "etw", windows))]
    use fragcap::ProcessEvent;
    use fragcap::{StageId, StopReason, Timestamp};
    use std::sync::Arc;

    #[cfg(all(feature = "etw", windows))]
    #[test]
    fn network_pump_drains_queued_events_and_reports_provider_loss() {
        use super::NetworkPumpState;
        use fragcap::attr::network_owner::{EventKind, Ledger, LedgerBounds, NetworkEvent};
        use fragcap::attr::{NetworkEventStatus, ProviderLossStatus};
        use fragcap::core::{FlowKey, Proto};
        use std::sync::{mpsc, Mutex};
        use std::time::Duration;

        let target = FlowKey::new(
            Proto::Tcp,
            "127.0.0.1:42000".parse().unwrap(),
            "127.0.0.1:65535".parse().unwrap(),
        );
        let ledger = Arc::new(Mutex::new(
            Ledger::new(LedgerBounds {
                max_epochs: 1024,
                disconnect_window_nanos: 1_000_000,
                history_nanos: 2_000_000_000,
            })
            .unwrap(),
        ));
        let (tx, rx) = mpsc::channel();
        for (kind, at) in [(EventKind::Connect, 21), (EventKind::Disconnect, 29)] {
            tx.send(NetworkEvent {
                kind,
                flow: target,
                pid: 7,
                connection_id: None,
                at: Timestamp::from_nanos(at),
            })
            .unwrap();
        }
        for port in 42001..=42511 {
            tx.send(NetworkEvent {
                kind: EventKind::Connect,
                flow: FlowKey::new(
                    Proto::Tcp,
                    format!("127.0.0.1:{port}").parse().unwrap(),
                    target.remote,
                ),
                pid: 8,
                connection_id: None,
                at: Timestamp::from_nanos(30),
            })
            .unwrap();
        }
        let mut pump = NetworkPumpState::new();
        let status = |loss| {
            Some(NetworkEventStatus {
                provider_loss: loss,
                parse_failed: 0,
                queue_omitted: 0,
                finalized: false,
            })
        };
        pump.poll(&rx, &ledger, status, || {
            panic!("a backlogged queue cannot start a loss query")
        });
        assert_eq!(ledger.lock().unwrap().counts().disconnected, 1);
        assert_eq!(ledger.lock().unwrap().counts().observed, 512);
        std::thread::sleep(Duration::from_millis(6));
        let (query_tx, query_rx) = mpsc::sync_channel(1);
        pump.poll(&rx, &ledger, status, || Some(query_rx));
        assert_eq!(ledger.lock().unwrap().counts().observed, 513);
        query_tx
            .send(Some(ProviderLossStatus {
                events_lost: 0,
                buffers_lost: 0,
                as_of: Timestamp::from_nanos(31),
            }))
            .unwrap();
        pump.poll(&rx, &ledger, status, || {
            panic!("completed query should be accepted before another starts")
        });
        let counts = ledger.lock().unwrap().counts();
        assert_eq!(counts.provider_queries_verified, 1);
        assert_eq!(counts.provider_lost, 0);
        assert_eq!(counts.provider_buffers_lost, 0);
    }

    #[test]
    fn final_summary_does_not_call_gate_admission_file_retention_after_sink_loss() {
        use fragcap::core::{CapturedPacket, InterfaceId, Payload, RawPacket};
        use fragcap::{
            CaptureSession, CaptureStats, Profile, SessionConfig, SessionGate, WriteGate,
        };

        let profile = Profile::parse(r#"{"schema":1,"kind":"profile","fidelity":"verified","game":{"id":"synthetic","name":"Synthetic"},"stage":[{"role":"target","lifecycle":"session","terminal":true,"match":{"exe":"game.exe"}}]}"#).unwrap();
        let session = CaptureSession::new(profile, SessionConfig::default());
        let (tx, _rx) = std::sync::mpsc::channel();
        let (gate, handle) = SessionGate::new(&SessionConfig::default(), tx);
        handle.open_from(Timestamp::from_nanos(0));
        let packet = CapturedPacket::from_raw(
            RawPacket::new(
                Timestamp::from_nanos(10),
                Payload::copy_from_slice(&[0; 64]),
                64,
            ),
            InterfaceId::default(),
        );
        assert!(gate.admit(&packet));
        let mut stats = CaptureStats {
            packets_captured: 1,
            sink_dropped: 1,
            ..CaptureStats::default()
        };
        let lost = build_summary(true, &session, &stats, Some(&handle), false);
        assert_eq!(lost.retained, None);
        let mut text = String::new();
        lost.render(&mut text);
        assert!(text.lines().any(|line| {
            line.trim_start().starts_with("retained") && line.ends_with("unavailable")
        }));
        assert_eq!(lost.sink_dropped, 1);

        stats.sink_dropped = 0;
        assert_eq!(
            build_summary(true, &session, &stats, Some(&handle), false).retained,
            Some(1)
        );
        assert_eq!(
            build_summary(true, &session, &stats, Some(&handle), true).retained,
            None,
            "terminal sink failure can invalidate file retention without a counted packet drop"
        );
    }

    #[test]
    fn refresh_trace_ready_preserves_decisions_recorded_during_acquisition() {
        use crate::emit::{Emitter, Format, Verbosity};
        use fragcap::attr::RefreshSchedule;
        use fragcap::core::{FlowKey, Proto};
        use std::time::Duration;

        let schedule = Arc::new(RefreshSchedule::new());
        schedule.enable_trigger_trace();
        let flow = FlowKey::new(
            Proto::Tcp,
            "127.0.0.1:40001".parse().unwrap(),
            "127.0.0.1:5055".parse().unwrap(),
        );
        assert!(schedule.request_triggered_for(
            Timestamp::from_nanos(42),
            Duration::from_millis(200),
            &flow,
        ));

        let mut output = Vec::new();
        let mut emitter = Emitter::new(&mut output, Format::Json, Verbosity::Normal);
        let mut narration = FilterNarration::new(None, None, Some(schedule));
        narration.begin_refresh_trace(&mut emitter);
        narration.finish_refresh_trace(&mut emitter);
        drop(emitter);

        let lines = String::from_utf8(output).unwrap();
        assert_eq!(
            lines
                .matches("\"event\":\"capture.refresh_trigger\"")
                .count(),
            1
        );
        assert!(lines.contains("\"event\":\"capture.refresh_trace_ready\""));
        assert!(lines.contains("\"contended\":0"));
    }

    #[test]
    fn refresh_claim_is_emitted_during_capture_and_not_repeated_at_finish() {
        use crate::emit::{Emitter, Format, Verbosity};
        use fragcap::attr::RefreshSchedule;
        use fragcap::core::{FlowKey, Proto};
        use std::time::Duration;

        let schedule = Arc::new(RefreshSchedule::new());
        schedule.enable_trigger_trace();
        let flow = FlowKey::new(
            Proto::Tcp,
            "127.0.0.1:40001".parse().unwrap(),
            "127.0.0.1:5055".parse().unwrap(),
        );
        let mut narration = FilterNarration::new(None, None, Some(Arc::clone(&schedule)));
        let mut live_output = Vec::new();
        {
            let mut emitter = Emitter::new(&mut live_output, Format::Json, Verbosity::Normal);
            narration.begin_refresh_trace(&mut emitter);
            narration.poll(&mut emitter);
            assert!(schedule.request_triggered_for(
                Timestamp::from_nanos(42),
                Duration::from_millis(200),
                &flow,
            ));
            narration.last_sampled = Some(std::time::Instant::now() - super::SAMPLE_INTERVAL);
            narration.poll(&mut emitter);
        }
        let live = String::from_utf8(live_output).unwrap();
        assert!(live.contains("\"event\":\"capture.refresh_trace_ready\""));
        assert_eq!(
            live.matches("\"event\":\"capture.refresh_trigger\"")
                .count(),
            1,
            "an accepted claim must be visible before the session finishes"
        );
        assert!(!live.contains("\"event\":\"capture.refresh_trigger_summary\""));

        let mut final_output = Vec::new();
        let mut emitter = Emitter::new(&mut final_output, Format::Json, Verbosity::Normal);
        narration.finish_refresh_trace(&mut emitter);
        drop(emitter);
        let final_events = String::from_utf8(final_output).unwrap();
        assert!(!final_events.contains("\"event\":\"capture.refresh_trigger\""));
        assert!(final_events.contains("\"event\":\"capture.refresh_trigger_summary\""));
    }

    #[test]
    fn refresh_trace_events_are_absent_without_local_opt_in() {
        use crate::emit::{Emitter, Format, Verbosity};

        let mut output = Vec::new();
        let mut emitter = Emitter::new(&mut output, Format::Json, Verbosity::Normal);
        let mut narration = FilterNarration::new(None, None, None);
        narration.begin_refresh_trace(&mut emitter);
        narration.finish_refresh_trace(&mut emitter);
        drop(emitter);

        assert!(
            output.is_empty(),
            "ordinary runs must not emit diagnostic trace events"
        );
    }

    #[test]
    fn filter_narrowed_requires_confirmed_narrow_install() {
        use crate::emit::{Emitter, Format, Verbosity};
        use fragcap::{FilterObservation, InterfaceId};

        let mut output = Vec::new();
        let mut emitter = Emitter::new(&mut output, Format::Json, Verbosity::Normal);
        for (generation, expression, installed) in [
            (0, "ip or ip6", true),
            (0, "(tcp and port 12345)", false),
            (1, "(tcp and port 12345)", true),
        ] {
            FilterNarration::emit_filter_observation(
                &FilterObservation {
                    interface: InterfaceId::new(2),
                    generation,
                    expression: expression.to_string(),
                    installed,
                    observed_unix_ns: 42,
                },
                &mut emitter,
            );
        }
        drop(emitter);
        let lines = String::from_utf8(output).unwrap();
        assert_eq!(lines.matches("\"event\":\"filter.effective\"").count(), 2);
        assert_eq!(
            lines
                .matches("\"event\":\"filter.update_rejected\"")
                .count(),
            1
        );
        assert_eq!(lines.matches("\"event\":\"filter.narrowed\"").count(), 1);
        assert!(lines.contains("\"attempted_expression\":\"(tcp and port 12345)\""));
        assert!(lines.contains("\"observed_unix_ns\":42"));
        assert!(lines.contains("\"interface\":\"if2\",\"generation\":1"));
    }

    #[test]
    fn launch_packets_can_end_a_managed_session_before_client_acquisition() {
        use fragcap::core::{
            Attribution, CapturedPacket, Fidelity, InterfaceId, Payload, RawPacket,
        };
        use fragcap::{
            BindingPublisher, CaptureScope, RoleBindingInterval, SessionGate, WriteGate,
        };
        let profile = fragcap::Profile::parse(r#"{"schema":1,"kind":"profile","fidelity":"verified","game":{"id":"synthetic","name":"Synthetic","platform":"steam","app_id":"42"},"stage":[{"role":"target","lifecycle":"session","terminal":true,"match":{"exe":"game.exe"}}]}"#).unwrap();
        let config = fragcap::SessionConfig {
            packet_bound: Some(1),
            scope: CaptureScope::Target,
            ..Default::default()
        };
        let mut session = fragcap::CaptureSession::new(profile, config.clone());
        let at = fragcap::Timestamp::from_nanos(10);
        session.attach(at);
        assert!(!session.acquired());
        let publisher = BindingPublisher::default();
        publisher.publish_exact(vec![RoleBindingInterval {
            pid: 101,
            started: Some(at),
            exited: None,
            role: None,
            stage: None,
        }]);
        let (tx, _rx) = std::sync::mpsc::channel();
        let (gate, handle) = SessionGate::new_managed(&config, tx, publisher);
        handle.open_from(at);
        let mut packet = CapturedPacket::from_raw(
            RawPacket::new(at, Payload::copy_from_slice(&[0; 32]), 32),
            InterfaceId::default(),
        );
        packet.attribution = Some(Attribution::new(101, "launcher.exe", Fidelity::Live));
        assert!(gate.admit(&packet));
        assert!(super::stop_on_managed_volume_bound(
            &mut session,
            &handle,
            true
        ));
        assert_eq!(session.stop_reason(), Some(StopReason::VolumeReached));
        assert!(!super::is_active(&session));
    }

    #[cfg(all(feature = "etw", windows))]
    #[test]
    fn managed_publication_excludes_profiled_but_unowned_processes() {
        let at = fragcap::Timestamp::from_nanos(10);
        let profiled = vec![
            fragcap::RoleBindingInterval {
                pid: 101,
                started: Some(at),
                exited: None,
                role: Some("client".into()),
                stage: None,
            },
            fragcap::RoleBindingInterval {
                pid: 202,
                started: Some(at),
                exited: None,
                role: Some("client".into()),
                stage: None,
            },
        ];
        let bindings = super::exact_managed_bindings(profiled, vec![(101, at, None)]);
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].pid, 101);
        assert_eq!(bindings[0].role.as_deref(), Some("client"));
    }

    #[cfg(all(feature = "etw", windows))]
    #[test]
    fn abandoned_release_watch_stops_its_packet_pipeline() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let profile = fragcap::Profile::parse(r#"{"schema":1,"kind":"profile","fidelity":"verified","game":{"id":"synthetic","name":"Synthetic","platform":"steam","app_id":"42"},"stage":[{"role":"target","lifecycle":"session","terminal":true,"match":{"exe":"game.exe"}}]}"#).unwrap();
        let session = fragcap::CaptureSession::new(profile, fragcap::SessionConfig::default());
        let (tee, _rx) = std::sync::mpsc::channel();
        let (_, gate) = fragcap::SessionGate::new(&fragcap::SessionConfig::default(), tee);
        let stop = fragcap::StopHandle::default();
        let stopped = stop.clone();
        let joined = Arc::new(AtomicBool::new(false));
        let done = Arc::clone(&joined);
        let handle = std::thread::spawn(move || {
            while !stopped.is_stopped() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            done.store(true, Ordering::SeqCst);
            fragcap::PipelineReport {
                stats: fragcap::core::CaptureStats::default(),
                ended: fragcap::EndReason::Stopped,
                sink_failures: Vec::new(),
                retirements: Vec::new(),
            }
        });
        let (tx, rx) = std::sync::mpsc::channel();
        drop(tx);
        let mut watch = super::ProcessReleaseWatch::test_receiver(rx);
        watch.packet_capture = Some(super::PacketReleaseCapture {
            handle,
            stop: stop.clone(),
            packet_forward: None,
            gate,
            session,
            acquired: false,
            publisher: fragcap::BindingPublisher::default(),
            stream_reports: Vec::new(),
            ring_evicted: None,
            live: fragcap::LiveStats::default(),
            filter_cursor: 0,
            owner_trace: None,
        });
        assert!(!stop.is_stopped());
        drop(watch);
        assert!(stop.is_stopped());
        assert!(joined.load(Ordering::SeqCst));
    }

    #[test]
    fn completed_acquisition_keeps_its_status_when_observation_ends_early() {
        let mut outcome = super::CaptureOutcome::bare(super::Exit::SUCCESS);
        outcome.acquisition_elapsed = Some(std::time::Duration::from_secs(5));
        outcome.observation_elapsed = Some(std::time::Duration::from_secs(2));
        outcome.capture_return_elapsed = Some(std::time::Duration::from_millis(50));
        outcome.stop_reason = Some(StopReason::Interrupt);
        let mut timing = super::CaptureTiming::default();
        timing.record_outcome(&outcome);
        assert_eq!(
            timing.phase_statuses(),
            [Some("completed"), Some("interrupted"), Some("completed")]
        );

        outcome.exit = super::Exit::FAILURE;
        outcome.stop_reason = None;
        timing.record_outcome(&outcome);
        assert_eq!(
            timing.phase_statuses(),
            [Some("completed"), Some("failed"), Some("completed")]
        );
    }

    #[test]
    fn replay_deadline_clock_is_relative_even_with_epoch_and_reordered_packets() {
        let mut clock = ReplayClock::default();
        let epoch = 1_780_000_000_000_000_000i64;
        assert_eq!(clock.advance(Timestamp::from_nanos(epoch)).as_nanos(), 0);
        assert_eq!(
            clock
                .advance(Timestamp::from_nanos(epoch + 20_000_000_000))
                .as_nanos(),
            20_000_000_000
        );
        assert_eq!(
            clock
                .advance(Timestamp::from_nanos(epoch + 10_000_000_000))
                .as_nanos(),
            20_000_000_000,
            "a reordered packet cannot move the deadline backward"
        );
    }

    #[test]
    fn live_deadline_ticks_cover_busy_sparse_silent_and_pending_acquisition() {
        let epoch = Timestamp::from_nanos(1_780_000_000_000_000_000);
        for packet_count in [100, 1, 0] {
            let profile = fragcap::Profile::parse(r#"{"schema":1,"kind":"profile","fidelity":"verified","game":{"id":"synthetic","name":"Synthetic","platform":"steam","app_id":"42"},"stage":[{"role":"target","lifecycle":"session","terminal":true,"match":{"exe":"game.exe"}}]}"#).unwrap();
            let mut session = fragcap::CaptureSession::new(
                profile,
                fragcap::SessionConfig {
                    duration: Some(std::time::Duration::from_secs(45)),
                    ..fragcap::SessionConfig::default()
                },
            );
            session.attach(Timestamp::from_nanos(0));
            session.on_process_event(fragcap::ProcessEvent::started(42, 1, "game.exe", "", epoch));
            for _ in 0..packet_count {
                session.on_packet(64);
            }
            advance_live_deadline(
                &mut session,
                std::time::Instant::now() - std::time::Duration::from_secs(44),
            );
            assert_eq!(session.stop_reason(), None, "{packet_count} packets");
            advance_live_deadline(
                &mut session,
                std::time::Instant::now() - std::time::Duration::from_secs(45),
            );
            assert_eq!(session.stop_reason(), Some(StopReason::DurationReached));
        }

        let profile = fragcap::Profile::parse(r#"{"schema":1,"kind":"profile","fidelity":"verified","game":{"id":"synthetic","name":"Synthetic","platform":"steam","app_id":"42"},"stage":[{"role":"client","lifecycle":"session","terminal":true,"match":{"exe":"sample_client.exe","descends_from":"platform"}},{"role":"platform","lifecycle":"service","match":{"exe":"steam.exe","path_contains":"steam.exe"}}]}"#).unwrap();
        let mut session = fragcap::CaptureSession::new(
            profile,
            fragcap::SessionConfig {
                exact_stage_ownership: true,
                acquisition_timeout: Some(std::time::Duration::from_secs(60)),
                ..fragcap::SessionConfig::default()
            },
        );
        session.attach(Timestamp::from_nanos(0));
        advance_live_deadline(
            &mut session,
            std::time::Instant::now() - std::time::Duration::from_secs(60),
        );
        assert_eq!(session.stop_reason(), Some(StopReason::AcquisitionTimeout));
    }

    #[cfg(windows)]
    #[test]
    fn orchestrator_binds_a_basename_only_managed_client_from_its_real_process_identity() {
        use crate::emit::{Emitter, Format, Verbosity};
        use fragcap::deep_capture::CaptureProcessEvidence;
        use fragcap::managed_shutdown::ProcessIdentity;
        use fragcap::{CaptureSession, ProcessEvent, SessionConfig, SessionState};
        use std::collections::HashMap;

        let identity = ProcessIdentity::current().unwrap();
        let canonical = identity.path.to_string_lossy();
        let ordinary = canonical.strip_prefix(r"\\?\").unwrap_or(&canonical);
        let image = ordinary.rsplit(['\\', '/']).next().unwrap();
        let expression = format!("(?i)^{}$", regex::escape(ordinary));
        let profile = fragcap::Profile::parse(&serde_json::json!({
            "schema": 1,
            "kind": "profile",
            "fidelity": "verified",
            "game": {"id": "synthetic", "name": "Synthetic", "platform": "steam", "app_id": "42"},
            "stage": [
                {"role": "client", "lifecycle": "session", "terminal": true, "match": {"exe": image, "path_regex": expression, "descends_from": "platform"}},
                {"role": "platform", "lifecycle": "service", "match": {"exe": "Steam.exe", "path_contains": "Steam.exe"}}
            ]
        }).to_string()).unwrap();
        let mut session = CaptureSession::new(
            profile,
            SessionConfig {
                exact_stage_ownership: true,
                ..Default::default()
            },
        );
        let created = i64::try_from(identity.created_unix_nanos()).unwrap();
        let root_at = Timestamp::from_nanos(created - 1_000_000);
        let client_at = Timestamp::from_nanos(created + 1_000_000);
        let root_pid = u32::MAX - 1;
        session.require_owned_platform_root("C:\\Fixture\\Steam.exe");
        session.arm_owned_platform_root(root_pid, 1, root_at, root_at);
        session.attach(Timestamp::from_nanos(0));
        let mut evidence = CaptureProcessEvidence {
            shutdown_scope: vec![identity.path.clone()],
            ..Default::default()
        };
        let mut bound = HashMap::new();
        let mut output = Vec::new();
        let mut emitter = Emitter::new(&mut output, Format::Json, Verbosity::Normal);
        super::apply_event(
            ProcessEvent::started(root_pid, 1, "Steam.exe", "", root_at),
            &mut session,
            &mut bound,
            &mut emitter,
            &mut evidence,
        );
        assert_eq!(session.role_bindings().len(), 1);
        super::apply_event(
            ProcessEvent::started(
                identity.pid,
                root_pid,
                image,
                "untrusted command line",
                client_at,
            ),
            &mut session,
            &mut bound,
            &mut emitter,
            &mut evidence,
        );
        assert_eq!(session.state(), SessionState::Capturing);
        assert_eq!(session.role_bindings().len(), 2);
        assert_eq!(session.tree().nodes().last().unwrap().image(), image);
        assert!(evidence.stage_path_limitations.is_empty());
        assert!(String::from_utf8(output).unwrap().contains("stage.matched"));
    }

    #[cfg(all(feature = "etw", windows))]
    #[test]
    fn passive_live_basename_chain_queries_real_paths_before_retaining_packets() {
        use crate::emit::{Emitter, Format, Verbosity};
        use fragcap::deep_capture::CaptureProcessEvidence;
        use fragcap::managed_shutdown::ProcessIdentity;
        use fragcap::{CaptureSession, PacketDisposition, ProcessEvent, SessionConfig};
        use std::collections::HashMap;
        use std::os::windows::process::CommandExt;
        use std::process::{Child, Command, Stdio};

        struct HiddenChild(Child);
        impl Drop for HiddenChild {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        let publisher = ProcessIdentity::current().expect("current publisher identity");
        let system_root = std::env::var_os("SystemRoot").expect("Windows system root");
        let shell = std::path::PathBuf::from(system_root).join("System32\\cmd.exe");
        let mut command = Command::new(shell);
        command
            .args(["/D", "/Q", "/C", "set /p X="])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        let mut client = HiddenChild(command.spawn().expect("hidden finite client fixture"));
        assert!(
            client.0.try_wait().expect("client wait query").is_none(),
            "the one-process fixture must remain live on its open stdin pipe"
        );
        let client_identity =
            ProcessIdentity::observe(client.0.id()).expect("live client identity");

        let ordinary = |path: &std::path::Path| {
            let text = path.to_string_lossy();
            text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned()
        };
        let publisher_path = ordinary(&publisher.path);
        let client_path = ordinary(&client_identity.path);
        let image = |path: &str| path.rsplit(['\\', '/']).next().unwrap().to_owned();
        let publisher_image = image(&publisher_path);
        let client_image = image(&client_path);
        let profile = |publisher_pattern: String| {
            fragcap::Profile::parse(
                &serde_json::json!({
                    "schema": 1,
                    "kind": "profile",
                    "fidelity": "verified",
                    "game": {"id": "synthetic", "name": "Synthetic"},
                    "stage": [
                        {"role": "client", "lifecycle": "session", "terminal": true,
                         "match": {"exe": client_image, "path_regex":
                            format!("(?i)^{}$", regex::escape(&client_path)),
                            "descends_from": "publisher"}},
                        {"role": "publisher", "lifecycle": "session",
                         "match": {"exe": publisher_image,
                            "path_regex": publisher_pattern}}
                    ]
                })
                .to_string(),
            )
            .expect("synthetic exact chain")
        };
        let publisher_at = Timestamp::from_nanos(
            i64::try_from(publisher.created_unix_nanos()).unwrap() + 1_000_000,
        );
        let client_at = Timestamp::from_nanos(
            i64::try_from(client_identity.created_unix_nanos()).unwrap() + 1_000_000,
        );
        let publisher_event =
            ProcessEvent::started(publisher.pid, 0, &publisher_image, "", publisher_at);
        let client_event = ProcessEvent::started(
            client_identity.pid,
            publisher.pid,
            &client_image,
            "",
            client_at,
        );

        let run = |publisher_pattern: String| {
            let mut session = CaptureSession::new(
                profile(publisher_pattern),
                SessionConfig {
                    exact_stage_ownership: true,
                    ..Default::default()
                },
            );
            session.attach(Timestamp::from_nanos(0));
            let mut evidence = CaptureProcessEvidence::default();
            let mut bound = HashMap::new();
            let mut output = Vec::new();
            let mut emitter = Emitter::new(&mut output, Format::Json, Verbosity::Normal);
            super::apply_live_event(
                publisher_event.clone(),
                &mut session,
                &mut bound,
                &mut emitter,
                &mut evidence,
            );
            assert!(!session.acquired(), "publisher alone is not the client");
            assert_eq!(session.on_packet(64), PacketDisposition::Discarded);
            super::apply_live_event(
                client_event.clone(),
                &mut session,
                &mut bound,
                &mut emitter,
                &mut evidence,
            );
            (session, evidence)
        };

        let (mut exact, exact_evidence) = run(format!("(?i)^{}$", regex::escape(&publisher_path)));
        assert!(exact.acquired(), "the real ordered basename chain acquires");
        assert_eq!(exact.role_bindings().len(), 2);
        assert_eq!(exact.on_packet(64), PacketDisposition::Retained);
        assert_eq!(exact.stats().watching_discarded, 1);
        assert_eq!(exact.stats().retained, 1);
        assert!(exact_evidence.stage_path_limitations.is_empty());

        let (wrong, wrong_evidence) = run(r"(?i)^C:\\Unrelated\\missing\.exe$".into());
        assert!(
            !wrong.acquired(),
            "a wrong exact publisher path must refuse"
        );
        assert_eq!(wrong.stats().retained, 0);
        assert!(!wrong_evidence.stage_path_limitations.is_empty());
        client.0.kill().expect("stop exact hidden client fixture");
        client.0.wait().expect("join exact hidden client fixture");
        assert!(
            client.0.try_wait().expect("client exit query").is_some(),
            "the one owned fixture process must have exited"
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "spawned only by the controlled managed handoff regression"]
    fn orchestrator_handoff_child_waits() {
        std::thread::sleep(std::time::Duration::from_secs(30));
    }

    #[cfg(windows)]
    #[test]
    fn orchestrator_preserves_owned_same_image_handoff_through_final_client() {
        use crate::emit::{Emitter, Format, Verbosity};
        use fragcap::deep_capture::CaptureProcessEvidence;
        use fragcap::managed_shutdown::ProcessIdentity;
        use fragcap::{CaptureSession, PacketDisposition, ProcessEvent, SessionConfig};
        use std::collections::HashMap;
        use std::os::windows::process::CommandExt;
        use std::process::{Child, Command, Stdio};
        use std::time::Duration;

        struct HiddenChild(Child);
        impl HiddenChild {
            fn spawn() -> Self {
                let mut command = Command::new(std::env::current_exe().unwrap());
                command
                    .arg("--ignored")
                    .arg("orchestrator_handoff_child_waits")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
                Self(command.spawn().expect("hidden controlled child"))
            }
            fn stop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        impl Drop for HiddenChild {
            fn drop(&mut self) {
                self.stop();
            }
        }

        let executable = std::env::current_exe().unwrap();
        let canonical = executable.to_string_lossy();
        let ordinary = canonical.strip_prefix(r"\\?\").unwrap_or(&canonical);
        let image = ordinary.rsplit(['\\', '/']).next().unwrap();
        let profile = fragcap::Profile::parse(&serde_json::json!({
            "schema": 1, "kind": "profile", "fidelity": "verified",
            "game": {"id": "synthetic", "name": "Synthetic", "platform": "steam", "app_id": "42"},
            "stage": [
                {"role": "client", "lifecycle": "session", "terminal": true,
                 "match": {"exe": image, "path_regex": format!("(?i)^{}$", regex::escape(ordinary)), "descends_from": "platform"}},
                {"role": "platform", "lifecycle": "service", "match": {"exe": "Steam.exe"}}
            ]
        }).to_string()).unwrap();
        let mut first = HiddenChild::spawn();
        let first_identity = ProcessIdentity::observe(first.0.id()).unwrap();
        let root_at = Timestamp::from_nanos(
            i64::try_from(first_identity.created_unix_nanos()).unwrap() - 1_000_000,
        );
        let mut session = CaptureSession::new(
            profile,
            SessionConfig {
                managed_client_handoff: true,
                exact_stage_ownership: true,
                acquisition_timeout: Some(Duration::from_secs(60)),
                duration: Some(Duration::from_secs(6)),
                ..Default::default()
            },
        );
        let root_pid = u32::MAX - 1;
        let launcher_pid = u32::MAX - 2;
        let bootstrap_pid = u32::MAX - 3;
        session.require_owned_platform_root("C:\\Fixture\\Steam.exe");
        session.arm_owned_platform_root(root_pid, 1, root_at, root_at);
        session.attach(root_at);
        let mut evidence = CaptureProcessEvidence {
            shutdown_scope: vec![first_identity.path.clone()],
            ..Default::default()
        };
        let mut bound = HashMap::new();
        let mut output = Vec::new();
        let mut emitter = Emitter::new(&mut output, Format::Json, Verbosity::Normal);
        macro_rules! apply {
            ($event:expr) => {
                super::apply_event(
                    $event,
                    &mut session,
                    &mut bound,
                    &mut emitter,
                    &mut evidence,
                )
            };
        }
        apply!(ProcessEvent::started(root_pid, 1, "Steam.exe", "", root_at));
        let first_at =
            Timestamp::from_nanos(i64::try_from(first_identity.created_unix_nanos()).unwrap());
        apply!(ProcessEvent::started(
            first.0.id(),
            root_pid,
            image,
            "",
            first_at
        ));
        assert!(session.acquired());
        apply!(ProcessEvent::started(
            launcher_pid,
            first.0.id(),
            "launcher.exe",
            "",
            Timestamp::from_nanos(first_at.as_nanos() + 1)
        ));
        first.stop();
        apply!(ProcessEvent::Exited {
            pid: first_identity.pid,
            at: Timestamp::from_nanos(first_at.as_nanos() + 2)
        });
        assert!(!session.acquired());
        assert_eq!(session.stop_reason(), None);

        let mut second = HiddenChild::spawn();
        let second_identity = ProcessIdentity::observe(second.0.id()).unwrap();
        let second_at =
            Timestamp::from_nanos(i64::try_from(second_identity.created_unix_nanos()).unwrap());
        apply!(ProcessEvent::started(
            second.0.id(),
            launcher_pid,
            image,
            "",
            second_at
        ));
        assert!(session.acquired());
        apply!(ProcessEvent::started(
            bootstrap_pid,
            second.0.id(),
            "bootstrap.exe",
            "",
            Timestamp::from_nanos(second_at.as_nanos() + 1)
        ));
        second.stop();
        apply!(ProcessEvent::Exited {
            pid: second_identity.pid,
            at: Timestamp::from_nanos(second_at.as_nanos() + 2)
        });
        assert!(!session.acquired());
        assert_eq!(session.stop_reason(), None);

        let third = HiddenChild::spawn();
        let third_identity = ProcessIdentity::observe(third.0.id()).unwrap();
        let third_at =
            Timestamp::from_nanos(i64::try_from(third_identity.created_unix_nanos()).unwrap());
        apply!(ProcessEvent::started(
            third.0.id(),
            bootstrap_pid,
            image,
            "",
            third_at
        ));
        assert!(session.acquired());
        assert_eq!(session.on_packet(64), PacketDisposition::Retained);
        assert_eq!(session.stats().retained, 1);
        assert_eq!(
            session.stop_reason(),
            None,
            "no cleanup can start during the owned handoff"
        );
        assert_eq!(
            evidence
                .stage_transitions
                .iter()
                .filter(|stage| stage.role == "client"
                    && stage.kind == fragcap::deep_capture::StageTransitionKind::Matched)
                .count(),
            3
        );
        session.on_tick(Timestamp::from_nanos(third_at.as_nanos() + 6_000_000_000));
        assert_eq!(session.stop_reason(), Some(StopReason::DurationReached));
    }

    #[cfg(all(feature = "etw", windows))]
    #[test]
    fn process_forwarder_reports_watcher_loss_after_acquisition() {
        let (event_tx, event_rx) = std::sync::mpsc::channel();
        let (merged_tx, merged_rx) = std::sync::mpsc::channel();
        drop(event_tx);

        forward_process_events(event_rx, merged_tx);

        assert!(matches!(merged_rx.recv(), Ok(DriverMsg::WatcherLost)));
    }

    #[cfg(all(feature = "etw", windows))]
    #[test]
    fn queued_process_events_are_retained_after_the_terminal_decision() {
        let (merged_tx, merged_rx) = std::sync::mpsc::channel();
        merged_tx
            .send(DriverMsg::Packet(1, Timestamp::from_nanos(1)))
            .unwrap();
        merged_tx
            .send(DriverMsg::Proc(ProcessEvent::started(
                9,
                1,
                "parent.exe",
                "parent",
                Timestamp::from_nanos(4),
            )))
            .unwrap();
        merged_tx.send(DriverMsg::WatcherLost).unwrap();
        drop(merged_tx);
        let mut evidence = CaptureProcessEvidence::default();

        drain_queued_process_evidence(&merged_rx, &mut evidence);

        assert_eq!(evidence.events.len(), 1);
        assert_eq!(evidence.events[0].pid(), 9);
        assert_eq!(evidence.events_unretained, 0);
    }

    #[test]
    fn platform_dispatch_waits_for_the_exact_root_and_is_issued_once() {
        let mut gate = PlatformDispatchGate::default();
        gate.arm(Some(42));
        let wrong_pid = vec![(
            41,
            Some(Arc::from("platform")),
            Some(StageId::new("platform")),
        )];
        let wrong_role = vec![(42, Some(Arc::from("client")), Some(StageId::new("client")))];
        let exact = vec![(
            42,
            Some(Arc::from("platform")),
            Some(StageId::new("platform")),
        )];
        assert!(!gate.observe(&wrong_pid));
        assert!(!gate.observe(&wrong_role));
        assert!(gate.observe(&exact));
        assert!(!gate.observe(&exact), "the retained dispatch is one-shot");
    }

    #[test]
    fn receipt_bound_basename_event_is_the_only_dispatch_trigger() {
        let profile = fragcap::Profile::parse(r#"{"schema":1,"kind":"profile","fidelity":"verified","game":{"id":"synthetic","name":"Synthetic","platform":"steam","app_id":"42"},"stage":[{"role":"client","lifecycle":"session","terminal":true,"match":{"exe":"sample_client.exe","descends_from":"platform"}},{"role":"platform","lifecycle":"service","match":{"exe":"steam.exe","path_contains":"steam.exe"}}]}"#).unwrap();
        let mut session = fragcap::CaptureSession::new(
            profile,
            fragcap::SessionConfig {
                exact_stage_ownership: true,
                ..fragcap::SessionConfig::default()
            },
        );
        let at = fragcap::Timestamp::from_nanos;
        session.require_owned_platform_root("C:\\Steam\\steam.exe");
        session.attach(at(0));
        session.arm_owned_platform_root(42, 7, at(5), at(8));
        let mut gate = PlatformDispatchGate::default();
        gate.arm(Some(42));
        session.on_process_event(fragcap::ProcessEvent::started(
            41,
            7,
            "steam.exe",
            "",
            at(6),
        ));
        assert!(!gate.observe(&session.role_bindings()));
        session.on_process_event(fragcap::ProcessEvent::started(
            42,
            7,
            "steam.exe",
            "",
            at(6),
        ));
        assert!(gate.observe(&session.role_bindings()));
        assert!(!gate.observe(&session.role_bindings()));
        session.on_process_event(fragcap::ProcessEvent::started(
            43,
            42,
            "sample_client.exe",
            "",
            at(9),
        ));
        assert!(session
            .role_bindings()
            .iter()
            .any(|(pid, role, _)| { *pid == 43 && role.as_deref() == Some("client") }));
    }

    #[test]
    fn query_verified_existing_platform_snapshot_dispatches_once_and_binds_new_client() {
        let profile = fragcap::Profile::parse(r#"{"schema":1,"kind":"profile","fidelity":"verified","game":{"id":"synthetic","name":"Synthetic","platform":"steam","app_id":"42"},"stage":[{"role":"client","lifecycle":"session","terminal":true,"match":{"exe":"sample_client.exe","descends_from":"platform"}},{"role":"platform","lifecycle":"service","match":{"exe":"steam.exe","path_contains":"steam.exe"}}]}"#).unwrap();
        let mut session = fragcap::CaptureSession::new(
            profile,
            fragcap::SessionConfig {
                managed_client_handoff: true,
                exact_stage_ownership: true,
                ..fragcap::SessionConfig::default()
            },
        );
        let at = fragcap::Timestamp::from_nanos;
        session.require_owned_platform_root("C:\\Steam\\steam.exe");
        session.arm_existing_platform_root(42, at(1));
        session.attach(at(10));
        session.apply_snapshot(&[fragcap::ProcessRecord::new(42, 7, "steam.exe")], at(10));
        let mut gate = PlatformDispatchGate::default();
        gate.arm(Some(42));
        assert!(gate.observe(&session.role_bindings()));
        assert!(!gate.observe(&session.role_bindings()));
        session.on_process_event(fragcap::ProcessEvent::started(
            43,
            42,
            "sample_client.exe",
            "",
            at(20),
        ));
        assert!(session.acquired());
        assert!(session
            .role_bindings()
            .iter()
            .any(|(pid, role, _)| { *pid == 43 && role.as_deref() == Some("client") }));
    }

    #[cfg(windows)]
    #[test]
    fn existing_platform_is_rechecked_by_generation_before_dispatch() {
        use fragcap::managed_launch::{
            DirectExecutableLaunch, PlatformClientLaunch, PlatformDispatch,
        };
        let current = fragcap::managed_shutdown::ProcessIdentity::current().unwrap();
        let platform = PlatformClientLaunch::new(
            "steam",
            DirectExecutableLaunch::new(
                current.path.clone(),
                current.path.parent().unwrap().to_path_buf(),
                Vec::new(),
            )
            .unwrap(),
            PlatformDispatch::SteamApp {
                application_id: "42".into(),
            },
        )
        .unwrap()
        .with_existing_root(current.pid, current.created_unix_nanos())
        .unwrap();
        assert!(super::verify_existing_platform_root(&platform).is_ok());
        let changed = platform
            .with_existing_root(current.pid, current.created_unix_nanos() + 1)
            .unwrap();
        assert!(super::verify_existing_platform_root(&changed).is_err());
    }

    #[test]
    fn failed_cold_platform_can_bind_only_the_created_direct_alternate() {
        let profile = fragcap::Profile::parse(r#"{"schema":1,"kind":"profile","fidelity":"verified","game":{"id":"synthetic","name":"Synthetic","platform":"steam","app_id":"42"},"stage":[{"role":"client","lifecycle":"session","terminal":true,"match":{"exe":"sample_client.exe","descends_from":"platform"}},{"role":"platform","lifecycle":"service","match":{"exe":"steam.exe","path_contains":"steam.exe"}}]}"#).unwrap();
        let at = fragcap::Timestamp::from_nanos;
        let mut session = fragcap::CaptureSession::new(
            profile,
            fragcap::SessionConfig {
                managed_client_handoff: true,
                exact_stage_ownership: true,
                ..fragcap::SessionConfig::default()
            },
        );
        session.require_owned_platform_root("C:\\Steam\\steam.exe");
        session.attach(at(0));
        session.arm_direct_alternate_root("C:\\Game\\sample_client.exe", 43, 7, at(5), at(8));
        session.on_process_event(fragcap::ProcessEvent::started(
            41,
            7,
            "sample_client.exe",
            "",
            at(6),
        ));
        assert!(!session.acquired());
        session.on_process_event(fragcap::ProcessEvent::started(
            43,
            7,
            "sample_client.exe",
            "",
            at(6),
        ));
        assert!(session.acquired());
    }

    // A run that ended with no sink failure is a success on any surface.
    #[test]
    fn no_sink_failure_is_always_a_success() {
        assert_eq!(final_exit(false, false, None).code(), 0);
        assert_eq!(final_exit(false, true, None).code(), 0);
    }

    // A sink failure is an unrecoverable end for `run` and `tap` (exit 1), but the
    // defined clean stop for an extcap capture, whose single sink is the
    // analyzer's FIFO: the analyst closing it ends the run at exit 0, with the
    // loss accounting still surfaced in the summary (Codex review of PR #34).
    #[test]
    fn a_sink_failure_ends_cleanly_only_for_an_extcap_capture() {
        assert_eq!(
            final_exit(true, false, None).code(),
            1,
            "run/tap: a sink failure is a failure"
        );
        assert_eq!(
            final_exit(true, true, None).code(),
            0,
            "extcap: a FIFO disconnect is a clean stop"
        );
    }

    #[test]
    fn an_incomplete_or_ambiguous_chain_is_a_failure() {
        assert_eq!(
            final_exit(false, false, Some(StopReason::AcquisitionTimeout)).code(),
            1
        );
        assert_eq!(
            final_exit(false, false, Some(StopReason::AmbiguousStageMatch)).code(),
            1
        );
    }

    #[test]
    fn process_terminal_truth_distinguishes_interrupt_and_watcher_loss() {
        assert_eq!(process_terminal_state(None), "complete");
        assert_eq!(
            process_terminal_state(Some(StopReason::Interrupt)),
            "partial"
        );
        assert_eq!(
            process_terminal_state(Some(StopReason::ProcessWatcherLost)),
            "failed"
        );
    }
}

// S069 T030, T031, T032. `LiveStatusDisplay::tick` is the one call site that
// decides among a terminal redraw, a non-terminal heartbeat, and the JSON
// `capture.progress` event; these tests exercise the decision directly,
// independent of a real ETW/live capture, per research R-5.
#[cfg(all(feature = "etw", windows))]
#[cfg(test)]
mod live_status_display_tests {
    use super::*;
    use crate::emit::{Format, Verbosity};
    use crate::live_status::LiveStatusSnapshot;
    use std::time::Duration;

    fn snapshot() -> LiveStatusSnapshot {
        LiveStatusSnapshot {
            elapsed: Duration::from_secs(1),
            process: None,
            admitted_packets: 1,
            admitted_bytes: 2,
            byte_bound: None,
            packet_bound: None,
            active_endpoints: 0,
            narrowed: false,
            watch_discarded: 0,
            out_of_window_discarded: 0,
            scope_discarded: 0,
            scope_unresolved_discarded: 0,
            scope_unresolved_admitted: 0,
            direction_discarded: 0,
            direction_unknown_discarded: 0,
            buffer_dropped: 0,
            sink_dropped: 0,
            holder_tally: Vec::new(),
        }
    }

    fn run(format: Format, verbosity: Verbosity, is_terminal: bool) -> (String, bool) {
        let mut buf: Vec<u8> = Vec::new();
        let mut emitter = Emitter::new(&mut buf, format, verbosity);
        let now = std::time::Instant::now();
        let mut display = LiveStatusDisplay {
            redraw: live_status::redraw::RedrawState::new(),
            heartbeat: live_status::heartbeat::Heartbeat::new(now),
            is_terminal,
            suppressed: false,
            next_tick_at: now,
        };
        display.tick(&mut emitter, &snapshot(), now);
        let text = String::from_utf8(buf).unwrap();
        let has_escape = text.contains('\x1b');
        (text, has_escape)
    }

    #[test]
    fn json_format_emits_capture_progress_and_never_a_redraw_or_heartbeat() {
        let (text, has_escape) = run(Format::Json, Verbosity::Normal, true);
        assert!(text.contains("\"event\":\"capture.progress\""));
        assert!(!has_escape, "no redraw in json mode");
        assert!(
            !text.contains("still capturing"),
            "no heartbeat in json mode"
        );
    }

    #[test]
    fn live_progress_labels_gate_admission_when_a_sink_has_lost_a_packet() {
        let mut live = snapshot();
        live.admitted_packets = 5;
        live.admitted_bytes = 500;
        live.sink_dropped = 1;
        let (human, _) = live_status::render_status(&live, false, None);
        assert!(human.contains("admitted"));
        assert!(human.contains("5 pkts, 500 bytes"));
        assert!(!human.contains("written"));
        let heartbeat =
            live_status::heartbeat::render_heartbeat(live.elapsed, live.admitted_packets);
        assert!(heartbeat.contains("5 packets admitted"));
        let json = capture_progress_event(&live).render(std::time::UNIX_EPOCH);
        assert!(json.contains("\"admitted_packets\":5"));
        assert!(json.contains("\"admitted_bytes\":500"));
        assert!(json.contains("\"sink_dropped\":1"));
        assert!(!json.contains("\"packets\":5"));
    }

    #[test]
    fn human_terminal_normal_draws_a_frame_with_no_prior_erase() {
        let (text, has_escape) = run(Format::Human, Verbosity::Normal, true);
        assert!(!has_escape, "the first frame has nothing to erase yet");
        assert!(text.contains("fragcap"));
    }

    #[test]
    fn human_non_terminal_never_draws_a_redraw_frame() {
        // A fresh Heartbeat's interval starts at construction, so it is not
        // due on this immediate tick; this test asserts the terminal branch
        // is correctly skipped, not heartbeat timing (already covered in
        // `live_status::heartbeat`'s own tests).
        let (text, has_escape) = run(Format::Human, Verbosity::Normal, false);
        assert!(
            !has_escape,
            "the non-terminal path never writes an escape byte"
        );
        assert!(
            !text.contains("fragcap"),
            "no redraw block on a non-terminal stream"
        );
    }

    #[test]
    fn quiet_and_silent_suppress_the_human_display_entirely() {
        for verbosity in [Verbosity::Quiet, Verbosity::Silent] {
            let (terminal_text, _) = run(Format::Human, verbosity, true);
            assert!(
                terminal_text.is_empty(),
                "quiet/silent must suppress the terminal redraw"
            );
            let (non_terminal_text, _) = run(Format::Human, verbosity, false);
            assert!(
                non_terminal_text.is_empty(),
                "quiet/silent must suppress the heartbeat too"
            );
        }
    }

    // S069 T038, SC-002. The standing regression test SC-002 names by name:
    // a non-terminal run, driven across several ticks mixing ordinary
    // progress lines and at least one due heartbeat, must never write an
    // escape byte anywhere in the whole captured stream. T024 and T032 each
    // cover one piece of this (the heartbeat line alone, stdout isolation);
    // this test is the one that scans the *whole* accumulated non-terminal
    // stream, which is the specific claim SC-002 makes.
    #[test]
    fn a_non_terminal_run_across_several_ticks_never_writes_an_escape_byte() {
        let mut buf: Vec<u8> = Vec::new();
        let mut emitter = Emitter::new(&mut buf, Format::Human, Verbosity::Normal);
        let start = std::time::Instant::now();
        let mut display = LiveStatusDisplay {
            redraw: live_status::redraw::RedrawState::new(),
            heartbeat: live_status::heartbeat::Heartbeat::new(start),
            is_terminal: false,
            suppressed: false,
            next_tick_at: start,
        };

        // Ordinary progress lines interleave with ticks, exactly as
        // `drive_live`'s loop calls `emitter.progress` (via `apply_event` or
        // `narration.poll`) before each `display.tick` call.
        emitter.progress("stage matched: target pid 44460 sample_client.exe");
        display.tick(&mut emitter, &snapshot(), start);

        // No further progress line for a long stretch: the heartbeat must
        // fire without ever emitting a redraw or a color code.
        let later = start + Duration::from_secs(31);
        display.tick(&mut emitter, &snapshot(), later);

        let even_later = later + Duration::from_secs(31);
        display.tick(&mut emitter, &snapshot(), even_later);

        let text = String::from_utf8(buf).unwrap();
        assert!(
            !text.contains('\x1b'),
            "a non-terminal run must never write an escape byte, found in: {text:?}"
        );
        assert!(
            text.contains("stage matched"),
            "the ordinary progress line must still appear"
        );
        assert!(
            text.matches("still capturing").count() >= 1,
            "at least one heartbeat line must have fired across two 31-second gaps"
        );
    }

    // S069, Codex P1 review of PR #196. `tick_due` is `drive_live`'s own
    // gate against redrawing or emitting a JSON event once per packet on a
    // busy capture; this exercises the gate directly, independent of
    // `tick()`'s own content (which the tests above already cover).
    #[test]
    fn tick_due_paces_independently_of_how_often_it_is_polled() {
        let start = std::time::Instant::now();
        let mut display = LiveStatusDisplay {
            redraw: live_status::redraw::RedrawState::new(),
            heartbeat: live_status::heartbeat::Heartbeat::new(start),
            is_terminal: true,
            suppressed: false,
            next_tick_at: start + DISPLAY_TICK_INTERVAL,
        };
        // Polling many times within the interval, as a busy capture's
        // per-packet loop iterations would, must not be due even once.
        for millis in 0..DISPLAY_TICK_INTERVAL.as_millis() as u64 {
            assert!(
                !display.tick_due(start + std::time::Duration::from_millis(millis)),
                "must not be due before the interval elapses"
            );
        }
        assert!(display.tick_due(start + DISPLAY_TICK_INTERVAL));

        let mut buf: Vec<u8> = Vec::new();
        let mut emitter = Emitter::new(&mut buf, Format::Human, Verbosity::Normal);
        display.tick(&mut emitter, &snapshot(), start + DISPLAY_TICK_INTERVAL);
        // A call to `tick` reschedules the next deadline forward, so a
        // caller checking `tick_due` again immediately after is not due
        // again until the next full interval.
        assert!(!display.tick_due(start + DISPLAY_TICK_INTERVAL));
    }

    // S069, Codex P1 review of PR #196. `sink_failure_is_clean` is `true`
    // only for `extcap` (`commands/extcap.rs` passes the literal `true`);
    // `LiveStatusDisplay::new` takes it directly as `suppressed`, so this
    // asserts the whole display, redraw and heartbeat alike, goes silent
    // for that case regardless of format or verbosity (FR-008).
    #[test]
    fn an_extcap_capture_suppresses_the_whole_display() {
        let now = std::time::Instant::now();
        for is_terminal in [true, false] {
            let mut buf: Vec<u8> = Vec::new();
            let mut emitter = Emitter::new(&mut buf, Format::Human, Verbosity::Normal);
            let mut display = LiveStatusDisplay::new(now, true);
            display.is_terminal = is_terminal;
            display.tick(&mut emitter, &snapshot(), now + Duration::from_secs(60));
            let text = String::from_utf8(buf).unwrap();
            assert!(
                text.is_empty(),
                "an extcap capture (is_terminal={is_terminal}) must emit nothing from the \
                 live display, found: {text:?}"
            );
        }

        let mut buf: Vec<u8> = Vec::new();
        let mut emitter = Emitter::new(&mut buf, Format::Json, Verbosity::Normal);
        let mut display = LiveStatusDisplay::new(now, true);
        display.tick(&mut emitter, &snapshot(), now);
        assert!(
            String::from_utf8(buf).unwrap().is_empty(),
            "an extcap capture must not emit capture.progress either"
        );
    }
}
