// SPDX-License-Identifier: Apache-2.0

//! The structured lifecycle events of specification section 17.5, and their
//! hand-rolled newline-delimited JSON.
//!
//! `serde_json` stays a test-only dependency by policy (slice S07), so the event
//! set, which is small and fixed, is serialized by hand over the sink crate's
//! JSON string escaper rather than by adding a serializer to the runtime graph.
//! Reusing that one escaper is what makes the event strings and the sink output
//! agree on escaping by construction.
//!
//! Each record carries an RFC3339 `Z` timestamp, formatted from a
//! [`SystemTime`] with a small civil-date conversion so no date crate is
//! pulled in.

use std::time::{SystemTime, UNIX_EPOCH};

use fragcap::write_json_string;

/// The exact inspection and fallback intent carried by calibration guidance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalibrationInspection {
    pub requested_scope: String,
    pub effective_scope: String,
    pub middleware_handling: String,
    pub policy_id: String,
    pub allow_game_scope_retry: bool,
    pub allow_capture_fallback: bool,
}

/// A lifecycle event, emitted on standard error under `--json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Discovery limitation with typed source and operation scope.
    DiscoveryDiagnostic {
        source: String,
        root: Option<String>,
        target: Option<String>,
        operation: String,
        kind: String,
        message: String,
    },
    /// The session armed: the capture handle is open and the watcher attached.
    SessionArmed {
        interfaces: Vec<String>,
    },
    /// A stage matched a process.
    StageMatched {
        role: String,
        pid: u32,
        process: String,
    },
    /// A matched stage's process exited.
    StageExited {
        role: String,
        pid: u32,
    },
    /// The observed target endpoint set changed. This is an attribution
    /// snapshot, not evidence of what the driver has installed.
    FilterEndpointSet {
        endpoints: usize,
    },
    /// The driver acknowledged a narrowed filter installation. The count is
    /// the number of endpoint clauses in that installed program.
    FilterNarrowed {
        endpoints: usize,
    },
    /// A confirmed effective driver-filter installation.
    /// `observed_unix_ns` is the result observation, not a packet timestamp.
    FilterEffective {
        interface: String,
        generation: u64,
        expression: String,
        installed: bool,
        observed_unix_ns: u64,
    },
    /// A rejected update. The attempted expression never became effective;
    /// `current_generation` still identifies the last confirmed installation.
    FilterUpdateRejected {
        interface: String,
        current_generation: u64,
        attempted_expression: String,
        observed_unix_ns: u64,
    },
    /// Filter observations displaced from the bounded diagnostic history
    /// before the CLI could read them. This prevents a partial filter timeline
    /// from appearing complete.
    FilterObservationOmitted {
        count: usize,
    },
    /// One unseen-flow socket refresh request and its rate-limit decision.
    /// This diagnostic records endpoint metadata, never packet contents.
    CaptureRefreshTrigger {
        proto: String,
        local: String,
        remote: String,
        request_unix_ns: i64,
        accepted: bool,
    },
    /// The target has acquired and may begin the fixture. The bounded trigger
    /// trace was armed before capture threads started.
    CaptureRefreshTraceReady,
    /// Final bounded-trace omissions. Any nonzero value prevents a native
    /// cooldown case from claiming a complete decision trace.
    CaptureRefreshTriggerSummary {
        omitted: u64,
        overflowed: u64,
        contended: u64,
        contention_recovered: u64,
        duplicates_suppressed: u64,
    },
    /// Final Npcap statistics could not be read from every selected source.
    /// Absence is distinct from a measured zero driver-drop count.
    SourceStatsUnavailable {
        interfaces: Vec<String>,
        errors: Vec<(String, String)>,
    },
    /// Final queue and processing-stage measurements. Queue overflow is a fact;
    /// these timings help locate a bottleneck but do not assign cause by themselves.
    CapturePipelineDiagnostics {
        queue: fragcap::QueueSnapshot,
        stages: fragcap::StageTimingSnapshot,
    },
    /// One opt-in, bounded packet-path observation. The frame digest links the
    /// acquisition and final gate facts without retaining packet contents.
    CapturePacketTrace {
        record: fragcap::PacketTraceRecord,
    },
    /// The bounded trace's completeness claim. Omission cannot be mistaken for
    /// absence of a packet at the capture source.
    CapturePacketTraceSummary {
        retained: usize,
        omitted: u64,
    },
    /// One read of the socket table, including zero matching rows.
    CaptureOwnerRefresh {
        port: u16,
        taken_at_ns: i64,
        live_rows: usize,
        retained_rows: usize,
        live_omitted: usize,
        retained_omitted: usize,
    },
    /// A matching socket row. A last-seen time exists only for a retained row.
    CaptureOwnerRow {
        taken_at_ns: i64,
        source: &'static str,
        row: fragcap::attr::OwnerTraceRow,
    },
    /// One packet-time socket-table decision, before process-role stamping.
    CaptureOwnerResolution {
        record: fragcap::attr::OwnerResolutionObservation,
    },
    CaptureOwnerTcpState {
        record: fragcap::attr::OwnerTcpStateObservation,
    },
    /// A finite trace cannot silently claim complete owner evidence.
    CaptureOwnerTraceSummary {
        port: u16,
        refreshes: usize,
        refresh_omitted: usize,
        resolutions: usize,
        resolution_omitted: usize,
        tcp_states: usize,
        tcp_states_omitted: usize,
    },
    /// Final bounded ETW network-owner ledger counters for a target-scoped
    /// ordinary Capture. This event exists only when that ledger was armed.
    #[cfg(all(feature = "etw", windows))]
    CaptureNetworkOwnerSummary {
        counts: fragcap::attr::network_owner::LedgerCounts,
        final_status: Option<fragcap::attr::NetworkEventStatus>,
    },
    /// A boundary in ordinary Capture shutdown. Elapsed time uses a monotonic
    /// clock starting when live observation returns, so a missing completion
    /// marker identifies the join that has not returned.
    CaptureShutdownPhase {
        phase: &'static str,
        elapsed_us: u64,
        code: Option<u32>,
    },
    /// The session completed, carrying the headline counters.
    SessionComplete {
        /// Whether a declared terminal target was actually acquired.
        acquired: bool,
        /// Stable terminal reason; a failed acquisition must be machine-visible.
        stop_reason: String,
        packets: u64,
        attributed: u64,
        dropped: u64,
        watching_discarded: u64,
        discarded_out_of_window: u64,
        /// Packets excluded because they belong to a process this capture does
        /// not cover (slice S064).
        ///
        /// Carried here and not only in the human summary because `--json`
        /// suppresses that summary entirely: without these two fields a machine
        /// consumer sees a capture that observed thousands of packets, wrote a
        /// few, and accounted for none of the difference. Every discard path has
        /// a named counter on every surface, not just the one a person reads
        /// (P-4).
        scope_discarded: u64,
        /// Managed-scope packets excluded because causal membership was not
        /// established, distinct from admitted owner-unknown target packets.
        scope_unresolved_discarded: u64,
        /// In-window target-scope packets admitted without a proven owner.
        scope_unresolved_admitted: u64,
        /// Known packets excluded by an explicit direction selection.
        direction_discarded: u64,
        /// Packets excluded because their direction was unknown.
        direction_unknown_discarded: u64,
    },
    /// A streaming consumer left, carrying its per-consumer accounting. Distinct
    /// from the capture-wide `dropped` in `session.complete`.
    StreamConsumer {
        transport: String,
        id: String,
        written: u64,
        dropped: u64,
        reason: String,
    },
    /// A ring-mode capture finished, carrying the count of packets evicted from
    /// the rolling window. The sink's own retention accounting, distinct from the
    /// capture-wide `dropped`: an eviction is the operator's declared window scope,
    /// not a capture loss, but it is surfaced so the omission is never silent.
    RingEvicted {
        evicted: u64,
    },
    /// A Deep Capture preflight decision.
    DeepCapturePreflight {
        status: String,
        blockers: usize,
        warnings: usize,
        target: String,
        proxy_backend: String,
        trust_state: String,
    },
    /// The exact target-scoped routing and bypass plan, emitted before authorization.
    DeepCaptureRoutingPlan {
        operator_rules: Vec<String>,
        infrastructure: String,
        environment_variables: Vec<String>,
        dns_matching: &'static str,
        direct_bypass: Option<serde_json::Value>,
    },
    /// The complete immutable Deep Capture plan offered for authorization.
    DeepCaptureAuthorizationPlan {
        plan_id: String,
        canonical_json: String,
    },
    /// The terminal decision for one offered Deep Capture plan.
    DeepCaptureAuthorization {
        plan_id: String,
        status: String,
        reason: String,
    },
    /// A complete compatibility calibration plan, emitted before confirmation.
    DeepCaptureCalibrationPlan {
        target: String,
        phase: String,
        declared_launch_case: String,
        observed_launch_case: String,
        proxy_backend: String,
        proxy_backend_version: String,
        routing_strategy: String,
        address_family: String,
        protocol: String,
        fragcap_version: String,
        target_version: Option<String>,
        bundle: String,
        trust_action: String,
        launch_timeout_secs: u64,
        observation_timeout_secs: u64,
        shutdown_timeout_secs: u64,
        cleanup_timeout_secs: u64,
    },
    /// A compatibility calibration phase transition or terminal outcome.
    DeepCaptureCalibrationPhase {
        session_id: Option<String>,
        target: String,
        phase: String,
        launch_case: String,
        proxy_backend: String,
        proxy_backend_version: String,
        routing_strategy: String,
        address_family: String,
        protocol: String,
        fragcap_version: String,
        target_version: Option<String>,
        stage: String,
        status: String,
        reason: String,
    },
    /// One immutable exact-game successor linked to a failed launch-chain attempt.
    DeepCaptureScopeRetry {
        predecessor_attempt: String,
        successor_attempt: String,
        predecessor_scope: String,
        successor_scope: String,
        predecessor_bundle: Option<String>,
        successor_bundle: Option<String>,
    },
    /// Packet-only evidence retained after an authorized inspected attempt failed.
    DeepCaptureFallback {
        attempt_identity: String,
        effective_mode: String,
        reason: String,
        retained_target_packets: u64,
        evidence_windows: Vec<String>,
        omissions: Vec<String>,
    },
    /// One complete discovered-target registration plan, emitted before input.
    CalibrationRegistrationPlan {
        plan_id: String,
        canonical_json: String,
        discovery_considered: u64,
        discovery_produced: u64,
        discovery_parse_failed: u64,
        discovery_declined_by_user: u64,
        discovery_considered_not_a_game: u64,
        discovery_container_descended: u64,
        discovery_container_descent_truncated: u64,
        discovery_volume_skipped: u64,
        discovery_access_error: u64,
        discovery_warning_count: u64,
    },
    /// The terminal decision for one discovered-target registration plan.
    CalibrationRegistration {
        plan_id: String,
        status: String,
        reason: String,
        target_id: Option<i64>,
        continued: bool,
    },
    /// One explicit candidate choice required before a target or launch can proceed.
    CalibrationChoiceRequired {
        scope: String,
        selector: String,
        target_id: Option<i64>,
        choices: Vec<serde_json::Value>,
        discovery_considered: u64,
        discovery_produced: u64,
        discovery_warning_count: u64,
        process_control: String,
    },
    /// One complete Steam client authoring plan, emitted before input.
    CalibrationSteamClientPlan {
        plan_id: String,
        canonical_json: String,
        target_id: i64,
        steam_app_id: u32,
        executable: String,
        discovery_considered: u64,
        discovery_produced: u64,
        discovery_parse_failed: u64,
        discovery_declined_by_user: u64,
        discovery_considered_not_a_game: u64,
        discovery_container_descended: u64,
        discovery_container_descent_truncated: u64,
        discovery_volume_skipped: u64,
        discovery_access_error: u64,
        discovery_warning_count: u64,
    },
    /// The terminal decision for one Steam client authoring plan.
    CalibrationSteamClient {
        plan_id: String,
        status: String,
        reason: String,
        target_id: i64,
        continued: bool,
    },
    /// One complete stored client selection plan, emitted before input.
    CalibrationStoredClientPlan {
        plan_id: String,
        canonical_json: String,
        target_id: i64,
        executable: String,
    },
    /// The terminal decision for one stored client selection plan.
    CalibrationStoredClient {
        plan_id: String,
        status: String,
        reason: String,
        target_id: i64,
        continued: bool,
    },
    /// A guided calibration decision or terminal outcome.
    CalibrationAttempt {
        assessment: serde_json::Value,
    },
    CalibrationVerdict {
        assessment: serde_json::Value,
    },
    CalibrationGuidance {
        target_id: i64,
        target: String,
        topology: Option<String>,
        action: String,
        status: String,
        observed_launch_case: Option<String>,
        selected_launch_case: Option<String>,
        launch_case_assertion: Box<Option<String>>,
        routing_strategy: String,
        address_family: String,
        inspection: Box<CalibrationInspection>,
        reason: Option<String>,
        images: Vec<String>,
        limitations: Vec<String>,
        requested_protocols: Vec<String>,
        observed_protocols: Vec<String>,
        completed_protocols: Vec<String>,
        remaining_protocols: Vec<String>,
        process_control: String,
        next_command: Box<Option<String>>,
        attempt: Option<u64>,
        maximum_attempts: Option<u64>,
        phase: Option<String>,
        protocol: Option<String>,
        workflow_id: Option<i64>,
        workflow_revision: Option<u64>,
        workflow_state: Box<Option<String>>,
        pause_reason: Box<Option<String>>,
        resume_command: Box<Option<String>>,
    },
    /// An explicit warm-to-cold plan, emitted before the operator acts.
    DeepCaptureRestartPlan {
        target: String,
        warm_case: String,
        images: Vec<String>,
        deadline_secs: u64,
    },
    /// A warm-to-cold transition or terminal pre-effect outcome.
    DeepCaptureRestart {
        target: String,
        stage: String,
        status: String,
        warm_case: String,
        cold_case: Option<String>,
        reason: String,
    },
    /// The Deep Capture proxy backend started.
    DeepCaptureProxyStarted {
        session_id: String,
        backend: String,
        version: String,
        listen_addr: String,
        listen_port: u16,
    },
    /// A live TLS key-log file is ready for an analyzer to follow.
    DeepCaptureKeyLogReady {
        session_id: String,
        path: String,
    },
    /// Deep Capture trust state was confirmed or changed.
    DeepCaptureTrust {
        session_id: String,
        state: String,
        action: String,
        thumbprint: Option<String>,
    },
    /// Deep Capture issued a managed launch.
    DeepCaptureLaunch {
        session_id: String,
        launch_case: String,
        scoped_proxy: bool,
        target: String,
    },
    /// Deep Capture observed application traffic.
    DeepCaptureApplication {
        session_id: String,
        flow_id: Option<String>,
        proxy_connection_id: String,
        protocol: String,
        inspectability: String,
        classification_schema_version: u32,
        family: String,
        detection: String,
        classification_reason: Option<String>,
    },
    /// Exact output recipient authentication and final actual-access verification.
    DeepCaptureOutputAccess {
        stage: String,
        access: serde_json::Value,
    },
    /// Actual post-session history maintenance, independent from session completeness.
    SessionCollection {
        report: serde_json::Value,
    },
    /// Bounded local history append and advisory comparison for one attempt.
    DeepCaptureHistory {
        report: serde_json::Value,
    },
    /// Additive terminal diagnostics, with windows indexed to retained observations.
    DeepCaptureDiagnostics {
        session_id: String,
        diagnostics: serde_json::Value,
    },
    /// Deep Capture wrote a bundle artifact.
    DeepCaptureBundle {
        session_id: String,
        role: String,
        path: String,
        sensitivity: String,
        required: bool,
    },
    /// Bounded direct-route terminal facts from the same bundle evidence as debug report.
    DeepCaptureRouteSummary {
        session_id: String,
        summary: serde_json::Value,
    },
    /// Deep Capture cleanup reported a resource outcome.
    DeepCaptureCleanup {
        session_id: String,
        resource: String,
        status: String,
        reason: String,
    },
    /// Deep Capture completed.
    DeepCaptureComplete {
        session_id: String,
        manifest: String,
        bundle_selected: String,
        bundle_effective: Option<String>,
        bundle_redirected: Option<bool>,
        bundle_verification_reason: Option<String>,
        status: String,
        cleanup_status: String,
        outcomes: serde_json::Value,
        requested_launch_duration_ms: Option<u64>,
        launch_duration_ms: u64,
        requested_observation_duration_ms: Option<u64>,
        observation_duration_ms: u64,
        capture_return_allowance_ms: u64,
        phase_timing: serde_json::Value,
        inspectable: u64,
        metadata_only: u64,
        unsupported: u64,
        unknown: u64,
        failed: u64,
        decrypted_unknown: u64,
        encrypted_opaque: u64,
        unavailable: u64,
        classification_reasons: Vec<(String, u64)>,
        unclassified_lost: u64,
    },
    /// A periodic snapshot of the live counters the human status block also
    /// renders (slice S069), for a `--json` consumer watching a long-running
    /// capture. Carries no holder-tally breakdown: that is a human-display aid
    /// (see the S069 `contracts/capture-progress-event.md`), and a `--json`
    /// consumer already has per-packet attribution in the captured file itself.
    ///
    /// `etw`+`windows`-gated because its one real constructor,
    /// `crate::orchestrator::capture_progress_event`, lives inside
    /// `drive_live`, which is gated the same way (an ETW event stream has no
    /// non-Windows meaning); see `lib.rs`'s note on `mod live_status` for why
    /// that keeps `cargo clippy --all-targets --all-features` clean on every
    /// platform rather than leaving this reachable-but-uncalled elsewhere.
    #[cfg(all(feature = "etw", windows))]
    CaptureProgress {
        elapsed_secs: u64,
        /// Gate admissions, not confirmed file writes.
        admitted_packets: u64,
        admitted_bytes: u64,
        active_endpoints: usize,
        watching_discarded: u64,
        discarded_out_of_window: u64,
        buffer_dropped: u64,
        sink_dropped: u64,
        scope_discarded: u64,
        scope_unresolved_discarded: u64,
        scope_unresolved_admitted: u64,
        direction_discarded: u64,
        direction_unknown_discarded: u64,
    },
}

impl Event {
    /// The `event` discriminator string.
    fn kind(&self) -> &'static str {
        match self {
            Event::DiscoveryDiagnostic { .. } => "discovery.diagnostic",
            Event::SessionArmed { .. } => "session.armed",
            Event::StageMatched { .. } => "stage.matched",
            Event::StageExited { .. } => "stage.exited",
            Event::FilterEndpointSet { .. } => "filter.endpoint_set",
            Event::FilterNarrowed { .. } => "filter.narrowed",
            Event::FilterEffective { .. } => "filter.effective",
            Event::FilterUpdateRejected { .. } => "filter.update_rejected",
            Event::FilterObservationOmitted { .. } => "filter.observation_omitted",
            Event::CaptureRefreshTrigger { .. } => "capture.refresh_trigger",
            Event::CaptureRefreshTraceReady => "capture.refresh_trace_ready",
            Event::CaptureRefreshTriggerSummary { .. } => "capture.refresh_trigger_summary",
            Event::SourceStatsUnavailable { .. } => "capture.source_stats_unavailable",
            Event::CapturePipelineDiagnostics { .. } => "capture.pipeline_diagnostics",
            Event::CapturePacketTrace { .. } => "capture.packet_trace",
            Event::CapturePacketTraceSummary { .. } => "capture.packet_trace_summary",
            Event::CaptureOwnerRefresh { .. } => "capture.owner_refresh",
            Event::CaptureOwnerRow { .. } => "capture.owner_row",
            Event::CaptureOwnerResolution { .. } => "capture.owner_resolution",
            Event::CaptureOwnerTcpState { .. } => "capture.owner_tcp_state",
            Event::CaptureOwnerTraceSummary { .. } => "capture.owner_trace_summary",
            #[cfg(all(feature = "etw", windows))]
            Event::CaptureNetworkOwnerSummary { .. } => "capture.network_owner_summary",
            Event::CaptureShutdownPhase { .. } => "capture.shutdown_phase",
            Event::SessionComplete { .. } => "session.complete",
            Event::StreamConsumer { .. } => "stream.consumer",
            Event::RingEvicted { .. } => "ring.evicted",
            Event::DeepCapturePreflight { .. } => "deep_capture.preflight",
            Event::DeepCaptureRoutingPlan { .. } => "deep_capture.routing_plan",
            Event::DeepCaptureAuthorizationPlan { .. } => "deep_capture.authorization_plan",
            Event::DeepCaptureAuthorization { .. } => "deep_capture.authorization",
            Event::DeepCaptureCalibrationPlan { .. } => "deep_capture.calibration_plan",
            Event::DeepCaptureCalibrationPhase { .. } => "deep_capture.calibration_phase",
            Event::DeepCaptureScopeRetry { .. } => "deep_capture.scope_retry",
            Event::DeepCaptureFallback { .. } => "deep_capture.fallback",
            Event::CalibrationRegistrationPlan { .. } => "calibration.registration_plan",
            Event::CalibrationRegistration { .. } => "calibration.registration",
            Event::CalibrationChoiceRequired { .. } => "calibration.choice_required",
            Event::CalibrationSteamClientPlan { .. } => "calibration.steam_client_plan",
            Event::CalibrationSteamClient { .. } => "calibration.steam_client",
            Event::CalibrationStoredClientPlan { .. } => "calibration.stored_client_plan",
            Event::CalibrationStoredClient { .. } => "calibration.stored_client",
            Event::CalibrationAttempt { .. } => "calibration.attempt",
            Event::CalibrationVerdict { .. } => "calibration.verdict",
            Event::CalibrationGuidance { .. } => "calibration.guidance",
            Event::DeepCaptureRestartPlan { .. } => "deep_capture.restart_plan",
            Event::DeepCaptureRestart { .. } => "deep_capture.restart",
            Event::DeepCaptureProxyStarted { .. } => "deep_capture.proxy_started",
            Event::DeepCaptureKeyLogReady { .. } => "deep_capture.key_log_ready",
            Event::DeepCaptureTrust { .. } => "deep_capture.trust",
            Event::DeepCaptureLaunch { .. } => "deep_capture.launch",
            Event::DeepCaptureApplication { .. } => "deep_capture.application",
            Event::DeepCaptureDiagnostics { .. } => "deep_capture.diagnostics",
            Event::DeepCaptureOutputAccess { .. } => "deep_capture.output_access",
            Event::SessionCollection { .. } => "session.collection",
            Event::DeepCaptureHistory { .. } => "deep_capture.history",
            Event::DeepCaptureBundle { .. } => "deep_capture.bundle",
            Event::DeepCaptureRouteSummary { .. } => "deep_capture.route_summary",
            Event::DeepCaptureCleanup { .. } => "deep_capture.cleanup",
            Event::DeepCaptureComplete { .. } => "deep_capture.complete",
            #[cfg(all(feature = "etw", windows))]
            Event::CaptureProgress { .. } => "capture.progress",
        }
    }

    /// Render this event as one NDJSON line (no trailing newline), stamped with
    /// `now`.
    pub fn render(&self, now: SystemTime) -> String {
        let mut line = String::from("{\"ts\":");
        write_json_string(&rfc3339_utc(now), &mut line);
        line.push_str(",\"event\":");
        write_json_string(self.kind(), &mut line);
        match self {
            Event::DiscoveryDiagnostic {
                source,
                root,
                target,
                operation,
                kind,
                message,
            } => {
                for (name, value) in [
                    ("source", Some(source.as_str())),
                    ("root", root.as_deref()),
                    ("target", target.as_deref()),
                    ("operation", Some(operation.as_str())),
                    ("kind", Some(kind.as_str())),
                    ("message", Some(message.as_str())),
                ] {
                    line.push_str(&format!(",\"{name}\":"));
                    if let Some(value) = value {
                        write_json_string(value, &mut line);
                    } else {
                        line.push_str("null");
                    }
                }
            }
            Event::SessionArmed { interfaces } => {
                line.push_str(",\"interfaces\":[");
                for (i, name) in interfaces.iter().enumerate() {
                    if i > 0 {
                        line.push(',');
                    }
                    write_json_string(name, &mut line);
                }
                line.push(']');
            }
            Event::StageMatched { role, pid, process } => {
                line.push_str(",\"role\":");
                write_json_string(role, &mut line);
                line.push_str(",\"pid\":");
                line.push_str(&pid.to_string());
                line.push_str(",\"proc\":");
                write_json_string(process, &mut line);
            }
            Event::StageExited { role, pid } => {
                line.push_str(",\"role\":");
                write_json_string(role, &mut line);
                line.push_str(",\"pid\":");
                line.push_str(&pid.to_string());
            }
            Event::FilterEndpointSet { endpoints } | Event::FilterNarrowed { endpoints } => {
                line.push_str(",\"endpoints\":");
                line.push_str(&endpoints.to_string());
            }
            Event::FilterEffective {
                interface,
                generation,
                expression,
                installed,
                observed_unix_ns,
            } => {
                line.push_str(",\"interface\":");
                write_json_string(interface, &mut line);
                line.push_str(",\"generation\":");
                line.push_str(&generation.to_string());
                line.push_str(",\"expression\":");
                write_json_string(expression, &mut line);
                line.push_str(",\"installed\":");
                line.push_str(if *installed { "true" } else { "false" });
                line.push_str(",\"observed_unix_ns\":");
                line.push_str(&observed_unix_ns.to_string());
            }
            Event::FilterUpdateRejected {
                interface,
                current_generation,
                attempted_expression,
                observed_unix_ns,
            } => {
                line.push_str(",\"interface\":");
                write_json_string(interface, &mut line);
                line.push_str(",\"current_generation\":");
                line.push_str(&current_generation.to_string());
                line.push_str(",\"attempted_expression\":");
                write_json_string(attempted_expression, &mut line);
                line.push_str(",\"observed_unix_ns\":");
                line.push_str(&observed_unix_ns.to_string());
            }
            Event::FilterObservationOmitted { count } => {
                line.push_str(",\"count\":");
                line.push_str(&count.to_string());
            }
            Event::CaptureRefreshTrigger {
                proto,
                local,
                remote,
                request_unix_ns,
                accepted,
            } => {
                line.push_str(",\"proto\":");
                write_json_string(proto, &mut line);
                line.push_str(",\"local\":");
                write_json_string(local, &mut line);
                line.push_str(",\"remote\":");
                write_json_string(remote, &mut line);
                line.push_str(",\"request_unix_ns\":");
                line.push_str(&request_unix_ns.to_string());
                line.push_str(",\"accepted\":");
                line.push_str(if *accepted { "true" } else { "false" });
            }
            Event::CaptureRefreshTraceReady => {}
            Event::CaptureRefreshTriggerSummary {
                omitted,
                overflowed,
                contended,
                contention_recovered,
                duplicates_suppressed,
            } => {
                line.push_str(",\"omitted\":");
                line.push_str(&omitted.to_string());
                line.push_str(",\"overflowed\":");
                line.push_str(&overflowed.to_string());
                line.push_str(",\"contended\":");
                line.push_str(&contended.to_string());
                line.push_str(",\"contention_recovered\":");
                line.push_str(&contention_recovered.to_string());
                line.push_str(",\"duplicates_suppressed\":");
                line.push_str(&duplicates_suppressed.to_string());
            }
            Event::SourceStatsUnavailable { interfaces, errors } => {
                line.push_str(",\"interfaces\":[");
                for (index, interface) in interfaces.iter().enumerate() {
                    if index > 0 {
                        line.push(',');
                    }
                    write_json_string(interface, &mut line);
                }
                line.push_str("],\"errors\":[");
                for (index, (interface, detail)) in errors.iter().enumerate() {
                    if index > 0 {
                        line.push(',');
                    }
                    line.push_str("{\"interface\":");
                    write_json_string(interface, &mut line);
                    line.push_str(",\"detail\":");
                    write_json_string(detail, &mut line);
                    line.push('}');
                }
                line.push(']');
            }
            Event::CapturePipelineDiagnostics { queue, stages } => {
                for (name, value) in [
                    ("queue_high_water_packets", queue.high_water_packets as u64),
                    (
                        "queue_high_water_payload_bytes",
                        queue.high_water_payload_bytes as u64,
                    ),
                    ("queue_dropped", queue.dropped),
                    ("queue_evicted", queue.evicted),
                    ("queue_oversized", queue.oversized),
                    ("queue_dropped_payload_bytes", queue.dropped_payload_bytes),
                    ("queue_dequeue_age_samples", queue.dequeue_age_samples),
                    ("queue_dequeue_age_total_ns", queue.dequeue_age_total_ns),
                    ("queue_dequeue_age_max_ns", queue.dequeue_age_max_ns),
                    (
                        "queue_unlocalized_interface_drops",
                        queue.unlocalized_interface_drops,
                    ),
                    ("parse_samples", stages.parse_samples),
                    ("parse_ns", stages.parse_ns),
                    ("attribution_samples", stages.attribution_samples),
                    ("attribution_ns", stages.attribution_ns),
                    ("gate_samples", stages.gate_samples),
                    ("gate_ns", stages.gate_ns),
                    ("flow_samples", stages.flow_samples),
                    ("flow_ns", stages.flow_ns),
                    ("sink_samples", stages.sink_samples),
                    ("sink_ns", stages.sink_ns),
                    ("deferred_samples", stages.deferred_samples),
                    ("deferred_ns", stages.deferred_ns),
                ] {
                    line.push_str(",\"");
                    line.push_str(name);
                    line.push_str("\":");
                    line.push_str(&value.to_string());
                }
                if let Some(first) = queue.first_drop_after {
                    line.push_str(",\"queue_first_drop_after_ns\":");
                    line.push_str(&first.as_nanos().to_string());
                }
                if let Some(last) = queue.last_drop_after {
                    line.push_str(",\"queue_last_drop_after_ns\":");
                    line.push_str(&last.as_nanos().to_string());
                }
                line.push_str(",\"queue_dropped_by_interface\":[");
                for (index, (interface, dropped)) in queue.dropped_by_interface.iter().enumerate() {
                    if index > 0 {
                        line.push(',');
                    }
                    line.push_str("{\"interface\":");
                    write_json_string(&interface.to_string(), &mut line);
                    line.push_str(",\"dropped\":");
                    line.push_str(&dropped.to_string());
                    line.push('}');
                }
                line.push(']');
            }
            Event::CapturePacketTrace { record } => {
                line.push_str(",\"interface\":");
                write_json_string(&record.interface.to_string(), &mut line);
                line.push_str(",\"observed_unix_ns\":");
                line.push_str(&record.observed_unix_ns.to_string());
                line.push_str(",\"frame_fingerprint\":");
                write_json_string(&record.frame_fingerprint, &mut line);
                if let Some(flow) = record.flow {
                    line.push_str(",\"proto\":");
                    write_json_string(&format!("{:?}", flow.proto).to_ascii_lowercase(), &mut line);
                    line.push_str(",\"local\":");
                    write_json_string(&flow.local.to_string(), &mut line);
                    line.push_str(",\"remote\":");
                    write_json_string(&flow.remote.to_string(), &mut line);
                }
                if let Some(flags) = record.tcp_flags {
                    line.push_str(",\"tcp_flags\":");
                    line.push_str(&flags.to_string());
                }
                if let Some(pid) = record.acquisition_owner_pid {
                    line.push_str(",\"acquisition_owner_pid\":");
                    line.push_str(&pid.to_string());
                }
                if let Some(fidelity) = record.acquisition_fidelity {
                    line.push_str(",\"acquisition_fidelity\":");
                    write_json_string(fragcap::sink::fidelity_str(fidelity), &mut line);
                }
                if let Some(pid) = record.output_owner_pid {
                    line.push_str(",\"output_owner_pid\":");
                    line.push_str(&pid.to_string());
                }
                if let Some(fidelity) = record.output_fidelity {
                    line.push_str(",\"output_fidelity\":");
                    write_json_string(fragcap::sink::fidelity_str(fidelity), &mut line);
                }
                if let Some(decision) = record.final_decision {
                    line.push_str(",\"final_decision\":");
                    write_json_string(&format!("{decision:?}"), &mut line);
                }
            }
            Event::CapturePacketTraceSummary { retained, omitted } => {
                line.push_str(",\"retained\":");
                line.push_str(&retained.to_string());
                line.push_str(",\"omitted\":");
                line.push_str(&omitted.to_string());
            }
            Event::CaptureOwnerRefresh {
                port,
                taken_at_ns,
                live_rows,
                retained_rows,
                live_omitted,
                retained_omitted,
            } => {
                line.push_str(&format!(",\"port\":{port},\"taken_at_ns\":{taken_at_ns},\"live_rows\":{live_rows},\"retained_rows\":{retained_rows},\"live_omitted\":{live_omitted},\"retained_omitted\":{retained_omitted}"));
            }
            Event::CaptureOwnerRow {
                taken_at_ns,
                source,
                row,
            } => {
                line.push_str(",\"taken_at_ns\":");
                line.push_str(&taken_at_ns.to_string());
                line.push_str(",\"source\":");
                write_json_string(source, &mut line);
                line.push_str(",\"proto\":");
                write_json_string(
                    &format!("{:?}", row.entry.proto).to_ascii_lowercase(),
                    &mut line,
                );
                line.push_str(",\"local\":");
                write_json_string(&row.entry.local.to_string(), &mut line);
                if let Some(remote) = row.entry.remote {
                    line.push_str(",\"remote\":");
                    write_json_string(&remote.to_string(), &mut line);
                }
                line.push_str(",\"pid\":");
                line.push_str(&row.entry.pid.to_string());
                if let Some(created) = row.entry.created {
                    line.push_str(",\"created_unix_ns\":");
                    line.push_str(&created.as_nanos().to_string());
                }
                if let Some(last_seen) = row.last_seen {
                    line.push_str(",\"last_seen_unix_ns\":");
                    line.push_str(&last_seen.as_nanos().to_string());
                }
            }
            Event::CaptureOwnerResolution { record } => {
                line.push_str(",\"packet_unix_ns\":");
                line.push_str(&record.packet_at.as_nanos().to_string());
                line.push_str(",\"snapshot_unix_ns\":");
                line.push_str(&record.snapshot_at.as_nanos().to_string());
                line.push_str(",\"proto\":");
                write_json_string(
                    &format!("{:?}", record.flow.proto).to_ascii_lowercase(),
                    &mut line,
                );
                line.push_str(",\"local\":");
                write_json_string(&record.flow.local.to_string(), &mut line);
                line.push_str(",\"remote\":");
                write_json_string(&record.flow.remote.to_string(), &mut line);
                if let Some(pid) = record.owner_pid {
                    line.push_str(",\"owner_pid\":");
                    line.push_str(&pid.to_string());
                }
                line.push_str(",\"reason\":");
                write_json_string(record.cause.as_str(), &mut line);
            }
            Event::CaptureOwnerTcpState { record } => {
                line.push_str(",\"taken_at_ns\":");
                line.push_str(&record.taken_at.as_nanos().to_string());
                line.push_str(",\"local\":");
                write_json_string(&record.entry.local.to_string(), &mut line);
                if let Some(remote) = record.entry.remote {
                    line.push_str(",\"remote\":");
                    write_json_string(&remote.to_string(), &mut line);
                }
                line.push_str(",\"pid\":");
                line.push_str(&record.entry.pid.to_string());
                if let Some(created) = record.entry.created {
                    line.push_str(",\"created_unix_ns\":");
                    line.push_str(&created.as_nanos().to_string());
                }
                line.push_str(",\"state_code\":");
                line.push_str(&record.state_code.to_string());
                line.push_str(",\"state_name\":");
                write_json_string(record.state_name, &mut line);
            }
            Event::CaptureOwnerTraceSummary {
                port,
                refreshes,
                refresh_omitted,
                resolutions,
                resolution_omitted,
                tcp_states,
                tcp_states_omitted,
            } => {
                for (name, value) in [
                    ("port", u64::from(*port)),
                    ("refreshes", *refreshes as u64),
                    ("refresh_omitted", *refresh_omitted as u64),
                    ("resolutions", *resolutions as u64),
                    ("resolution_omitted", *resolution_omitted as u64),
                    ("tcp_states", *tcp_states as u64),
                    ("tcp_states_omitted", *tcp_states_omitted as u64),
                ] {
                    line.push_str(&format!(",\"{name}\":{value}"));
                }
            }
            #[cfg(all(feature = "etw", windows))]
            Event::CaptureNetworkOwnerSummary {
                counts,
                final_status,
            } => {
                line.push_str(",\"enabled\":true");
                let finalized = final_status.is_some_and(|status| status.finalized);
                let final_provider = final_status.and_then(|status| status.provider_loss);
                line.push_str(if finalized {
                    ",\"finalized\":true"
                } else {
                    ",\"finalized\":false"
                });
                line.push_str(if final_provider.is_some() {
                    ",\"final_provider_available\":true"
                } else {
                    ",\"final_provider_available\":false"
                });
                for (name, value) in [
                    ("observed", counts.observed),
                    ("connected", counts.connected),
                    ("disconnected", counts.disconnected),
                    ("matched_events", counts.matched_events),
                    ("orphan_events", counts.orphan_events),
                    ("invalid_events", counts.invalid_events),
                    ("overlapping_epochs", counts.overlapping_epochs),
                    ("conflicting_events", counts.conflicting_events),
                    ("capacity_omitted", counts.capacity_omitted),
                    (
                        "provider_lost",
                        counts
                            .provider_lost
                            .max(final_provider.map_or(0, |loss| loss.events_lost)),
                    ),
                    (
                        "provider_buffers_lost",
                        counts
                            .provider_buffers_lost
                            .max(final_provider.map_or(0, |loss| loss.buffers_lost)),
                    ),
                    (
                        "provider_queries_verified",
                        counts.provider_queries_verified,
                    ),
                    (
                        "provider_queries_unavailable",
                        counts.provider_queries_unavailable,
                    ),
                    (
                        "decode_failed",
                        counts
                            .decode_failed
                            .max(final_status.map_or(0, |status| status.parse_failed)),
                    ),
                    (
                        "queue_omitted",
                        counts
                            .queue_omitted
                            .max(final_status.map_or(0, |status| status.queue_omitted)),
                    ),
                    (
                        "disconnect_ingest_lag_max_us",
                        counts.disconnect_ingest_lag_max_us,
                    ),
                    (
                        "disconnect_ingest_lag_over_250ms",
                        counts.disconnect_ingest_lag_over_250ms,
                    ),
                    (
                        "disconnect_ingest_lag_over_1000ms",
                        counts.disconnect_ingest_lag_over_1000ms,
                    ),
                ] {
                    line.push_str(&format!(",\"{name}\":{value}"));
                }
            }
            Event::CaptureShutdownPhase {
                phase,
                elapsed_us,
                code,
            } => {
                line.push_str(",\"phase\":");
                write_json_string(phase, &mut line);
                line.push_str(",\"elapsed_us\":");
                line.push_str(&elapsed_us.to_string());
                if let Some(code) = code {
                    line.push_str(",\"windows_code\":");
                    line.push_str(&code.to_string());
                }
            }
            Event::SessionComplete {
                acquired,
                stop_reason,
                packets,
                attributed,
                dropped,
                watching_discarded,
                discarded_out_of_window,
                scope_discarded,
                scope_unresolved_discarded,
                scope_unresolved_admitted,
                direction_discarded,
                direction_unknown_discarded,
            } => {
                line.push_str(",\"acquired\":");
                line.push_str(if *acquired { "true" } else { "false" });
                line.push_str(",\"stop_reason\":");
                write_json_string(stop_reason, &mut line);
                line.push_str(",\"packets\":");
                line.push_str(&packets.to_string());
                line.push_str(",\"attributed\":");
                line.push_str(&attributed.to_string());
                line.push_str(",\"dropped\":");
                line.push_str(&dropped.to_string());
                line.push_str(",\"watching_discarded\":");
                line.push_str(&watching_discarded.to_string());
                line.push_str(",\"discarded_out_of_window\":");
                line.push_str(&discarded_out_of_window.to_string());
                line.push_str(",\"scope_discarded\":");
                line.push_str(&scope_discarded.to_string());
                line.push_str(",\"scope_unresolved_discarded\":");
                line.push_str(&scope_unresolved_discarded.to_string());
                line.push_str(",\"scope_unresolved_admitted\":");
                line.push_str(&scope_unresolved_admitted.to_string());
                if *scope_unresolved_discarded != 0 || *scope_unresolved_admitted != 0 {
                    line.push_str(",\"coverage_state\":\"limited-unresolved-ownership\"");
                }
                line.push_str(",\"direction_discarded\":");
                line.push_str(&direction_discarded.to_string());
                line.push_str(",\"direction_unknown_discarded\":");
                line.push_str(&direction_unknown_discarded.to_string());
            }
            Event::StreamConsumer {
                transport,
                id,
                written,
                dropped,
                reason,
            } => {
                line.push_str(",\"transport\":");
                write_json_string(transport, &mut line);
                line.push_str(",\"id\":");
                write_json_string(id, &mut line);
                line.push_str(",\"written\":");
                line.push_str(&written.to_string());
                line.push_str(",\"dropped\":");
                line.push_str(&dropped.to_string());
                line.push_str(",\"reason\":");
                write_json_string(reason, &mut line);
            }
            Event::RingEvicted { evicted } => {
                line.push_str(",\"evicted\":");
                line.push_str(&evicted.to_string());
            }
            Event::DeepCapturePreflight {
                status,
                blockers,
                warnings,
                target,
                proxy_backend,
                trust_state,
            } => {
                line.push_str(",\"status\":");
                write_json_string(status, &mut line);
                line.push_str(",\"blockers\":");
                line.push_str(&blockers.to_string());
                line.push_str(",\"warnings\":");
                line.push_str(&warnings.to_string());
                line.push_str(",\"target\":");
                write_json_string(target, &mut line);
                line.push_str(",\"proxy_backend\":");
                write_json_string(proxy_backend, &mut line);
                line.push_str(",\"trust_state\":");
                write_json_string(trust_state, &mut line);
            }
            Event::DeepCaptureRoutingPlan {
                operator_rules,
                infrastructure,
                environment_variables,
                dns_matching,
                direct_bypass,
            } => {
                line.push_str(",\"policy_version\":1,\"operator_rules\":[");
                for (index, rule) in operator_rules.iter().enumerate() {
                    if index > 0 {
                        line.push(',');
                    }
                    write_json_string(rule, &mut line);
                }
                line.push_str("],\"infrastructure\":");
                write_json_string(infrastructure, &mut line);
                line.push_str(",\"environment_variables\":[");
                for (index, variable) in environment_variables.iter().enumerate() {
                    if index > 0 {
                        line.push(',');
                    }
                    write_json_string(variable, &mut line);
                }
                line.push_str("],\"dns_matching\":");
                write_json_string(dns_matching, &mut line);
                if let Some(policy) = direct_bypass {
                    line.push_str(",\"direct_bypass\":");
                    line.push_str(&policy.to_string());
                }
                line.push_str(",\"resolved_address_policy\":\"evaluate-every-answer-every-attempt\",\"fallback\":\"none\"");
            }
            Event::DeepCaptureAuthorizationPlan {
                plan_id,
                canonical_json,
            } => {
                line.push_str(",\"schema\":1,\"plan_id\":");
                write_json_string(plan_id, &mut line);
                line.push_str(",\"plan\":");
                line.push_str(canonical_json);
            }
            Event::DeepCaptureAuthorization {
                plan_id,
                status,
                reason,
            } => {
                line.push_str(",\"schema\":1,\"plan_id\":");
                write_json_string(plan_id, &mut line);
                line.push_str(",\"status\":");
                write_json_string(status, &mut line);
                line.push_str(",\"reason\":");
                write_json_string(reason, &mut line);
            }
            Event::DeepCaptureScopeRetry {
                predecessor_attempt,
                successor_attempt,
                predecessor_scope,
                successor_scope,
                predecessor_bundle,
                successor_bundle,
            } => {
                line.push_str(",\"predecessor_attempt\":");
                write_json_string(predecessor_attempt, &mut line);
                line.push_str(",\"successor_attempt\":");
                write_json_string(successor_attempt, &mut line);
                line.push_str(",\"predecessor_scope\":");
                write_json_string(predecessor_scope, &mut line);
                line.push_str(",\"successor_scope\":");
                write_json_string(successor_scope, &mut line);
                line.push_str(",\"predecessor_bundle\":");
                write_optional_json_string(predecessor_bundle.as_deref(), &mut line);
                line.push_str(",\"successor_bundle\":");
                write_optional_json_string(successor_bundle.as_deref(), &mut line);
            }
            Event::DeepCaptureFallback {
                attempt_identity,
                effective_mode,
                reason,
                retained_target_packets,
                evidence_windows,
                omissions,
            } => {
                line.push_str(",\"attempt_identity\":");
                write_json_string(attempt_identity, &mut line);
                line.push_str(",\"effective_mode\":");
                write_json_string(effective_mode, &mut line);
                line.push_str(",\"reason\":");
                write_json_string(reason, &mut line);
                line.push_str(",\"retained_target_packets\":");
                line.push_str(&retained_target_packets.to_string());
                line.push_str(",\"evidence_windows\":");
                write_json_string_array(evidence_windows, &mut line);
                line.push_str(",\"omissions\":");
                write_json_string_array(omissions, &mut line);
            }
            Event::DeepCaptureCalibrationPlan {
                target,
                phase,
                declared_launch_case,
                observed_launch_case,
                proxy_backend,
                proxy_backend_version,
                routing_strategy,
                address_family,
                protocol,
                fragcap_version,
                target_version,
                bundle,
                trust_action,
                launch_timeout_secs,
                observation_timeout_secs,
                shutdown_timeout_secs,
                cleanup_timeout_secs,
            } => {
                line.push_str(",\"target\":");
                write_json_string(target, &mut line);
                line.push_str(",\"phase\":");
                write_json_string(phase, &mut line);
                line.push_str(",\"declared_launch_case\":");
                write_json_string(declared_launch_case, &mut line);
                line.push_str(",\"observed_launch_case\":");
                write_json_string(observed_launch_case, &mut line);
                line.push_str(",\"proxy_backend\":");
                write_json_string(proxy_backend, &mut line);
                line.push_str(",\"proxy_backend_version\":");
                write_json_string(proxy_backend_version, &mut line);
                line.push_str(",\"proxy_mode\":\"launch-scoped-env\"");
                line.push_str(",\"routing_strategy\":");
                write_json_string(routing_strategy, &mut line);
                line.push_str(",\"address_family\":");
                write_json_string(address_family, &mut line);
                line.push_str(",\"protocol\":");
                write_json_string(protocol, &mut line);
                line.push_str(",\"fragcap_version\":");
                write_json_string(fragcap_version, &mut line);
                line.push_str(",\"target_version\":");
                match target_version {
                    Some(target_version) => write_json_string(target_version, &mut line),
                    None => line.push_str("null"),
                }
                line.push_str(",\"bundle\":");
                write_json_string(bundle, &mut line);
                line.push_str(",\"trust_action\":");
                write_json_string(trust_action, &mut line);
                line.push_str(",\"launch_timeout_secs\":");
                line.push_str(&launch_timeout_secs.to_string());
                line.push_str(",\"observation_timeout_secs\":");
                line.push_str(&observation_timeout_secs.to_string());
                line.push_str(",\"shutdown_timeout_secs\":");
                line.push_str(&shutdown_timeout_secs.to_string());
                line.push_str(",\"cleanup_timeout_secs\":");
                line.push_str(&cleanup_timeout_secs.to_string());
                line.push_str(",\"system_proxy_change\":false,\"publishes_evidence\":false");
            }
            Event::DeepCaptureCalibrationPhase {
                session_id,
                target,
                phase,
                launch_case,
                proxy_backend,
                proxy_backend_version,
                routing_strategy,
                address_family,
                protocol,
                fragcap_version,
                target_version,
                stage,
                status,
                reason,
            } => {
                line.push_str(",\"session_id\":");
                match session_id {
                    Some(session_id) => write_json_string(session_id, &mut line),
                    None => line.push_str("null"),
                }
                line.push_str(",\"target\":");
                write_json_string(target, &mut line);
                line.push_str(",\"phase\":");
                write_json_string(phase, &mut line);
                line.push_str(",\"launch_case\":");
                write_json_string(launch_case, &mut line);
                line.push_str(",\"proxy_backend\":");
                write_json_string(proxy_backend, &mut line);
                line.push_str(",\"proxy_backend_version\":");
                write_json_string(proxy_backend_version, &mut line);
                line.push_str(",\"routing_strategy\":");
                write_json_string(routing_strategy, &mut line);
                line.push_str(",\"address_family\":");
                write_json_string(address_family, &mut line);
                line.push_str(",\"protocol\":");
                write_json_string(protocol, &mut line);
                line.push_str(",\"fragcap_version\":");
                write_json_string(fragcap_version, &mut line);
                line.push_str(",\"target_version\":");
                match target_version {
                    Some(target_version) => write_json_string(target_version, &mut line),
                    None => line.push_str("null"),
                }
                line.push_str(",\"stage\":");
                write_json_string(stage, &mut line);
                line.push_str(",\"status\":");
                write_json_string(status, &mut line);
                line.push_str(",\"reason\":");
                write_json_string(reason, &mut line);
            }
            Event::CalibrationRegistrationPlan {
                plan_id,
                canonical_json,
                discovery_considered,
                discovery_produced,
                discovery_parse_failed,
                discovery_declined_by_user,
                discovery_considered_not_a_game,
                discovery_container_descended,
                discovery_container_descent_truncated,
                discovery_volume_skipped,
                discovery_access_error,
                discovery_warning_count,
            } => {
                line.push_str(",\"plan_id\":");
                write_json_string(plan_id, &mut line);
                line.push_str(",\"canonical_json\":");
                write_json_string(canonical_json, &mut line);
                line.push_str(",\"discovery_considered\":");
                line.push_str(&discovery_considered.to_string());
                line.push_str(",\"discovery_produced\":");
                line.push_str(&discovery_produced.to_string());
                line.push_str(",\"discovery_parse_failed\":");
                line.push_str(&discovery_parse_failed.to_string());
                line.push_str(",\"discovery_declined_by_user\":");
                line.push_str(&discovery_declined_by_user.to_string());
                line.push_str(",\"discovery_considered_not_a_game\":");
                line.push_str(&discovery_considered_not_a_game.to_string());
                line.push_str(",\"discovery_container_descended\":");
                line.push_str(&discovery_container_descended.to_string());
                line.push_str(",\"discovery_container_descent_truncated\":");
                line.push_str(&discovery_container_descent_truncated.to_string());
                line.push_str(",\"discovery_volume_skipped\":");
                line.push_str(&discovery_volume_skipped.to_string());
                line.push_str(",\"discovery_access_error\":");
                line.push_str(&discovery_access_error.to_string());
                line.push_str(",\"discovery_warning_count\":");
                line.push_str(&discovery_warning_count.to_string());
            }
            Event::CalibrationRegistration {
                plan_id,
                status,
                reason,
                target_id,
                continued,
            } => {
                line.push_str(",\"plan_id\":");
                write_json_string(plan_id, &mut line);
                line.push_str(",\"status\":");
                write_json_string(status, &mut line);
                line.push_str(",\"reason\":");
                write_json_string(reason, &mut line);
                line.push_str(",\"target_id\":");
                match target_id {
                    Some(target_id) => line.push_str(&target_id.to_string()),
                    None => line.push_str("null"),
                }
                line.push_str(",\"continued\":");
                line.push_str(if *continued { "true" } else { "false" });
            }
            Event::CalibrationChoiceRequired {
                scope,
                selector,
                target_id,
                choices,
                discovery_considered,
                discovery_produced,
                discovery_warning_count,
                process_control,
            } => {
                line.push_str(",\"scope\":");
                write_json_string(scope, &mut line);
                line.push_str(",\"selector\":");
                write_json_string(selector, &mut line);
                line.push_str(",\"target_id\":");
                match target_id {
                    Some(target_id) => line.push_str(&target_id.to_string()),
                    None => line.push_str("null"),
                }
                line.push_str(",\"choices\":");
                line.push_str(
                    &serde_json::to_string(choices)
                        .expect("calibration choice projections are serializable"),
                );
                line.push_str(",\"discovery_considered\":");
                line.push_str(&discovery_considered.to_string());
                line.push_str(",\"discovery_produced\":");
                line.push_str(&discovery_produced.to_string());
                line.push_str(",\"discovery_warning_count\":");
                line.push_str(&discovery_warning_count.to_string());
                line.push_str(",\"process_control\":");
                write_json_string(process_control, &mut line);
            }
            Event::CalibrationSteamClientPlan {
                plan_id,
                canonical_json,
                target_id,
                steam_app_id,
                executable,
                discovery_considered,
                discovery_produced,
                discovery_parse_failed,
                discovery_declined_by_user,
                discovery_considered_not_a_game,
                discovery_container_descended,
                discovery_container_descent_truncated,
                discovery_volume_skipped,
                discovery_access_error,
                discovery_warning_count,
            } => {
                line.push_str(",\"plan_id\":");
                write_json_string(plan_id, &mut line);
                line.push_str(",\"canonical_json\":");
                write_json_string(canonical_json, &mut line);
                line.push_str(",\"target_id\":");
                line.push_str(&target_id.to_string());
                line.push_str(",\"steam_app_id\":");
                line.push_str(&steam_app_id.to_string());
                line.push_str(",\"executable\":");
                write_json_string(executable, &mut line);
                line.push_str(",\"discovery_considered\":");
                line.push_str(&discovery_considered.to_string());
                line.push_str(",\"discovery_produced\":");
                line.push_str(&discovery_produced.to_string());
                line.push_str(",\"discovery_parse_failed\":");
                line.push_str(&discovery_parse_failed.to_string());
                line.push_str(",\"discovery_declined_by_user\":");
                line.push_str(&discovery_declined_by_user.to_string());
                line.push_str(",\"discovery_considered_not_a_game\":");
                line.push_str(&discovery_considered_not_a_game.to_string());
                line.push_str(",\"discovery_container_descended\":");
                line.push_str(&discovery_container_descended.to_string());
                line.push_str(",\"discovery_container_descent_truncated\":");
                line.push_str(&discovery_container_descent_truncated.to_string());
                line.push_str(",\"discovery_volume_skipped\":");
                line.push_str(&discovery_volume_skipped.to_string());
                line.push_str(",\"discovery_access_error\":");
                line.push_str(&discovery_access_error.to_string());
                line.push_str(",\"discovery_warning_count\":");
                line.push_str(&discovery_warning_count.to_string());
            }
            Event::CalibrationSteamClient {
                plan_id,
                status,
                reason,
                target_id,
                continued,
            } => {
                line.push_str(",\"plan_id\":");
                write_json_string(plan_id, &mut line);
                line.push_str(",\"status\":");
                write_json_string(status, &mut line);
                line.push_str(",\"reason\":");
                write_json_string(reason, &mut line);
                line.push_str(",\"target_id\":");
                line.push_str(&target_id.to_string());
                line.push_str(",\"continued\":");
                line.push_str(if *continued { "true" } else { "false" });
            }
            Event::CalibrationStoredClientPlan {
                plan_id,
                canonical_json,
                target_id,
                executable,
            } => {
                line.push_str(",\"plan_id\":");
                write_json_string(plan_id, &mut line);
                line.push_str(",\"canonical_json\":");
                write_json_string(canonical_json, &mut line);
                line.push_str(",\"target_id\":");
                line.push_str(&target_id.to_string());
                line.push_str(",\"executable\":");
                write_json_string(executable, &mut line);
            }
            Event::CalibrationStoredClient {
                plan_id,
                status,
                reason,
                target_id,
                continued,
            } => {
                line.push_str(",\"plan_id\":");
                write_json_string(plan_id, &mut line);
                line.push_str(",\"status\":");
                write_json_string(status, &mut line);
                line.push_str(",\"reason\":");
                write_json_string(reason, &mut line);
                line.push_str(",\"target_id\":");
                line.push_str(&target_id.to_string());
                line.push_str(",\"continued\":");
                line.push_str(if *continued { "true" } else { "false" });
            }
            Event::CalibrationAttempt { assessment } | Event::CalibrationVerdict { assessment } => {
                line.push_str(",\"assessment\":");
                line.push_str(&assessment.to_string());
            }
            Event::CalibrationGuidance {
                target_id,
                target,
                topology,
                action,
                status,
                observed_launch_case,
                selected_launch_case,
                launch_case_assertion,
                routing_strategy,
                address_family,
                inspection,
                reason,
                images,
                limitations,
                requested_protocols,
                observed_protocols,
                completed_protocols,
                remaining_protocols,
                process_control,
                next_command,
                attempt,
                maximum_attempts,
                phase,
                protocol,
                workflow_id,
                workflow_revision,
                workflow_state,
                pause_reason,
                resume_command,
            } => {
                line.push_str(",\"target_id\":");
                line.push_str(&target_id.to_string());
                line.push_str(",\"target\":");
                write_json_string(target, &mut line);
                line.push_str(",\"topology\":");
                write_optional_json_string(topology.as_deref(), &mut line);
                line.push_str(",\"action\":");
                write_json_string(action, &mut line);
                line.push_str(",\"status\":");
                write_json_string(status, &mut line);
                line.push_str(",\"observed_launch_case\":");
                write_optional_json_string(observed_launch_case.as_deref(), &mut line);
                line.push_str(",\"selected_launch_case\":");
                write_optional_json_string(selected_launch_case.as_deref(), &mut line);
                line.push_str(",\"launch_case_assertion\":");
                write_optional_json_string(launch_case_assertion.as_deref(), &mut line);
                line.push_str(",\"routing_strategy\":");
                write_json_string(routing_strategy, &mut line);
                line.push_str(",\"address_family\":");
                write_json_string(address_family, &mut line);
                line.push_str(",\"requested_inspection_scope\":");
                write_json_string(&inspection.requested_scope, &mut line);
                line.push_str(",\"effective_inspection_scope\":");
                write_json_string(&inspection.effective_scope, &mut line);
                line.push_str(",\"middleware_handling\":");
                write_json_string(&inspection.middleware_handling, &mut line);
                line.push_str(",\"inspection_policy_id\":");
                write_json_string(&inspection.policy_id, &mut line);
                line.push_str(",\"allow_game_scope_retry\":");
                line.push_str(if inspection.allow_game_scope_retry {
                    "true"
                } else {
                    "false"
                });
                line.push_str(",\"allow_capture_fallback\":");
                line.push_str(if inspection.allow_capture_fallback {
                    "true"
                } else {
                    "false"
                });
                line.push_str(",\"reason\":");
                write_optional_json_string(reason.as_deref(), &mut line);
                line.push_str(",\"images\":[");
                write_json_strings(images, &mut line);
                line.push_str("],\"limitations\":[");
                write_json_strings(limitations, &mut line);
                line.push_str("],\"requested_protocols\":[");
                write_json_strings(requested_protocols, &mut line);
                line.push_str("],\"observed_protocols\":[");
                write_json_strings(observed_protocols, &mut line);
                line.push_str("],\"completed_protocols\":[");
                write_json_strings(completed_protocols, &mut line);
                line.push_str("],\"remaining_protocols\":[");
                write_json_strings(remaining_protocols, &mut line);
                line.push_str("],\"process_control\":");
                write_json_string(process_control, &mut line);
                line.push_str(",\"next_command\":");
                write_optional_json_string(next_command.as_deref(), &mut line);
                line.push_str(",\"attempt\":");
                write_optional_u64(*attempt, &mut line);
                line.push_str(",\"maximum_attempts\":");
                write_optional_u64(*maximum_attempts, &mut line);
                line.push_str(",\"phase\":");
                write_optional_json_string(phase.as_deref(), &mut line);
                line.push_str(",\"protocol\":");
                write_optional_json_string(protocol.as_deref(), &mut line);
                line.push_str(",\"workflow_id\":");
                write_optional_i64(*workflow_id, &mut line);
                line.push_str(",\"workflow_revision\":");
                write_optional_u64(*workflow_revision, &mut line);
                line.push_str(",\"workflow_state\":");
                write_optional_json_string(workflow_state.as_deref(), &mut line);
                line.push_str(",\"pause_reason\":");
                write_optional_json_string(pause_reason.as_deref(), &mut line);
                line.push_str(",\"resume_command\":");
                write_optional_json_string(resume_command.as_deref(), &mut line);
            }
            Event::DeepCaptureRestartPlan {
                target,
                warm_case,
                images,
                deadline_secs,
            } => {
                line.push_str(",\"target\":");
                write_json_string(target, &mut line);
                line.push_str(",\"warm_case\":");
                write_json_string(warm_case, &mut line);
                line.push_str(",\"images\":[");
                for (index, image) in images.iter().enumerate() {
                    if index > 0 {
                        line.push(',');
                    }
                    write_json_string(image, &mut line);
                }
                line.push_str("],\"deadline_secs\":");
                line.push_str(&deadline_secs.to_string());
                line.push_str(
                    ",\"identity\":\"image-name-observation-only\",\"process_control\":\"none\"",
                );
            }
            Event::DeepCaptureRestart {
                target,
                stage,
                status,
                warm_case,
                cold_case,
                reason,
            } => {
                line.push_str(",\"target\":");
                write_json_string(target, &mut line);
                line.push_str(",\"stage\":");
                write_json_string(stage, &mut line);
                line.push_str(",\"status\":");
                write_json_string(status, &mut line);
                line.push_str(",\"warm_case\":");
                write_json_string(warm_case, &mut line);
                line.push_str(",\"cold_case\":");
                match cold_case {
                    Some(cold_case) => write_json_string(cold_case, &mut line),
                    None => line.push_str("null"),
                }
                line.push_str(",\"reason\":");
                write_json_string(reason, &mut line);
            }
            Event::DeepCaptureProxyStarted {
                session_id,
                backend,
                version,
                listen_addr,
                listen_port,
            } => {
                line.push_str(",\"session_id\":");
                write_json_string(session_id, &mut line);
                line.push_str(",\"backend\":");
                write_json_string(backend, &mut line);
                line.push_str(",\"version\":");
                write_json_string(version, &mut line);
                line.push_str(",\"listen_addr\":");
                write_json_string(listen_addr, &mut line);
                line.push_str(",\"listen_port\":");
                line.push_str(&listen_port.to_string());
            }
            Event::DeepCaptureKeyLogReady { session_id, path } => {
                line.push_str(",\"session_id\":");
                write_json_string(session_id, &mut line);
                line.push_str(",\"path\":");
                write_json_string(path, &mut line);
            }
            Event::DeepCaptureTrust {
                session_id,
                state,
                action,
                thumbprint,
            } => {
                line.push_str(",\"session_id\":");
                write_json_string(session_id, &mut line);
                line.push_str(",\"state\":");
                write_json_string(state, &mut line);
                line.push_str(",\"action\":");
                write_json_string(action, &mut line);
                line.push_str(",\"thumbprint\":");
                match thumbprint {
                    Some(thumbprint) => write_json_string(thumbprint, &mut line),
                    None => line.push_str("null"),
                }
            }
            Event::DeepCaptureLaunch {
                session_id,
                launch_case,
                scoped_proxy,
                target,
            } => {
                line.push_str(",\"session_id\":");
                write_json_string(session_id, &mut line);
                line.push_str(",\"launch_case\":");
                write_json_string(launch_case, &mut line);
                line.push_str(",\"scoped_proxy\":");
                line.push_str(if *scoped_proxy { "true" } else { "false" });
                line.push_str(",\"target\":");
                write_json_string(target, &mut line);
            }
            Event::DeepCaptureApplication {
                session_id,
                flow_id,
                proxy_connection_id,
                protocol,
                inspectability,
                classification_schema_version,
                family,
                detection,
                classification_reason,
            } => {
                line.push_str(",\"session_id\":");
                write_json_string(session_id, &mut line);
                line.push_str(",\"flow_id\":");
                if let Some(flow_id) = flow_id {
                    write_json_string(flow_id, &mut line);
                } else {
                    line.push_str("null");
                }
                line.push_str(",\"proxy_connection_id\":");
                write_json_string(proxy_connection_id, &mut line);
                line.push_str(",\"protocol\":");
                write_json_string(protocol, &mut line);
                line.push_str(",\"inspectability\":");
                write_json_string(inspectability, &mut line);
                line.push_str(",\"classification_schema_version\":");
                line.push_str(&classification_schema_version.to_string());
                line.push_str(",\"family\":");
                write_json_string(family, &mut line);
                line.push_str(",\"detection\":");
                write_json_string(detection, &mut line);
                line.push_str(",\"classification_reason\":");
                if let Some(reason) = classification_reason {
                    write_json_string(reason, &mut line);
                } else {
                    line.push_str("null");
                }
            }
            Event::DeepCaptureDiagnostics {
                session_id,
                diagnostics,
            } => {
                line.push_str(",\"session_id\":");
                write_json_string(session_id, &mut line);
                line.push_str(",\"diagnostics\":");
                line.push_str(&diagnostics.to_string());
            }
            Event::DeepCaptureOutputAccess { stage, access } => {
                line.push_str(",\"stage\":");
                write_json_string(stage, &mut line);
                line.push_str(",\"access\":");
                line.push_str(&access.to_string());
            }
            Event::SessionCollection { report } => {
                line.push_str(",\"report\":");
                line.push_str(&report.to_string());
            }
            Event::DeepCaptureHistory { report } => {
                line.push_str(",\"report\":");
                line.push_str(&report.to_string());
            }
            Event::DeepCaptureBundle {
                session_id,
                role,
                path,
                sensitivity,
                required,
            } => {
                line.push_str(",\"session_id\":");
                write_json_string(session_id, &mut line);
                line.push_str(",\"role\":");
                write_json_string(role, &mut line);
                line.push_str(",\"path\":");
                write_json_string(path, &mut line);
                line.push_str(",\"sensitivity\":");
                write_json_string(sensitivity, &mut line);
                line.push_str(",\"required\":");
                line.push_str(if *required { "true" } else { "false" });
            }
            Event::DeepCaptureRouteSummary {
                session_id,
                summary,
            } => {
                line.push_str(",\"session_id\":");
                write_json_string(session_id, &mut line);
                line.push_str(",\"summary\":");
                line.push_str(&summary.to_string());
            }
            Event::DeepCaptureCleanup {
                session_id,
                resource,
                status,
                reason,
            } => {
                line.push_str(",\"session_id\":");
                write_json_string(session_id, &mut line);
                line.push_str(",\"resource\":");
                write_json_string(resource, &mut line);
                line.push_str(",\"status\":");
                write_json_string(status, &mut line);
                line.push_str(",\"reason\":");
                write_json_string(reason, &mut line);
            }
            Event::DeepCaptureComplete {
                session_id,
                manifest,
                bundle_selected,
                bundle_effective,
                bundle_redirected,
                bundle_verification_reason,
                status,
                cleanup_status,
                outcomes,
                requested_launch_duration_ms,
                launch_duration_ms,
                requested_observation_duration_ms,
                observation_duration_ms,
                capture_return_allowance_ms,
                phase_timing,
                inspectable,
                metadata_only,
                unsupported,
                unknown,
                failed,
                decrypted_unknown,
                encrypted_opaque,
                unavailable,
                classification_reasons,
                unclassified_lost,
            } => {
                line.push_str(",\"session_id\":");
                write_json_string(session_id, &mut line);
                line.push_str(",\"manifest\":");
                write_json_string(manifest, &mut line);
                line.push_str(",\"bundle_selected\":");
                write_json_string(bundle_selected, &mut line);
                line.push_str(",\"bundle_effective\":");
                line.push_str(&serde_json::to_string(bundle_effective).unwrap());
                line.push_str(",\"bundle_redirected\":");
                line.push_str(&serde_json::to_string(bundle_redirected).unwrap());
                line.push_str(",\"bundle_verification_reason\":");
                line.push_str(&serde_json::to_string(bundle_verification_reason).unwrap());
                line.push_str(",\"status\":");
                write_json_string(status, &mut line);
                line.push_str(",\"cleanup_status\":");
                write_json_string(cleanup_status, &mut line);
                line.push_str(",\"outcomes\":");
                line.push_str(&outcomes.to_string());
                line.push_str(",\"requested_launch_duration_ms\":");
                line.push_str(&serde_json::to_string(requested_launch_duration_ms).unwrap());
                line.push_str(",\"launch_duration_ms\":");
                line.push_str(&launch_duration_ms.to_string());
                line.push_str(",\"requested_observation_duration_ms\":");
                line.push_str(&serde_json::to_string(requested_observation_duration_ms).unwrap());
                line.push_str(",\"observation_duration_ms\":");
                line.push_str(&observation_duration_ms.to_string());
                line.push_str(",\"capture_return_allowance_ms\":");
                line.push_str(&capture_return_allowance_ms.to_string());
                line.push_str(",\"phase_timing\":");
                line.push_str(&phase_timing.to_string());
                line.push_str(",\"inspectable\":");
                line.push_str(&inspectable.to_string());
                line.push_str(",\"metadata_only\":");
                line.push_str(&metadata_only.to_string());
                line.push_str(",\"unsupported\":");
                line.push_str(&unsupported.to_string());
                line.push_str(",\"unknown\":");
                line.push_str(&unknown.to_string());
                line.push_str(",\"failed\":");
                line.push_str(&failed.to_string());
                line.push_str(",\"decrypted_unknown\":");
                line.push_str(&decrypted_unknown.to_string());
                line.push_str(",\"encrypted_opaque\":");
                line.push_str(&encrypted_opaque.to_string());
                line.push_str(",\"unavailable\":");
                line.push_str(&unavailable.to_string());
                line.push_str(",\"classification_reasons\":{");
                for (index, (reason, count)) in classification_reasons.iter().enumerate() {
                    if index > 0 {
                        line.push(',');
                    }
                    write_json_string(reason, &mut line);
                    line.push(':');
                    line.push_str(&count.to_string());
                }
                line.push('}');
                line.push_str(",\"unclassified_lost\":");
                line.push_str(&unclassified_lost.to_string());
            }
            #[cfg(all(feature = "etw", windows))]
            Event::CaptureProgress {
                elapsed_secs,
                admitted_packets,
                admitted_bytes,
                active_endpoints,
                watching_discarded,
                discarded_out_of_window,
                buffer_dropped,
                sink_dropped,
                scope_discarded,
                scope_unresolved_discarded,
                scope_unresolved_admitted,
                direction_discarded,
                direction_unknown_discarded,
            } => {
                line.push_str(",\"elapsed_secs\":");
                line.push_str(&elapsed_secs.to_string());
                line.push_str(",\"admitted_packets\":");
                line.push_str(&admitted_packets.to_string());
                line.push_str(",\"admitted_bytes\":");
                line.push_str(&admitted_bytes.to_string());
                line.push_str(",\"active_endpoints\":");
                line.push_str(&active_endpoints.to_string());
                line.push_str(",\"watching_discarded\":");
                line.push_str(&watching_discarded.to_string());
                line.push_str(",\"discarded_out_of_window\":");
                line.push_str(&discarded_out_of_window.to_string());
                line.push_str(",\"buffer_dropped\":");
                line.push_str(&buffer_dropped.to_string());
                line.push_str(",\"sink_dropped\":");
                line.push_str(&sink_dropped.to_string());
                line.push_str(",\"scope_discarded\":");
                line.push_str(&scope_discarded.to_string());
                line.push_str(",\"scope_unresolved_discarded\":");
                line.push_str(&scope_unresolved_discarded.to_string());
                line.push_str(",\"scope_unresolved_admitted\":");
                line.push_str(&scope_unresolved_admitted.to_string());
                line.push_str(",\"direction_discarded\":");
                line.push_str(&direction_discarded.to_string());
                line.push_str(",\"direction_unknown_discarded\":");
                line.push_str(&direction_unknown_discarded.to_string());
            }
        }
        line.push('}');
        line
    }
}

fn write_optional_json_string(value: Option<&str>, out: &mut String) {
    match value {
        Some(value) => write_json_string(value, out),
        None => out.push_str("null"),
    }
}

fn write_optional_u64(value: Option<u64>, out: &mut String) {
    match value {
        Some(value) => out.push_str(&value.to_string()),
        None => out.push_str("null"),
    }
}

fn write_optional_i64(value: Option<i64>, out: &mut String) {
    match value {
        Some(value) => out.push_str(&value.to_string()),
        None => out.push_str("null"),
    }
}

fn write_json_strings(values: &[String], out: &mut String) {
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        write_json_string(value, out);
    }
}

fn write_json_string_array(values: &[String], out: &mut String) {
    out.push('[');
    write_json_strings(values, out);
    out.push(']');
}

/// Format a `SystemTime` as an RFC3339 UTC timestamp with a `Z` suffix and
/// second resolution.
///
/// Second resolution is enough for a lifecycle record; the point is a
/// standard, sortable, timezone-unambiguous stamp, not sub-second precision.
pub fn rfc3339_utc(now: SystemTime) -> String {
    let secs = now
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (hour, minute, second) = (rem / 3_600, (rem % 3_600) / 60, rem % 60);
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Days since the Unix epoch to a civil `(year, month, day)`.
///
/// Howard Hinnant's public-domain algorithm. Kept here rather than reached for
/// through a date crate, which would be a runtime dependency for one small
/// formatter.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (year + i64::from(month <= 2), month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn at_epoch(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn the_epoch_formats_as_the_start_of_1970() {
        assert_eq!(rfc3339_utc(UNIX_EPOCH), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn a_known_instant_formats_correctly() {
        // 2021-01-01T00:00:00Z is 1609459200 seconds after the epoch.
        assert_eq!(rfc3339_utc(at_epoch(1_609_459_200)), "2021-01-01T00:00:00Z");
        // One more second, to catch a fencepost in the time-of-day split.
        assert_eq!(rfc3339_utc(at_epoch(1_609_459_201)), "2021-01-01T00:00:01Z");
    }

    #[test]
    fn owner_diagnostics_render_distinct_causes_and_tcp_state_as_json() {
        use fragcap::attr::{
            OwnerResolutionCause, OwnerResolutionObservation, OwnerTcpStateObservation,
            SocketTableEntry,
        };
        use fragcap::core::{FlowKey, Proto, Timestamp};

        let local = "127.0.0.1:50000".parse().unwrap();
        let peer = "127.0.0.1:65535".parse().unwrap();
        let record = OwnerResolutionObservation {
            flow: FlowKey::new(Proto::Tcp, local, peer),
            packet_at: Timestamp::from_nanos(110),
            snapshot_at: Timestamp::from_nanos(109),
            owner_pid: None,
            cause: OwnerResolutionCause::LiveRetainedCrossOwner,
        };
        let line = Event::CaptureOwnerResolution { record }.render(UNIX_EPOCH);
        let json: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(json["event"], "capture.owner_resolution");
        assert_eq!(json["reason"], "live_retained_cross_owner");
        assert_eq!(json["snapshot_unix_ns"], 109);
        assert!(json.get("owner_pid").is_none());

        let state = OwnerTcpStateObservation {
            taken_at: Timestamp::from_nanos(109),
            entry: SocketTableEntry::tcp(local, peer, 0).created_at(Timestamp::from_nanos(101)),
            state_code: 11,
            state_name: "time_wait",
        };
        let line = Event::CaptureOwnerTcpState { record: state }.render(UNIX_EPOCH);
        let json: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(json["event"], "capture.owner_tcp_state");
        assert_eq!(json["pid"], 0);
        assert_eq!(json["created_unix_ns"], 101);
        assert_eq!(json["state_name"], "time_wait");
    }

    #[test]
    fn each_event_renders_its_kind_and_fields() {
        let now = UNIX_EPOCH;
        let armed = Event::SessionArmed {
            interfaces: vec!["eth0".to_string()],
        }
        .render(now);
        assert!(armed.contains("\"event\":\"session.armed\""));
        assert!(armed.contains("\"interfaces\":[\"eth0\"]"));

        let matched = Event::StageMatched {
            role: "client".to_string(),
            pid: 4242,
            process: "game.exe".to_string(),
        }
        .render(now);
        assert!(matched.contains("\"event\":\"stage.matched\""));
        assert!(matched.contains("\"role\":\"client\""));
        assert!(matched.contains("\"pid\":4242"));
        assert!(matched.contains("\"proc\":\"game.exe\""));

        let complete = Event::SessionComplete {
            acquired: false,
            stop_reason: "acquisition-timeout".to_string(),
            packets: 10,
            attributed: 9,
            dropped: 0,
            watching_discarded: 3,
            discarded_out_of_window: 1,
            scope_discarded: 0,
            scope_unresolved_discarded: 0,
            scope_unresolved_admitted: 0,
            direction_discarded: 0,
            direction_unknown_discarded: 0,
        }
        .render(now);
        assert!(complete.contains("\"packets\":10"));
        assert!(complete.contains("\"acquired\":false"));
        assert!(complete.contains("\"stop_reason\":\"acquisition-timeout\""));
        assert!(complete.contains("\"attributed\":9"));
        assert!(complete.contains("\"dropped\":0"));
        assert!(complete.contains("\"watching_discarded\":3"));
        assert!(complete.contains("\"discarded_out_of_window\":1"));
        assert!(!complete.contains("\"coverage_state\""));

        let limited = Event::SessionComplete {
            acquired: true,
            stop_reason: "duration-reached".to_string(),
            packets: 10,
            attributed: 5,
            dropped: 0,
            watching_discarded: 0,
            discarded_out_of_window: 0,
            scope_discarded: 0,
            scope_unresolved_discarded: 5,
            scope_unresolved_admitted: 0,
            direction_discarded: 0,
            direction_unknown_discarded: 0,
        }
        .render(now);
        assert!(limited.contains("\"coverage_state\":\"limited-unresolved-ownership\""));
        assert!(limited.contains("\"scope_unresolved_discarded\":5"));
        let retained_unknown = Event::SessionComplete {
            acquired: true,
            stop_reason: "duration-reached".to_string(),
            packets: 2,
            attributed: 1,
            dropped: 0,
            watching_discarded: 0,
            discarded_out_of_window: 0,
            scope_discarded: 0,
            scope_unresolved_discarded: 0,
            scope_unresolved_admitted: 1,
            direction_discarded: 0,
            direction_unknown_discarded: 0,
        }
        .render(now);
        assert!(retained_unknown.contains("\"scope_unresolved_admitted\":1"));
        assert!(retained_unknown.contains("\"coverage_state\":\"limited-unresolved-ownership\""));

        let ring = Event::RingEvicted { evicted: 17 }.render(now);
        assert!(ring.contains("\"event\":\"ring.evicted\""));
        assert!(ring.contains("\"evicted\":17"));

        let key_log = Event::DeepCaptureKeyLogReady {
            session_id: "session-1".to_string(),
            path: "/session/tls-keylog.log".to_string(),
        }
        .render(now);
        assert!(key_log.contains("\"event\":\"deep_capture.key_log_ready\""));
        assert!(key_log.contains("\"session_id\":\"session-1\""));
        assert!(key_log.contains("\"path\":\"/session/tls-keylog.log\""));

        let authorization_plan = Event::DeepCaptureAuthorizationPlan {
            plan_id: "plan-v1:abcd".to_string(),
            canonical_json: "{\"schema\":1,\"trust\":{\"action\":\"none\"}}".to_string(),
        }
        .render(now);
        assert!(authorization_plan.contains("\"event\":\"deep_capture.authorization_plan\""));
        assert!(authorization_plan.contains("\"plan_id\":\"plan-v1:abcd\""));
        assert!(authorization_plan.contains("\"plan\":{\"schema\":1"));

        let authorization = Event::DeepCaptureAuthorization {
            plan_id: "plan-v1:abcd".to_string(),
            status: "authorized".to_string(),
            reason: "exact match".to_string(),
        }
        .render(now);
        assert!(authorization.contains("\"event\":\"deep_capture.authorization\""));
        assert!(authorization.contains("\"status\":\"authorized\""));

        let plan = Event::DeepCaptureCalibrationPlan {
            target: "sample-target".to_string(),
            phase: "reachability".to_string(),
            declared_launch_case: "direct-exe-warm".to_string(),
            observed_launch_case: "direct-exe-warm".to_string(),
            proxy_backend: "controlled".to_string(),
            proxy_backend_version: "0.8.0".to_string(),
            routing_strategy: "child-environment".to_string(),
            address_family: "ipv4".to_string(),
            protocol: "routing".to_string(),
            fragcap_version: "0.8.0".to_string(),
            target_version: None,
            bundle: "bundle".to_string(),
            trust_action: "none".to_string(),
            launch_timeout_secs: 30,
            observation_timeout_secs: 60,
            shutdown_timeout_secs: 10,
            cleanup_timeout_secs: 15,
        }
        .render(now);
        assert!(plan.contains("\"event\":\"deep_capture.calibration_plan\""));
        assert!(plan.contains("\"system_proxy_change\":false"));

        let phase = Event::DeepCaptureCalibrationPhase {
            session_id: Some("session-1".to_string()),
            target: "controlled".to_string(),
            phase: "tls".to_string(),
            launch_case: "direct-exe-cold".to_string(),
            proxy_backend: "fragcap-native".to_string(),
            proxy_backend_version: "0.8.0".to_string(),
            routing_strategy: "child-environment".to_string(),
            address_family: "ipv4".to_string(),
            protocol: "https".to_string(),
            fragcap_version: "0.8.0".to_string(),
            target_version: None,
            stage: "complete".to_string(),
            status: "metadata-only".to_string(),
            reason: "observed metadata".to_string(),
        }
        .render(now);
        assert!(phase.contains("\"event\":\"deep_capture.calibration_phase\""));
        assert!(phase.contains("\"status\":\"metadata-only\""));

        let registration_plan = Event::CalibrationRegistrationPlan {
            plan_id: "target-registration-v1:abcd".to_string(),
            canonical_json: "{\"schema\":\"fragcap.target-registration-plan.v1\"}".to_string(),
            discovery_considered: 7,
            discovery_produced: 1,
            discovery_parse_failed: 1,
            discovery_declined_by_user: 0,
            discovery_considered_not_a_game: 1,
            discovery_container_descended: 1,
            discovery_container_descent_truncated: 1,
            discovery_volume_skipped: 1,
            discovery_access_error: 1,
            discovery_warning_count: 2,
        }
        .render(now);
        let registration_plan: serde_json::Value =
            serde_json::from_str(&registration_plan).unwrap();
        assert_eq!(registration_plan["event"], "calibration.registration_plan");
        assert_eq!(registration_plan["plan_id"], "target-registration-v1:abcd");
        assert_eq!(registration_plan["discovery_considered"], 7);
        assert_eq!(registration_plan["discovery_access_error"], 1);
        assert_eq!(registration_plan["discovery_warning_count"], 2);

        let registration = Event::CalibrationRegistration {
            plan_id: "target-registration-v1:abcd".to_string(),
            status: "registered".to_string(),
            reason: "confirmed".to_string(),
            target_id: Some(42),
            continued: true,
        }
        .render(now);
        let registration: serde_json::Value = serde_json::from_str(&registration).unwrap();
        assert_eq!(registration["event"], "calibration.registration");
        assert_eq!(registration["target_id"], 42);
        assert_eq!(registration["continued"], true);

        let choice = Event::CalibrationChoiceRequired {
            scope: "target-registration".to_string(),
            selector: "Sample Target".to_string(),
            target_id: None,
            choices: vec![serde_json::json!({
                "id": "candidate-v1:abcd",
                "source": "steam",
            })],
            discovery_considered: 2,
            discovery_produced: 2,
            discovery_warning_count: 0,
            process_control: "none".to_string(),
        }
        .render(now);
        let choice: serde_json::Value = serde_json::from_str(&choice).unwrap();
        assert_eq!(choice["event"], "calibration.choice_required");
        assert_eq!(choice["scope"], "target-registration");
        assert_eq!(choice["choices"][0]["id"], "candidate-v1:abcd");
        assert_eq!(choice["process_control"], "none");

        let steam_client_plan = Event::CalibrationSteamClientPlan {
            plan_id: "steam-client-setup-v1:abcd".to_string(),
            canonical_json: "{\"schema\":\"fragcap.steam-client-setup-plan.v1\"}".to_string(),
            target_id: 42,
            steam_app_id: 620,
            executable: "portal2.exe".to_string(),
            discovery_considered: 2,
            discovery_produced: 1,
            discovery_parse_failed: 1,
            discovery_declined_by_user: 0,
            discovery_considered_not_a_game: 0,
            discovery_container_descended: 0,
            discovery_container_descent_truncated: 0,
            discovery_volume_skipped: 0,
            discovery_access_error: 0,
            discovery_warning_count: 1,
        }
        .render(now);
        let steam_client_plan: serde_json::Value =
            serde_json::from_str(&steam_client_plan).unwrap();
        assert_eq!(steam_client_plan["event"], "calibration.steam_client_plan");
        assert_eq!(steam_client_plan["steam_app_id"], 620);
        assert_eq!(steam_client_plan["executable"], "portal2.exe");
        assert_eq!(steam_client_plan["discovery_warning_count"], 1);

        let steam_client = Event::CalibrationSteamClient {
            plan_id: "steam-client-setup-v1:abcd".to_string(),
            status: "applied".to_string(),
            reason: "authored-client-persisted".to_string(),
            target_id: 42,
            continued: true,
        }
        .render(now);
        let steam_client: serde_json::Value = serde_json::from_str(&steam_client).unwrap();
        assert_eq!(steam_client["event"], "calibration.steam_client");
        assert_eq!(steam_client["status"], "applied");
        assert_eq!(steam_client["continued"], true);

        let stored_client_plan = Event::CalibrationStoredClientPlan {
            plan_id: "stored-client-selection-v1:abcd".to_string(),
            canonical_json: "{\"schema\":\"fragcap.stored-client-selection-plan.v1\"}".to_string(),
            target_id: 42,
            executable: "client.exe".to_string(),
        }
        .render(now);
        let stored_client_plan: serde_json::Value =
            serde_json::from_str(&stored_client_plan).unwrap();
        assert_eq!(
            stored_client_plan["event"],
            "calibration.stored_client_plan"
        );
        assert_eq!(stored_client_plan["executable"], "client.exe");

        let stored_client = Event::CalibrationStoredClient {
            plan_id: "stored-client-selection-v1:abcd".to_string(),
            status: "applied".to_string(),
            reason: "stored-client-persisted".to_string(),
            target_id: 42,
            continued: true,
        }
        .render(now);
        let stored_client: serde_json::Value = serde_json::from_str(&stored_client).unwrap();
        assert_eq!(stored_client["event"], "calibration.stored_client");
        assert_eq!(stored_client["continued"], true);

        let retry = Event::DeepCaptureScopeRetry {
            predecessor_attempt: "workflow-17-attempt-1".to_string(),
            successor_attempt: "workflow-17-attempt-2".to_string(),
            predecessor_scope: "launch-chain".to_string(),
            successor_scope: "exact-game".to_string(),
            predecessor_bundle: Some("attempt-1".to_string()),
            successor_bundle: Some("attempt-1-game-scope-retry".to_string()),
        }
        .render(now);
        let retry: serde_json::Value = serde_json::from_str(&retry).unwrap();
        assert_eq!(retry["event"], "deep_capture.scope_retry");
        assert_eq!(retry["predecessor_attempt"], "workflow-17-attempt-1");
        assert_eq!(retry["successor_attempt"], "workflow-17-attempt-2");
        assert_eq!(retry["successor_scope"], "exact-game");

        let fallback = Event::DeepCaptureFallback {
            attempt_identity: "workflow-17-attempt-2".to_string(),
            effective_mode: "capture".to_string(),
            reason: "deep-capture-failed-passive-evidence-retained".to_string(),
            retained_target_packets: 3,
            evidence_windows: vec!["observation".to_string()],
            omissions: vec!["application-inspection-not-established".to_string()],
        }
        .render(now);
        let fallback: serde_json::Value = serde_json::from_str(&fallback).unwrap();
        assert_eq!(fallback["event"], "deep_capture.fallback");
        assert_eq!(fallback["attempt_identity"], "workflow-17-attempt-2");
        assert_eq!(fallback["effective_mode"], "capture");
        assert_eq!(fallback["retained_target_packets"], 3);
        assert_eq!(
            fallback["evidence_windows"],
            serde_json::json!(["observation"])
        );
        assert_eq!(
            fallback["omissions"],
            serde_json::json!(["application-inspection-not-established"])
        );

        let guidance = Event::CalibrationGuidance {
            target_id: 75_000,
            target: "sample-target".to_string(),
            topology: Some("direct".to_string()),
            action: "run-reachability".to_string(),
            status: "selected".to_string(),
            observed_launch_case: None,
            selected_launch_case: Some("direct-exe-cold".to_string()),
            launch_case_assertion: Box::new(Some("direct-exe-cold".to_string())),
            routing_strategy: "child-environment".to_string(),
            address_family: "ipv6".to_string(),
            inspection: Box::new(CalibrationInspection {
                requested_scope: "auto".to_string(),
                effective_scope: "exact-game".to_string(),
                middleware_handling: "blind-relay".to_string(),
                policy_id: "exact-game-v1".to_string(),
                allow_game_scope_retry: true,
                allow_capture_fallback: true,
            }),
            reason: Some("missing".to_string()),
            images: vec!["client.exe".to_string()],
            limitations: Vec::new(),
            requested_protocols: vec!["http1".to_string(), "https".to_string()],
            observed_protocols: vec!["http1".to_string()],
            completed_protocols: Vec::new(),
            remaining_protocols: vec!["http1".to_string(), "https".to_string()],
            process_control: "none".to_string(),
            next_command: Box::new(None),
            attempt: Some(2),
            maximum_attempts: Some(14),
            phase: Some("tls".to_string()),
            protocol: Some("https".to_string()),
            workflow_id: Some(17),
            workflow_revision: Some(4),
            workflow_state: Box::new(Some("paused".to_string())),
            pause_reason: Box::new(Some("gameplay".to_string())),
            resume_command: Box::new(Some("fragcap calibrate --resume 17".to_string())),
        }
        .render(now);
        let guidance: serde_json::Value = serde_json::from_str(&guidance).unwrap();
        assert_eq!(guidance["event"], "calibration.guidance");
        assert_eq!(guidance["target_id"], 75_000);
        assert_eq!(guidance["observed_launch_case"], serde_json::Value::Null);
        assert_eq!(guidance["selected_launch_case"], "direct-exe-cold");
        assert_eq!(guidance["limitations"], serde_json::json!([]));
        assert_eq!(
            guidance["requested_protocols"],
            serde_json::json!(["http1", "https"])
        );
        assert_eq!(guidance["observed_protocols"], serde_json::json!(["http1"]));
        assert_eq!(guidance["completed_protocols"], serde_json::json!([]));
        assert_eq!(
            guidance["remaining_protocols"],
            serde_json::json!(["http1", "https"])
        );
        assert_eq!(guidance["process_control"], "none");
        assert_eq!(guidance["next_command"], serde_json::Value::Null);
        assert_eq!(guidance["attempt"], 2);
        assert_eq!(guidance["maximum_attempts"], 14);
        assert_eq!(guidance["phase"], "tls");
        assert_eq!(guidance["protocol"], "https");
        assert_eq!(guidance["workflow_id"], 17);
        assert_eq!(guidance["workflow_revision"], 4);
        assert_eq!(guidance["workflow_state"], "paused");
        assert_eq!(guidance["pause_reason"], "gameplay");
        assert_eq!(guidance["launch_case_assertion"], "direct-exe-cold");
        assert_eq!(guidance["routing_strategy"], "child-environment");
        assert_eq!(guidance["address_family"], "ipv6");
        assert_eq!(guidance["resume_command"], "fragcap calibrate --resume 17");

        let restart_plan = Event::DeepCaptureRestartPlan {
            target: "sample-target".to_string(),
            warm_case: "direct-exe-warm".to_string(),
            images: vec!["client.exe".to_string()],
            deadline_secs: 120,
        }
        .render(now);
        assert!(restart_plan.contains("\"event\":\"deep_capture.restart_plan\""));
        assert!(restart_plan.contains("\"process_control\":\"none\""));

        let restart = Event::DeepCaptureRestart {
            target: "sample-target".to_string(),
            stage: "reprepare".to_string(),
            status: "cold-ready".to_string(),
            warm_case: "direct-exe-warm".to_string(),
            cold_case: Some("direct-exe-cold".to_string()),
            reason: "current facts are cold".to_string(),
        }
        .render(now);
        assert!(restart.contains("\"event\":\"deep_capture.restart\""));
        assert!(restart.contains("\"cold_case\":\"direct-exe-cold\""));
    }

    // `Event::CaptureProgress` is `etw`+`windows`-gated (see its own doc
    // comment), so this test is too; the other event variants' tests above
    // run on every platform.
    #[cfg(all(feature = "etw", windows))]
    #[test]
    fn capture_progress_renders_its_kind_and_fields() {
        let now = UNIX_EPOCH;
        let progress = Event::CaptureProgress {
            elapsed_secs: 135,
            admitted_packets: 4102,
            admitted_bytes: 812_004,
            active_endpoints: 3,
            watching_discarded: 0,
            discarded_out_of_window: 0,
            buffer_dropped: 0,
            sink_dropped: 0,
            scope_discarded: 0,
            scope_unresolved_discarded: 0,
            scope_unresolved_admitted: 0,
            direction_discarded: 0,
            direction_unknown_discarded: 0,
        }
        .render(now);
        assert!(progress.contains("\"event\":\"capture.progress\""));
        assert!(progress.contains("\"elapsed_secs\":135"));
        assert!(progress.contains("\"admitted_packets\":4102"));
        assert!(progress.contains("\"admitted_bytes\":812004"));
        assert!(!progress.contains("\"packets\":4102"));
        assert!(progress.contains("\"active_endpoints\":3"));
    }

    #[test]
    fn every_line_starts_with_the_timestamp_then_the_event() {
        let line = Event::FilterEndpointSet { endpoints: 3 }.render(UNIX_EPOCH);
        assert!(
            line.starts_with("{\"ts\":\"1970-01-01T00:00:00Z\",\"event\":\"filter.endpoint_set\"")
        );
        assert!(line.contains("\"endpoints\":3"));
        assert!(line.ends_with('}'));
    }

    #[test]
    fn effective_filter_event_reports_acknowledged_generation_and_observation_time() {
        let line = Event::FilterEffective {
            interface: "if2".to_string(),
            generation: 4,
            expression: "(tcp and port 443)".to_string(),
            installed: true,
            observed_unix_ns: 42,
        }
        .render(UNIX_EPOCH);
        assert_eq!(
            line,
            "{\"ts\":\"1970-01-01T00:00:00Z\",\"event\":\"filter.effective\",\"interface\":\"if2\",\"generation\":4,\"expression\":\"(tcp and port 443)\",\"installed\":true,\"observed_unix_ns\":42}"
        );
    }

    #[test]
    fn rejected_filter_update_never_labels_attempted_expression_effective() {
        let line = Event::FilterUpdateRejected {
            interface: "if2".to_string(),
            current_generation: 4,
            attempted_expression: "(tcp and port 80)".to_string(),
            observed_unix_ns: 43,
        }
        .render(UNIX_EPOCH);
        assert_eq!(
            line,
            "{\"ts\":\"1970-01-01T00:00:00Z\",\"event\":\"filter.update_rejected\",\"interface\":\"if2\",\"current_generation\":4,\"attempted_expression\":\"(tcp and port 80)\",\"observed_unix_ns\":43}"
        );
        assert_eq!(
            Event::FilterObservationOmitted { count: 3 }.render(UNIX_EPOCH),
            "{\"ts\":\"1970-01-01T00:00:00Z\",\"event\":\"filter.observation_omitted\",\"count\":3}"
        );
    }

    #[test]
    fn unseen_flow_refresh_decision_names_exact_tuple_and_rate_limit_outcome() {
        let line = Event::CaptureRefreshTrigger {
            proto: "tcp".to_string(),
            local: "127.0.0.1:42000".to_string(),
            remote: "127.0.0.1:443".to_string(),
            request_unix_ns: 123,
            accepted: false,
        }
        .render(UNIX_EPOCH);
        assert_eq!(
            line,
            "{\"ts\":\"1970-01-01T00:00:00Z\",\"event\":\"capture.refresh_trigger\",\"proto\":\"tcp\",\"local\":\"127.0.0.1:42000\",\"remote\":\"127.0.0.1:443\",\"request_unix_ns\":123,\"accepted\":false}"
        );
        let summary = Event::CaptureRefreshTriggerSummary {
            omitted: 0,
            overflowed: 0,
            contended: 0,
            contention_recovered: 2,
            duplicates_suppressed: 3,
        }
        .render(UNIX_EPOCH);
        let ready = Event::CaptureRefreshTraceReady.render(UNIX_EPOCH);
        assert!(ready.contains("\"event\":\"capture.refresh_trace_ready\""));
        assert!(summary.contains("\"event\":\"capture.refresh_trigger_summary\""));
        assert!(summary.contains("\"omitted\":0"));
        assert!(summary.contains("\"overflowed\":0"));
        assert!(summary.contains("\"contended\":0"));
        assert!(summary.contains("\"contention_recovered\":2"));
        assert!(summary.contains("\"duplicates_suppressed\":3"));
    }

    #[test]
    fn packet_trace_reports_fingerprint_and_decision_without_payload_or_fabricated_owner() {
        let line = Event::CapturePacketTrace {
            record: fragcap::PacketTraceRecord {
                interface: fragcap::InterfaceId::new(0),
                observed_unix_ns: 42,
                frame_fingerprint: "ab".repeat(16),
                flow: None,
                tcp_flags: Some(0x11),
                acquisition_owner_pid: None,
                acquisition_fidelity: None,
                output_owner_pid: None,
                output_fidelity: None,
                final_decision: Some(fragcap::GateDecision::Reject(
                    fragcap::GateRejection::OutOfScope,
                )),
            },
        }
        .render(UNIX_EPOCH);
        assert!(line.contains("\"event\":\"capture.packet_trace\""));
        assert!(line.contains(&format!("\"frame_fingerprint\":\"{}\"", "ab".repeat(16))));
        assert!(line.contains("\"final_decision\":\"Reject(OutOfScope)\""));
        assert!(!line.contains("\"acquisition_owner_pid\""));
        assert!(!line.contains("\"output_owner_pid\""));
        assert!(!line.contains("\"payload\""));
        let summary = Event::CapturePacketTraceSummary {
            retained: 1,
            omitted: 0,
        }
        .render(UNIX_EPOCH);
        assert!(summary.contains("\"event\":\"capture.packet_trace_summary\""));
        assert!(summary.contains("\"retained\":1,\"omitted\":0"));
    }

    #[test]
    fn packet_trace_uses_the_same_connection_origin_spelling_as_packet_outputs() {
        let line = Event::CapturePacketTrace {
            record: fragcap::PacketTraceRecord {
                interface: fragcap::InterfaceId::new(0),
                observed_unix_ns: 42,
                frame_fingerprint: "ab".repeat(16),
                flow: None,
                tcp_flags: Some(0x11),
                acquisition_owner_pid: Some(42),
                acquisition_fidelity: Some(fragcap::Fidelity::Live),
                output_owner_pid: Some(42),
                output_fidelity: Some(fragcap::Fidelity::ConnectionOrigin),
                final_decision: Some(fragcap::GateDecision::Admit),
            },
        }
        .render(UNIX_EPOCH);
        assert!(line.contains("\"acquisition_fidelity\":\"live\""));
        assert!(line.contains("\"output_fidelity\":\"connection-origin\""));
        assert!(!line.contains("connectionorigin"));
    }

    #[test]
    fn unavailable_source_stats_event_carries_sources_and_read_errors_without_fake_zeroes() {
        let line = Event::SourceStatsUnavailable {
            interfaces: vec!["if0".to_string(), "if2".to_string()],
            errors: vec![("if2".to_string(), "driver query failed".to_string())],
        }
        .render(UNIX_EPOCH);
        assert!(line.contains("\"event\":\"capture.source_stats_unavailable\""));
        assert!(line.contains("\"interfaces\":[\"if0\",\"if2\"]"));
        assert!(line
            .contains("\"errors\":[{\"interface\":\"if2\",\"detail\":\"driver query failed\"}]"));
        assert!(!line.contains("\"kernel_dropped\""));
    }

    #[test]
    fn pipeline_diagnostics_distinguish_evictions_from_other_queue_omissions() {
        let queue = fragcap::QueueSnapshot {
            high_water_packets: 4,
            high_water_payload_bytes: 128,
            dropped: 3,
            evicted: 2,
            oversized: 1,
            dropped_payload_bytes: 64,
            dequeue_age_samples: 5,
            dequeue_age_total_ns: 150,
            dequeue_age_max_ns: 75,
            dropped_by_interface: [(fragcap::InterfaceId::new(2), 3)].into(),
            ..Default::default()
        };
        let stages = fragcap::StageTimingSnapshot {
            sink_samples: 2,
            sink_ns: 800,
            ..Default::default()
        };
        let line = Event::CapturePipelineDiagnostics { queue, stages }.render(UNIX_EPOCH);
        assert!(line.contains("\"event\":\"capture.pipeline_diagnostics\""));
        assert!(line.contains("\"queue_dropped\":3,\"queue_evicted\":2,\"queue_oversized\":1"));
        assert!(line.contains("\"sink_samples\":2,\"sink_ns\":800"));
        assert!(
            line.contains("\"queue_dropped_by_interface\":[{\"interface\":\"if2\",\"dropped\":3}]")
        );
        assert!(!line.contains("queue_first_drop_after_ns"));
    }

    #[test]
    fn shutdown_phase_event_carries_exact_boundary_and_monotonic_elapsed_time() {
        let line = Event::CaptureShutdownPhase {
            phase: "pipeline_join_start",
            elapsed_us: 42,
            code: None,
        }
        .render(UNIX_EPOCH);
        assert_eq!(
            line,
            "{\"ts\":\"1970-01-01T00:00:00Z\",\"event\":\"capture.shutdown_phase\",\"phase\":\"pipeline_join_start\",\"elapsed_us\":42}"
        );
        let line = Event::CaptureShutdownPhase {
            phase: "etw_control_stop_complete",
            elapsed_us: 51,
            code: Some(5),
        }
        .render(UNIX_EPOCH);
        assert!(line.contains("\"windows_code\":5"));
    }
}
