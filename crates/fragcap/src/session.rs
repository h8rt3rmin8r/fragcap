// SPDX-License-Identifier: Apache-2.0

//! The capture session lifecycle, specification sections 10.4 through 10.6.
//!
//! A session moves through five states. It arms before any target exists, so the
//! capture handle is open and the watcher attached before the launcher
//! authentication exchange that section 5.2 says is the most information-dense
//! traffic of the session. While no stage has matched it discards packets, and
//! it counts every one it discards (constitution P-4). On the first stage match
//! it begins retaining, at no setup cost because the handle is already open. It
//! stops on the first of six conditions, and every one produces the same orderly
//! shutdown.
//!
//! ```text
//! Arming --attach--> Watching --first match--> Capturing --stop--> Draining --finalize--> Complete
//!                    Watching --acquisition timeout--> Complete
//! ```
//!
//! This slice models the lifecycle as a decision over an event and packet
//! stream, so the whole of sections 10.4 through 10.6 is tested against scripted
//! inputs with no capture driver, no elevation, and no game. Wiring the session
//! to a live `PacketSource`, installing filters, and stamping the role and stage
//! onto an [`Attribution`](fragcap_core::attribution::Attribution) are S13 and
//! S14.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use fragcap_core::attribution::{Attribution, Fidelity, StageId};
use fragcap_core::error::{AttrError, SourceError};
use fragcap_core::filter::FilterProgram;
use fragcap_core::flow::{Direction as PacketDirection, Endpoint, FlowKey};
use fragcap_core::link::LinkType;
use fragcap_core::packet::{CapturedPacket, RawPacket, Timestamp};
use fragcap_core::process::tree::NodeId;
use fragcap_core::process::{ProcessEvent, ProcessId, ProcessRecord, ProcessTree};
use fragcap_core::stats::SourceStats;
use fragcap_core::traits::{FlowAttributor, GateDecision, GateRejection, PacketSource, WriteGate};

use fragcap_profile::matching::{stage_for, stage_identity_holds};
use fragcap_profile::schema::{Lifecycle, Profile};

/// The five states of specification section 10.5.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionState {
    /// Opening the capture handle and attaching the watcher, before any target.
    Arming,
    /// Armed, no target matched, discarding packets.
    Watching,
    /// A stage has matched; packets are retained.
    Capturing,
    /// A stop condition was met; the buffer is draining and sinks are finishing.
    Draining,
    /// Shutdown is complete and the capture is valid.
    Complete,
}

/// Why capture ended, per specification section 10.6.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    /// The elapsed duration reached the configured bound.
    DurationReached,
    /// The captured bytes or packets reached the configured bound.
    VolumeReached,
    /// The profile's terminal stage exited.
    TerminalStageExited,
    /// Every matched non-service process exited and no stage remained awaited.
    AllProcessesExited,
    /// An operator interrupt was received.
    Interrupt,
    /// An unrecoverable sink error occurred.
    SinkError,
    /// No target was acquired, or an awaited terminal stage did not bind,
    /// before the acquisition timeout elapsed.
    AcquisitionTimeout,
    /// A matched managed client handed off to owned descendants, but no exact
    /// successor bound before the authorized acquisition deadline.
    HandoffIncomplete,
    /// More than one process satisfied one declared stage identity. No later
    /// candidate is bound or promoted to terminal ownership.
    AmbiguousStageMatch,
    /// The exact owned platform root exited before its terminal client bound.
    PlatformExitedBeforeClient,
    /// The declared client identity appeared outside the exact platform tree.
    EscapedPlatformClient,
    /// The retained title dispatch failed after the platform root was observed.
    PlatformDispatchFailed,
    /// The exact prepared platform root could not be created.
    PlatformStartFailed,
    /// Process lifecycle observation ended before terminal ownership completed.
    ProcessWatcherLost,
}

/// What the session decided for one packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PacketDisposition {
    /// Dropped, because no target was acquired yet. Counted, per P-4.
    Discarded,
    /// Kept, because a target is being captured.
    Retained,
}

/// What a capture writes out, as distinct from what it observes.
///
/// Specification section 12.3 places this decision in userspace, on every
/// packet, independent of whatever kernel filter happens to be installed. Slice
/// S064 is where that was implemented; before it the only gate tested the
/// capture window and the volume bound, so everything on the wire reached the
/// file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CaptureScope {
    /// Packets with a proven bound stage or allowed role, plus observed packets
    /// whose owner remains unknown after bounded resolution. Unknown-owner
    /// packets retain no target identity or role in the output.
    ///
    /// The default. fragcap's claim is process attribution, and a user reading
    /// that expects the file to hold their target's traffic. Before slice S064
    /// it held everything on the wire: the first real end-to-end run returned a
    /// file that was 91 percent other processes' traffic, because the narrowed
    /// kernel filter cannot engage until the target opens its first socket and
    /// nothing in the write path made the decision that specification section
    /// 12.3 places in userspace. S217 keeps packets with unresolved ownership
    /// visible and marked unattributed, while excluding proven unrelated ones.
    #[default]
    Target,
    /// Everything captured, which is the behavior before slice S064.
    ///
    /// Still a real use: correlating the target against the rest of the machine,
    /// and debugging attribution itself, both of which need the traffic that
    /// resolves to nothing or to something else.
    All,
}

impl CaptureScope {
    /// Whether this scope admits a packet with the given attribution.
    ///
    /// `allowed_roles` is the `--roles` set, or `None` for unscoped. A packet is
    /// "bound" when the session's binding snapshot stamped it, which is the same
    /// condition that puts `role=` and `stage=` into the written packet comment,
    /// so the file's contents and the file's own annotations cannot disagree.
    fn admits(self, attribution: Option<&Attribution>, allowed_roles: Option<&[String]>) -> bool {
        match self {
            CaptureScope::All => true,
            CaptureScope::Target => {
                let Some(attr) = attribution else {
                    // P-4 keeps an observed packet whose owner could not be
                    // established. The packet remains explicitly unattributed
                    // in every sink; this does not assert target membership.
                    return true;
                };
                let bound = attr.stage.is_some() || attr.role.is_some();
                if !bound {
                    return false;
                }
                // Belt and braces, and knowingly so. `CaptureSession::match_and_bind`
                // already refuses to bind a stage whose role is outside the set,
                // so a stamped packet's role is always allowed and this test
                // cannot currently fail. It is kept because the gate should
                // assert its own contract rather than inherit it from an
                // invariant three modules away: if binding ever stamps a stage it
                // does not trigger on, retention stays scoped without anyone
                // having to remember this coupling.
                match (allowed_roles, attr.role.as_deref()) {
                    // Unscoped roles: every bound stage is in scope.
                    (None, _) => true,
                    // Scoped roles, and the packet names one: membership decides.
                    (Some(allowed), Some(role)) => allowed.iter().any(|r| r == role),
                    // Scoped roles, and the packet carries a stage but no role.
                    // Admitted: it is bound to the profile, and refusing it would
                    // drop the target's own traffic over a stage that simply did
                    // not name a role.
                    (Some(_), None) => true,
                }
            }
        }
    }
}

/// The bounds an operator sets on a session, and what it writes out.
///
/// Every bound is optional. The acquisition timeout and the duration are
/// measured from the instant the session was armed (decision D-5).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionConfig {
    /// How long Watching waits for a target before giving up. Unset means the
    /// session waits, ending instead by the duration bound or an interrupt.
    pub acquisition_timeout: Option<Duration>,
    /// The wall-clock bound on the whole session, from arm.
    pub duration: Option<Duration>,
    /// The retained-packet bound.
    pub packet_bound: Option<u64>,
    /// The retained-byte bound.
    pub byte_bound: Option<u64>,
    /// What reaches the sinks. Defaults to [`CaptureScope::Target`].
    pub scope: CaptureScope,
    /// A requested known packet direction, or `None` for both directions.
    pub direction: Option<PacketDirection>,
    /// The `--roles` set, or `None` when unscoped. Read only under
    /// [`CaptureScope::Target`], where it is what makes the run's `roles ...
    /// (enforced)` line true of packet retention rather than only of which
    /// stages trigger acquisition.
    pub allowed_roles: Option<Vec<String>>,
    /// Apply S111's exact publisher-chain ownership rules: one process per
    /// declared role, and keep the acquisition deadline active until the
    /// terminal stage binds. False for ordinary authored profiles.
    pub exact_stage_ownership: bool,
    /// Managed Deep Capture may follow a proven client-to-descendant handoff.
    /// Ordinary Capture leaves this false and keeps its terminal exit rule.
    pub managed_client_handoff: bool,
}

/// The session's own accounting.
///
/// Separate from [`CaptureStats`](fragcap_core::stats::CaptureStats) because the
/// Watching discard happens upstream of the pipeline whose conservation identity
/// that structure carries (decision D-4). `WatcherReport` and `SourceStats` set
/// the same precedent: a component's own counts are a value the run assembles
/// alongside the capture's. The discard is nonetheless named and surfaced, which
/// is what P-4 requires.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionStats {
    /// Packets discarded while Watching, before a target was acquired.
    pub watching_discarded: u64,
    /// Packets retained while Capturing.
    pub retained: u64,
    /// Bytes retained while Capturing.
    pub retained_bytes: u64,
    /// Packets offered while the session was neither Watching nor Capturing:
    /// before it armed, or after a stop condition moved it to Draining. Counted
    /// so that no packet handed to the session escapes the accounting, which is
    /// the whole of P-4; a discard path without a counter is a defect.
    pub discarded_out_of_window: u64,
}

impl SessionStats {
    /// Every packet handed to the session: retained, discarded while watching,
    /// or discarded out of window, and nothing else. This is the session's
    /// conservation identity, and it holds for every call to
    /// [`on_packet`](CaptureSession::on_packet) regardless of state.
    pub fn observed(&self) -> u64 {
        self.watching_discarded
            .saturating_add(self.retained)
            .saturating_add(self.discarded_out_of_window)
    }
}

/// One bound process, tracked for the stop conditions of section 10.6.
///
/// Only the fields the stop conditions read are kept: the operating system
/// identifier the exit event names, whether the stage is terminal, whether it is
/// a service (which section 10.4 never awaits), and whether the process is still
/// live.
struct Binding {
    id: NodeId,
    role: String,
    terminal: bool,
    service: bool,
    live: bool,
}

/// A prepared platform path becomes process authority only after a launch
/// receipt and a matching creation event. A snapshot cannot supply that event.
struct OwnedPlatformRoot {
    path: String,
    image_name: String,
    receipt: Option<OwnedPlatformReceipt>,
}

struct OwnedPlatformReceipt {
    pid: u32,
    parent: u32,
    earliest: Timestamp,
    latest: Timestamp,
    existing: bool,
}

impl OwnedPlatformRoot {
    fn matches(&self, node: &fragcap_core::process::ProcessNode) -> bool {
        let Some(receipt) = &self.receipt else {
            return false;
        };
        if node.pid().get() != receipt.pid
            || !node.is_live()
            || !node.image_name().eq_ignore_ascii_case(&self.image_name)
        {
            return false;
        }
        if !receipt.existing {
            let Some(started) = node.started() else {
                return false;
            };
            if node.parent_pid().get() != receipt.parent
                || started < receipt.earliest
                || started > receipt.latest
            {
                return false;
            }
        }
        if node.image().contains('\\') || node.image().contains('/') {
            let observed = canonical_process_path_spelling(node.image());
            let prepared = canonical_process_path_spelling(&self.path);
            observed.eq_ignore_ascii_case(&prepared)
        } else {
            true
        }
    }
}

fn canonical_process_path_spelling(path: &str) -> String {
    let ordinary = if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else {
        path.strip_prefix(r"\\?\").unwrap_or(path).to_string()
    };
    ordinary.replace('/', "\\")
}

/// A capture session driven by an event and packet stream.
pub struct CaptureSession {
    state: SessionState,
    profile: Profile,
    config: SessionConfig,
    tree: ProcessTree,
    stats: SessionStats,
    armed_at: Option<Timestamp>,
    /// Live ETW event times are wall-clock Unix nanos while deadline ticks are
    /// monotonic nanos since arm. This anchor translates only phase decisions;
    /// process identity and packet evidence keep their original timestamps.
    event_clock_origin: Option<Timestamp>,
    stop: Option<StopReason>,
    bindings: Vec<Binding>,
    /// Roles of non-service stages that have not yet bound a process. A stage is
    /// awaited only while its role is in this set.
    pending_nonservice: Vec<String>,
    /// Count of bound non-service processes still live.
    live_nonservice: u64,
    /// Whether a selected terminal stage has not yet bound exactly once. An
    /// acquisition timeout remains active while this is true.
    pending_terminal: bool,
    /// The predecessor whose exact owned descendants may supply a replacement
    /// terminal client. None outside the managed provisional handoff state.
    provisional_client: Option<NodeId>,
    /// The current verified terminal client's observation clock origin.
    /// Cleared during a proven handoff so a successor receives its full bound.
    observation_started_at: Option<Timestamp>,
    /// Stages needed to establish process identity. Exact stored chains also
    /// bind the ancestors of selected roles. Packet retention still uses the
    /// original `SessionConfig::allowed_roles` set in the write gate.
    binding_roles: Option<Vec<String>>,
    owned_platform_root: Option<OwnedPlatformRoot>,
    fallback_client_root: Option<OwnedPlatformRoot>,
    /// A bounded read-only setup observation can keep folding candidate exits
    /// until its caller's deadline without changing Capture's stop semantics.
    observe_until_explicit_stop: bool,
}

impl CaptureSession {
    /// A new session in Arming, over a validated profile. Unscoped: every stage
    /// the profile declares may trigger and be captured.
    pub fn new(profile: Profile, config: SessionConfig) -> Self {
        Self::new_scoped(profile, config, None)
    }

    /// A new session scoped to a set of roles, per specification FR-011b.
    ///
    /// `allowed_roles` of `None` is the unscoped session [`new`](Self::new)
    /// builds. An ordinary profile binds only selected roles. An exact stored
    /// chain also binds the selected roles' declared ancestors so a scoped
    /// terminal can prove ancestry. The write gate retains only selected roles.
    pub fn new_scoped(
        profile: Profile,
        config: SessionConfig,
        allowed_roles: Option<Vec<String>>,
    ) -> Self {
        let binding_roles = if config.exact_stage_ownership {
            ancestor_binding_roles(&profile, allowed_roles)
        } else {
            allowed_roles
        };
        let allowed = |role: &str| role_in(&binding_roles, role);
        let pending_nonservice = profile
            .stages()
            .iter()
            .filter(|s| s.lifecycle() != Lifecycle::Service)
            .filter(|s| allowed(s.role()))
            .map(|s| s.role().to_string())
            .collect();
        let pending_terminal = config.exact_stage_ownership
            && profile
                .stages()
                .iter()
                .any(|s| s.is_terminal() && allowed(s.role()));
        CaptureSession {
            state: SessionState::Arming,
            profile,
            config,
            tree: ProcessTree::new(),
            stats: SessionStats::default(),
            armed_at: None,
            event_clock_origin: None,
            stop: None,
            bindings: Vec::new(),
            pending_nonservice,
            live_nonservice: 0,
            pending_terminal,
            provisional_client: None,
            observation_started_at: None,
            binding_roles,
            owned_platform_root: None,
            fallback_client_root: None,
            observe_until_explicit_stop: false,
        }
    }

    /// Keep process observation active across transient candidate exits. The
    /// caller must enforce its own finite deadline and stop explicitly.
    pub fn observe_until_explicit_stop(&mut self) {
        self.observe_until_explicit_stop = true;
    }

    /// Require a receipt-gated owned platform root rather than a profile-only
    /// platform match. Call before folding the startup snapshot.
    pub fn require_owned_platform_root(&mut self, executable: &str) {
        let image_name = executable
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(executable)
            .to_string();
        self.owned_platform_root = Some(OwnedPlatformRoot {
            path: executable.to_string(),
            image_name,
            receipt: None,
        });
    }

    /// Arm the exact created process with the launch call's observed interval.
    /// The receipt is never used to inspect or control the process.
    pub fn arm_owned_platform_root(
        &mut self,
        pid: u32,
        parent: u32,
        earliest: Timestamp,
        latest: Timestamp,
    ) {
        if let Some(root) = &mut self.owned_platform_root {
            root.receipt = Some(OwnedPlatformReceipt {
                pid,
                parent,
                earliest,
                latest,
                existing: false,
            });
        }
    }

    /// Bind a query-verified startup snapshot to one existing platform root.
    /// This does not grant process control or claim a new creation event.
    pub fn arm_existing_platform_root(&mut self, pid: u32, created: Timestamp) {
        if let Some(root) = &mut self.owned_platform_root {
            root.receipt = Some(OwnedPlatformReceipt {
                pid,
                parent: 0,
                earliest: created,
                latest: created,
                existing: true,
            });
        }
    }

    /// Bind a direct final client only after the cold platform root failed to
    /// start and the exact alternate named in the plan was created.
    pub fn arm_direct_alternate_root(
        &mut self,
        executable: &str,
        pid: u32,
        parent: u32,
        earliest: Timestamp,
        latest: Timestamp,
    ) {
        self.fallback_client_root = Some(OwnedPlatformRoot {
            path: executable.to_string(),
            image_name: executable
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or(executable)
                .to_string(),
            receipt: Some(OwnedPlatformReceipt {
                pid,
                parent,
                earliest,
                latest,
                existing: false,
            }),
        });
    }

    /// Arm the session: the capture handle is open and the watcher attached.
    /// Arming to Watching. A no-op if the session is not in Arming.
    pub fn attach(&mut self, at: Timestamp) {
        if self.state == SessionState::Arming {
            self.state = SessionState::Watching;
            self.armed_at = Some(at);
        }
    }

    /// Anchor live event timestamps to the monotonic session deadline clock.
    /// Offline timelines already share one clock and leave this unset.
    pub fn set_event_clock_origin(&mut self, wall_at_arm: Timestamp) {
        self.event_clock_origin = Some(wall_at_arm);
    }

    /// Fold one process event into the session: apply it to the tree, match and
    /// bind a start, handle a bound exit. The event carries its own timestamp;
    /// wall-clock bounds are checked in [`on_tick`](CaptureSession::on_tick).
    pub fn on_process_event(&mut self, event: ProcessEvent) {
        self.on_process_event_with_verified_path(event, None);
    }

    /// Whether a basename-only live start could match a declared path-bound
    /// stage. Callers use this before a narrow, query-only path observation;
    /// an arbitrary process name never triggers a process handle.
    pub fn needs_verified_start_path(&self, event: &ProcessEvent) -> bool {
        let ProcessEvent::Started { image, .. } = event else {
            return false;
        };
        if image.contains(['\\', '/']) {
            return false;
        }
        self.profile.stages().iter().any(|stage| {
            role_in(&self.binding_roles, stage.role())
                && (stage.predicates().path_contains().is_some()
                    || stage.predicates().path_regex().is_some())
                && stage
                    .predicates()
                    .exe()
                    .is_some_and(|pattern| pattern.matches(image))
        })
    }

    /// Fold an event with a separately verified executable path. The producer
    /// must prove the observed process generation before supplying this value;
    /// neither managed nor ordinary Capture may promote an ETW basename alone.
    pub fn on_process_event_with_verified_path(
        &mut self,
        event: ProcessEvent,
        verified_path: Option<Arc<str>>,
    ) {
        if !self.is_active() {
            return;
        }
        let at = event.at();
        let pid = event.pid();
        let is_start = matches!(event, ProcessEvent::Started { .. });
        let is_exit = matches!(event, ProcessEvent::Exited { .. });
        self.tree.apply_with_verified_path(event, verified_path);

        if is_start {
            self.match_and_bind(pid, at);
        } else if is_exit {
            self.on_bound_exit(pid, at);
        }
    }

    /// Fold a startup snapshot of already-running processes into the session and
    /// match them, so a process already running when the session armed can acquire
    /// the target without a later start event (attach-to-running, section 15.7).
    ///
    /// The process watcher takes a query-only toolhelp snapshot at arm; the
    /// capture path folds it here. Each snapshot process is matched exactly as a
    /// start event is, in creation order so `descends_from` resolves against an
    /// ancestor bound first, and a non-service match transitions Watching to
    /// Capturing just as [`on_process_event`](Self::on_process_event) does. It
    /// opens no process handle and reads only the image name and path the snapshot
    /// already carries (constitution P-1).
    ///
    /// A no-op unless the session is active. Idempotent: a node already bound is
    /// left alone, because [`ProcessTree::bind_stage`] binds at most once, so
    /// applying the same snapshot twice acquires nothing new.
    pub fn apply_snapshot(&mut self, records: &[ProcessRecord], at: Timestamp) {
        if !self.is_active() {
            return;
        }
        // Fold parent-first. The tree resolves a snapshot record's ancestry link
        // against nodes already folded, with no retroactive linking, and toolhelp
        // enumeration gives no creation-order guarantee, so a child can precede
        // its parent in the raw snapshot. Folding in that order would leave the
        // child's ancestry unresolved and a `descends_from` stage would never bind
        // (review of PR #84). Ordering parent-first makes the ancestry link and
        // the node-identifier match order below both correct.
        let ordered = parent_first(records);
        self.tree.apply_snapshot_at(&ordered, at);
        // Match in creation (node identifier) order, which now visits a parent
        // before its children, so an ancestor a `descends_from` predicate names is
        // bound before its descendant is evaluated, exactly as `bind_stages` and
        // the offline acquisition loop do.
        let mut nodes: Vec<(u32, u32)> = self
            .tree
            .nodes()
            .map(|n| (n.id().get(), n.pid().0))
            .collect();
        nodes.sort_by_key(|(node_id, _)| *node_id);
        for (_, pid) in nodes {
            self.match_and_bind(pid, at);
        }
    }

    /// One packet arrived. Discard and count while Watching, retain and count
    /// while Capturing, and in any other state discard into the out-of-window
    /// counter (a packet still draining in after a stop, or one handed over
    /// before the session armed): counted, never silently dropped, per P-4.
    pub fn on_packet(&mut self, len: u32) -> PacketDisposition {
        match self.state {
            SessionState::Watching => {
                self.stats.watching_discarded = self.stats.watching_discarded.saturating_add(1);
                PacketDisposition::Discarded
            }
            SessionState::Capturing => {
                self.stats.retained = self.stats.retained.saturating_add(1);
                self.stats.retained_bytes = self.stats.retained_bytes.saturating_add(len as u64);
                self.check_volume_bounds();
                PacketDisposition::Retained
            }
            SessionState::Arming | SessionState::Draining | SessionState::Complete => {
                self.stats.discarded_out_of_window =
                    self.stats.discarded_out_of_window.saturating_add(1);
                PacketDisposition::Discarded
            }
        }
    }

    /// The clock advanced. Fire the acquisition timeout while no stage has
    /// acquired or while an allowed terminal stage is still pending, and the
    /// duration bound from any active state. Both are measured from arm.
    pub fn on_tick(&mut self, now: Timestamp) {
        if self.is_active() && (self.state == SessionState::Watching || self.pending_terminal) {
            if let (Some(timeout), Some(armed)) = (self.config.acquisition_timeout, self.armed_at) {
                if elapsed(armed, now) >= timeout {
                    let reason = if self.provisional_client.is_some() {
                        StopReason::HandoffIncomplete
                    } else {
                        StopReason::AcquisitionTimeout
                    };
                    if self.state == SessionState::Watching {
                        self.stop = Some(reason);
                        self.state = SessionState::Complete;
                    } else {
                        self.stop(reason);
                    }
                    return;
                }
            }
        }
        if self.is_active() {
            let origin = if self.config.managed_client_handoff {
                self.observation_started_at
            } else {
                self.armed_at
            };
            if let (Some(dur), Some(origin)) = (self.config.duration, origin) {
                if elapsed(origin, now) >= dur {
                    self.stop(StopReason::DurationReached);
                }
            }
        }
    }

    /// An operator interrupt: a normal stop, not an abort.
    pub fn on_interrupt(&mut self) {
        self.stop(StopReason::Interrupt);
    }

    /// A sink failed unrecoverably.
    pub fn on_sink_error(&mut self) {
        self.stop(StopReason::SinkError);
    }

    /// Stop for a volume bound that was already met.
    ///
    /// The volume bound is normally reached through [`on_packet`](Self::on_packet)
    /// as retained packets accumulate. A zero bound (`--max-packets 0` or
    /// `--max-bytes 0`) is met before any packet is retained, so no `on_packet`
    /// ever runs to fire it; the write gate rejects every packet and forwards no
    /// receipt. The driver calls this once, immediately after acquisition, when a
    /// zero bound is configured, so the stop reason is the promised
    /// [`VolumeReached`](StopReason::VolumeReached) rather than a later
    /// source-exhausted reason. It cannot be folded into the acquisition
    /// transition, because the offline driver detects acquisition by the session
    /// resting in [`Capturing`](SessionState::Capturing), which an immediate stop
    /// would skip past. A no-op once the session is no longer active.
    pub fn on_volume_reached(&mut self) {
        self.stop(StopReason::VolumeReached);
    }

    /// Finish draining: Draining to Complete. A no-op in any other state.
    pub fn finalize(&mut self) {
        if self.state == SessionState::Draining {
            self.state = SessionState::Complete;
        }
    }

    /// The current state.
    pub fn state(&self) -> SessionState {
        self.state
    }

    /// Whether the selected terminal client has acquired an exact-chain packet
    /// window. Ordinary profiles continue to use their first non-service stage.
    pub fn acquired(&self) -> bool {
        self.state == SessionState::Capturing
            && (!(self.config.managed_client_handoff || self.config.exact_stage_ownership)
                || !self.pending_terminal)
    }

    /// The session's accounting.
    pub fn stats(&self) -> SessionStats {
        self.stats
    }

    /// Why capture stopped, once it has.
    pub fn stop_reason(&self) -> Option<StopReason> {
        self.stop
    }

    /// The process tree, carrying the bindings this session applied.
    pub fn tree(&self) -> &ProcessTree {
        &self.tree
    }

    /// The stage bindings the session has applied, as `(pid, role, stage)`.
    ///
    /// The snapshot source for [`RoleStampingAttributor`]. A node bound to a
    /// stage carries the stage's role name, and the stage identifier is that
    /// same name (a stage binds as `StageId::new(role)`), so both are reported:
    /// the role for [`Attribution::with_role`] and the stage for
    /// [`Attribution::with_stage`]. A node with no bound stage is omitted, so
    /// the orchestrator republishes only what has matched.
    pub fn role_bindings(&self) -> Vec<(u32, Option<Arc<str>>, Option<StageId>)> {
        self.tree
            .nodes()
            .filter_map(|n| {
                n.stage()
                    .map(|s| (n.pid().get(), Some(Arc::from(s.as_str())), Some(s.clone())))
            })
            .collect()
    }

    /// Exact stage-bound process lifetimes for packet role stamping. Historical
    /// instances remain present so a buffered packet is judged at its own time,
    /// while a reused PID cannot inherit an earlier client's role.
    pub fn role_binding_intervals(&self) -> Vec<RoleBindingInterval> {
        self.tree
            .nodes()
            .filter_map(|node| {
                node.stage().map(|stage| RoleBindingInterval {
                    pid: node.pid().get(),
                    started: node.started(),
                    exited: node.exited(),
                    role: Some(Arc::from(stage.as_str())),
                    stage: Some(stage.clone()),
                })
            })
            .collect()
    }

    // -- internals --------------------------------------------------------

    fn is_active(&self) -> bool {
        matches!(
            self.state,
            SessionState::Arming | SessionState::Watching | SessionState::Capturing
        )
    }

    fn match_and_bind(&mut self, pid: u32, at: Timestamp) {
        let Some(id) = self.tree.resolve(ProcessId(pid), at) else {
            return;
        };
        if self.tree.node(id).and_then(|node| node.stage()).is_some() {
            return;
        }
        let stage = if self.fallback_client_root.as_ref().is_some_and(|root| {
            root.matches(self.tree.node(id).expect("resolved process node exists"))
        }) {
            self.profile
                .stages()
                .iter()
                .find(|stage| stage.is_terminal() && stage.role() == "client")
        } else if let Some(root) = &self.owned_platform_root {
            let node = self.tree.node(id).expect("resolved process node exists");
            if root.matches(node) {
                self.profile
                    .stages()
                    .iter()
                    .find(|stage| stage.role() == "platform")
            } else {
                stage_for(&self.profile, &self.tree, id).filter(|stage| stage.role() != "platform")
            }
        } else {
            stage_for(&self.profile, &self.tree, id)
        };
        let decision = stage.map(|s| {
            (
                StageId::new(s.role()),
                s.lifecycle(),
                s.is_terminal(),
                s.role().to_string(),
            )
        });
        let Some((sid, lifecycle, terminal, role)) = decision else {
            if self.fallback_client_root.is_none()
                && self.owns_platform_client()
                && self.profile.stages().iter().any(|stage| {
                    stage.is_terminal()
                        && role_in(&self.binding_roles, stage.role())
                        && stage.predicates().descends_from() == Some("platform")
                        && stage_identity_holds(stage, &self.tree, id)
                })
            {
                self.stop(StopReason::EscapedPlatformClient);
            }
            return;
        };
        // A stage outside the identity set cannot bind. Exact-chain ancestors
        // may bind for identity while the write gate still excludes their
        // packets when they were not selected by `--roles`.
        if !role_in(&self.binding_roles, &role) {
            return;
        }
        if self.config.managed_client_handoff && terminal {
            if let (Some(wait), Some(armed)) = (self.config.acquisition_timeout, self.armed_at) {
                if elapsed(armed, self.event_deadline_time(at)) >= wait {
                    let reason = if self.provisional_client.is_some() {
                        StopReason::HandoffIncomplete
                    } else {
                        StopReason::AcquisitionTimeout
                    };
                    self.stop(reason);
                    return;
                }
            }
        }
        if self.config.exact_stage_ownership
            && self.bindings.iter().any(|binding| binding.role == role)
        {
            let proven_successor = self.config.managed_client_handoff
                && terminal
                && self
                    .provisional_client
                    .is_some_and(|predecessor| self.tree.descends_from(id, predecessor))
                && !self
                    .bindings
                    .iter()
                    .any(|binding| binding.terminal && binding.live);
            if !proven_successor {
                self.stop(StopReason::AmbiguousStageMatch);
                return;
            }
        }
        if self.tree.bind_stage(id, sid) {
            let service = lifecycle == Lifecycle::Service;
            let platform = role == "platform";
            // A process whose exit was delivered before its start is bound
            // already exited: the tree joins a held exit on the start event, so
            // the node is not live even though this is its first appearance to
            // the session. Such a binding must not add to the live count.
            let already_exited = self.tree.node(id).map(|n| !n.is_live()).unwrap_or(false);
            if !service {
                self.pending_nonservice.retain(|r| r != &role);
                if !already_exited {
                    self.live_nonservice = self.live_nonservice.saturating_add(1);
                }
            }
            self.bindings.push(Binding {
                id,
                role,
                terminal,
                service,
                live: !already_exited,
            });
            if terminal {
                self.pending_terminal = false;
                if self.config.managed_client_handoff {
                    self.provisional_client = None;
                    self.observation_started_at = Some(self.event_deadline_time(at));
                }
            }
            // Only a non-service match acquires the target. Section 10.4: a
            // service is never awaited during acquisition, so a persistent
            // service that appears while Watching binds for attribution but does
            // not begin capturing, which would otherwise disable the acquisition
            // timeout and retain service noise before any target exists.
            if !service
                && self.state == SessionState::Watching
                && (!self.config.managed_client_handoff || terminal)
                && (!self.config.exact_stage_ownership || !self.pending_terminal)
            {
                self.state = SessionState::Capturing;
            }
            // A target already gone by the time we see it start is the exit it
            // is: a terminal that has exited still stops capture, and a stale
            // live count cannot otherwise block AllProcessesExited.
            if already_exited {
                if platform && self.owns_platform_client() && self.pending_terminal {
                    self.stop(StopReason::PlatformExitedBeforeClient);
                } else {
                    self.note_bound_exit(
                        terminal,
                        id,
                        self.tree.node(id).and_then(|n| n.exited()).unwrap_or(at),
                    );
                }
            }
        }
    }

    fn on_bound_exit(&mut self, pid: u32, at: Timestamp) {
        let Some(id) = self.tree.resolve(ProcessId(pid), at) else {
            return;
        };
        let mut hit: Option<(bool, bool, bool)> = None; // (terminal, service, platform)
        if let Some(b) = self.bindings.iter_mut().find(|b| b.id == id && b.live) {
            b.live = false;
            hit = Some((b.terminal, b.service, b.role == "platform"));
        }
        let Some((terminal, service, platform)) = hit else {
            return;
        };
        if platform
            && self.owns_platform_client()
            && self.pending_terminal
            && self.provisional_client.is_none()
        {
            self.stop(StopReason::PlatformExitedBeforeClient);
            return;
        }
        if !service {
            self.live_nonservice = self.live_nonservice.saturating_sub(1);
        }
        self.note_bound_exit(terminal, id, at);
    }

    /// Apply the stop conditions an exit can trigger. The caller has already
    /// adjusted the live count; this decides whether the exit ends capture.
    fn note_bound_exit(&mut self, terminal: bool, id: NodeId, at: Timestamp) {
        if terminal {
            if self.config.managed_client_handoff {
                let owned_handoff = self
                    .tree
                    .nodes()
                    .any(|node| node.is_live() && self.tree.descends_from(node.id(), id));
                let within_wait = self
                    .config
                    .acquisition_timeout
                    .zip(self.armed_at)
                    .is_some_and(|(wait, armed)| {
                        elapsed(armed, self.event_deadline_time(at)) < wait
                    });
                if owned_handoff && within_wait {
                    self.provisional_client = Some(id);
                    self.pending_terminal = true;
                    self.observation_started_at = None;
                    return;
                }
                if owned_handoff {
                    self.stop(StopReason::HandoffIncomplete);
                    return;
                }
            }
            self.stop(StopReason::TerminalStageExited);
            return;
        }
        // All matched non-service processes have exited and no non-service stage
        // is still awaited. A provisional managed client is still awaiting its
        // exact successor even if an intermediate launcher has also exited.
        // A live service does not affect this ordinary stop rule (decision D-6).
        if !self.observe_until_explicit_stop
            && self.state == SessionState::Capturing
            && self.provisional_client.is_none()
            && self.pending_nonservice.is_empty()
            && self.live_nonservice == 0
        {
            self.stop(StopReason::AllProcessesExited);
        }
    }

    fn event_deadline_time(&self, at: Timestamp) -> Timestamp {
        self.event_clock_origin.map_or(at, |origin| {
            Timestamp::from_nanos(at.nanos_since(origin).max(0))
        })
    }

    fn check_volume_bounds(&mut self) {
        let hit_packets = self
            .config
            .packet_bound
            .is_some_and(|b| self.stats.retained >= b);
        let hit_bytes = self
            .config
            .byte_bound
            .is_some_and(|b| self.stats.retained_bytes >= b);
        if hit_packets || hit_bytes {
            self.stop(StopReason::VolumeReached);
        }
    }

    /// Enter the shutdown common to every stop condition. Sets the reason and
    /// moves to Draining, from which [`finalize`](CaptureSession::finalize)
    /// completes. A no-op once the session is no longer active, so the first
    /// stop condition to occur wins.
    fn stop(&mut self, reason: StopReason) {
        if self.is_active() {
            self.stop = Some(reason);
            self.state = SessionState::Draining;
        }
    }

    /// Record failure of the separately authorized title dispatch.
    pub fn on_platform_dispatch_failure(&mut self) {
        self.stop(StopReason::PlatformDispatchFailed);
    }

    /// Record failure to create the exact prepared platform root.
    pub fn on_platform_start_failure(&mut self) {
        self.stop(StopReason::PlatformStartFailed);
    }

    /// Record loss of lifecycle observation while acquisition is incomplete.
    pub fn on_process_watcher_lost(&mut self) {
        self.stop(StopReason::ProcessWatcherLost);
    }

    fn owns_platform_client(&self) -> bool {
        self.config.exact_stage_ownership
            && self.profile.game().platform().is_some()
            && self
                .profile
                .stages()
                .iter()
                .any(|stage| stage.role() == "platform" && stage.lifecycle() == Lifecycle::Service)
    }
}

/// Elapsed time from `from` to `to`, clamped at zero (time does not run
/// backward across a session's own clock).
fn elapsed(from: Timestamp, to: Timestamp) -> Duration {
    Duration::from_nanos(to.nanos_since(from).max(0) as u64)
}

/// Whether a role is in scope: always so when the run is unscoped (`None`),
/// otherwise only when the set names it.
fn role_in(allowed: &Option<Vec<String>>, role: &str) -> bool {
    allowed
        .as_ref()
        .is_none_or(|set| set.iter().any(|r| r == role))
}

/// Include only declared ancestors needed to prove a selected exact stage's
/// `descends_from` predicate. This does not widen packet retention: the write
/// gate reads the original selected roles from `SessionConfig`.
fn ancestor_binding_roles(profile: &Profile, selected: Option<Vec<String>>) -> Option<Vec<String>> {
    let mut roles = selected?;
    let mut index = 0;
    while index < roles.len() {
        let parent = profile
            .stages()
            .iter()
            .find(|stage| stage.role() == roles[index])
            .and_then(|stage| stage.predicates().descends_from());
        if let Some(parent) = parent {
            if !roles.iter().any(|role| role == parent) {
                roles.push(parent.to_string());
            }
        }
        index += 1;
    }
    Some(roles)
}

/// Order snapshot records so a parent precedes its children.
///
/// The tree resolves a snapshot record's ancestry against nodes already folded,
/// with no retroactive linking, and toolhelp enumeration gives no creation-order
/// guarantee, so folding a child before its parent leaves the child's ancestry
/// unresolved. A stable Kahn-style pass emits a record once its parent is
/// external to the snapshot (a root) or already emitted. Records left in a cycle,
/// which real process ancestry does not form, are appended in input order so none
/// is dropped. The record count is a process count, so the quadratic worst case
/// is not a concern.
fn parent_first(records: &[ProcessRecord]) -> Vec<ProcessRecord> {
    use std::collections::HashSet;
    let present: HashSet<u32> = records.iter().map(|r| r.pid).collect();
    let mut emitted: HashSet<u32> = HashSet::new();
    let mut order: Vec<ProcessRecord> = Vec::with_capacity(records.len());
    loop {
        let mut progressed = false;
        for r in records {
            if emitted.contains(&r.pid) {
                continue;
            }
            let parent_ready = !present.contains(&r.parent) || emitted.contains(&r.parent);
            if parent_ready {
                order.push(r.clone());
                emitted.insert(r.pid);
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }
    for r in records {
        if !emitted.contains(&r.pid) {
            order.push(r.clone());
        }
    }
    order
}

/// One stage-bound process lifetime in the published packet role map.
#[derive(Clone)]
pub struct RoleBindingInterval {
    /// Process identifier, interpreted only with this instance's bounds.
    pub pid: u32,
    /// Creation instant, when known from the event or startup snapshot.
    pub started: Option<Timestamp>,
    /// Exit instant; packets at or after it cannot inherit this role.
    pub exited: Option<Timestamp>,
    /// Bound profile role.
    pub role: Option<Arc<str>>,
    /// Bound profile stage.
    pub stage: Option<StageId>,
}

impl RoleBindingInterval {
    fn contains(&self, at: Timestamp) -> bool {
        self.started.is_none_or(|start| at >= start) && self.exited.is_none_or(|exit| at < exit)
    }
}

/// A PID may have several historical exact instances during one managed run.
type BindingMap = HashMap<u32, Vec<RoleBindingInterval>>;

fn bound_at(map: &BindingMap, pid: u32, at: Timestamp) -> Option<&RoleBindingInterval> {
    let mut candidates = map.get(&pid)?.iter().filter(|binding| binding.contains(at));
    let first = candidates.next()?;
    candidates.next().is_none().then_some(first)
}

/// A handle that publishes new role and stage bindings to a live
/// [`RoleStampingAttributor`].
///
/// The orchestrator keeps a clone of this after the attributor is handed to the
/// pipeline, so that when the session binds a new stage it republishes the
/// updated snapshot. The write is rare (a process start or exit) and swaps an
/// `Arc` under a short-held lock; the per-packet read on the capture threads
/// clones the current `Arc` without contending with a writer for longer than
/// the swap, which is what keeps the acquisition path off a lock it holds.
#[derive(Clone, Default)]
pub struct BindingPublisher {
    cell: Arc<Mutex<Arc<BindingMap>>>,
    revision: Arc<(Mutex<u64>, std::sync::Condvar)>,
}

impl BindingPublisher {
    /// Replace the published snapshot with these bindings.
    ///
    /// Takes the whole set rather than a delta: the session already knows every
    /// binding it has applied ([`CaptureSession::role_bindings`]), and
    /// republishing the whole set is simpler than reconciling a delta and
    /// cannot leave a stale entry behind.
    pub fn publish(&self, bindings: Vec<(u32, Option<Arc<str>>, Option<StageId>)>) {
        self.publish_exact(
            bindings
                .into_iter()
                .map(|(pid, role, stage)| RoleBindingInterval {
                    pid,
                    started: None,
                    exited: None,
                    role,
                    stage,
                })
                .collect(),
        );
    }

    /// Publish exact process lifetimes after an event fold. This keeps the
    /// packet path independent from mutable process-tree locks.
    pub fn publish_exact(&self, bindings: Vec<RoleBindingInterval>) {
        let mut map: BindingMap = HashMap::new();
        for binding in bindings {
            map.entry(binding.pid).or_default().push(binding);
        }
        *self.cell.lock().expect("binding publisher lock") = Arc::new(map);
        let (lock, changed) = &*self.revision;
        let mut revision = lock.lock().expect("binding revision lock");
        *revision = revision.saturating_add(1);
        changed.notify_all();
    }

    /// The current snapshot, cloned by pointer.
    fn snapshot(&self) -> Arc<BindingMap> {
        Arc::clone(&self.cell.lock().expect("binding publisher lock"))
    }

    fn contains_at(&self, pid: u32, at: Timestamp) -> bool {
        bound_at(&self.snapshot(), pid, at).is_some()
    }

    fn contains_role_at(&self, pid: u32, at: Timestamp, roles: &[String]) -> bool {
        bound_at(&self.snapshot(), pid, at)
            .and_then(|binding| binding.role.as_deref())
            .is_some_and(|role| roles.iter().any(|allowed| allowed == role))
    }

    fn wait_for_match(&self, pid: u32, at: Timestamp, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        let (lock, changed) = &*self.revision;
        let mut revision = lock.lock().expect("binding revision lock");
        loop {
            if self.contains_at(pid, at) {
                return true;
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (next, _) = changed
                .wait_timeout(revision, remaining)
                .expect("binding revision lock");
            revision = next;
        }
    }

    fn wait_for_revision(&self, timeout: Duration) {
        let (lock, changed) = &*self.revision;
        let revision = lock.lock().expect("binding revision lock");
        let current = *revision;
        drop(
            changed
                .wait_timeout_while(revision, timeout, |value| *value == current)
                .expect("binding revision lock"),
        );
    }
}

/// A [`FlowAttributor`] decorator that stamps the profile role and stage onto
/// an attribution the inner attributor resolved.
///
/// The seam that joins the capture session's profile knowledge to the packet
/// path without either the pipeline or the attribution crate learning about
/// profiles (constitution P-3). It wraps the real attributor as a shared
/// `Arc<dyn FlowAttributor>`, resolves through it, and then, if the resolved
/// process identifier is in the published binding map, applies
/// [`Attribution::with_role`] and [`Attribution::with_stage`]. Those fields
/// already exist on [`Attribution`], so this changes no type; it only populates
/// what the writers already emit.
///
/// It performs no packet acquisition and adds no drop path, so P-3 and P-4 both
/// hold. It lives in the facade `session` module because that is the one place
/// already above both `fragcap-capture` and `fragcap-attr`.
///
/// `Clone` shares the inner attributor and the binding publisher by pointer, so
/// a clone reads the same published snapshot. The orchestrator keeps a clone as
/// an endpoint reader when the stamper itself is moved into the pipeline on the
/// live run-from-arm path (slice 017).
#[derive(Clone)]
pub struct RoleStampingAttributor {
    inner: Arc<dyn FlowAttributor>,
    publisher: BindingPublisher,
}

impl RoleStampingAttributor {
    /// Wrap the real attributor. Bindings are empty until the first
    /// [`BindingPublisher::publish`].
    pub fn new(inner: Arc<dyn FlowAttributor>) -> Self {
        RoleStampingAttributor {
            inner,
            publisher: BindingPublisher::default(),
        }
    }

    /// A handle the orchestrator keeps to publish bindings after this
    /// attributor has been handed to the pipeline.
    pub fn publisher(&self) -> BindingPublisher {
        self.publisher.clone()
    }

    /// Resolve a bound socket that sent this exact TCP packet. Only a live
    /// socket row in the bound process generation can seed a connection
    /// origin; a retained row or PID 0 cannot.
    pub fn resolve_tcp_sender(&self, packet: &CapturedPacket) -> Option<Attribution> {
        match self.resolve_tcp_sender_evidence(packet)? {
            fragcap_core::pipeline::TcpSenderEvidence::Bound(owner) => Some(owner),
            fragcap_core::pipeline::TcpSenderEvidence::WireOnly(_) => None,
        }
    }

    /// Resolve the exact wire sender even when it is outside the selected
    /// process tree. An unbound sender labels only its own packet and cannot
    /// seed inherited ownership for a later TCP frame.
    pub fn resolve_tcp_sender_evidence(
        &self,
        packet: &CapturedPacket,
    ) -> Option<fragcap_core::pipeline::TcpSenderEvidence> {
        let flow = packet.flow?;
        if flow.proto != fragcap_core::flow::Proto::Tcp || packet.tcp_flags.is_none() {
            return None;
        }
        let bytes = packet.data.get(packet.network_offset?..)?;
        let head = fragcap_core::parse::raw_transport_head(bytes).ok()?;
        if head.transport != flow.proto
            || !((head.source == flow.local && head.destination == flow.remote)
                || (head.source == flow.remote && head.destination == flow.local))
        {
            return None;
        }
        let oriented = FlowKey::new(flow.proto, head.source, head.destination);
        let mut owner = self.inner.resolve(&oriented, packet.ts)?;
        if owner.pid == 0 || owner.fidelity != Fidelity::Live || owner.socket_created_at.is_none() {
            return None;
        }
        let snapshot = self.publisher.snapshot();
        let Some(binding) = bound_at(&snapshot, owner.pid, packet.ts) else {
            return Some(fragcap_core::pipeline::TcpSenderEvidence::WireOnly(owner));
        };
        // A same-PID binding without process-generation proof cannot classify
        // this wire sender as either the bound target or an unrelated process.
        let started = binding.started?;
        if owner.socket_created_at? < started {
            return None;
        }
        if let Some(role) = &binding.role {
            owner = owner.with_role(role);
        }
        if let Some(stage) = &binding.stage {
            owner = owner.with_stage(stage.clone());
        }
        Some(fragcap_core::pipeline::TcpSenderEvidence::Bound(owner))
    }
}

impl FlowAttributor for RoleStampingAttributor {
    fn resolve(&self, key: &FlowKey, at: Timestamp) -> Option<Attribution> {
        let snapshot = self.publisher.snapshot();
        let original = self.inner.resolve(key, at);
        // A loopback flow has two local socket-table orientations. Its canonical
        // port order identifies the conversation, not the selected process.
        // Consult both exact pairs and choose only one distinct bound owner.
        // The ordinary index still owns creation-time, retention and total rank.
        let mut attribution = if key.proto == fragcap_core::flow::Proto::Tcp
            && key.local.ip().is_loopback()
            && key.remote.ip().is_loopback()
            && key.local != key.remote
        {
            let reversed_key = FlowKey::new(key.proto, key.remote, key.local);
            let reversed = self.inner.resolve(&reversed_key, at);
            let first = original
                .as_ref()
                .filter(|owner| bound_at(&snapshot, owner.pid, at).is_some());
            let second = reversed
                .as_ref()
                .filter(|owner| bound_at(&snapshot, owner.pid, at).is_some());
            match (first, second) {
                (Some(first), Some(second)) => {
                    if first.pid != second.pid || first.process != second.process {
                        // Optional attribution cannot name competing owners.
                        // Keep it unresolved; the existing gate counts refusal.
                        return None;
                    }
                    if second.fidelity == fragcap_core::attribution::Fidelity::Retained {
                        second.clone()
                    } else {
                        first.clone()
                    }
                }
                (Some(owner), None) | (None, Some(owner)) => owner.clone(),
                (None, None) => original?,
            }
        } else {
            original?
        };
        if let Some(binding) = bound_at(&snapshot, attribution.pid, at) {
            if let Some(role) = &binding.role {
                attribution = attribution.with_role(role);
            }
            if let Some(stage) = &binding.stage {
                attribution = attribution.with_stage(stage.clone());
            }
        }
        Some(attribution)
    }

    /// Forwards to the inner attributor. Slice 015: the pipeline control thread
    /// drives the refresh through the shared `Arc<dyn FlowAttributor>`, which is
    /// this decorator, so the refresh must reach the real attributor it wraps
    /// rather than stopping here. Before 015 `refresh` was `&mut self` and could
    /// not be forwarded, which is why the CLI kept a separate refresh thread.
    fn refresh(&self) -> Result<(), AttrError> {
        self.inner.refresh()
    }

    /// Forwards to the inner attributor, so the control thread learns the
    /// section 11.2 cadence of whatever real attributor this wraps.
    fn wants_refresh(&self) -> bool {
        self.inner.wants_refresh()
    }

    /// The active endpoints restricted to those belonging to profiled processes.
    ///
    /// Specification section 12.2 narrows the kernel filter to endpoints owned by
    /// profiled processes. This decorator holds the session's binding snapshot,
    /// whose keys are exactly the stage-bound (profiled) process identifiers, so
    /// it is the one place that can perform the join. It asks the inner attributor
    /// for owner-carrying endpoints and keeps an endpoint when its owner is a
    /// profiled process.
    ///
    /// An endpoint whose owner is not known is kept rather than dropped: on the
    /// live socket-table backend every endpoint carries an owning identifier, so
    /// this reduces to admitting only profiled endpoints; on the offline scripted
    /// substrate no endpoint carries one, and dropping them would narrow a
    /// declared capture to nothing. "Restrict to profiled processes" is therefore
    /// read as "exclude endpoints known to belong to a non-profiled process,"
    /// which is exactly the live-backend behavior and a pass-through offline.
    fn active_endpoints(&self) -> Vec<Endpoint> {
        let snapshot = self.publisher.snapshot();
        let mut endpoints: Vec<Endpoint> = self
            .inner
            .active_endpoints_owned()
            .into_iter()
            .filter(|owned| match owned.owner {
                Some(pid) => snapshot.get(&pid).is_some_and(|bindings| {
                    bindings.iter().any(|binding| binding.exited.is_none())
                }),
                None => true,
            })
            .map(|owned| owned.endpoint)
            .collect();
        // One endpoint can arrive as several owner candidates (a profiled owner
        // and, after port reuse, an unprofiled one), and more than one profiled
        // candidate is possible; deduplicate the endpoints that survive the
        // filter so a reused port is admitted once rather than compiled twice.
        endpoints.sort();
        endpoints.dedup();
        endpoints
    }
}

/// The capture window a [`SessionGate`] reads to decide whether a packet is
/// admitted, expressed as the half-open interval of capture instants
/// `[admit_from, admit_until)`.
///
/// A packet is classified by its own capture timestamp, not by the window state
/// at the moment the output thread happens to process it. That distinction is
/// load-bearing: the bounded buffer sits between capture and the gate, so a frame
/// captured while watching can be processed after the target is acquired, and a
/// frame captured after a stop can still be draining. Comparing the packet's own
/// instant against the acquisition and stop instants classifies each frame by
/// when it was captured, so a buffered pre-acquisition frame stays a watch-time
/// discard and a post-stop frame stays out of window regardless of how the drain
/// races the transition. On the live path both the packet instant (the pcap
/// header) and the event instant that opens or closes the window (the ETW event
/// header) are Unix wall-clock, so they are directly comparable. Offline the
/// interval opens at `i64::MIN` before the pipeline starts, so every replayed
/// frame is in window and the classification reduces to the bound alone.
///
/// The two bounds are single-writer atomics (only the driver writes them, through
/// the handle), read lock-free by the output thread (specification section 11.6's
/// discipline, applied to the write decision).
const NANOS_WATCHING: i64 = i64::MAX;
const NANOS_NO_STOP: i64 = i64::MAX;

/// The atomics a [`SessionGate`] and its [`GateHandle`] share.
///
/// Every field is either immutable after construction (the bounds) or an atomic
/// with a single writer: the driver writes `admit_from` and `admit_until` (through
/// the handle), and the output thread (the only caller of [`WriteGate::admit`])
/// writes the tallies and `bound_hit`. The driver reads the tallies after the
/// pipeline has joined, which is a happens-before point, so `Relaxed` ordering
/// suffices throughout.
///
/// The tee sender is deliberately NOT here: it lives on the [`SessionGate`] alone,
/// so it is dropped when the pipeline finishes and the driver's read loop, which
/// waits on the receiver, ends. Sharing it would keep the channel open for as long
/// as the driver held its handle, which is the whole run.
struct GateShared {
    /// The first capture instant admitted (acquisition for ordinary Capture,
    /// launch inception for a managed Deep Capture route, in nanos).
    /// `NANOS_WATCHING` (`i64::MAX`) before that instant counts every earlier
    /// packet as waiting; replay uses `i64::MIN` to admit from its first frame.
    admit_from: AtomicI64,
    /// The first capture instant no longer admitted (the stop instant, in nanos).
    /// A packet captured at or after it is out of window. `NANOS_NO_STOP`
    /// (`i64::MAX`) until a stop with a known capture instant closes the window
    /// (a terminal-stage exit); an interrupt or duration stop leaves it open, so
    /// what was captured before the stop is kept (specification FR-005).
    admit_until: AtomicI64,
    /// The retained-packet bound, if any.
    packet_bound: Option<u64>,
    /// The retained-byte bound, if any.
    byte_bound: Option<u64>,
    /// Packets admitted to the sinks.
    admitted: AtomicU64,
    /// Bytes admitted to the sinks (captured length, matching what the sinks
    /// write and what the S14 tee forwarded).
    admitted_bytes: AtomicU64,
    /// Packets discarded because they were captured before the acquisition
    /// instant (watch-time frames).
    watch_discarded: AtomicU64,
    /// Packets discarded because they were captured at or after the stop instant,
    /// or beyond the bound.
    out_of_window_discarded: AtomicU64,
    /// What reaches the sinks (slice S064).
    scope: CaptureScope,
    /// Exact managed generations, independent of application inspection scope.
    causal: Option<BindingPublisher>,
    /// Payload retention can be narrower than the ancestry observed for launch.
    causal_retained_roles: Option<Vec<String>>,
    /// The native route packet attestor may independently prove one exact
    /// first packet before ETW publishes its corresponding process interval.
    direct_original_proof: bool,
    /// Ordinary target Capture may give a flow-keyed socket-table miss one
    /// finite retry before refusing it. Only the explicit Capture constructor
    /// enables this; replay and managed Deep Capture retain their own policy.
    capture_unresolved_pending: bool,
    /// A short per-PID timeout avoids stalling the writer on every unrelated
    /// packet; a newly published exact binding always takes precedence.
    pending_cooldown: Mutex<HashMap<u32, std::time::Instant>>,
    /// The requested known direction, applied after ownership scope.
    direction: Option<PacketDirection>,
    /// The `--roles` set, read only under [`CaptureScope::Target`].
    allowed_roles: Option<Vec<String>>,
    /// Packets discarded on scope grounds whose attribution named a process this
    /// capture does not cover. Confidently not the capture's.
    ///
    /// In practice that means a process no profile stage binds, which is the
    /// common case. It also covers a packet whose bound role falls outside the
    /// `--roles` set, which cannot happen while binding is itself role-gated but
    /// is counted here if it ever does, so the counter's name stays true to what
    /// it counts rather than to today's binding semantics.
    scope_discarded: AtomicU64,
    /// Managed-scope packets discarded because causal membership was not
    /// established. This includes a known PID lacking proof and no-owner
    /// packets under all-scope mode. An owner-unknown packet within the
    /// target-scope window is instead admitted after any bounded retry and
    /// counted separately as `scope_unresolved_admitted`.
    scope_unresolved_discarded: AtomicU64,
    /// In-window target-scope packets admitted without a proven owner. This is
    /// gate admission, not a per-sink promise of retention after sink failure.
    scope_unresolved_admitted: AtomicU64,
    /// Packets with a known direction opposite to the operator's selection.
    direction_discarded: AtomicU64,
    /// Packets whose direction could not be proven under an explicit selection.
    direction_unknown_discarded: AtomicU64,
    /// Replay alone uses packet-relative time to bound a source that can drain
    /// faster than its driver consumes admitted packet notifications.
    replay_duration: Option<Duration>,
    replay_first: OnceLock<i64>,
    replay_duration_hit: AtomicBool,
    /// Set the moment a bound is reached. Informational: beyond-bound packets are
    /// already rejected by the admitted-count comparison.
    bound_hit: AtomicBool,
}

impl GateShared {
    fn new(config: &SessionConfig) -> Self {
        GateShared {
            admit_from: AtomicI64::new(NANOS_WATCHING),
            admit_until: AtomicI64::new(NANOS_NO_STOP),
            packet_bound: config.packet_bound,
            byte_bound: config.byte_bound,
            admitted: AtomicU64::new(0),
            admitted_bytes: AtomicU64::new(0),
            watch_discarded: AtomicU64::new(0),
            out_of_window_discarded: AtomicU64::new(0),
            scope: config.scope,
            causal: None,
            causal_retained_roles: None,
            direct_original_proof: false,
            capture_unresolved_pending: false,
            pending_cooldown: Mutex::new(HashMap::new()),
            direction: config.direction,
            allowed_roles: config.allowed_roles.clone(),
            scope_discarded: AtomicU64::new(0),
            scope_unresolved_discarded: AtomicU64::new(0),
            scope_unresolved_admitted: AtomicU64::new(0),
            direction_discarded: AtomicU64::new(0),
            direction_unknown_discarded: AtomicU64::new(0),
            replay_duration: None,
            replay_first: OnceLock::new(),
            replay_duration_hit: AtomicBool::new(false),
            bound_hit: AtomicBool::new(false),
        }
    }
}

/// A [`WriteGate`] driven by a capture session's decision.
///
/// The synchronous authority for what reaches the sinks. It admits a packet only
/// while its published window is open (the session is capturing) and the
/// configured bound has not been reached, and discards and counts every other
/// packet by cause. Because the admit-or-discard decision is made on the write
/// path, a volume bound produces an exactly-bounded file rather than a soft one,
/// and a live capture's pre-acquisition frames are read, discarded, and counted
/// (constitution P-4) rather than never observed.
///
/// The gate lives in the facade `session` module, beside [`CaptureSession`] and
/// [`RoleStampingAttributor`], because that is the one crate above both
/// `fragcap-capture` and `fragcap-attr` and the one that already bridges the
/// session to the packet path. `fragcap-core` sees only the generic
/// [`WriteGate`] seam it is handed as an `Arc<dyn WriteGate>` (constitution P-3).
///
/// [`SessionGate::new`] returns the gate together with a [`GateHandle`]. The gate
/// is moved into the pipeline; the handle stays with the driver to publish the
/// window and read the tallies. The gate forwards each admitted packet to the
/// driver over the tee channel, so the session's `on_packet` and `on_tick` still
/// fire `VolumeReached` and the duration bound in the session, keeping the six
/// stop conditions (specification section 10.6) in one place.
pub struct SessionGate {
    shared: Arc<GateShared>,
    /// The channel to the driver, carrying an admitted packet's captured length
    /// and instant. Owned by the gate alone so it drops when the pipeline
    /// finishes and the driver's read loop ends.
    tee: Sender<(u32, Timestamp)>,
}

/// The driver's handle to a [`SessionGate`]: publish the window, read the tallies.
///
/// Holds no sender, so keeping it for the whole run does not keep the tee channel
/// open. Cloneable, sharing the same atomics.
#[derive(Clone)]
pub struct GateHandle {
    shared: Arc<GateShared>,
}

impl SessionGate {
    /// A new gate over a session's bounds, forwarding admitted packets on `tee`,
    /// together with the driver's handle onto the same state.
    ///
    /// The window starts empty (`admit_from` at `i64::MAX`). The live driver
    /// opens it at acquisition for ordinary Capture or launch inception for a
    /// managed route. The offline driver opens it from `i64::MIN` before replay.
    pub fn new(config: &SessionConfig, tee: Sender<(u32, Timestamp)>) -> (Self, GateHandle) {
        Self::with_replay_duration(config, tee, None, false)
    }

    /// Ordinary target Capture may wait briefly for an exact socket owner.
    ///
    /// The packet stays in the pipeline's finite deferred lane while refreshed
    /// attribution may prove a bound stage or role. A known wire sender that
    /// remains unbound is excluded; a genuinely unknown owner reaches the sink
    /// explicitly unattributed after that bounded retry.
    /// Capture scope `All` has no ownership gate and therefore does not defer.
    pub fn new_capture_with_pending(
        config: &SessionConfig,
        tee: Sender<(u32, Timestamp)>,
    ) -> (Self, GateHandle) {
        Self::with_replay_duration(config, tee, None, config.scope == CaptureScope::Target)
    }

    /// Deep Capture keeps proven unrelated owners out of the packet artifact.
    /// Unknown owners may remain there without gaining launch-chain membership
    /// or permission to enter the exact proxy route.
    pub fn new_managed(
        config: &SessionConfig,
        tee: Sender<(u32, Timestamp)>,
        publisher: BindingPublisher,
    ) -> (Self, GateHandle) {
        Self::new_managed_scoped(config, tee, publisher, None)
    }

    /// Observe the complete managed ancestry while retaining only selected roles.
    pub fn new_managed_scoped(
        config: &SessionConfig,
        tee: Sender<(u32, Timestamp)>,
        publisher: BindingPublisher,
        retained_roles: Option<Vec<String>>,
    ) -> (Self, GateHandle) {
        Self::new_managed_scoped_with_direct_original(config, tee, publisher, retained_roles, false)
    }

    /// Permit only packets carrying the native route's complete first-packet
    /// attestation to pass before ETW publishes a matching causal interval.
    /// The caller must install the native attestor on the packet pipeline.
    pub fn new_managed_scoped_with_direct_original(
        config: &SessionConfig,
        tee: Sender<(u32, Timestamp)>,
        publisher: BindingPublisher,
        retained_roles: Option<Vec<String>>,
        direct_original_proof: bool,
    ) -> (Self, GateHandle) {
        let mut state = GateShared::new(config);
        state.causal = Some(publisher);
        state.causal_retained_roles = retained_roles;
        state.direct_original_proof = direct_original_proof;
        let shared = Arc::new(state);
        (
            SessionGate {
                shared: Arc::clone(&shared),
                tee,
            },
            GateHandle { shared },
        )
    }

    /// Build a replay gate whose packet-time duration is enforced before sinks.
    /// Live capture continues to use the driver's monotonic clock.
    pub fn new_replay(config: &SessionConfig, tee: Sender<(u32, Timestamp)>) -> (Self, GateHandle) {
        Self::with_replay_duration(config, tee, config.duration, false)
    }

    fn with_replay_duration(
        config: &SessionConfig,
        tee: Sender<(u32, Timestamp)>,
        replay_duration: Option<Duration>,
        capture_unresolved_pending: bool,
    ) -> (Self, GateHandle) {
        let mut state = GateShared::new(config);
        state.replay_duration = replay_duration;
        state.capture_unresolved_pending = capture_unresolved_pending;
        let shared = Arc::new(state);
        let gate = SessionGate {
            shared: Arc::clone(&shared),
            tee,
        };
        (gate, GateHandle { shared })
    }
}

impl GateHandle {
    /// Observe the replay origin before packets enter the pipeline's bounded
    /// drop-oldest queue. The first source packet may be evicted before the
    /// output gate runs, so deriving the origin there would shift the duration.
    pub fn wrap_replay_source(&self, source: Box<dyn PacketSource>) -> Box<dyn PacketSource> {
        Box::new(ReplayOriginSource {
            inner: source,
            shared: Arc::clone(&self.shared),
        })
    }

    /// Absolute packet instant of a reached replay duration, if any.
    pub fn replay_deadline_at(&self) -> Option<Timestamp> {
        if !self.shared.replay_duration_hit.load(Ordering::Relaxed) {
            return None;
        }
        let first = *self.shared.replay_first.get()?;
        let duration = self.shared.replay_duration?;
        let nanos = i64::try_from(duration.as_nanos()).unwrap_or(i64::MAX);
        Some(Timestamp::from_nanos(first.saturating_add(nanos)))
    }
    /// Open the window from `from`: the session has acquired a target, and a
    /// packet captured at or after `from` is admitted (subject to the bound). A
    /// packet captured before it stays a watch-time discard even if the output
    /// thread processes it after this call, which is what keeps a buffered
    /// pre-acquisition frame off disk. Offline the driver passes `i64::MIN`, so
    /// every replayed frame is in window.
    pub fn open_from(&self, from: Timestamp) {
        self.shared
            .admit_from
            .store(from.as_nanos(), Ordering::Relaxed);
    }

    /// Close the window at `until`: a packet captured at or after `until` is out
    /// of window. Used for a stop whose capture instant is known (a terminal-stage
    /// exit); a packet captured before `until` and still draining is kept. An
    /// interrupt or duration stop does not call this, so what was captured before
    /// the stop is retained (specification FR-005).
    pub fn close_at(&self, until: Timestamp) {
        self.shared
            .admit_until
            .store(until.as_nanos(), Ordering::Relaxed);
    }

    /// Packets admitted to the sinks. Equal to the packet records on disk.
    pub fn admitted(&self) -> u64 {
        self.shared.admitted.load(Ordering::Relaxed)
    }

    /// Bytes admitted to the sinks.
    pub fn admitted_bytes(&self) -> u64 {
        self.shared.admitted_bytes.load(Ordering::Relaxed)
    }

    /// Packets discarded while watching, before a target was acquired.
    pub fn watch_discarded(&self) -> u64 {
        self.shared.watch_discarded.load(Ordering::Relaxed)
    }

    /// Packets discarded out of the capture window (arming, draining, or beyond
    /// the bound).
    pub fn out_of_window_discarded(&self) -> u64 {
        self.shared.out_of_window_discarded.load(Ordering::Relaxed)
    }

    /// Packets discarded because they belong to a process the capture does not
    /// cover.
    pub fn scope_discarded(&self) -> u64 {
        self.shared.scope_discarded.load(Ordering::Relaxed)
    }

    /// Managed-scope packets discarded because causal membership was not
    /// established. Owner-unknown target-scope packets are admitted separately.
    pub fn scope_unresolved_discarded(&self) -> u64 {
        self.shared
            .scope_unresolved_discarded
            .load(Ordering::Relaxed)
    }

    /// In-window packets admitted under target scope with no proven owner.
    pub fn scope_unresolved_admitted(&self) -> u64 {
        self.shared
            .scope_unresolved_admitted
            .load(Ordering::Relaxed)
    }

    /// Packets excluded because their known direction opposed the selection.
    pub fn direction_discarded(&self) -> u64 {
        self.shared.direction_discarded.load(Ordering::Relaxed)
    }

    /// Packets excluded because an explicit direction could not be established.
    pub fn direction_unknown_discarded(&self) -> u64 {
        self.shared
            .direction_unknown_discarded
            .load(Ordering::Relaxed)
    }

    /// Whether a configured bound has been reached.
    pub fn bound_hit(&self) -> bool {
        self.shared.bound_hit.load(Ordering::Relaxed)
    }
}

/// Records the first acquired replay timestamp before the bounded pipeline
/// queue can evict it. The source's packet and backend behavior are unchanged.
struct ReplayOriginSource {
    inner: Box<dyn PacketSource>,
    shared: Arc<GateShared>,
}

impl PacketSource for ReplayOriginSource {
    fn next_packet(&mut self, timeout: Duration) -> Result<Option<RawPacket>, SourceError> {
        let packet = self.inner.next_packet(timeout)?;
        if let Some(packet) = packet.as_ref() {
            self.shared
                .replay_first
                .get_or_init(|| packet.ts.as_nanos());
        }
        Ok(packet)
    }

    fn set_filter(&mut self, filter: &FilterProgram) -> Result<(), SourceError> {
        self.inner.set_filter(filter)
    }

    fn stats(&self) -> SourceStats {
        self.inner.stats()
    }

    fn link_type(&self) -> LinkType {
        self.inner.link_type()
    }
}

impl SessionGate {
    fn decide_inner(&self, packet: &CapturedPacket, allow_pending: bool) -> GateDecision {
        let len = packet.data.as_ref().len() as u64;
        let ts = packet.ts.as_nanos();
        let shared = &self.shared;
        if let Some(duration) = shared.replay_duration {
            let first = *shared
                .replay_first
                .get()
                .expect("replay source must establish the duration origin before admission");
            let elapsed = (i128::from(ts) - i128::from(first)).max(0) as u128;
            if shared.replay_duration_hit.load(Ordering::Relaxed) || elapsed >= duration.as_nanos()
            {
                shared.replay_duration_hit.store(true, Ordering::Relaxed);
                shared
                    .out_of_window_discarded
                    .fetch_add(1, Ordering::Relaxed);
                return GateDecision::Reject(GateRejection::OutOfWindow);
            }
        }
        // Classify by the packet's own capture instant, not the window state at
        // this moment: a frame captured before acquisition is a watch-time discard
        // even if it was buffered and is only now being processed.
        if ts < shared.admit_from.load(Ordering::Relaxed) {
            shared.watch_discarded.fetch_add(1, Ordering::Relaxed);
            return GateDecision::Reject(GateRejection::Waiting);
        }
        // A frame captured at or after the stop instant is out of window even if
        // it is still draining.
        if ts >= shared.admit_until.load(Ordering::Relaxed) {
            shared
                .out_of_window_discarded
                .fetch_add(1, Ordering::Relaxed);
            return GateDecision::Reject(GateRejection::OutOfWindow);
        }
        // Out of scope: the packet was observed, resolved, and belongs to
        // something this capture does not cover. Specification section 12.3
        // places this decision here, in userspace, on every packet and
        // independent of whatever kernel filter is installed, precisely because
        // the filter cannot narrow until the target opens its first socket.
        //
        // Before the bound, deliberately: a packet that is not ours must not
        // consume the operator's `--max-bytes` budget.
        //
        // Known unrelated ownership and missing causal proof are distinct. An
        // unknown owner stays unknown in the packet artifact after bounded retry.
        // Retain unknown ownership after any finite retry. Do not skip the
        // existing short-flow or direct-route proof window merely because the
        // eventual fallback is an unattributed packet record.
        let owner_unknown = packet.attribution.is_none() && shared.scope == CaptureScope::Target;
        // The packet can have an exact wire sender before the process watcher
        // publishes that sender's target binding. Keep this positive but
        // unbound proof in the same finite retry lane: later binding may turn
        // it into target traffic, while a still-unbound sender is rejected
        // before it can consume the target's volume bound.
        let wire_sender_awaiting_binding = shared.scope == CaptureScope::Target
            && packet.tcp_wire_sender.is_some()
            && packet.tcp_sender.is_none();
        if allow_pending
            && packet.flow.is_some()
            && ((owner_unknown && (shared.capture_unresolved_pending || shared.causal.is_some()))
                || (wire_sender_awaiting_binding && shared.capture_unresolved_pending))
        {
            return GateDecision::Pending;
        }
        let in_scope = if let Some(causal) = &shared.causal {
            owner_unknown
                || packet.attribution.as_ref().is_some_and(|attribution| {
                    let route_proved = shared.direct_original_proof
                        && attribution.fidelity == Fidelity::DirectRoute
                        && attribution.role.as_deref().is_some_and(|role| {
                            shared
                                .causal_retained_roles
                                .as_ref()
                                .is_none_or(|roles| roles.iter().any(|allowed| allowed == role))
                        });
                    route_proved
                        || match shared.causal_retained_roles.as_deref() {
                            Some(roles) => {
                                causal.contains_role_at(attribution.pid, packet.ts, roles)
                            }
                            None => causal.contains_at(attribution.pid, packet.ts),
                        }
                })
        } else {
            shared
                .scope
                .admits(packet.attribution.as_ref(), shared.allowed_roles.as_deref())
        };
        if !in_scope {
            if let (Some(causal), Some(_), Some(attribution)) = (
                shared.causal.as_ref(),
                shared.causal_retained_roles.as_ref(),
                packet.attribution.as_ref(),
            ) {
                if causal.contains_at(attribution.pid, packet.ts) {
                    shared.scope_discarded.fetch_add(1, Ordering::Relaxed);
                    return GateDecision::Reject(GateRejection::OutOfScope);
                }
            }
            let mut in_cooldown = false;
            if allow_pending && shared.causal.is_some() {
                if let Some(attribution) = &packet.attribution {
                    let now = std::time::Instant::now();
                    let cooldown = shared.pending_cooldown.lock().expect("pending cache lock");
                    if cooldown
                        .get(&attribution.pid)
                        .is_none_or(|until| now >= *until)
                    {
                        return GateDecision::Pending;
                    }
                    in_cooldown = true;
                } else if shared.direct_original_proof && packet.flow.is_some() {
                    // Npcap may deliver the selected first packet before
                    // WinDivert registers its exact packet proof and before
                    // the socket table publishes an owner. The output lane
                    // gives that packet one finite chance to acquire either
                    // proof; neither condition alone admits it.
                    return GateDecision::Pending;
                }
            }
            let reason = if shared.causal.is_some() {
                shared
                    .scope_unresolved_discarded
                    .fetch_add(1, Ordering::Relaxed);
                if packet.attribution.is_none() {
                    GateRejection::NoSocketAttribution
                } else if in_cooldown {
                    GateRejection::CausalProofCooldown
                } else {
                    GateRejection::CausalProofUnavailable
                }
            } else if packet.attribution.is_some() {
                shared.scope_discarded.fetch_add(1, Ordering::Relaxed);
                GateRejection::OutOfScope
            } else {
                shared
                    .scope_unresolved_discarded
                    .fetch_add(1, Ordering::Relaxed);
                GateRejection::Unresolved
            };
            return GateDecision::Reject(reason);
        }
        if let Some(required) = shared.direction {
            match packet.direction {
                Some(actual) if actual == required => {}
                Some(_) => {
                    shared.direction_discarded.fetch_add(1, Ordering::Relaxed);
                    return GateDecision::Reject(GateRejection::Direction);
                }
                None => {
                    shared
                        .direction_unknown_discarded
                        .fetch_add(1, Ordering::Relaxed);
                    return GateDecision::Reject(GateRejection::DirectionUnknown);
                }
            }
        }
        // Beyond the bound: the session's `check_volume_bounds` fires
        // `VolumeReached` when `retained >= packet_bound` or `retained_bytes >=
        // byte_bound`, so the gate stops admitting the moment either is met and
        // the file and the stop reason agree.
        let at_packet_bound = shared
            .packet_bound
            .is_some_and(|b| shared.admitted.load(Ordering::Relaxed) >= b);
        let at_byte_bound = shared
            .byte_bound
            .is_some_and(|b| shared.admitted_bytes.load(Ordering::Relaxed) >= b);
        if at_packet_bound || at_byte_bound {
            shared
                .out_of_window_discarded
                .fetch_add(1, Ordering::Relaxed);
            return GateDecision::Reject(GateRejection::VolumeReached);
        }
        if owner_unknown {
            shared
                .scope_unresolved_admitted
                .fetch_add(1, Ordering::Relaxed);
        }
        let n = shared.admitted.fetch_add(1, Ordering::Relaxed) + 1;
        let bytes = shared.admitted_bytes.fetch_add(len, Ordering::Relaxed) + len;
        // A byte bound admits the crossing packet (retained-inclusive), then
        // closes on the next packet via the comparison above.
        if shared.packet_bound.is_some_and(|b| n >= b)
            || shared.byte_bound.is_some_and(|b| bytes >= b)
        {
            shared.bound_hit.store(true, Ordering::Relaxed);
        }
        // A send fails only once the driver has dropped its receiver, which
        // happens only as the run tears down; nothing the session needs is lost,
        // so the failure is ignored.
        let _ = self.tee.send((len as u32, packet.ts));
        GateDecision::Admit
    }
}

impl WriteGate for SessionGate {
    fn scope_unresolved_admitted(&self) -> u64 {
        self.shared
            .scope_unresolved_admitted
            .load(Ordering::Relaxed)
    }

    fn scope_unresolved_discarded(&self) -> u64 {
        self.shared
            .scope_unresolved_discarded
            .load(Ordering::Relaxed)
    }

    fn admit(&self, packet: &CapturedPacket) -> bool {
        match self.decide(packet) {
            GateDecision::Pending => {
                self.finish_pending(packet, Duration::from_millis(10)) == GateDecision::Admit
            }
            decision => decision == GateDecision::Admit,
        }
    }

    fn decide(&self, packet: &CapturedPacket) -> GateDecision {
        self.decide_inner(packet, true)
    }

    fn await_pending(&self, _packet: &CapturedPacket, timeout: Duration) {
        if let Some(causal) = &self.shared.causal {
            causal.wait_for_revision(timeout);
        }
    }

    fn finish_pending(&self, packet: &CapturedPacket, timeout: Duration) -> GateDecision {
        if let (Some(causal), Some(attribution)) = (&self.shared.causal, &packet.attribution) {
            if !causal.wait_for_match(attribution.pid, packet.ts, timeout) {
                let mut cooldown = self
                    .shared
                    .pending_cooldown
                    .lock()
                    .expect("pending cache lock");
                if cooldown.len() >= 256 {
                    cooldown.clear();
                }
                cooldown.insert(
                    attribution.pid,
                    std::time::Instant::now() + Duration::from_millis(100),
                );
            }
        }
        self.decide_inner(packet, false)
    }
}

#[cfg(test)]
mod gate_tests {
    use super::*;
    use fragcap_core::attribution::{Attribution, Fidelity};
    use fragcap_core::flow::Direction as PacketDirection;
    use fragcap_core::interface::InterfaceId;
    use fragcap_core::packet::{Payload, RawPacket};
    use std::sync::mpsc;

    struct TestReplaySource {
        packets: std::vec::IntoIter<RawPacket>,
    }

    impl PacketSource for TestReplaySource {
        fn next_packet(&mut self, _timeout: Duration) -> Result<Option<RawPacket>, SourceError> {
            Ok(self.packets.next())
        }

        fn set_filter(&mut self, _filter: &FilterProgram) -> Result<(), SourceError> {
            Ok(())
        }

        fn stats(&self) -> SourceStats {
            SourceStats::default()
        }

        fn link_type(&self) -> LinkType {
            LinkType::ETHERNET
        }
    }

    fn replay_source(handle: &GateHandle, times: &[i64]) -> Box<dyn PacketSource> {
        handle.wrap_replay_source(Box::new(TestReplaySource {
            packets: times
                .iter()
                .map(|&ts| {
                    RawPacket::new(
                        Timestamp::from_nanos(ts),
                        Payload::copy_from_slice(&[0u8; 64]),
                        64,
                    )
                })
                .collect::<Vec<_>>()
                .into_iter(),
        }))
    }

    #[test]
    fn replay_duration_bounds_output_before_a_fast_source_drains() {
        let (tx, _rx) = mpsc::channel();
        let (gate, handle) = SessionGate::new_replay(
            &SessionConfig {
                scope: CaptureScope::All,
                duration: Some(Duration::from_secs(10)),
                ..SessionConfig::default()
            },
            tx,
        );
        handle.open_from(Timestamp::from_nanos(i64::MIN));
        let epoch = 1_780_000_000_000_000_000i64;
        let mut source = replay_source(
            &handle,
            &[
                epoch,
                epoch + 9_000_000_000,
                epoch + 10_000_000_000,
                epoch + 5_000_000_000,
            ],
        );
        for expected in [true, true, false, false] {
            let raw = source.next_packet(Duration::ZERO).unwrap().unwrap();
            assert_eq!(
                gate.admit(&CapturedPacket::from_raw(raw, InterfaceId::default())),
                expected
            );
        }
        assert_eq!(handle.admitted(), 2);
        assert_eq!(handle.out_of_window_discarded(), 2);
        assert_eq!(
            handle.replay_deadline_at(),
            Some(Timestamp::from_nanos(epoch + 10_000_000_000))
        );
    }

    #[test]
    fn replay_origin_survives_eviction_before_the_output_gate_runs() {
        let (tx, _rx) = mpsc::channel();
        let (gate, handle) = SessionGate::new_replay(
            &SessionConfig {
                scope: CaptureScope::All,
                duration: Some(Duration::from_secs(10)),
                ..SessionConfig::default()
            },
            tx,
        );
        handle.open_from(Timestamp::from_nanos(i64::MIN));
        let epoch = 1_780_000_000_000_000_000i64;
        let mut source = replay_source(&handle, &[epoch, epoch + 11_000_000_000]);
        let _evicted_before_output = source.next_packet(Duration::ZERO).unwrap().unwrap();
        let surviving = source.next_packet(Duration::ZERO).unwrap().unwrap();
        assert!(!gate.admit(&CapturedPacket::from_raw(surviving, InterfaceId::default())));
        assert_eq!(handle.admitted(), 0);
        assert_eq!(handle.out_of_window_discarded(), 1);
        assert_eq!(
            handle.replay_deadline_at(),
            Some(Timestamp::from_nanos(epoch + 10_000_000_000))
        );
    }

    /// A captured packet whose captured length is `len` bytes, at instant `ts`.
    fn packet(len: usize, ts: i64) -> CapturedPacket {
        CapturedPacket::from_raw(
            RawPacket::new(
                Timestamp::from_nanos(ts),
                Payload::copy_from_slice(&vec![0u8; len]),
                len as u32,
            ),
            InterfaceId::default(),
        )
    }

    /// A configuration whose scope admits everything.
    ///
    /// The default scope is `Target` since slice S064. Every test below that is
    /// about windows or bounds uses this to keep the scope decision separate;
    /// the scope tests build their own configurations and attributed packets.
    fn unscoped() -> SessionConfig {
        SessionConfig {
            scope: CaptureScope::All,
            ..SessionConfig::default()
        }
    }

    /// A packet carrying an attribution bound to a profile stage, as the session
    /// stamps one. This is what the scope predicate admits.
    fn bound_packet(len: usize, ts: i64, role: &str) -> CapturedPacket {
        let mut p = packet(len, ts);
        let mut attr = Attribution::new(4242, "game.exe", Fidelity::Live);
        attr = attr.with_role(role);
        attr = attr.with_stage(StageId::new("target"));
        p.attribution = Some(attr);
        p
    }

    /// A packet attributed to a process no profile stage binds: observed,
    /// resolved, and certainly not the capture's.
    fn unbound_packet(len: usize, ts: i64) -> CapturedPacket {
        let mut p = packet(len, ts);
        p.attribution = Some(Attribution::new(99, "docker.exe", Fidelity::Live));
        p
    }

    fn gate(config: SessionConfig) -> (SessionGate, GateHandle, mpsc::Receiver<(u32, Timestamp)>) {
        let (tx, rx) = mpsc::channel();
        let (gate, handle) = SessionGate::new(&config, tx);
        (gate, handle, rx)
    }

    #[test]
    fn the_gate_reports_the_actual_rejection_reason() {
        use fragcap_core::traits::{GateDecision, GateRejection};

        let (watch, window, _) = gate(unscoped());
        assert_eq!(
            watch.decide(&packet(64, 10)),
            GateDecision::Reject(GateRejection::Waiting)
        );
        window.open_from(Timestamp::from_nanos(0));
        window.close_at(Timestamp::from_nanos(20));
        assert_eq!(
            watch.decide(&packet(64, 20)),
            GateDecision::Reject(GateRejection::OutOfWindow)
        );

        let (scoped, scoped_window, _) = gate(SessionConfig::default());
        scoped_window.open_from(Timestamp::from_nanos(0));
        assert_eq!(
            scoped.decide(&unbound_packet(64, 10)),
            GateDecision::Reject(GateRejection::OutOfScope)
        );
        assert_eq!(scoped.decide(&packet(64, 11)), GateDecision::Admit);
        assert_eq!(scoped_window.scope_unresolved_admitted(), 1);
    }

    #[test]
    fn ordinary_target_capture_defers_unknown_and_unbound_wire_senders() {
        use fragcap_core::flow::{FlowKey, Proto};
        use fragcap_core::traits::{GateDecision, GateRejection};

        let (tx, _rx) = mpsc::channel();
        let (gate, handle) = SessionGate::new_capture_with_pending(&SessionConfig::default(), tx);
        handle.open_from(Timestamp::from_nanos(0));
        let mut unknown = packet(64, 10);
        unknown.flow = Some(FlowKey::new(
            Proto::Tcp,
            "192.0.2.10:40001".parse().unwrap(),
            "198.51.100.5:5055".parse().unwrap(),
        ));

        assert_eq!(gate.decide(&unknown), GateDecision::Pending);
        assert_eq!(handle.scope_unresolved_discarded(), 0);
        assert_eq!(
            handle.scope_unresolved_admitted(),
            0,
            "pending is not admission"
        );

        let mut unrelated = unknown.clone();
        unrelated.attribution = Some(Attribution::new(99, "other.exe", Fidelity::Live));
        assert_eq!(
            gate.decide(&unrelated),
            GateDecision::Reject(GateRejection::OutOfScope),
            "known unrelated ownership must not wait or reach target output"
        );
        assert_eq!(handle.scope_discarded(), 1);

        let mut awaiting_binding = unrelated.clone();
        awaiting_binding.tcp_wire_sender = awaiting_binding.attribution.clone();
        assert_eq!(gate.decide(&awaiting_binding), GateDecision::Pending);
        assert_eq!(
            handle.scope_discarded(),
            1,
            "pending has no final scope count"
        );
        assert_eq!(
            gate.finish_pending(&awaiting_binding, Duration::ZERO),
            GateDecision::Reject(GateRejection::OutOfScope),
            "a still-unbound wire sender cannot consume target volume"
        );
        assert_eq!(handle.scope_discarded(), 2);

        let mut target = unknown.clone();
        target.attribution = bound_packet(64, 10, "target").attribution;
        assert_eq!(gate.decide(&target), GateDecision::Admit);

        assert_eq!(
            gate.finish_pending(&unknown, Duration::ZERO),
            GateDecision::Admit
        );
        assert_eq!(handle.scope_unresolved_admitted(), 1);
        assert_eq!(
            gate.decide(&packet(64, 11)),
            GateDecision::Admit,
            "a packet without a flow key remains explicitly owner-unknown"
        );
        assert_eq!(handle.scope_unresolved_admitted(), 2);
        assert_eq!(handle.scope_unresolved_discarded(), 0);
        assert_eq!(
            WriteGate::scope_unresolved_admitted(&gate),
            handle.scope_unresolved_admitted(),
            "sink terminal coverage must read final gate admission"
        );
    }

    #[test]
    fn managed_target_artifact_keeps_unknown_owner_without_widening_causal_membership() {
        use fragcap_core::flow::{FlowKey, Proto};
        use fragcap_core::traits::{GateDecision, GateRejection};

        let publisher = BindingPublisher::default();
        let (tx, _rx) = mpsc::channel();
        let (gate, handle) = SessionGate::new_managed_scoped_with_direct_original(
            &SessionConfig {
                packet_bound: Some(2),
                ..SessionConfig::default()
            },
            tx,
            publisher,
            Some(vec!["client".into()]),
            true,
        );
        let mut unknown_flow = packet(40, 20);
        unknown_flow.flow = Some(FlowKey::new(
            Proto::Tcp,
            "192.0.2.10:40001".parse().unwrap(),
            "198.51.100.5:5055".parse().unwrap(),
        ));

        assert_eq!(
            gate.decide(&unknown_flow),
            GateDecision::Reject(GateRejection::Waiting)
        );
        handle.open_from(Timestamp::from_nanos(10));
        assert_eq!(gate.decide(&unknown_flow), GateDecision::Pending);
        assert_eq!(handle.scope_unresolved_admitted(), 0);
        assert_eq!(
            gate.finish_pending(&unknown_flow, Duration::ZERO),
            GateDecision::Admit
        );
        assert_eq!(handle.scope_unresolved_admitted(), 1);

        let mut unrelated = packet(40, 21);
        unrelated.attribution = Some(Attribution::new(99, "other.exe", Fidelity::Live));
        assert_eq!(gate.decide(&unrelated), GateDecision::Pending);
        assert_eq!(
            gate.finish_pending(&unrelated, Duration::ZERO),
            GateDecision::Reject(GateRejection::CausalProofUnavailable),
            "known process without causal membership is never admitted as unknown"
        );
        assert_eq!(handle.scope_unresolved_admitted(), 1);

        assert_eq!(gate.decide(&packet(40, 22)), GateDecision::Admit);
        assert_eq!(handle.scope_unresolved_admitted(), 2);
        assert_eq!(handle.admitted(), 2);
        assert_eq!(
            gate.decide(&packet(40, 23)),
            GateDecision::Reject(GateRejection::VolumeReached)
        );
        assert_eq!(handle.scope_unresolved_admitted(), 2);
        assert_eq!(handle.scope_unresolved_discarded(), 1);
        handle.close_at(Timestamp::from_nanos(24));
        assert_eq!(
            gate.decide(&packet(40, 24)),
            GateDecision::Reject(GateRejection::OutOfWindow)
        );
        assert_eq!(handle.scope_unresolved_admitted(), 2);
    }

    #[test]
    fn managed_target_without_direct_route_still_waits_for_unknown_owner_resolution() {
        use fragcap_core::flow::{FlowKey, Proto};

        let (tx, _rx) = mpsc::channel();
        let (gate, handle) = SessionGate::new_managed_scoped(
            &SessionConfig::default(),
            tx,
            BindingPublisher::default(),
            Some(vec!["client".into()]),
        );
        handle.open_from(Timestamp::from_nanos(0));
        let mut unknown = packet(40, 20);
        unknown.flow = Some(FlowKey::new(
            Proto::Tcp,
            "192.0.2.10:40001".parse().unwrap(),
            "198.51.100.5:5055".parse().unwrap(),
        ));
        assert_eq!(gate.decide(&unknown), GateDecision::Pending);
        assert_eq!(handle.scope_unresolved_admitted(), 0);
        assert_eq!(
            gate.finish_pending(&unknown, Duration::ZERO),
            GateDecision::Admit
        );
        assert_eq!(handle.scope_unresolved_admitted(), 1);
    }

    #[test]
    fn managed_packet_membership_includes_unprofiled_generation_only() {
        let publisher = BindingPublisher::default();
        let (tx, _rx) = mpsc::channel();
        let (gate, handle) = SessionGate::new_managed(&unscoped(), tx, publisher.clone());
        handle.open_from(Timestamp::from_nanos(10));
        publisher.publish_exact(vec![RoleBindingInterval {
            pid: 4242,
            started: Some(Timestamp::from_nanos(10)),
            exited: Some(Timestamp::from_nanos(30)),
            role: None,
            stage: None,
        }]);
        let mut helper = packet(32, 15);
        helper.attribution = Some(Attribution::new(4242, "updater.exe", Fidelity::Live));
        assert!(gate.admit(&helper));
        helper.ts = Timestamp::from_nanos(30);
        assert!(!gate.admit(&helper));
        let unrelated = unbound_packet(32, 16);
        assert!(!gate.admit(&unrelated));
        assert_eq!(handle.admitted(), 1);
        assert_eq!(handle.scope_unresolved_discarded(), 2);
    }

    #[test]
    fn game_first_managed_gate_retains_only_exact_client_generation() {
        use fragcap_core::traits::{GateDecision, GateRejection};

        let publisher = BindingPublisher::default();
        let (tx, _rx) = mpsc::channel();
        let (gate, handle) = SessionGate::new_managed_scoped(
            &unscoped(),
            tx,
            publisher.clone(),
            Some(vec!["client".into()]),
        );
        handle.open_from(Timestamp::from_nanos(10));
        publisher.publish_exact(vec![
            RoleBindingInterval {
                pid: 101,
                started: Some(Timestamp::from_nanos(10)),
                exited: None,
                role: Some("launcher".into()),
                stage: None,
            },
            RoleBindingInterval {
                pid: 102,
                started: Some(Timestamp::from_nanos(20)),
                exited: Some(Timestamp::from_nanos(40)),
                role: Some("client".into()),
                stage: None,
            },
        ]);
        let attributed = |pid, at| {
            let mut value = packet(32, at);
            value.attribution = Some(Attribution::new(pid, "game.exe", Fidelity::Live));
            value
        };
        assert_eq!(
            gate.decide(&attributed(101, 25)),
            GateDecision::Reject(GateRejection::OutOfScope)
        );
        assert_eq!(gate.decide(&attributed(102, 25)), GateDecision::Admit);
        let expired = attributed(102, 40);
        assert_eq!(gate.decide(&expired), GateDecision::Pending);
        assert_eq!(
            gate.finish_pending(&expired, Duration::from_millis(1)),
            GateDecision::Reject(GateRejection::CausalProofUnavailable)
        );
        assert_eq!(handle.scope_discarded(), 1);
        assert_eq!(handle.admitted(), 1);
    }

    #[test]
    fn native_first_packet_proof_admits_before_etw_without_admitting_other_traffic() {
        let publisher = BindingPublisher::default();
        let (tx, _rx) = mpsc::channel();
        let (gate, handle) = SessionGate::new_managed_scoped_with_direct_original(
            &unscoped(),
            tx,
            publisher,
            Some(vec!["target".into()]),
            true,
        );
        handle.open_from(Timestamp::from_nanos(10));
        let mut selected = packet(40, 20);
        selected.attribution =
            Some(Attribution::new(42, "target.exe", Fidelity::DirectRoute).with_role("target"));
        assert_eq!(gate.decide(&selected), GateDecision::Admit);
        let mut before_proof = selected.clone();
        before_proof.attribution = None;
        before_proof.flow = Some(fragcap_core::flow::FlowKey::new(
            fragcap_core::flow::Proto::Tcp,
            "192.0.2.10:40001".parse().unwrap(),
            "198.51.100.5:5055".parse().unwrap(),
        ));
        assert_eq!(gate.decide(&before_proof), GateDecision::Pending);
        let mut wrong_role = selected.clone();
        wrong_role.attribution =
            Some(Attribution::new(42, "target.exe", Fidelity::DirectRoute).with_role("launcher"));
        assert_eq!(gate.decide(&wrong_role), GateDecision::Pending);
        let mut live_without_etw = selected.clone();
        live_without_etw.attribution =
            Some(Attribution::new(42, "target.exe", Fidelity::Live).with_role("target"));
        assert_eq!(gate.decide(&live_without_etw), GateDecision::Pending);
        let mut unrelated = live_without_etw.clone();
        unrelated.attribution = Some(Attribution::new(99, "other.exe", Fidelity::Live));
        assert_eq!(gate.decide(&unrelated), GateDecision::Pending);
        let mut too_early = selected;
        too_early.ts = Timestamp::from_nanos(9);
        assert_eq!(
            gate.decide(&too_early),
            GateDecision::Reject(GateRejection::Waiting)
        );
    }

    #[test]
    fn game_first_gate_excludes_zero_to_three_intermediaries_and_same_name_bystanders() {
        use fragcap_core::traits::{GateDecision, GateRejection};

        for intermediaries in 0..=3 {
            let publisher = BindingPublisher::default();
            let (tx, _rx) = mpsc::channel();
            let (gate, handle) = SessionGate::new_managed_scoped(
                &unscoped(),
                tx,
                publisher.clone(),
                Some(vec!["client".into()]),
            );
            handle.open_from(Timestamp::from_nanos(10));
            let mut bindings = (0..intermediaries)
                .map(|index| RoleBindingInterval {
                    pid: 200 + index,
                    started: Some(Timestamp::from_nanos(10)),
                    exited: None,
                    role: Some("launcher".into()),
                    stage: None,
                })
                .collect::<Vec<_>>();
            bindings.push(RoleBindingInterval {
                pid: 300,
                started: Some(Timestamp::from_nanos(20)),
                exited: Some(Timestamp::from_nanos(40)),
                role: Some("client".into()),
                stage: None,
            });
            bindings.push(RoleBindingInterval {
                pid: 301,
                started: Some(Timestamp::from_nanos(40)),
                exited: None,
                role: Some("client".into()),
                stage: None,
            });
            publisher.publish_exact(bindings);
            let attributed = |pid, at| {
                let mut value = packet(32, at);
                value.attribution = Some(Attribution::new(pid, "game.exe", Fidelity::Live));
                value
            };
            for index in 0..intermediaries {
                assert_eq!(
                    gate.decide(&attributed(200 + index, 25)),
                    GateDecision::Reject(GateRejection::OutOfScope)
                );
            }
            assert_eq!(gate.decide(&attributed(300, 25)), GateDecision::Admit);
            assert_eq!(gate.decide(&attributed(301, 45)), GateDecision::Admit);
            let bystander = attributed(900, 45);
            assert_eq!(gate.decide(&bystander), GateDecision::Pending);
            assert_eq!(
                gate.finish_pending(&bystander, Duration::from_millis(1)),
                GateDecision::Reject(GateRejection::CausalProofUnavailable)
            );
            assert_eq!(handle.admitted(), 2);
            assert_eq!(handle.scope_discarded(), intermediaries as u64);
            assert_eq!(handle.scope_unresolved_discarded(), 1);
        }
    }

    #[test]
    fn managed_chain_packets_span_launch_observation_and_release() {
        let publisher = BindingPublisher::default();
        let (tx, rx) = mpsc::channel();
        let (gate, handle) = SessionGate::new_managed(&unscoped(), tx, publisher.clone());
        handle.open_from(Timestamp::from_nanos(10));
        publisher.publish_exact(vec![
            RoleBindingInterval {
                pid: 101,
                started: Some(Timestamp::from_nanos(10)),
                exited: Some(Timestamp::from_nanos(40)),
                role: None,
                stage: None,
            },
            RoleBindingInterval {
                pid: 102,
                started: Some(Timestamp::from_nanos(20)),
                exited: Some(Timestamp::from_nanos(50)),
                role: Some("publisher".into()),
                stage: None,
            },
            RoleBindingInterval {
                pid: 103,
                started: Some(Timestamp::from_nanos(30)),
                exited: Some(Timestamp::from_nanos(55)),
                role: Some("client".into()),
                stage: None,
            },
            RoleBindingInterval {
                pid: 104,
                started: Some(Timestamp::from_nanos(35)),
                exited: Some(Timestamp::from_nanos(60)),
                role: None,
                stage: None,
            },
        ]);
        for (pid, image, at) in [
            (101, "launcher.exe", 15),
            (102, "publisher.exe", 25),
            (103, "client.exe", 32),
            (104, "updater.exe", 45),
        ] {
            let mut observed = packet(32, at);
            observed.attribution = Some(Attribution::new(pid, image, Fidelity::Live));
            assert!(gate.admit(&observed), "owned generation {pid} at {at}");
        }
        let mut reused_pid = packet(32, 55);
        reused_pid.attribution = Some(Attribution::new(101, "launcher.exe", Fidelity::Live));
        assert!(
            !gate.admit(&reused_pid),
            "a reused PID has no chain membership"
        );
        let mut unrelated = packet(32, 35);
        unrelated.attribution = Some(Attribution::new(105, "updater.exe", Fidelity::Live));
        assert!(!gate.admit(&unrelated), "a same-name sibling is not owned");
        handle.close_at(Timestamp::from_nanos(60));
        let mut late = packet(32, 60);
        late.attribution = Some(Attribution::new(104, "updater.exe", Fidelity::Live));
        assert!(!gate.admit(&late), "release closes the packet window");
        let receipts: Vec<_> = rx.try_iter().collect();
        assert_eq!(receipts.len(), 4);
        assert_eq!(handle.admitted(), 4);
        assert_eq!(handle.scope_unresolved_discarded(), 2);
        assert_eq!(handle.out_of_window_discarded(), 1);
    }

    #[test]
    fn managed_head_waits_for_one_late_exact_binding() {
        let publisher = BindingPublisher::default();
        let (tx, _rx) = mpsc::channel();
        let (gate, handle) = SessionGate::new_managed(&unscoped(), tx, publisher.clone());
        handle.open_from(Timestamp::from_nanos(10));
        let mut packet = packet(32, 15);
        packet.attribution = Some(Attribution::new(4242, "launcher.exe", Fidelity::Live));
        assert_eq!(gate.decide(&packet), GateDecision::Pending);
        let writer =
            std::thread::spawn(move || gate.finish_pending(&packet, Duration::from_millis(50)));
        std::thread::sleep(Duration::from_millis(2));
        publisher.publish_exact(vec![RoleBindingInterval {
            pid: 4242,
            started: Some(Timestamp::from_nanos(10)),
            exited: None,
            role: None,
            stage: None,
        }]);
        assert_eq!(writer.join().unwrap(), GateDecision::Admit);
        assert_eq!(handle.admitted(), 1);
    }

    #[test]
    fn managed_scope_names_missing_socket_proof_and_finite_causal_wait() {
        let publisher = BindingPublisher::default();
        let (tx, _rx) = mpsc::channel();
        let (gate, handle) = SessionGate::new_managed(&unscoped(), tx, publisher);
        handle.open_from(Timestamp::from_nanos(10));

        let without_socket_owner = packet(32, 15);
        assert_eq!(
            gate.decide(&without_socket_owner),
            GateDecision::Reject(GateRejection::NoSocketAttribution)
        );

        let mut without_causal_proof = packet(32, 16);
        without_causal_proof.attribution =
            Some(Attribution::new(4242, "launcher.exe", Fidelity::Live));
        assert_eq!(gate.decide(&without_causal_proof), GateDecision::Pending);
        assert_eq!(
            gate.finish_pending(&without_causal_proof, Duration::ZERO),
            GateDecision::Reject(GateRejection::CausalProofUnavailable)
        );
        assert_eq!(
            gate.decide(&without_causal_proof),
            GateDecision::Reject(GateRejection::CausalProofCooldown)
        );
        assert_eq!(handle.admitted(), 0);
        assert_eq!(handle.scope_unresolved_discarded(), 3);
    }

    // SC-003. A watch-time frame is read, discarded, and counted. The gate starts
    // in the watching window, so nothing is admitted and the watch count advances.
    // This is the counting the live run-from-arm path relies on, tested with no
    // capture driver.
    #[test]
    fn the_gate_counts_a_watch_time_discard() {
        let (gate, handle, rx) = gate(unscoped());
        for i in 0..5 {
            assert!(!gate.admit(&packet(64, i)), "watching admits nothing");
        }
        assert_eq!(handle.watch_discarded(), 5);
        assert_eq!(handle.admitted(), 0);
        assert_eq!(handle.out_of_window_discarded(), 0);
        assert!(
            rx.try_recv().is_err(),
            "no receipt is forwarded while watching"
        );
    }

    // FR-006 at the unit level. An open window admits exactly `packet_bound`
    // packets and rejects the rest into the out-of-window counter, so the file is
    // exactly the bound.
    #[test]
    fn a_packet_bound_admits_exactly_the_bound() {
        let (gate, handle, rx) = gate(SessionConfig {
            packet_bound: Some(3),
            ..unscoped()
        });
        handle.open_from(Timestamp::from_nanos(0));
        let admitted: Vec<bool> = (0..6).map(|i| gate.admit(&packet(10, i))).collect();
        assert_eq!(admitted, vec![true, true, true, false, false, false]);
        assert_eq!(handle.admitted(), 3);
        assert_eq!(handle.out_of_window_discarded(), 3);
        assert!(handle.bound_hit());
        // Exactly three receipts reached the driver, so retained equals the file.
        let forwarded: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(forwarded.len(), 3);
    }

    // FR-006, D-4. A byte bound admits the packet that first reaches or crosses
    // the bound (retained-inclusive), then closes.
    #[test]
    fn a_byte_bound_admits_the_crossing_packet_then_closes() {
        let (gate, handle, _rx) = gate(SessionConfig {
            byte_bound: Some(100),
            ..unscoped()
        });
        handle.open_from(Timestamp::from_nanos(0));
        // 40 + 40 = 80 (under), + 40 = 120 (crosses, admitted), then closed.
        assert!(gate.admit(&packet(40, 0)));
        assert!(gate.admit(&packet(40, 1)));
        assert!(
            gate.admit(&packet(40, 2)),
            "the crossing packet is admitted"
        );
        assert!(!gate.admit(&packet(40, 3)), "the next packet is rejected");
        assert_eq!(handle.admitted(), 3);
        assert_eq!(handle.admitted_bytes(), 120);
        assert!(handle.bound_hit());
    }

    // The reconciliation invariant: the gate's own discard tallies sum to what the
    // pipeline counts as gate_dropped, so nothing is double counted and the summary
    // matches the file.
    #[test]
    fn the_discard_tallies_reconcile() {
        let (gate, handle, _rx) = gate(SessionConfig {
            packet_bound: Some(2),
            ..unscoped()
        });
        // Two watch-time discards before the window opens.
        gate.admit(&packet(10, 0));
        gate.admit(&packet(10, 1));
        handle.open_from(Timestamp::from_nanos(0));
        // Two admitted, then two beyond the bound.
        for i in 2..6 {
            gate.admit(&packet(10, i));
        }
        assert_eq!(handle.admitted(), 2);
        let gate_dropped_equivalent = handle.watch_discarded() + handle.out_of_window_discarded();
        assert_eq!(handle.watch_discarded(), 2);
        assert_eq!(handle.out_of_window_discarded(), 2);
        assert_eq!(
            gate_dropped_equivalent, 4,
            "every non-admitted packet is counted once"
        );
    }

    // FR-001, FR-003, FR-007, FR-008. The scope decision, and which counter each
    // rejection lands in. Issue #184: the first real end-to-end run wrote a file
    // that was 91 percent other processes' traffic, because no gate consulted the
    // attribution that was already stamped on every packet.
    #[test]
    fn the_default_scope_admits_the_capture_and_counts_everything_else() {
        let (gate, handle, _rx) = gate(SessionConfig::default());
        handle.open_from(Timestamp::from_nanos(0));

        assert!(
            gate.admit(&bound_packet(10, 1, "target")),
            "a packet bound to a profile stage is the capture's"
        );
        assert!(
            !gate.admit(&unbound_packet(10, 2)),
            "a packet attributed to an unbound process is not"
        );
        assert!(
            gate.admit(&packet(10, 3)),
            "unknown ownership is retained without a target claim"
        );

        assert_eq!(handle.admitted(), 2);
        assert_eq!(handle.scope_discarded(), 1, "the unbound one");
        assert_eq!(handle.scope_unresolved_discarded(), 0);
        assert_eq!(handle.scope_unresolved_admitted(), 1);
    }

    // FR-005. `--scope all` reproduces the behavior before slice S064 exactly, so
    // correlating a target against the rest of the machine, and debugging
    // attribution itself, both stay possible.
    #[test]
    fn the_all_scope_admits_what_the_gate_admitted_before() {
        let (gate, handle, _rx) = gate(unscoped());
        handle.open_from(Timestamp::from_nanos(0));
        assert!(gate.admit(&bound_packet(10, 1, "target")));
        assert!(gate.admit(&unbound_packet(10, 2)));
        assert!(gate.admit(&packet(10, 3)));
        assert_eq!(handle.admitted(), 3);
        assert_eq!(handle.scope_discarded(), 0);
        assert_eq!(handle.scope_unresolved_discarded(), 0);
    }

    // FR-003. `--roles` decides retention under the target scope, which is what
    // makes the run's roles line true of the file rather than only of which
    // stages trigger acquisition (issue #184).
    //
    // This asserts the gate's own contract. Ordinary authored profiles do not
    // bind excluded stages, but exact stored chains may bind an excluded
    // ancestor to prove the selected client's identity. Its packets must still
    // be rejected here, even when they carry a valid stage stamp.
    //
    // `--scope profile` was removed in review of PR #191. The selected-role
    // gate remains the retention authority even when identity binding needs
    // more stages than the selected packet roles.
    #[test]
    fn a_narrowed_role_set_scopes_retention_under_target() {
        let (target_gate, target_handle, _rx) = gate(SessionConfig {
            allowed_roles: Some(vec!["target".to_string()]),
            ..SessionConfig::default()
        });
        target_handle.open_from(Timestamp::from_nanos(0));
        assert!(target_gate.admit(&bound_packet(10, 1, "target")));
        assert!(
            !target_gate.admit(&bound_packet(10, 2, "launcher")),
            "a bound role outside --roles is out of scope"
        );
        assert_eq!(target_handle.scope_discarded(), 1);
    }

    #[test]
    fn direction_scope_counts_known_and_unknown_omissions_before_volume() {
        let (gate, handle, rx) = gate(SessionConfig {
            packet_bound: Some(1),
            direction: Some(PacketDirection::Outbound),
            ..unscoped()
        });
        handle.open_from(Timestamp::from_nanos(0));
        let mut inbound = packet(10, 1);
        inbound.direction = Some(PacketDirection::Inbound);
        assert!(!gate.admit(&inbound));
        assert!(!gate.admit(&packet(10, 2)));
        assert!(
            !handle.bound_hit(),
            "excluded traffic spends no volume budget"
        );
        let mut outbound = packet(10, 3);
        outbound.direction = Some(PacketDirection::Outbound);
        assert!(gate.admit(&outbound));
        assert_eq!(handle.admitted(), 1);
        assert_eq!(handle.direction_discarded(), 1);
        assert_eq!(handle.direction_unknown_discarded(), 1);
        assert_eq!(handle.scope_discarded(), 0);
        assert_eq!(
            rx.try_iter().count(),
            1,
            "only the admitted packet has a receipt"
        );
    }

    // FR-001, placement. An out-of-scope packet must not consume the operator's
    // `--max-bytes` budget: the file is bounded by what it contains, not by what
    // the machine happened to be doing while it was written.
    #[test]
    fn an_out_of_scope_packet_does_not_consume_the_volume_bound() {
        let (gate, handle, _rx) = gate(SessionConfig {
            packet_bound: Some(2),
            ..SessionConfig::default()
        });
        handle.open_from(Timestamp::from_nanos(0));
        for i in 0..50 {
            gate.admit(&unbound_packet(10, i));
        }
        assert!(!handle.bound_hit(), "noise did not spend the bound");
        assert!(gate.admit(&bound_packet(10, 100, "target")));
        assert!(gate.admit(&bound_packet(10, 101, "target")));
        assert_eq!(handle.admitted(), 2, "the bound counts the capture's own");
    }

    // FR-009. Every refusal lands in exactly one counter, and the four reasons sum
    // to the refusal count. That refusal count is what the pipeline increments as
    // `gate_dropped` at its single call site, so this gate-local invariant is the
    // testable form of the conservation identity's gate term. A discard path added
    // later with no counter fails here.
    #[test]
    fn the_scope_and_window_discard_reasons_account_for_every_refusal() {
        let (gate, handle, _rx) = gate(SessionConfig {
            packet_bound: Some(1),
            ..SessionConfig::default()
        });
        let mut refused = 0u64;

        // Watch-time: the window is not open yet.
        if !gate.admit(&bound_packet(10, 0, "target")) {
            refused += 1;
        }
        handle.open_from(Timestamp::from_nanos(1));
        // Known unrelated ownership is out of scope. Unknown ownership is
        // admitted separately and retains its distinct counter.
        if !gate.admit(&unbound_packet(10, 2)) {
            refused += 1;
        }
        assert!(gate.admit(&packet(10, 3)));
        // The admitted unknown packet met the bound.
        assert!(!gate.admit(&bound_packet(10, 4, "target")));
        refused += 1;
        // Beyond the bound.
        if !gate.admit(&bound_packet(10, 5, "target")) {
            refused += 1;
        }

        let accounted = handle.watch_discarded()
            + handle.out_of_window_discarded()
            + handle.scope_discarded()
            + handle.scope_unresolved_discarded();
        assert_eq!(
            accounted, refused,
            "every refusal is counted exactly once: watch {}, window {}, scope {},              unresolved {}, refused {refused}",
            handle.watch_discarded(),
            handle.out_of_window_discarded(),
            handle.scope_discarded(),
            handle.scope_unresolved_discarded()
        );
        assert_eq!(refused, 4, "the fixture exercises every refusal path");
        assert_eq!(handle.scope_unresolved_admitted(), 1);
    }

    // FR-011 at the unit level. An open, unbounded window admits everything: the
    // pass-through that keeps the offline goldens byte-identical.
    #[test]
    fn an_unbounded_open_window_is_a_pass_through() {
        let (gate, handle, rx) = gate(unscoped());
        handle.open_from(Timestamp::from_nanos(0));
        for i in 0..10 {
            assert!(
                gate.admit(&packet(50, i)),
                "an unbounded open window admits all"
            );
        }
        assert_eq!(handle.admitted(), 10);
        assert_eq!(handle.out_of_window_discarded(), 0);
        assert!(!handle.bound_hit());
        let forwarded: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(forwarded.len(), 10);
    }

    // Review of PR #26 (Codex C2). A frame captured before acquisition but still
    // buffered when the window opens must stay a watch-time discard: the gate
    // classifies by the packet's own capture instant, not the window state at the
    // moment the output thread processes it. Without this a whole pre-acquisition
    // buffer would land on disk after acquisition and be omitted from
    // watching_discarded.
    #[test]
    fn a_buffered_pre_acquisition_frame_stays_a_watch_discard() {
        let (gate, handle, rx) = gate(unscoped());
        // Acquisition happened at instant 100.
        handle.open_from(Timestamp::from_nanos(100));
        // A frame captured at 50 (before acquisition) that was buffered and is only
        // now processed, after the window opened.
        assert!(
            !gate.admit(&packet(64, 50)),
            "a pre-acquisition frame is not admitted even with the window open"
        );
        // A frame captured at 150 (after acquisition) is admitted.
        assert!(
            gate.admit(&packet(64, 150)),
            "a post-acquisition frame is admitted"
        );
        assert_eq!(
            handle.watch_discarded(),
            1,
            "the buffered frame is a watch discard"
        );
        assert_eq!(handle.admitted(), 1);
        let forwarded: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(
            forwarded.len(),
            1,
            "only the in-window frame reaches the driver"
        );
    }

    // Review of PR #26 (Codex C1). A frame captured at or after a stop with a known
    // capture instant (a terminal-stage exit) must stay out of window even if it is
    // still draining when the pipeline is torn down, so post-stop traffic is not
    // written and miscounted as retained. A frame captured before the stop is kept.
    #[test]
    fn a_frame_captured_after_the_stop_is_out_of_window() {
        let (gate, handle, _rx) = gate(unscoped());
        handle.open_from(Timestamp::from_nanos(0));
        // A terminal-stage exit closed the window at instant 200.
        handle.close_at(Timestamp::from_nanos(200));
        assert!(gate.admit(&packet(64, 150)), "a pre-stop frame is admitted");
        assert!(
            !gate.admit(&packet(64, 250)),
            "a frame captured after the stop is out of window even while draining"
        );
        assert_eq!(handle.admitted(), 1);
        assert_eq!(handle.out_of_window_discarded(), 1);
    }
}

#[cfg(test)]
mod stamping_tests {
    use super::*;
    use fragcap_core::attribution::Fidelity;
    use fragcap_core::flow::Proto;
    use std::net::SocketAddr;

    fn addr(s: &str) -> SocketAddr {
        s.parse().expect("test address parses")
    }

    fn key() -> FlowKey {
        FlowKey::new(
            Proto::Tcp,
            addr("192.0.2.10:51000"),
            addr("198.51.100.5:443"),
        )
    }

    /// An attributor that always resolves the given pid, with no role or stage.
    struct Fixed(u32);

    impl FlowAttributor for Fixed {
        fn resolve(&self, _key: &FlowKey, _at: Timestamp) -> Option<Attribution> {
            Some(Attribution::new(self.0, "game.exe", Fidelity::Live))
        }
        fn refresh(&self) -> Result<(), AttrError> {
            Ok(())
        }
        fn active_endpoints(&self) -> Vec<Endpoint> {
            Vec::new()
        }
    }

    fn at() -> Timestamp {
        Timestamp::from_nanos(0)
    }

    #[test]
    fn an_unstamped_resolve_passes_through_unchanged() {
        let stamper = RoleStampingAttributor::new(Arc::new(Fixed(42)));
        let a = stamper.resolve(&key(), at()).expect("resolves");
        assert_eq!(a.pid, 42);
        assert!(a.role.is_none());
        assert!(a.stage.is_none());
    }

    #[test]
    fn a_published_binding_stamps_role_and_stage() {
        let stamper = RoleStampingAttributor::new(Arc::new(Fixed(42)));
        stamper.publisher().publish(vec![(
            42,
            Some(Arc::from("client")),
            Some(StageId::new("client")),
        )]);
        let a = stamper.resolve(&key(), at()).expect("resolves");
        assert_eq!(a.role.as_deref(), Some("client"));
        assert_eq!(a.stage.as_ref().map(StageId::as_str), Some("client"));
    }

    #[test]
    fn a_pid_with_no_binding_is_unchanged() {
        let stamper = RoleStampingAttributor::new(Arc::new(Fixed(7)));
        stamper.publisher().publish(vec![(
            42,
            Some(Arc::from("client")),
            Some(StageId::new("client")),
        )]);
        let a = stamper.resolve(&key(), at()).expect("resolves");
        assert_eq!(a.pid, 7);
        assert!(a.role.is_none(), "only the bound pid is stamped");
    }

    fn table_stamper(
        entries: Vec<crate::SocketTableEntry>,
        selected: &[u32],
    ) -> RoleStampingAttributor {
        let inner = crate::SocketTableAttributor::new(
            Box::new(crate::DeclaredTable::once(crate::SocketTable::new(
                Timestamp::from_nanos(20),
                entries,
            ))),
            Box::new(crate::DeclaredNames::from([
                (7, "client.exe"),
                (9, "fragcap.exe"),
            ])),
            Arc::new(crate::TestClock::at(Timestamp::from_nanos(20))),
            crate::AttributorConfig::default(),
        );
        inner.refresh().unwrap();
        let stamper = RoleStampingAttributor::new(Arc::new(inner));
        stamper.publisher().publish(
            selected
                .iter()
                .map(|pid| {
                    (
                        *pid,
                        Some(Arc::from("client")),
                        Some(StageId::new("client")),
                    )
                })
                .collect(),
        );
        stamper
    }

    #[test]
    fn tcp_sender_proof_requires_a_known_process_generation() {
        let client = addr("127.0.0.1:42000");
        let peer = addr("127.0.0.1:41000");
        let socket = crate::SocketTableEntry {
            created: Some(Timestamp::from_nanos(12)),
            ..crate::SocketTableEntry::tcp(client, peer, 7)
        };
        let inner = crate::SocketTableAttributor::new(
            Box::new(crate::DeclaredTable::once(crate::SocketTable::new(
                Timestamp::from_nanos(20),
                vec![socket],
            ))),
            Box::new(crate::DeclaredNames::from([(7, "client.exe")])),
            Arc::new(crate::TestClock::at(Timestamp::from_nanos(20))),
            crate::AttributorConfig::default(),
        );
        inner.refresh().unwrap();
        let stamper = RoleStampingAttributor::new(Arc::new(inner));
        let mut bytes = [0_u8; 40];
        bytes[0] = 0x45;
        bytes[2..4].copy_from_slice(&40_u16.to_be_bytes());
        bytes[8] = 64;
        bytes[9] = 6;
        bytes[12..20].copy_from_slice(&[127, 0, 0, 1, 127, 0, 0, 1]);
        bytes[20..22].copy_from_slice(&client.port().to_be_bytes());
        bytes[22..24].copy_from_slice(&peer.port().to_be_bytes());
        bytes[32] = 5 << 4;
        bytes[33] = 0x10;
        let raw = fragcap_core::packet::RawPacket::new(
            Timestamp::from_nanos(20),
            fragcap_core::packet::Payload::copy_from_slice(&bytes),
            40,
        );
        let mut packet =
            CapturedPacket::from_raw(raw, fragcap_core::interface::InterfaceId::new(0));
        packet.flow = Some(FlowKey::new(Proto::Tcp, client, peer));
        packet.network_offset = Some(0);
        packet.tcp_flags = Some(0x10);

        let publish = |started| {
            stamper.publisher().publish_exact(vec![RoleBindingInterval {
                pid: 7,
                started,
                exited: None,
                role: Some(Arc::from("client")),
                stage: None,
            }]);
        };
        publish(None);
        assert!(stamper.resolve_tcp_sender(&packet).is_none());
        publish(Some(Timestamp::from_nanos(15)));
        assert!(stamper.resolve_tcp_sender(&packet).is_none());
        publish(Some(Timestamp::from_nanos(10)));
        assert_eq!(stamper.resolve_tcp_sender(&packet).unwrap().pid, 7);
    }

    #[test]
    fn tcp_sender_evidence_keeps_unrelated_wire_owner_separate_from_bound_receiver() {
        use fragcap_core::pipeline::TcpSenderEvidence;

        let target = addr("127.0.0.1:42000");
        let unrelated = addr("127.0.0.1:41000");
        let entries = vec![
            crate::SocketTableEntry {
                created: Some(Timestamp::from_nanos(12)),
                ..crate::SocketTableEntry::tcp(target, unrelated, 7)
            },
            crate::SocketTableEntry {
                created: Some(Timestamp::from_nanos(12)),
                ..crate::SocketTableEntry::tcp(unrelated, target, 9)
            },
        ];
        let inner = crate::SocketTableAttributor::new(
            Box::new(crate::DeclaredTable::once(crate::SocketTable::new(
                Timestamp::from_nanos(20),
                entries,
            ))),
            Box::new(crate::DeclaredNames::from([
                (7, "target.exe"),
                (9, "unrelated.exe"),
            ])),
            Arc::new(crate::TestClock::at(Timestamp::from_nanos(20))),
            crate::AttributorConfig::default(),
        );
        inner.refresh().unwrap();
        let stamper = RoleStampingAttributor::new(Arc::new(inner));
        stamper.publisher().publish_exact(vec![RoleBindingInterval {
            pid: 7,
            started: Some(Timestamp::from_nanos(10)),
            exited: None,
            role: Some(Arc::from("client")),
            stage: Some(StageId::new("client")),
        }]);

        let flow = FlowKey::new(Proto::Tcp, target, unrelated);
        assert_eq!(
            stamper
                .resolve(&flow, Timestamp::from_nanos(20))
                .unwrap()
                .pid,
            7
        );

        let packet_from = |source: SocketAddr, destination: SocketAddr| {
            let mut bytes = [0_u8; 40];
            bytes[0] = 0x45;
            bytes[2..4].copy_from_slice(&40_u16.to_be_bytes());
            bytes[8] = 64;
            bytes[9] = 6;
            bytes[12..20].copy_from_slice(&[127, 0, 0, 1, 127, 0, 0, 1]);
            bytes[20..22].copy_from_slice(&source.port().to_be_bytes());
            bytes[22..24].copy_from_slice(&destination.port().to_be_bytes());
            bytes[32] = 5 << 4;
            bytes[33] = 0x10;
            let raw = fragcap_core::packet::RawPacket::new(
                Timestamp::from_nanos(20),
                fragcap_core::packet::Payload::copy_from_slice(&bytes),
                40,
            );
            let mut packet =
                CapturedPacket::from_raw(raw, fragcap_core::interface::InterfaceId::new(0));
            packet.flow = Some(flow);
            packet.network_offset = Some(0);
            packet.tcp_flags = Some(0x10);
            packet
        };

        let unrelated_packet = packet_from(unrelated, target);
        assert!(stamper.resolve_tcp_sender(&unrelated_packet).is_none());
        match stamper.resolve_tcp_sender_evidence(&unrelated_packet) {
            Some(TcpSenderEvidence::WireOnly(owner)) => {
                assert_eq!(owner.pid, 9);
                assert_eq!(owner.fidelity, Fidelity::Live);
                assert!(owner.role.is_none());
            }
            other => panic!("expected exact unrelated wire sender, got {other:?}"),
        }

        let target_packet = packet_from(target, unrelated);
        match stamper.resolve_tcp_sender_evidence(&target_packet) {
            Some(TcpSenderEvidence::Bound(owner)) => {
                assert_eq!(owner.pid, 7);
                assert_eq!(owner.role.as_deref(), Some("client"));
                assert_eq!(owner.socket_created_at, Some(Timestamp::from_nanos(12)));
            }
            other => panic!("expected bound sender origin, got {other:?}"),
        }
    }

    #[test]
    fn loopback_tcp_selects_bound_client_in_both_endpoint_orders_and_families() {
        for ip in ["127.0.0.1", "::1"] {
            for (client_port, proxy_port) in [(41000, 42000), (42000, 41000)] {
                let client = SocketAddr::new(ip.parse().unwrap(), client_port);
                let proxy = SocketAddr::new(ip.parse().unwrap(), proxy_port);
                let stamper = table_stamper(
                    vec![
                        crate::SocketTableEntry::tcp(proxy, client, 9),
                        crate::SocketTableEntry::tcp(client, proxy, 7),
                    ],
                    &[7],
                );
                for (local, remote) in [(client, proxy), (proxy, client)] {
                    let owner = stamper
                        .resolve(&FlowKey::new(Proto::Tcp, local, remote), at())
                        .unwrap();
                    assert_eq!(owner.pid, 7, "port order cannot select the proxy owner");
                    assert_eq!(owner.role.as_deref(), Some("client"));
                    assert_eq!(owner.stage.as_ref().map(StageId::as_str), Some("client"));
                }
            }
        }
    }

    #[test]
    fn loopback_tcp_refuses_two_distinct_bound_owners() {
        let client = addr("127.0.0.1:42000");
        let proxy = addr("127.0.0.1:41000");
        let stamper = table_stamper(
            vec![
                crate::SocketTableEntry::tcp(client, proxy, 7),
                crate::SocketTableEntry::tcp(proxy, client, 9),
            ],
            &[7, 9],
        );
        assert!(stamper
            .resolve(&FlowKey::new(Proto::Tcp, proxy, client), at())
            .is_none());
    }

    #[test]
    fn loopback_tcp_deduplicates_the_same_bound_owner() {
        let client = addr("127.0.0.1:42000");
        let proxy = addr("127.0.0.1:41000");
        let stamper = table_stamper(
            vec![
                crate::SocketTableEntry::tcp(client, proxy, 7),
                crate::SocketTableEntry::tcp(proxy, client, 7),
            ],
            &[7],
        );
        let owner = stamper
            .resolve(&FlowKey::new(Proto::Tcp, proxy, client), at())
            .unwrap();
        assert_eq!(owner.pid, 7);
        assert_eq!(owner.role.as_deref(), Some("client"));
    }

    #[test]
    fn loopback_tcp_same_owner_keeps_retained_fidelity_in_either_orientation() {
        let client = addr("127.0.0.1:42000");
        let proxy = addr("127.0.0.1:41000");
        let clock = Arc::new(crate::TestClock::at(Timestamp::from_nanos(20)));
        let inner = crate::SocketTableAttributor::new(
            Box::new(crate::DeclaredTable::sequence(vec![
                Ok(crate::SocketTable::new(
                    Timestamp::from_nanos(20),
                    vec![
                        crate::SocketTableEntry::tcp(client, proxy, 7),
                        crate::SocketTableEntry::tcp(proxy, client, 7),
                    ],
                )),
                Ok(crate::SocketTable::new(
                    Timestamp::from_nanos(30),
                    vec![crate::SocketTableEntry::tcp(proxy, client, 7)],
                )),
            ])),
            Box::new(crate::DeclaredNames::from([(7, "client.exe")])),
            clock.clone(),
            crate::AttributorConfig::default(),
        );
        inner.refresh().unwrap();
        clock.set(Timestamp::from_nanos(30));
        inner.refresh().unwrap();
        let stamper = RoleStampingAttributor::new(Arc::new(inner));
        stamper.publisher().publish(vec![(
            7,
            Some(Arc::from("client")),
            Some(StageId::new("client")),
        )]);
        for (local, remote) in [(client, proxy), (proxy, client)] {
            let owner = stamper
                .resolve(
                    &FlowKey::new(Proto::Tcp, local, remote),
                    Timestamp::from_nanos(30),
                )
                .unwrap();
            assert_eq!(owner.pid, 7);
            assert_eq!(owner.fidelity, Fidelity::Retained);
        }
    }

    #[test]
    fn pid_zero_close_tail_remains_unresolved_despite_network_events() {
        use fragcap_attr::etw::network_owner::{EventKind, Ledger, LedgerBounds, NetworkEvent};

        let client = addr("127.0.0.1:42000");
        let peer = addr("127.0.0.1:65535");
        let flow = FlowKey::new(Proto::Tcp, client, peer);
        let clock = Arc::new(crate::TestClock::at(Timestamp::from_nanos(20)));
        let inner = crate::SocketTableAttributor::new(
            Box::new(crate::DeclaredTable::sequence(vec![
                Ok(crate::SocketTable::new(
                    Timestamp::from_nanos(20),
                    vec![crate::SocketTableEntry::tcp(client, peer, 7)
                        .created_at(Timestamp::from_nanos(19))],
                )),
                Ok(crate::SocketTable::new(
                    Timestamp::from_nanos(30),
                    vec![crate::SocketTableEntry::tcp(client, peer, 0)],
                )),
            ])),
            Box::new(crate::DeclaredNames::from([(7, "client.exe")])),
            clock.clone(),
            crate::AttributorConfig::default(),
        );
        inner.refresh().unwrap();
        clock.set(Timestamp::from_nanos(30));
        inner.refresh().unwrap();
        let stamper = RoleStampingAttributor::new(Arc::new(inner));
        let mut ledger = Ledger::new(LedgerBounds {
            max_epochs: 16,
            disconnect_window_nanos: 1_000_000,
            history_nanos: 2_000_000_000,
        })
        .unwrap();
        ledger.observe(NetworkEvent {
            kind: EventKind::Connect,
            flow,
            pid: 7,
            connection_id: None,
            at: Timestamp::from_nanos(21),
        });
        ledger.observe(NetworkEvent {
            kind: EventKind::Disconnect,
            flow,
            pid: 7,
            connection_id: None,
            at: Timestamp::from_nanos(29),
        });
        stamper.publisher().publish_exact(vec![RoleBindingInterval {
            pid: 7,
            started: Some(Timestamp::from_nanos(10)),
            exited: None,
            role: Some(Arc::from("client")),
            stage: Some(StageId::new("client")),
        }]);
        let packet_at = Timestamp::from_nanos(29);
        assert!(stamper.resolve(&flow, packet_at).is_none());
        ledger.record_provider_counters(Some((0, 0)), Timestamp::from_nanos(31));
        assert_eq!(ledger.counts().connected, 1);
        assert_eq!(ledger.counts().disconnected, 1);
        // A zero-loss QUERY does not prove delivery of every event before this
        // packet. A later competing connect may still be buffered by ETW.
        assert!(stamper.resolve(&flow, packet_at).is_none());

        stamper.publisher().publish_exact(vec![RoleBindingInterval {
            pid: 7,
            started: Some(Timestamp::from_nanos(25)),
            exited: None,
            role: Some(Arc::from("client")),
            stage: Some(StageId::new("client")),
        }]);
        assert!(stamper.resolve(&flow, packet_at).is_none());

        // A startup snapshot cannot promote a retained row through PID 0.
        stamper.publisher().publish_exact(vec![RoleBindingInterval {
            pid: 7,
            started: None,
            exited: None,
            role: Some(Arc::from("client")),
            stage: Some(StageId::new("client")),
        }]);
        assert!(stamper.resolve(&flow, packet_at).is_none());
    }

    #[test]
    fn loopback_tcp_refuses_same_pid_with_conflicting_process_identity() {
        struct ConflictingIdentity;
        impl FlowAttributor for ConflictingIdentity {
            fn resolve(&self, key: &FlowKey, _at: Timestamp) -> Option<Attribution> {
                let image = if key.local.port() == 41000 {
                    "old.exe"
                } else {
                    "new.exe"
                };
                Some(Attribution::new(7, image, Fidelity::Live))
            }
            fn refresh(&self) -> Result<(), AttrError> {
                Ok(())
            }
            fn active_endpoints(&self) -> Vec<Endpoint> {
                Vec::new()
            }
        }
        let stamper = RoleStampingAttributor::new(Arc::new(ConflictingIdentity));
        stamper.publisher().publish(vec![(
            7,
            Some(Arc::from("client")),
            Some(StageId::new("client")),
        )]);
        assert!(stamper
            .resolve(
                &FlowKey::new(Proto::Tcp, addr("127.0.0.1:41000"), addr("127.0.0.1:42000"),),
                at(),
            )
            .is_none());
    }

    #[test]
    fn loopback_selection_preserves_unbound_and_nonloopback_and_udp_answers() {
        for (proto, local, remote) in [
            (Proto::Tcp, "127.0.0.1:41000", "127.0.0.1:42000"),
            (Proto::Tcp, "192.0.2.10:41000", "192.0.2.11:42000"),
            (Proto::Udp, "127.0.0.1:41000", "127.0.0.1:42000"),
        ] {
            let local = addr(local);
            let remote = addr(remote);
            let entries = if proto == Proto::Tcp {
                vec![
                    crate::SocketTableEntry::tcp(local, remote, 9),
                    crate::SocketTableEntry::tcp(remote, local, 7),
                ]
            } else {
                vec![
                    crate::SocketTableEntry::udp(local, 9),
                    crate::SocketTableEntry::udp(remote, 7),
                ]
            };
            let selected: &[u32] = if local.ip().is_loopback() && proto == Proto::Tcp {
                &[]
            } else {
                &[7]
            };
            let stamper = table_stamper(entries, selected);
            let owner = stamper
                .resolve(&FlowKey::new(proto, local, remote), at())
                .unwrap();
            assert_eq!(owner.pid, 9);
            assert!(owner.role.is_none());
        }
    }

    #[test]
    fn loopback_tcp_never_uses_an_owner_created_after_the_packet() {
        let client = addr("127.0.0.1:42000");
        let proxy = addr("127.0.0.1:41000");
        let stamper = table_stamper(
            vec![
                crate::SocketTableEntry::tcp(client, proxy, 7)
                    .created_at(Timestamp::from_nanos(10)),
                crate::SocketTableEntry::tcp(proxy, client, 9),
            ],
            &[7],
        );
        let key = FlowKey::new(Proto::Tcp, proxy, client);
        assert_eq!(stamper.resolve(&key, at()).unwrap().pid, 9);
        assert_eq!(
            stamper
                .resolve(&key, Timestamp::from_nanos(10))
                .unwrap()
                .pid,
            7
        );
    }

    // --- Slice 015: narrowing restricted to profiled processes -----------

    use fragcap_core::flow::OwnedEndpoint;

    /// An inner attributor reporting a fixed set of owner-carrying endpoints.
    struct OwnedInner(Vec<OwnedEndpoint>);

    impl FlowAttributor for OwnedInner {
        fn resolve(&self, _key: &FlowKey, _at: Timestamp) -> Option<Attribution> {
            None
        }
        fn refresh(&self) -> Result<(), AttrError> {
            Ok(())
        }
        fn active_endpoints(&self) -> Vec<Endpoint> {
            self.0.iter().map(|o| o.endpoint).collect()
        }
        fn active_endpoints_owned(&self) -> Vec<OwnedEndpoint> {
            self.0.clone()
        }
    }

    fn owned(addr_s: &str, proto: Proto, owner: Option<u32>) -> OwnedEndpoint {
        OwnedEndpoint::new(Endpoint::new(addr(addr_s), proto), owner)
    }

    // Slice 015, SC-002. The narrowed endpoint set admits only endpoints owned
    // by a profiled process, across IPv4, IPv6, and a wildcard UDP bind, and
    // excludes an unprofiled process's endpoints sharing the same source.
    #[test]
    fn active_endpoints_admits_only_profiled_process_endpoints() {
        let profiled_v4 = owned("192.0.2.10:30000", Proto::Udp, Some(7));
        let profiled_v6 = owned("[2001:db8::10]:30000", Proto::Udp, Some(7));
        let profiled_wild = owned("0.0.0.0:40000", Proto::Udp, Some(7));
        let unprofiled = owned("192.0.2.10:50000", Proto::Tcp, Some(9));
        let inner = OwnedInner(vec![profiled_v4, profiled_v6, profiled_wild, unprofiled]);
        let stamper = RoleStampingAttributor::new(Arc::new(inner));
        // Only pid 7 is stage-bound (profiled).
        stamper.publisher().publish(vec![(
            7,
            Some(Arc::from("client")),
            Some(StageId::new("client")),
        )]);

        let got = stamper.active_endpoints();
        assert!(
            got.contains(&profiled_v4.endpoint),
            "IPv4 profiled admitted"
        );
        assert!(
            got.contains(&profiled_v6.endpoint),
            "IPv6 profiled admitted"
        );
        assert!(
            got.contains(&profiled_wild.endpoint),
            "wildcard UDP bind admitted by its owning module"
        );
        assert!(
            !got.contains(&unprofiled.endpoint),
            "an unprofiled process's endpoint is excluded"
        );
        assert_eq!(got.len(), 3);
    }

    // An endpoint whose owner is not known is kept (the offline scripted
    // substrate reports none), so narrowing does not empty a declared capture.
    #[test]
    fn an_endpoint_with_no_known_owner_is_kept() {
        let unknown = owned("192.0.2.10:60000", Proto::Udp, None);
        let unprofiled = owned("192.0.2.10:50000", Proto::Tcp, Some(9));
        let stamper = RoleStampingAttributor::new(Arc::new(OwnedInner(vec![unknown, unprofiled])));
        // No bindings at all: nothing is profiled.
        let got = stamper.active_endpoints();
        assert_eq!(
            got,
            vec![unknown.endpoint],
            "the unknown-owner endpoint survives, the known unprofiled one does not"
        );
    }

    // Review of pull request 24. One endpoint arriving as two owner candidates,
    // a live unprofiled reuse and a retained profiled owner, is admitted once
    // via the profiled owner rather than dropped because the unprofiled owner
    // was listed first.
    #[test]
    fn a_profiled_owner_admits_a_reused_endpoint_once() {
        let live_unprofiled = owned("192.0.2.10:30000", Proto::Udp, Some(9));
        let retained_profiled = owned("192.0.2.10:30000", Proto::Udp, Some(7));
        let stamper = RoleStampingAttributor::new(Arc::new(OwnedInner(vec![
            live_unprofiled,
            retained_profiled,
        ])));
        stamper.publisher().publish(vec![(
            7,
            Some(Arc::from("client")),
            Some(StageId::new("client")),
        )]);
        let got = stamper.active_endpoints();
        assert_eq!(
            got,
            vec![Endpoint::new(addr("192.0.2.10:30000"), Proto::Udp)],
            "the endpoint is admitted once, via its profiled owner"
        );
    }

    #[test]
    fn republishing_swaps_the_snapshot() {
        let stamper = RoleStampingAttributor::new(Arc::new(Fixed(42)));
        let publisher = stamper.publisher();
        publisher.publish(vec![(
            42,
            Some(Arc::from("launcher")),
            Some(StageId::new("launcher")),
        )]);
        assert_eq!(
            stamper.resolve(&key(), at()).unwrap().role.as_deref(),
            Some("launcher")
        );
        publisher.publish(vec![(
            42,
            Some(Arc::from("client")),
            Some(StageId::new("client")),
        )]);
        assert_eq!(
            stamper.resolve(&key(), at()).unwrap().role.as_deref(),
            Some("client"),
            "the latest publication wins"
        );
    }
}
