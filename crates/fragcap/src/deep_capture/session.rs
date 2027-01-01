// SPDX-License-Identifier: Apache-2.0

use std::time::Duration;

use super::*;
use crate::targets::CompatibilityProtocol;

const MAX_ROUTE_OWNER_RELEASE: Duration = Duration::from_secs(300);
const MAX_SHUTDOWN: Duration = Duration::from_secs(30);
const MAX_CLEANUP: Duration = Duration::from_secs(60);

// This is the coordinator's executable edge authority. Every state mutation
// passes through `transition`, and the S127 gate compares this inventory with
// the failure registry.
const LIFECYCLE_EDGES: &[(LifecycleState, LifecycleState)] = &[
    (LifecycleState::Prepared, LifecycleState::Running),
    (LifecycleState::Prepared, LifecycleState::Stopped),
    (LifecycleState::Prepared, LifecycleState::Terminal),
    (LifecycleState::Running, LifecycleState::Observed),
    (LifecycleState::Running, LifecycleState::Stopped),
    (LifecycleState::Observed, LifecycleState::Stopped),
    (LifecycleState::Stopped, LifecycleState::Finalizing),
    (LifecycleState::Finalizing, LifecycleState::Terminal),
];

fn lifecycle_edge_id(from: LifecycleState, to: LifecycleState) -> String {
    format!("{}-{}", lifecycle_state_id(from), lifecycle_state_id(to))
}

fn lifecycle_state_id(state: LifecycleState) -> &'static str {
    match state {
        LifecycleState::Prepared => "prepared",
        LifecycleState::Running => "running",
        LifecycleState::Observed => "observed",
        LifecycleState::Stopped => "stopped",
        LifecycleState::Finalizing => "finalizing",
        LifecycleState::Terminal => "terminal",
    }
}

/// Entry point for side-effect-free Deep Capture preparation.
pub struct DeepCapture;

impl DeepCapture {
    /// Resolve one immutable session plan without starting any external effect.
    pub fn preflight(
        config: SessionConfig,
        adapters: &mut AdapterSet<'_>,
    ) -> Result<PreparedSession, PreflightRefusal> {
        let direct_socket = config.direct_socket;
        Self::preflight_with_direct_socket(config, adapters, direct_socket)
    }

    /// Prepare an explicit signed final-client route for an internal caller.
    /// Public CLI and calibration selection are introduced by the later slice.
    pub fn preflight_direct_socket(
        config: SessionConfig,
        adapters: &mut AdapterSet<'_>,
    ) -> Result<PreparedSession, PreflightRefusal> {
        Self::preflight_with_direct_socket(config, adapters, true)
    }

    fn preflight_with_direct_socket(
        config: SessionConfig,
        adapters: &mut AdapterSet<'_>,
        direct_socket: bool,
    ) -> Result<PreparedSession, PreflightRefusal> {
        validate_config(&config)?;
        if direct_socket {
            BypassPolicy::validate_direct_inputs(&config.proxy_bypass)?;
        } else {
            BypassPolicy::validate_inputs(&config.proxy_bypass)?;
        }
        let target = adapters.targets.resolve(&config)?;
        if config
            .launch_case
            .is_some_and(|launch_case| target.launch_case != launch_case)
        {
            return Err(PreflightRefusal::new(
                "launch-case-mismatch",
                "declared launch case does not match the resolved target",
            ));
        }
        adapters.targets.validate_compatibility(&target, &config)?;
        adapters.artifacts.validate_destination(&config.bundle)?;
        let endpoint = adapters.endpoints.select()?;
        let capture = adapters.capture.prepare(&config, &target, endpoint)?;
        let routing = RoutingPlan::selected(
            endpoint,
            &config.proxy_bypass,
            &target,
            config.launcher_exposure,
            direct_socket,
        )?;
        adapters.routing.prepare(&target, &routing)?;
        let session_id = adapters.identifiers.next_id("session")?;
        let plan_id = PlanId::new(adapters.identifiers.next_id("plan")?);
        let plan = SessionPlan {
            id: plan_id,
            session_id,
            target,
            mode: config.mode,
            calibration_protocol: config.calibration_protocol,
            controlled: config.controlled,
            proxy_backend: adapters.proxy.descriptor(),
            endpoint,
            bundle: config.bundle.clone(),
            routing,
            trust_ca: config.trust_ca,
            client_identity: config.client_identity,
            artifacts: ArtifactRequests {
                har: config.har,
                key_log: config.key_log,
                sensitive_retention: config.sensitive_retention,
            },
            deadlines: config.deadlines,
        };
        Ok(PreparedSession { capture, plan })
    }
}

/// Side-effect-free result consumed into exactly one session owner.
#[derive(Debug)]
pub struct PreparedSession {
    capture: PreparedCapture,
    plan: SessionPlan,
}

impl PreparedSession {
    /// Reviewable immutable plan.
    pub fn plan(&self) -> &SessionPlan {
        &self.plan
    }

    /// Consume preparation and all adapters into one checked coordinator.
    pub fn into_session<'a>(self, adapters: AdapterSet<'a>) -> DeepCaptureSession<'a> {
        self.into_session_with_cancellation(adapters, CancellationToken::new())
    }

    /// Consume preparation with a caller-owned cooperative cancellation token.
    pub fn into_session_with_cancellation<'a>(
        self,
        adapters: AdapterSet<'a>,
        cancellation: CancellationToken,
    ) -> DeepCaptureSession<'a> {
        DeepCaptureSession {
            capture: self.capture,
            plan: self.plan,
            adapters,
            state: LifecycleState::Prepared,
            lifecycle_transitions: Vec::new(),
            proxy: None,
            proxy_stop_attempted: false,
            trust: None,
            trust_target: None,
            routing: None,
            launch: None,
            observations: Vec::new(),
            proxy_diagnostics: None,
            evidence_windows: EvidenceWindows::default(),
            observation_windows: Vec::new(),
            classification_records_lost: 0,
            application_classification_summary: None,
            failures: Vec::new(),
            fact_writes: Vec::new(),
            cleanup: Vec::new(),
            artifacts: Vec::new(),
            event_failures: Vec::new(),
            sequence: 0,
            interrupted: false,
            facts_persisted: false,
            route_verification: None,
            resource_journal: None,
            cleanup_lifecycle: None,
            artifacts_prepared: false,
            startup_started: None,
            phase_timings: Vec::new(),
            cancellation,
        }
    }
}

/// Single owner of one Deep Capture lifecycle and all acquired resources.
pub struct DeepCaptureSession<'a> {
    capture: PreparedCapture,
    plan: SessionPlan,
    adapters: AdapterSet<'a>,
    state: LifecycleState,
    lifecycle_transitions: Vec<LifecycleTransition>,
    proxy: Option<Box<dyn ProxyLease>>,
    proxy_stop_attempted: bool,
    trust: Option<Box<dyn TrustLease>>,
    trust_target: Option<String>,
    routing: Option<Box<dyn RoutingLease>>,
    launch: Option<Box<dyn LaunchLease>>,
    observations: Vec<CompatibilityObservation>,
    proxy_diagnostics: Option<ProxyDiagnostics>,
    evidence_windows: EvidenceWindows,
    observation_windows: Vec<EvidenceWindow>,
    classification_records_lost: u64,
    application_classification_summary: Option<ClassificationSummary>,
    failures: Vec<StageFailure>,
    fact_writes: Vec<FactWriteResult>,
    cleanup: Vec<CleanupResult>,
    artifacts: Vec<ArtifactResult>,
    event_failures: Vec<EventDeliveryFailure>,
    sequence: u64,
    interrupted: bool,
    facts_persisted: bool,
    route_verification: Option<RouteVerification>,
    resource_journal: Option<ResourceJournal>,
    cleanup_lifecycle: Option<LifecycleWriter>,
    artifacts_prepared: bool,
    startup_started: Option<Duration>,
    phase_timings: Vec<PhaseTiming>,
    cancellation: CancellationToken,
}

impl DeepCaptureSession<'_> {
    /// Current checked lifecycle state.
    pub fn state(&self) -> LifecycleState {
        self.state
    }

    /// Return a cloneable token that may request cancellation from another thread.
    pub fn cancellation_token(&self) -> CancellationToken {
        self.cancellation.clone()
    }

    /// Start proxy, optional trust, and managed launch after exact-plan approval.
    pub fn start(&mut self, authorization: Authorization) -> Result<(), InvalidTransition> {
        self.require(Operation::Start, &[LifecycleState::Prepared])?;
        if self.observe_cancellation() {
            return Ok(());
        }
        match authorization {
            Authorization::Approved { plan_id } if plan_id == self.plan.id => {}
            Authorization::Approved { .. } => {
                self.fail(
                    Stage::Authorization,
                    "plan-id-mismatch",
                    "authorization names a different prepared plan",
                );
                self.transition(LifecycleState::Terminal);
                return Ok(());
            }
            Authorization::Declined => {
                self.fail(
                    Stage::Authorization,
                    "declined",
                    "caller declined the prepared plan",
                );
                self.transition(LifecycleState::Terminal);
                return Ok(());
            }
        }

        self.emit(DeepCaptureEvent::Plan {
            sequence: 0,
            plan: self.plan.clone(),
        });
        if self.observe_cancellation() {
            return Ok(());
        }
        let started = self.adapters.clock.monotonic_elapsed();
        self.startup_started = Some(started);
        if let Err(error) = self.adapters.artifacts.prepare(&self.plan) {
            self.failures.push(error);
            self.transition(LifecycleState::Stopped);
            return Ok(());
        }
        self.artifacts_prepared = true;
        if self.observe_cancellation() {
            return Ok(());
        }
        match ResourceJournal::create(
            &self.plan.bundle,
            &self.plan.session_id,
            self.plan.id.as_str(),
        ) {
            Ok(journal) => self.resource_journal = Some(journal),
            Err(error) => {
                self.fail(
                    Stage::Bundle,
                    "resource-journal-open-failed",
                    error.to_string(),
                );
                self.transition(LifecycleState::Stopped);
                return Ok(());
            }
        }
        match LifecycleWriter::create(
            self.plan.bundle.join(CLEANUP_LIFECYCLE),
            "cleanup",
            &self.plan.session_id,
        ) {
            Ok(writer) => self.cleanup_lifecycle = Some(writer),
            Err(error) => {
                self.fail(
                    Stage::Bundle,
                    "cleanup-lifecycle-open-failed",
                    error.to_string(),
                );
                self.transition(LifecycleState::Stopped);
                return Ok(());
            }
        }
        let budget = self.remaining_budget(started, self.plan.deadlines.launch);
        let proxy_target = self.plan.endpoint.address().to_string();
        if !self.record_resource(
            "proxy-listener",
            ResourceKind::Proxy,
            &proxy_target,
            "close-loopback-listener",
            ResourceState::Pending,
            "listener bind must follow this durable obligation",
        ) || !self.record_resource(
            "proxy-runtime",
            ResourceKind::Proxy,
            &proxy_target,
            "join-proxy-tasks",
            ResourceState::Pending,
            "runtime task ownership must follow this durable obligation",
        ) {
            self.transition(LifecycleState::Stopped);
            return Ok(());
        }
        if !self.check_boundary("proxy-listener", BoundarySide::Before)
            || !self.check_boundary("proxy-runtime", BoundarySide::Before)
        {
            self.record_resource(
                "proxy-listener",
                ResourceKind::Proxy,
                &proxy_target,
                "close-loopback-listener",
                ResourceState::NotApplied,
                "controlled failure before proxy invocation",
            );
            self.record_resource(
                "proxy-runtime",
                ResourceKind::Proxy,
                &proxy_target,
                "join-proxy-tasks",
                ResourceState::NotApplied,
                "controlled failure before proxy invocation",
            );
            self.transition(LifecycleState::Stopped);
            return Ok(());
        }
        if self.cancellation.is_requested() {
            self.record_resource(
                "proxy-listener",
                ResourceKind::Proxy,
                &proxy_target,
                "close-loopback-listener",
                ResourceState::NotApplied,
                "cancellation won before proxy invocation",
            );
            self.record_resource(
                "proxy-runtime",
                ResourceKind::Proxy,
                &proxy_target,
                "join-proxy-tasks",
                ResourceState::NotApplied,
                "cancellation won before proxy invocation",
            );
            self.observe_cancellation();
            return Ok(());
        }
        let route = match self.adapters.proxy.start(&self.plan, budget) {
            Ok(lease) => {
                self.record_resource(
                    "proxy-listener",
                    ResourceKind::Proxy,
                    &proxy_target,
                    "close-loopback-listener",
                    ResourceState::Applied,
                    "native listener acquired",
                );
                self.record_resource(
                    "proxy-runtime",
                    ResourceKind::Proxy,
                    &proxy_target,
                    "join-proxy-tasks",
                    ResourceState::Applied,
                    "native runtime tasks acquired",
                );
                let route = match lease.route() {
                    Ok(route) => route,
                    Err(error) => {
                        self.failures.push(error);
                        self.proxy = Some(lease);
                        self.transition(LifecycleState::Stopped);
                        return Ok(());
                    }
                };
                self.proxy = Some(lease);
                if !self.check_boundary("proxy-listener", BoundarySide::After)
                    || !self.check_boundary("proxy-runtime", BoundarySide::After)
                {
                    self.transition(LifecycleState::Stopped);
                    return Ok(());
                }
                self.emit(DeepCaptureEvent::ProxyStarted {
                    sequence: 0,
                    session_id: self.plan.session_id.clone(),
                });
                route
            }
            Err(error) => {
                self.record_resource(
                    "proxy-listener",
                    ResourceKind::Proxy,
                    &proxy_target,
                    "close-loopback-listener",
                    ResourceState::NotApplied,
                    &error.detail,
                );
                self.record_resource(
                    "proxy-runtime",
                    ResourceKind::Proxy,
                    &proxy_target,
                    "join-proxy-tasks",
                    ResourceState::NotApplied,
                    &error.detail,
                );
                self.failures.push(error);
                self.transition(LifecycleState::Stopped);
                return Ok(());
            }
        };
        if self.observe_cancellation() {
            return Ok(());
        }
        if self.deadline_expired(started, self.plan.deadlines.launch) {
            self.fail(
                Stage::ProxyStart,
                "launch-deadline-exceeded",
                "proxy start returned after the launch deadline",
            );
            self.transition(LifecycleState::Stopped);
            return Ok(());
        }

        if self.plan.trust_ca {
            let budget = self.remaining_budget(started, self.plan.deadlines.launch);
            let trust_target = format!("sha1:{}", route.ca_sha1_thumbprint());
            let session_resource = self.adapters.trust.is_session_resource();
            if session_resource
                && !self.record_resource(
                    "trust-entry",
                    ResourceKind::Trust,
                    &trust_target,
                    "remove-current-user-root-by-exact-thumbprint",
                    ResourceState::Pending,
                    "trust mutation must follow this durable obligation",
                )
            {
                self.transition(LifecycleState::Stopped);
                return Ok(());
            }
            if !self.check_boundary("trust-entry", BoundarySide::Before) {
                if session_resource {
                    self.record_resource(
                        "trust-entry",
                        ResourceKind::Trust,
                        &trust_target,
                        "remove-current-user-root-by-exact-thumbprint",
                        ResourceState::NotApplied,
                        "controlled failure before trust invocation",
                    );
                }
                self.transition(LifecycleState::Stopped);
                return Ok(());
            }
            if self.cancellation.is_requested() {
                if session_resource {
                    self.record_resource(
                        "trust-entry",
                        ResourceKind::Trust,
                        &trust_target,
                        "remove-current-user-root-by-exact-thumbprint",
                        ResourceState::NotApplied,
                        "cancellation won before trust invocation",
                    );
                }
                self.observe_cancellation();
                return Ok(());
            }
            match self.adapters.trust.acquire(&self.plan, &route, budget) {
                Ok(lease) => {
                    if session_resource {
                        self.record_resource(
                            "trust-entry",
                            ResourceKind::Trust,
                            &trust_target,
                            "remove-current-user-root-by-exact-thumbprint",
                            ResourceState::Applied,
                            "current-user trust entry acquired",
                        );
                    }
                    self.trust = Some(lease);
                    self.trust_target = Some(trust_target);
                    if !self.check_boundary("trust-entry", BoundarySide::After) {
                        self.transition(LifecycleState::Stopped);
                        return Ok(());
                    }
                    self.emit(DeepCaptureEvent::TrustAcquired {
                        sequence: 0,
                        session_id: self.plan.session_id.clone(),
                    });
                }
                Err(error) => {
                    if session_resource {
                        self.record_resource(
                            "trust-entry",
                            ResourceKind::Trust,
                            &trust_target,
                            "remove-current-user-root-by-exact-thumbprint",
                            ResourceState::Failed,
                            &error.detail,
                        );
                    }
                    self.failures.push(error);
                    self.transition(LifecycleState::Stopped);
                    return Ok(());
                }
            }
            if self.deadline_expired(started, self.plan.deadlines.launch) {
                self.fail(
                    Stage::Trust,
                    "launch-deadline-exceeded",
                    "trust acquisition returned after the launch deadline",
                );
                self.transition(LifecycleState::Stopped);
                return Ok(());
            }
        }
        if self.observe_cancellation() {
            return Ok(());
        }

        let budget = self.remaining_budget(started, self.plan.deadlines.launch);
        let route_target = self.plan.routing.strategy.as_str().to_string();
        if !self.record_resource(
            "route",
            ResourceKind::Route,
            &route_target,
            "remove-target-scoped-route",
            ResourceState::Pending,
            "route application must follow this durable obligation",
        ) {
            self.transition(LifecycleState::Stopped);
            return Ok(());
        }
        if !self.check_boundary("route", BoundarySide::Before) {
            self.record_resource(
                "route",
                ResourceKind::Route,
                &route_target,
                "remove-target-scoped-route",
                ResourceState::NotApplied,
                "controlled failure before route invocation",
            );
            self.transition(LifecycleState::Stopped);
            return Ok(());
        }
        if self.cancellation.is_requested() {
            self.record_resource(
                "route",
                ResourceKind::Route,
                &route_target,
                "remove-target-scoped-route",
                ResourceState::NotApplied,
                "cancellation won before route invocation",
            );
            self.observe_cancellation();
            return Ok(());
        }
        match self.adapters.routing.apply(&self.plan, route, budget) {
            Ok(lease) => {
                self.record_resource(
                    "route",
                    ResourceKind::Route,
                    &route_target,
                    "remove-target-scoped-route",
                    ResourceState::Applied,
                    "target-scoped route material resolved",
                );
                self.routing = Some(lease);
                if !self.check_boundary("route", BoundarySide::After) {
                    self.transition(LifecycleState::Stopped);
                    return Ok(());
                }
            }
            Err(error) => {
                self.record_resource(
                    "route",
                    ResourceKind::Route,
                    &route_target,
                    "remove-target-scoped-route",
                    ResourceState::Failed,
                    &error.detail,
                );
                self.failures.push(error);
                self.transition(LifecycleState::Stopped);
                return Ok(());
            }
        }
        if self.observe_cancellation() {
            return Ok(());
        }

        let budget = self.remaining_budget(started, self.plan.deadlines.launch);
        let launch_target = format!("target:{}", self.plan.target.id);
        if !self.record_resource(
            "managed-child",
            ResourceKind::Launch,
            &launch_target,
            "stop-managed-child",
            ResourceState::Pending,
            "managed launch must follow this durable obligation",
        ) {
            self.transition(LifecycleState::Stopped);
            return Ok(());
        }
        if !self.check_boundary("managed-child", BoundarySide::Before) {
            self.record_resource(
                "managed-child",
                ResourceKind::Launch,
                &launch_target,
                "stop-managed-child",
                ResourceState::NotApplied,
                "controlled failure before launch invocation",
            );
            self.transition(LifecycleState::Stopped);
            return Ok(());
        }
        if self.cancellation.is_requested() {
            self.record_resource(
                "managed-child",
                ResourceKind::Launch,
                &launch_target,
                "stop-managed-child",
                ResourceState::NotApplied,
                "cancellation won before launch invocation",
            );
            self.observe_cancellation();
            return Ok(());
        }
        match self.adapters.launch.launch(
            &self.plan.target,
            self.plan.target.launch_case,
            self.routing
                .as_ref()
                .expect("routing was applied")
                .applied(),
            budget,
        ) {
            Ok(lease) => {
                self.record_resource(
                    "managed-child",
                    ResourceKind::Launch,
                    &launch_target,
                    "stop-managed-child",
                    ResourceState::Applied,
                    "managed child acquired",
                );
                self.launch = Some(lease);
                if !self.check_boundary("managed-child", BoundarySide::After) {
                    self.transition(LifecycleState::Stopped);
                    return Ok(());
                }
                self.emit(DeepCaptureEvent::LaunchStarted {
                    sequence: 0,
                    session_id: self.plan.session_id.clone(),
                });
            }
            Err(error) => {
                self.record_resource(
                    "managed-child",
                    ResourceKind::Launch,
                    &launch_target,
                    "stop-managed-child",
                    ResourceState::Failed,
                    &error.detail,
                );
                self.failures.push(error);
                self.transition(LifecycleState::Stopped);
                return Ok(());
            }
        }
        if self.observe_cancellation() {
            return Ok(());
        }
        if self.deadline_expired(started, self.plan.deadlines.launch) {
            self.fail(
                Stage::Launch,
                "launch-deadline-exceeded",
                "managed launch returned after the launch deadline",
            );
            self.transition(LifecycleState::Stopped);
            return Ok(());
        }
        self.transition(LifecycleState::Running);
        self.emit(DeepCaptureEvent::Started {
            sequence: 0,
            session_id: self.plan.session_id.clone(),
        });
        Ok(())
    }

    /// Run ordinary Capture and collect proxy observations.
    pub fn observe(&mut self) -> Result<(), InvalidTransition> {
        self.require(Operation::Observe, &[LifecycleState::Running])?;
        if self.observe_cancellation() {
            return Ok(());
        }
        let started = self.adapters.clock.monotonic_elapsed();
        let capture_target = self.capture.token.clone();
        if !self.record_resource(
            "capture",
            ResourceKind::Capture,
            &capture_target,
            "stop-capture",
            ResourceState::Pending,
            "capture start must follow this durable obligation",
        ) {
            self.transition(LifecycleState::Observed);
            return Ok(());
        }
        if !self.check_boundary("capture", BoundarySide::Before) {
            self.record_resource(
                "capture",
                ResourceKind::Capture,
                &capture_target,
                "stop-capture",
                ResourceState::NotApplied,
                "controlled failure before capture invocation",
            );
            self.transition(LifecycleState::Observed);
            return Ok(());
        }
        if self.cancellation.is_requested() {
            self.record_resource(
                "capture",
                ResourceKind::Capture,
                &capture_target,
                "stop-capture",
                ResourceState::NotApplied,
                "cancellation won before capture invocation",
            );
            self.observe_cancellation();
            return Ok(());
        }
        // Capture owns both managed-client acquisition and the observation
        // interval that begins after it. The outer deadline must cover both.
        let observation_budget = self.plan.deadlines.launch
            + self.plan.deadlines.observation
            + CAPTURE_PREPARE_ALLOWANCE
            + CAPTURE_RETURN_ALLOWANCE;
        let budget = self.remaining_budget(started, observation_budget);
        let capture_result = self.adapters.capture.run(
            &self.capture,
            self.routing
                .as_ref()
                .expect("routing was applied")
                .applied(),
            budget,
        );
        for timing in self.adapters.capture.take_phase_timing() {
            self.record_phase(timing);
        }
        self.seal_observation_window();
        let cancellation_requested = self.cancellation.is_requested();
        match capture_result {
            Ok(result) => {
                self.record_resource(
                    "capture",
                    ResourceKind::Capture,
                    &capture_target,
                    "stop-capture",
                    ResourceState::Applied,
                    "capture runner started and returned",
                );
                self.interrupted |= result.interrupted;
                self.extend_observations(result.observations);
                self.check_boundary("capture", BoundarySide::After);
            }
            Err(error) => {
                self.record_resource(
                    "capture",
                    ResourceKind::Capture,
                    &capture_target,
                    "stop-capture",
                    ResourceState::Failed,
                    &error.detail,
                );
                self.failures.push(error);
            }
        }
        if cancellation_requested || self.cancellation.is_requested() {
            self.record_cancellation();
        }
        if self.deadline_expired(started, observation_budget) {
            self.fail(
                Stage::Capture,
                "observation-deadline-exceeded",
                "Capture returned after the observation deadline",
            );
        }
        self.transition(LifecycleState::Observed);
        Ok(())
    }

    /// Allow routed processes to exit normally, then stop Capture and the proxy.
    pub fn stop(&mut self) -> Result<(), InvalidTransition> {
        self.require(
            Operation::Stop,
            &[
                LifecycleState::Running,
                LifecycleState::Observed,
                LifecycleState::Stopped,
            ],
        )?;
        if self.state == LifecycleState::Stopped {
            return Err(InvalidTransition {
                operation: Operation::Stop,
                actual: self.state,
                allowed: &[LifecycleState::Running, LifecycleState::Observed],
            });
        }
        if self.cancellation.is_requested() {
            self.record_cancellation();
        }
        self.seal_observation_window();
        if self.launch.is_some() {
            let owner_exit_target = format!("session:{}", self.plan.session_id);
            self.record_resource(
                "route-owner-exit",
                ResourceKind::Route,
                &owner_exit_target,
                "verify-route-owner-exits",
                ResourceState::Pending,
                r#"{"schema":1,"complete":false,"starts":[]}"#,
            );
            let started = self.adapters.clock.monotonic_elapsed();
            let budget = self.remaining_budget(started, self.plan.deadlines.route_owner_release);
            let result = self.adapters.capture.release_route_owners(budget);
            self.record_phase_end(
                "owner-release",
                self.plan.deadlines.route_owner_release,
                started,
                matches!(
                    result.status,
                    CleanupStatus::Released | CleanupStatus::NotNeeded
                ),
            );
            let steps = self.adapters.capture.take_route_owner_steps();
            let owners_released = matches!(
                result.status,
                CleanupStatus::Released | CleanupStatus::NotNeeded
            );
            if owners_released {
                self.record_resource(
                    "route-owner-exit",
                    ResourceKind::Route,
                    &owner_exit_target,
                    "verify-route-owner-exits",
                    ResourceState::CleanupPending,
                    "route-owner release succeeded; finalizing exit prerequisite",
                );
            }
            let owner_exit_detail = if owners_released {
                "verified route-owner release".to_string()
            } else {
                match self.adapters.capture.route_owner_exit_prerequisite() {
                    Some(starts) => serde_json::json!({
                        "schema": 1,
                        "complete": true,
                        "starts": starts,
                    })
                    .to_string(),
                    None => r#"{"schema":1,"complete":false,"starts":[]}"#.to_string(),
                }
            };
            self.record_resource(
                "route-owner-exit",
                ResourceKind::Route,
                &owner_exit_target,
                "verify-route-owner-exits",
                if owners_released {
                    ResourceState::Released
                } else {
                    ResourceState::Failed
                },
                &owner_exit_detail,
            );
            for step in steps {
                let write = self
                    .cleanup_lifecycle
                    .as_mut()
                    .map(|writer| writer.append("cleanup.route-owner-step", step));
                if let Some(Err(error)) = write {
                    self.fail(
                        Stage::Bundle,
                        "route-owner-lifecycle-write-failed",
                        error.to_string(),
                    );
                }
            }
            self.evidence_windows.owner_release_ended_at = Some(self.adapters.clock.wall_now());
            self.record_cleanup(result);
            if self.deadline_expired(started, self.plan.deadlines.route_owner_release) {
                self.fail(
                    Stage::Launch,
                    "route-owner-release-deadline-exceeded",
                    "managed route-owner release returned after its authorized deadline",
                );
            }
        }
        let started = self.adapters.clock.monotonic_elapsed();
        let cleanup_before_shutdown = self.cleanup.len();
        let failures_before_shutdown = self.failures.len();
        let capture_target = self.capture.token.clone();
        self.record_resource(
            "capture",
            ResourceKind::Capture,
            &capture_target,
            "stop-capture",
            ResourceState::CleanupPending,
            "bounded capture stop attempt",
        );
        let budget = self.remaining_budget(started, self.plan.deadlines.shutdown);
        let capture = self.adapters.capture.stop(budget);
        self.record_cleanup_transition(
            "capture",
            ResourceKind::Capture,
            &capture_target,
            "stop-capture",
            &capture,
        );
        self.record_cleanup(capture);
        if self.proxy.is_some() {
            let elapsed = self.adapters.clock.monotonic_elapsed();
            let budget = Budget::new(
                self.plan
                    .deadlines
                    .shutdown
                    .saturating_sub(elapsed.saturating_sub(started)),
            );
            let proxy_target = self.plan.endpoint.address().to_string();
            self.record_resource(
                "proxy-listener",
                ResourceKind::Proxy,
                &proxy_target,
                "close-loopback-listener",
                ResourceState::CleanupPending,
                "bounded listener stop attempt",
            );
            let proxy = self.proxy.as_mut().expect("proxy presence checked");
            let result = proxy.stop(budget);
            self.proxy_stop_attempted = true;
            self.record_cleanup_transition(
                "proxy-listener",
                ResourceKind::Proxy,
                &proxy_target,
                "close-loopback-listener",
                &result,
            );
            self.record_cleanup(result);
        }
        if self.cleanup.iter().any(|result| {
            result.resource == "route-owner"
                && !matches!(
                    result.status,
                    CleanupStatus::Released | CleanupStatus::NotNeeded
                )
        }) {
            self.record_cleanup(CleanupResult {
                resource: "proxy-continuity".into(),
                status: CleanupStatus::Failed,
                reason: "a plausible routed owner remains unresolved after the finite proxy shutdown; network continuity cannot be verified, so close the application normally before a fresh launch".into(),
            });
        }
        if let Some(proxy) = self.proxy.as_mut() {
            let elapsed = self.adapters.clock.monotonic_elapsed();
            let budget = Budget::new(
                self.plan
                    .deadlines
                    .shutdown
                    .saturating_sub(elapsed.saturating_sub(started)),
            );
            let drain = proxy.drain_phase_observations(budget).unwrap_or_else(|| {
                proxy.drain_observations(budget).map(|raw| {
                    let (observations, status) = raw.into_parts();
                    let observations = observations
                        .into_iter()
                        .map(|observation| PhaseQualifiedObservation {
                            observation,
                            evidence_window: EvidenceWindow::Observation,
                        })
                        .collect();
                    match status {
                        ObservationDrainStatus::Complete => {
                            PhaseObservationDrain::complete(observations)
                        }
                        ObservationDrainStatus::Incomplete { code, detail } => {
                            PhaseObservationDrain::incomplete(observations, code, detail)
                        }
                    }
                })
            });
            match drain {
                Ok(drain) => {
                    self.classification_records_lost = self
                        .classification_records_lost
                        .saturating_add(proxy.observations_lost());
                    self.application_classification_summary =
                        proxy.application_classification_summary();
                    let (observations, status) = drain.into_parts();
                    self.extend_phase_observations(observations);
                    if let ObservationDrainStatus::Incomplete { code, detail } = status {
                        self.fail(Stage::Observe, code, detail);
                    }
                }
                Err(error) => self.failures.push(error),
            }
            self.proxy_diagnostics = self
                .proxy
                .as_ref()
                .and_then(|proxy| proxy.terminal_diagnostics());
        }
        if self.deadline_expired(started, self.plan.deadlines.shutdown) {
            self.fail(
                Stage::ProxyStop,
                "shutdown-deadline-exceeded",
                "stop and observation drain returned after the shutdown deadline",
            );
        }
        self.record_phase_end(
            "proxy-shutdown",
            self.plan.deadlines.shutdown,
            started,
            self.failures.len() == failures_before_shutdown
                && !self.cleanup[cleanup_before_shutdown..]
                    .iter()
                    .any(|result| {
                        !matches!(
                            result.status,
                            CleanupStatus::Released | CleanupStatus::NotNeeded
                        )
                    }),
        );
        if let Some(routing) = self.routing.as_ref() {
            let eligible = self
                .observations
                .iter()
                .zip(&self.observation_windows)
                .filter(|(_, window)| **window == EvidenceWindow::Observation)
                .map(|(observation, _)| observation)
                .cloned()
                .collect::<Vec<_>>();
            self.route_verification = Some(routing.verify(&eligible));
        }
        self.emit(DeepCaptureEvent::Diagnostics {
            sequence: 0,
            session_id: self.plan.session_id.clone(),
            diagnostics: Box::new(TerminalDiagnostics {
                proxy: self.proxy_diagnostics.clone(),
                evidence_windows: self.evidence_windows.clone(),
                observation_windows: self.observation_windows.clone(),
            }),
        });
        self.transition(LifecycleState::Stopped);
        Ok(())
    }

    /// Persist evidence-backed facts, clean resources, and freeze terminal truth.
    pub fn finalize(&mut self) -> Result<TerminalReport, InvalidTransition> {
        self.require(
            Operation::Finalize,
            &[LifecycleState::Stopped, LifecycleState::Finalizing],
        )?;
        if self.cancellation.is_requested() {
            self.record_cancellation();
        }
        self.transition(LifecycleState::Finalizing);
        self.persist_facts();
        if self.cancellation.is_requested() {
            self.record_cancellation();
        }
        self.cleanup_resources();
        // Stop-time diagnostics may be unavailable when the owner thread has
        // not joined. Publish the final bounded cleanup authority separately
        // so the terminal consumer never retains a timeout placeholder.
        self.emit(DeepCaptureEvent::Diagnostics {
            sequence: 0,
            session_id: self.plan.session_id.clone(),
            diagnostics: Box::new(TerminalDiagnostics {
                proxy: self.proxy_diagnostics.clone(),
                evidence_windows: self.evidence_windows.clone(),
                observation_windows: self.observation_windows.clone(),
            }),
        });
        if self.cancellation.is_requested() {
            self.record_cancellation();
        }
        self.prepare_lifecycle_authority();
        self.emit(DeepCaptureEvent::PhaseTiming {
            sequence: 0,
            session_id: self.plan.session_id.clone(),
            timing: self.phase_timing(),
        });
        let mut snapshot = self.snapshot();
        if !self.event_failures.is_empty() && snapshot.outcome == SessionOutcome::Complete {
            snapshot.outcome = SessionOutcome::Partial;
        }
        let failures_before_publication = self.failures.len();
        let publication_started = self.check_boundary("bundle-evidence", BoundarySide::Before);
        if publication_started {
            self.write_bundle(&snapshot);
            if self.cancellation.is_requested() {
                self.record_cancellation();
            }
            self.check_boundary("bundle-evidence", BoundarySide::After);
        }
        self.settle_lifecycle_authority(
            publication_started && self.failures.len() == failures_before_publication,
        );
        if self.cancellation.is_requested() {
            self.record_cancellation();
        }
        let reconciled_snapshot = self.snapshot();
        self.reconcile_bundle(&reconciled_snapshot);
        if self.cancellation.is_requested() {
            self.record_cancellation();
        }
        self.transition(LifecycleState::Terminal);
        if self.cancellation.is_requested() {
            self.record_cancellation();
        }
        snapshot = self.snapshot();
        if (self.failures.len() > failures_before_publication || self.required_reporting_failed())
            && snapshot.outcome == SessionOutcome::Complete
        {
            snapshot.outcome = SessionOutcome::Partial;
        }
        self.emit(DeepCaptureEvent::Terminal {
            sequence: 0,
            report: snapshot.clone(),
        });
        if !self.event_failures.is_empty() && snapshot.outcome == SessionOutcome::Complete {
            snapshot.outcome = SessionOutcome::Partial;
        }
        snapshot.lifecycle_transitions = self.lifecycle_transitions.clone();
        snapshot.failures = self.failures.clone();
        if !snapshot.failures.is_empty() && snapshot.outcome == SessionOutcome::Complete {
            snapshot.outcome = SessionOutcome::Partial;
        }
        Ok(TerminalReport {
            snapshot,
            artifacts: std::mem::take(&mut self.artifacts),
            event_failures: std::mem::take(&mut self.event_failures),
        })
    }

    /// Explicitly clean a stopped session. Finalization performs this
    /// automatically; calling it separately moves the session to finalizing.
    pub fn cleanup(&mut self) -> Result<(), InvalidTransition> {
        self.require(Operation::Cleanup, &[LifecycleState::Stopped])?;
        self.transition(LifecycleState::Finalizing);
        self.cleanup_resources();
        Ok(())
    }

    /// Drive the safe end-to-end sequence and always attempt finalization after
    /// a started effect, even when an adapter reports failure.
    pub fn run_to_completion(mut self, authorization: Authorization) -> TerminalReport {
        let _ = self.start(authorization);
        if self.state == LifecycleState::Running {
            let _ = self.observe();
        }
        if matches!(
            self.state,
            LifecycleState::Running | LifecycleState::Observed
        ) {
            let _ = self.stop();
        }
        if self.state == LifecycleState::Stopped {
            return self
                .finalize()
                .expect("stopped is a valid finalization state");
        }
        let snapshot = self.snapshot();
        TerminalReport {
            snapshot,
            artifacts: std::mem::take(&mut self.artifacts),
            event_failures: std::mem::take(&mut self.event_failures),
        }
    }

    fn transition(&mut self, next: LifecycleState) {
        if self.state == next {
            return;
        }
        let from = self.state;
        if from == LifecycleState::Prepared
            && matches!(next, LifecycleState::Running | LifecycleState::Stopped)
        {
            if let Some(started) = self.startup_started.take() {
                let elapsed = self
                    .adapters
                    .clock
                    .monotonic_elapsed()
                    .saturating_sub(started);
                self.record_phase(PhaseTiming::ended(
                    "startup",
                    self.plan.deadlines.launch,
                    elapsed,
                    if next == LifecycleState::Running {
                        "completed"
                    } else {
                        "failed"
                    },
                ));
            }
        }
        assert!(
            LIFECYCLE_EDGES.contains(&(from, next)),
            "undeclared Deep Capture lifecycle edge: {:?} -> {:?}",
            from,
            next
        );
        let boundary = lifecycle_edge_id(from, next);
        self.check_boundary(&boundary, BoundarySide::Before);
        self.state = next;
        self.lifecycle_transitions
            .push(LifecycleTransition { from, to: next });
        self.check_boundary(&boundary, BoundarySide::After);
    }

    fn observe_cancellation(&mut self) -> bool {
        if !self.cancellation.is_requested() {
            return false;
        }
        self.record_cancellation();
        match self.state {
            LifecycleState::Prepared
                if self.artifacts_prepared
                    || self.proxy.is_some()
                    || self.trust.is_some()
                    || self.routing.is_some()
                    || self.launch.is_some() =>
            {
                self.transition(LifecycleState::Stopped)
            }
            LifecycleState::Prepared => self.transition(LifecycleState::Terminal),
            LifecycleState::Running | LifecycleState::Observed => {
                self.transition(LifecycleState::Stopped)
            }
            LifecycleState::Stopped | LifecycleState::Finalizing | LifecycleState::Terminal => {}
        }
        true
    }

    fn record_cancellation(&mut self) {
        self.interrupted = true;
        if !self
            .failures
            .iter()
            .any(|failure| failure.code == "cancellation-requested")
        {
            self.fail(
                Stage::Observe,
                "cancellation-requested",
                "caller requested cooperative cancellation",
            );
        }
    }

    fn check_boundary(&mut self, boundary: &str, side: BoundarySide) -> bool {
        match self.adapters.boundaries.check(boundary, side) {
            Ok(()) => true,
            Err(error) => {
                self.failures.push(error);
                false
            }
        }
    }

    fn require(
        &self,
        operation: Operation,
        allowed: &'static [LifecycleState],
    ) -> Result<(), InvalidTransition> {
        if allowed.contains(&self.state) {
            Ok(())
        } else {
            Err(InvalidTransition {
                operation,
                actual: self.state,
                allowed,
            })
        }
    }

    fn extend_observations(&mut self, observations: Vec<CompatibilityObservation>) {
        self.extend_phase_observations(
            observations
                .into_iter()
                .map(|observation| PhaseQualifiedObservation {
                    observation,
                    evidence_window: EvidenceWindow::Observation,
                })
                .collect(),
        );
    }

    fn extend_phase_observations(&mut self, observations: Vec<PhaseQualifiedObservation>) {
        for PhaseQualifiedObservation {
            observation,
            evidence_window,
        } in observations
        {
            self.emit(DeepCaptureEvent::Observation {
                sequence: 0,
                session_id: self.plan.session_id.clone(),
                observation: observation.clone(),
            });
            self.observations.push(observation);
            self.observation_windows.push(evidence_window);
        }
    }

    fn persist_facts(&mut self) {
        if self.facts_persisted {
            return;
        }
        self.facts_persisted = true;
        for fact in
            facts_from_observations(&self.plan, &self.observations, &self.observation_windows)
        {
            let status = self.adapters.facts.append(
                &self.plan.target,
                &fact,
                &self.observations,
                &self.observation_windows,
            );
            if let FactWriteStatus::Failed { code, detail } = &status {
                self.fail(Stage::Facts, code.clone(), detail.clone());
            }
            self.fact_writes.push(FactWriteResult { fact, status });
        }
    }

    fn cleanup_resources(&mut self) {
        let started = self.adapters.clock.monotonic_elapsed();
        let cleanup_before = self.cleanup.len();
        let failures_before = self.failures.len();
        let route_owner_unresolved = self.cleanup.iter().any(|result| {
            result.resource == "route-owner"
                && !matches!(
                    result.status,
                    CleanupStatus::Released | CleanupStatus::NotNeeded
                )
        });
        if let Some(mut launch) = self.launch.take() {
            let target = format!("target:{}", self.plan.target.id);
            self.record_resource(
                "managed-child",
                ResourceKind::Launch,
                &target,
                "stop-managed-child",
                ResourceState::CleanupPending,
                "bounded child cleanup attempt",
            );
            let result =
                launch.cleanup(self.remaining_budget(started, self.plan.deadlines.cleanup));
            self.record_cleanup_transition(
                "managed-child",
                ResourceKind::Launch,
                &target,
                "stop-managed-child",
                &result,
            );
            self.record_cleanup(result);
        }
        if let Some(mut routing) = self.routing.take() {
            let target = self.plan.routing.strategy.as_str().to_string();
            self.record_resource(
                "route",
                ResourceKind::Route,
                &target,
                "remove-target-scoped-route",
                ResourceState::CleanupPending,
                "bounded route cleanup attempt",
            );
            let mut result =
                routing.cleanup(self.remaining_budget(started, self.plan.deadlines.cleanup));
            if route_owner_unresolved
                && matches!(
                    result.status,
                    CleanupStatus::Released | CleanupStatus::NotNeeded
                )
            {
                result.status = CleanupStatus::Failed;
                result.reason = "local route lease cleanup completed, but a plausible routed owner has no verified exit; inherited child routing may remain active".into();
            }
            self.record_cleanup_transition(
                "route",
                ResourceKind::Route,
                &target,
                "remove-target-scoped-route",
                &result,
            );
            self.record_cleanup(result);
        }
        if let Some(mut trust) = self.trust.take() {
            let target = self
                .trust_target
                .take()
                .expect("acquired trust retains its exact recovery target");
            if route_owner_unresolved && trust.retain_for_unresolved_owner() {
                let reason = "trust lease retained because a plausible routed owner has no verified exit; Doctor must recover this exact trust entry after owner exit";
                self.record_resource(
                    "trust-entry",
                    ResourceKind::Trust,
                    &target,
                    "remove-current-user-root-by-exact-thumbprint",
                    ResourceState::Failed,
                    reason,
                );
                self.record_cleanup(CleanupResult {
                    resource: "trust-entry".into(),
                    status: CleanupStatus::Failed,
                    reason: reason.into(),
                });
            } else if trust.is_session_resource() {
                self.record_resource(
                    "trust-entry",
                    ResourceKind::Trust,
                    &target,
                    "remove-current-user-root-by-exact-thumbprint",
                    ResourceState::CleanupPending,
                    "bounded exact trust cleanup attempt",
                );
                let result =
                    trust.cleanup(self.remaining_budget(started, self.plan.deadlines.cleanup));
                self.record_cleanup_transition(
                    "trust-entry",
                    ResourceKind::Trust,
                    &target,
                    "remove-current-user-root-by-exact-thumbprint",
                    &result,
                );
                self.record_cleanup(result);
            } else {
                // The installation CA is verified for this run but remains a
                // machine resource. No session journal may authorize removal.
                let result =
                    trust.cleanup(self.remaining_budget(started, self.plan.deadlines.cleanup));
                self.record_cleanup(result);
            }
        } else if !self
            .cleanup
            .iter()
            .any(|result| result.resource == "trust-entry")
        {
            self.record_cleanup(CleanupResult {
                resource: "trust-entry".into(),
                status: CleanupStatus::NotNeeded,
                reason: "session did not acquire trust".into(),
            });
        }
        if self.proxy.is_some() && !self.proxy_stop_attempted {
            let target = self.plan.endpoint.address().to_string();
            self.record_resource(
                "proxy-listener",
                ResourceKind::Proxy,
                &target,
                "close-loopback-listener",
                ResourceState::CleanupPending,
                "bounded listener stop attempt during early-failure cleanup",
            );
            let budget = self.remaining_budget(started, self.plan.deadlines.cleanup);
            let result = self
                .proxy
                .as_mut()
                .expect("proxy presence checked")
                .stop(budget);
            self.proxy_stop_attempted = true;
            self.record_cleanup_transition(
                "proxy-listener",
                ResourceKind::Proxy,
                &target,
                "close-loopback-listener",
                &result,
            );
            self.record_cleanup(result);
        }
        if let Some(mut proxy) = self.proxy.take() {
            let target = self.plan.endpoint.address().to_string();
            self.record_resource(
                "proxy-runtime",
                ResourceKind::Proxy,
                &target,
                "join-proxy-tasks",
                ResourceState::CleanupPending,
                "bounded runtime cleanup attempt",
            );
            let budget = self.remaining_budget(started, self.plan.deadlines.cleanup);
            let results = proxy.cleanup(budget);
            self.proxy_diagnostics = proxy.terminal_diagnostics();
            self.application_classification_summary = proxy.application_classification_summary();
            self.classification_records_lost = self
                .classification_records_lost
                .max(proxy.observations_lost());
            let combined = if results
                .iter()
                .any(|result| result.status == CleanupStatus::Failed)
            {
                CleanupResult {
                    resource: "proxy-runtime".into(),
                    status: CleanupStatus::Failed,
                    reason: "one or more native proxy resources failed cleanup".into(),
                }
            } else if results
                .iter()
                .any(|result| result.status == CleanupStatus::TimedOut)
            {
                CleanupResult {
                    resource: "proxy-runtime".into(),
                    status: CleanupStatus::TimedOut,
                    reason: "one or more native proxy resources timed out during cleanup".into(),
                }
            } else {
                CleanupResult {
                    resource: "proxy-runtime".into(),
                    status: CleanupStatus::Released,
                    reason: "all native proxy resources completed cleanup".into(),
                }
            };
            self.record_cleanup_transition(
                "proxy-runtime",
                ResourceKind::Proxy,
                &target,
                "join-proxy-tasks",
                &combined,
            );
            for result in results {
                self.record_cleanup(result);
            }
        }
        if self.deadline_expired(started, self.plan.deadlines.cleanup) {
            self.fail(
                Stage::Cleanup,
                "cleanup-deadline-exceeded",
                "cleanup operations returned after the total cleanup deadline",
            );
        }
        self.record_phase_end(
            "cleanup",
            self.plan.deadlines.cleanup,
            started,
            self.failures.len() == failures_before
                && !self.cleanup[cleanup_before..].iter().any(|result| {
                    !matches!(
                        result.status,
                        CleanupStatus::Released | CleanupStatus::NotNeeded
                    )
                }),
        );
    }

    fn record_cleanup(&mut self, result: CleanupResult) {
        if matches!(
            result.status,
            CleanupStatus::Failed | CleanupStatus::TimedOut
        ) {
            self.fail(
                Stage::Cleanup,
                "cleanup-incomplete",
                format!("{}: {}", result.resource, result.reason),
            );
        }
        self.emit(DeepCaptureEvent::Cleanup {
            sequence: 0,
            session_id: self.plan.session_id.clone(),
            result: result.clone(),
        });
        if let Some(writer) = self.cleanup_lifecycle.as_mut() {
            let status = match result.status {
                CleanupStatus::Released => "succeeded",
                CleanupStatus::NotNeeded => "not-needed",
                CleanupStatus::TimedOut => "timed-out",
                CleanupStatus::Failed => "failed",
            };
            if let Err(error) = writer.append(
                "cleanup.adapter-result",
                serde_json::json!({
                    "resource_id": result.resource,
                    "status": status,
                    "reason": result.reason,
                }),
            ) {
                self.fail(
                    Stage::Bundle,
                    "cleanup-lifecycle-write-failed",
                    error.to_string(),
                );
            }
        }
        self.cleanup.push(result);
    }

    fn record_resource(
        &mut self,
        resource_id: &str,
        kind: ResourceKind,
        target: &str,
        action: &str,
        state: ResourceState,
        detail: &str,
    ) -> bool {
        let transition = ResourceTransition::new(
            resource_id,
            kind,
            target,
            format!("session:{}", self.plan.session_id),
            action,
            state,
            detail,
        );
        let sequence = match self.resource_journal.as_mut() {
            Some(journal) => match journal.append(transition) {
                Ok(sequence) => sequence,
                Err(error) => {
                    self.fail(
                        Stage::Bundle,
                        "resource-journal-write-failed",
                        error.to_string(),
                    );
                    return false;
                }
            },
            None => {
                self.fail(
                    Stage::Bundle,
                    "resource-journal-unavailable",
                    "an external effect was attempted without a resource journal",
                );
                return false;
            }
        };
        if let Some(writer) = self.cleanup_lifecycle.as_mut() {
            let record_type = match state {
                ResourceState::Pending => "cleanup.obligation",
                ResourceState::Applied => "cleanup.acquired",
                ResourceState::CleanupPending => "cleanup.attempt",
                ResourceState::Released
                | ResourceState::Retained
                | ResourceState::Failed
                | ResourceState::TimedOut
                | ResourceState::NotApplied => "cleanup.result",
            };
            if let Err(error) = writer.append(
                record_type,
                serde_json::json!({
                    "journal_sequence": sequence,
                    "resource_id": resource_id,
                    "kind": kind.as_str(),
                    "target": target,
                    "action": action,
                    "state": state.as_str(),
                    "detail": detail,
                }),
            ) {
                self.fail(
                    Stage::Bundle,
                    "cleanup-lifecycle-write-failed",
                    error.to_string(),
                );
            }
        }
        true
    }

    fn record_cleanup_transition(
        &mut self,
        resource_id: &str,
        kind: ResourceKind,
        target: &str,
        action: &str,
        result: &CleanupResult,
    ) {
        let state = match result.status {
            CleanupStatus::Released | CleanupStatus::NotNeeded => ResourceState::Released,
            CleanupStatus::TimedOut => ResourceState::TimedOut,
            CleanupStatus::Failed => ResourceState::Failed,
        };
        self.record_resource(resource_id, kind, target, action, state, &result.reason);
    }

    fn prepare_lifecycle_authority(&mut self) {
        if self.resource_journal.is_none() {
            return;
        }
        let bundle_target = self.plan.bundle.display().to_string();
        self.record_resource(
            "bundle-evidence",
            ResourceKind::Artifact,
            &bundle_target,
            "retain-authorized-evidence",
            ResourceState::Pending,
            "artifact retention must follow this durable obligation",
        );
        if let Some(writer) = self.cleanup_lifecycle.as_mut() {
            if let Err(error) = writer.finish() {
                self.fail(
                    Stage::Bundle,
                    "cleanup-lifecycle-finish-failed",
                    error.to_string(),
                );
            }
        }
        if let Some(journal) = self.resource_journal.as_mut() {
            if let Err(error) = journal.finish() {
                self.fail(
                    Stage::Bundle,
                    "resource-journal-finish-failed",
                    error.to_string(),
                );
            }
        }
    }

    fn settle_lifecycle_authority(&mut self, publication_succeeded: bool) {
        let journal_path = self
            .resource_journal
            .take()
            .map(|journal| journal.path().to_path_buf());
        let cleanup_path = self
            .cleanup_lifecycle
            .take()
            .map(|writer| writer.path().to_path_buf());
        if let Some(path) = journal_path {
            match ResourceJournal::resume(&path) {
                Ok(journal) => self.resource_journal = Some(journal),
                Err(error) => self.fail(
                    Stage::Bundle,
                    "resource-journal-resume-failed",
                    error.to_string(),
                ),
            }
        }
        if let Some(path) = cleanup_path {
            match LifecycleWriter::resume(&path) {
                Ok(writer) => self.cleanup_lifecycle = Some(writer),
                Err(error) => self.fail(
                    Stage::Bundle,
                    "cleanup-lifecycle-resume-failed",
                    error.to_string(),
                ),
            }
        }
        let bundle_target = self.plan.bundle.display().to_string();
        self.record_resource(
            "bundle-evidence",
            ResourceKind::Artifact,
            &bundle_target,
            "retain-authorized-evidence",
            if publication_succeeded {
                ResourceState::Retained
            } else {
                ResourceState::Failed
            },
            if publication_succeeded {
                "bundle publication completed before retention was declared"
            } else {
                "bundle publication failed; retention was not declared"
            },
        );
        if let Some(writer) = self.cleanup_lifecycle.as_mut() {
            if let Err(error) = writer.finish() {
                self.fail(
                    Stage::Bundle,
                    "cleanup-lifecycle-finish-failed",
                    error.to_string(),
                );
            }
        }
        if let Some(journal) = self.resource_journal.as_mut() {
            if let Err(error) = journal.finish() {
                self.fail(
                    Stage::Bundle,
                    "resource-journal-finish-failed",
                    error.to_string(),
                );
            }
        }
    }

    fn seal_observation_window(&mut self) {
        if self.evidence_windows.observation_ended_at.is_none() {
            let ended_at = self.adapters.clock.wall_now();
            self.evidence_windows.observation_ended_at = Some(ended_at);
            if let Some(proxy) = self.proxy.as_mut() {
                proxy.end_observation_window(ended_at);
            }
        }
    }

    fn snapshot(&mut self) -> TerminalSnapshot {
        let outcome = if self.interrupted {
            SessionOutcome::Interrupted
        } else if self.failures.is_empty() {
            SessionOutcome::Complete
        } else if self.observations.is_empty() {
            SessionOutcome::Failed
        } else {
            SessionOutcome::Partial
        };
        TerminalSnapshot {
            session_id: self.plan.session_id.clone(),
            plan_id: self.plan.id.clone(),
            target: self.plan.target.clone(),
            mode: self.plan.mode,
            controlled: self.plan.controlled,
            artifacts: self.plan.artifacts,
            outcome,
            lifecycle_transitions: self.lifecycle_transitions.clone(),
            observations: self.observations.clone(),
            classification_records_lost: self.classification_records_lost,
            application_classification_summary: self.application_classification_summary.clone(),
            route_verification: self.route_verification.clone(),
            failures: self.failures.clone(),
            fact_writes: self.fact_writes.clone(),
            cleanup: self.cleanup.clone(),
            deadlines: self.plan.deadlines,
            finished_at: self.adapters.clock.wall_now(),
        }
    }

    fn record_phase(&mut self, timing: PhaseTiming) {
        if let Some(existing) = self
            .phase_timings
            .iter_mut()
            .find(|item| item.phase == timing.phase)
        {
            *existing = timing;
        } else {
            self.phase_timings.push(timing);
        }
    }

    fn record_phase_end(
        &mut self,
        phase: &'static str,
        budget: Duration,
        started: Duration,
        succeeded: bool,
    ) {
        let elapsed = self
            .adapters
            .clock
            .monotonic_elapsed()
            .saturating_sub(started);
        let status = if !succeeded || elapsed > budget {
            "failed"
        } else if self.cancellation.is_requested() {
            "interrupted"
        } else {
            "completed"
        };
        self.record_phase(PhaseTiming::ended(phase, budget, elapsed, status));
    }

    fn phase_timing(&self) -> Vec<PhaseTiming> {
        let defaults = [
            ("startup", self.plan.deadlines.launch),
            ("capture-preparation", CAPTURE_PREPARE_ALLOWANCE),
            ("acquisition", self.plan.deadlines.launch),
            ("observation", self.plan.deadlines.observation),
            ("capture-return", CAPTURE_RETURN_ALLOWANCE),
            ("owner-release", self.plan.deadlines.route_owner_release),
            ("proxy-shutdown", self.plan.deadlines.shutdown),
            ("cleanup", self.plan.deadlines.cleanup),
        ];
        defaults
            .into_iter()
            .map(|(phase, budget)| {
                self.phase_timings
                    .iter()
                    .find(|item| item.phase == phase)
                    .cloned()
                    .unwrap_or_else(|| PhaseTiming::not_started(phase, budget))
            })
            .collect()
    }

    fn write_bundle(&mut self, snapshot: &TerminalSnapshot) {
        let timing = self.phase_timing();
        self.adapters.artifacts.phase_timing(&timing);
        for result in self
            .adapters
            .artifacts
            .finalize(&self.plan.bundle, snapshot)
        {
            if let ArtifactStatus::Failed { code, detail } = &result.status {
                self.fail(Stage::Bundle, code.clone(), detail.clone());
            }
            self.artifacts.push(result);
        }
    }

    fn reconcile_bundle(&mut self, snapshot: &TerminalSnapshot) {
        for result in self
            .adapters
            .artifacts
            .reconcile(&self.plan.bundle, snapshot)
        {
            if let ArtifactStatus::Failed { code, detail } = &result.status {
                self.fail(Stage::Bundle, code.clone(), detail.clone());
            }
            self.artifacts.push(result);
        }
    }

    fn emit(&mut self, event: DeepCaptureEvent) {
        self.sequence += 1;
        let event = with_sequence(event, self.sequence);
        if let Err(error) = self.adapters.events.emit(&event) {
            self.event_failures.push(EventDeliveryFailure {
                sequence: self.sequence,
                code: error.code,
                detail: error.detail,
            });
        }
    }

    fn fail(&mut self, stage: Stage, code: impl Into<String>, detail: impl Into<String>) {
        self.failures.push(StageFailure::new(stage, code, detail));
    }

    fn required_reporting_failed(&self) -> bool {
        !self.event_failures.is_empty()
            || self.artifacts.iter().any(|artifact| {
                artifact.required && !matches!(artifact.status, ArtifactStatus::Written)
            })
    }

    fn remaining_budget(&mut self, started: Duration, total: Duration) -> Budget {
        let elapsed = self.adapters.clock.monotonic_elapsed();
        Budget::new(total.saturating_sub(elapsed.saturating_sub(started)))
    }

    fn deadline_expired(&mut self, started: Duration, total: Duration) -> bool {
        self.adapters
            .clock
            .monotonic_elapsed()
            .saturating_sub(started)
            > total
    }
}

impl Drop for DeepCaptureSession<'_> {
    fn drop(&mut self) {
        if matches!(
            self.state,
            LifecycleState::Running | LifecycleState::Observed
        ) {
            let _ = self.stop();
        }
        if matches!(
            self.state,
            LifecycleState::Stopped | LifecycleState::Finalizing
        ) {
            self.cleanup_resources();
        }
    }
}

fn validate_config(config: &SessionConfig) -> Result<(), PreflightRefusal> {
    validate_deadlines(config)?;
    if config.target.trim().is_empty() {
        return Err(PreflightRefusal::new(
            "target-empty",
            "target cannot be empty",
        ));
    }
    if config.mode == SessionMode::ReachabilityCalibration
        && (config.trust_ca || config.har || config.key_log)
    {
        return Err(PreflightRefusal::new(
            "reachability-tls-options",
            "reachability calibration cannot acquire trust or request TLS artifacts",
        ));
    }
    match (config.mode, config.calibration_protocol) {
        (SessionMode::Capture, None) => {}
        (SessionMode::ReachabilityCalibration, Some(CompatibilityProtocol::Routing)) => {}
        (SessionMode::TlsCalibration, Some(protocol))
            if protocol != CompatibilityProtocol::Routing
                && protocol != CompatibilityProtocol::NotApplicable => {}
        (SessionMode::Capture, Some(_)) => {
            return Err(PreflightRefusal::new(
                "calibration-protocol-unexpected",
                "ordinary Deep Capture cannot declare a calibration protocol",
            ));
        }
        _ => {
            return Err(PreflightRefusal::new(
                "calibration-protocol",
                "calibration requires one exact phase-appropriate protocol case",
            ));
        }
    }
    if config.mode != SessionMode::ReachabilityCalibration && !config.trust_ca {
        return Err(PreflightRefusal::new(
            "trust-not-authorized",
            "HTTPS inspection requires explicit CA trust authorization",
        ));
    }
    Ok(())
}

fn validate_deadlines(config: &SessionConfig) -> Result<(), PreflightRefusal> {
    let deadlines = config.deadlines;
    for (value, maximum, code, name) in [
        (
            deadlines.launch,
            MAX_MANAGED_LAUNCH_WAIT,
            "launch-bound",
            "launch",
        ),
        (
            deadlines.observation,
            MAX_ORDINARY_OBSERVATION,
            if config.mode == SessionMode::Capture {
                "ordinary-observation-bound"
            } else {
                "calibration-observation-bound"
            },
            "observation",
        ),
        (
            deadlines.route_owner_release,
            MAX_ROUTE_OWNER_RELEASE,
            "route-owner-release-bound",
            "route-owner release",
        ),
        (
            deadlines.shutdown,
            MAX_SHUTDOWN,
            "shutdown-bound",
            "shutdown",
        ),
        (deadlines.cleanup, MAX_CLEANUP, "cleanup-bound", "cleanup"),
    ] {
        if value.is_zero() || value > maximum {
            return Err(PreflightRefusal::new(
                code,
                format!(
                    "{name} deadline must be greater than zero and at most {} seconds",
                    maximum.as_secs()
                ),
            ));
        }
    }
    Ok(())
}

fn facts_from_observations(
    plan: &SessionPlan,
    observations: &[CompatibilityObservation],
    windows: &[EvidenceWindow],
) -> Vec<CompatibilityFact> {
    let calibration = match plan.mode {
        SessionMode::Capture => None,
        SessionMode::ReachabilityCalibration => Some(CalibrationPhase::Reachability),
        SessionMode::TlsCalibration => Some(CalibrationPhase::Tls),
    };
    policy::compatibility_fact_candidates_in_windows_with_effects(
        plan.target.launch_case.as_str(),
        observations,
        windows,
        plan.controlled,
        calibration,
        plan.calibration_protocol,
        &plan.routing.effects,
    )
    .into_iter()
    .map(|candidate| CompatibilityFact {
        kind: candidate.key.as_str().to_string(),
        value: candidate.value,
        evidence: candidate
            .final_owner_index
            .and_then(|index| observations.get(index))
            .and_then(|observation| observation.reason.clone())
            .unwrap_or_else(|| "scrubbed Deep Capture observation".into()),
        phase: candidate.phase,
        protocol: candidate.protocol,
        final_owner_index: candidate.final_owner_index,
    })
    .collect()
}

fn with_sequence(event: DeepCaptureEvent, sequence: u64) -> DeepCaptureEvent {
    match event {
        DeepCaptureEvent::Plan { plan, .. } => DeepCaptureEvent::Plan { sequence, plan },
        DeepCaptureEvent::ProxyStarted { session_id, .. } => DeepCaptureEvent::ProxyStarted {
            sequence,
            session_id,
        },
        DeepCaptureEvent::TrustAcquired { session_id, .. } => DeepCaptureEvent::TrustAcquired {
            sequence,
            session_id,
        },
        DeepCaptureEvent::LaunchStarted { session_id, .. } => DeepCaptureEvent::LaunchStarted {
            sequence,
            session_id,
        },
        DeepCaptureEvent::Started { session_id, .. } => DeepCaptureEvent::Started {
            sequence,
            session_id,
        },
        DeepCaptureEvent::Observation {
            session_id,
            observation,
            ..
        } => DeepCaptureEvent::Observation {
            sequence,
            session_id,
            observation,
        },
        DeepCaptureEvent::Cleanup {
            session_id, result, ..
        } => DeepCaptureEvent::Cleanup {
            sequence,
            session_id,
            result,
        },
        DeepCaptureEvent::Terminal { report, .. } => {
            DeepCaptureEvent::Terminal { sequence, report }
        }
        DeepCaptureEvent::Diagnostics {
            session_id,
            diagnostics,
            ..
        } => DeepCaptureEvent::Diagnostics {
            sequence,
            session_id,
            diagnostics,
        },
        DeepCaptureEvent::PhaseTiming {
            session_id, timing, ..
        } => DeepCaptureEvent::PhaseTiming {
            sequence,
            session_id,
            timing,
        },
    }
}
