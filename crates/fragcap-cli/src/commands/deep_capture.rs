// SPDX-License-Identifier: Apache-2.0

//! `deep-capture`: explicit scoped local proxy inspection for one stored target.
//!
//! The command maps arguments and presentation onto the library-owned native
//! session. Proxy protocol, trust identity, and lifecycle policy stay below this
//! boundary.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{IsTerminal, Read};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(test)]
use deep_capture_api::{
    calibration_outcome, observation_proves_final_client_ca_acceptance,
    terminal_calibration_outcome,
};
use deep_capture_api::{
    calibration_outcome_reason, CalibrationOutcome, CalibrationPhase, ClassificationSummary,
    CompatibilityObservation as Observation, Inspectability, ManifestOmissionReason,
};
use fragcap::deep_capture::api as deep_capture_api;
use fragcap::targets::{
    entry_windows_clients, resolve_id, resolve_positional, CaptureHistory,
    CompatibilityAddressFamily, CompatibilityCase, CompatibilityEvidenceSource, CompatibilityFact,
    CompatibilityFactKey, CompatibilityInspectionScope, CompatibilityLaunchCase,
    CompatibilityMiddlewareHandling, CompatibilityProtocol, CompatibilityRequestedInspectionScope,
    CompatibilityRouteIdentity, CompatibilityRoutingStrategy, HistoryComparison, Selection, Store,
    TargetEntry,
};
#[cfg(test)]
use fragcap::FlowId;
use fragcap::{
    CaptureStats, CapturedPacket, FlowKey, FlowRegistry, InterfaceDeclaration, InterfaceId,
    LinkType, Payload, PcapngWriter, Proto, RawPacket, Sink, StopReason, Timestamp,
};
use serde_json::{json, Value};
use subtle::ConstantTimeEq;

use crate::args::Direction;
use crate::cli::{
    CaptureArgs, ControlledTargetArgs, DeepCaptureArgs, DeepCaptureCalibrationArg,
    DeepCaptureCalibrationProtocolArg, DeepCaptureLaunchCaseArg, DeepCaptureProxyFamilyArg,
    InspectionScopeArg, LauncherProxyArg, OfflineArgs, ScopeArg,
};
use crate::commands::{capture, target_resolve};
use crate::emit::Emitter;
use crate::events::{rfc3339_utc, Event};
use crate::exit::{CliError, Exit};
use crate::paths;
use crate::session_ux;
use crate::DeepCaptureAuthorizationInput;

mod outcomes;
mod shutdown;

const CONTROLLED_TARGET_HANDLE: &str = "sample-target";
const CONTROLLED_TARGET_STABLE_ID: i64 = 75_000;
const PACKAGE_CONTROLLED_TARGET_HANDLE: &str = "package_certification";
const PACKAGE_CONTROLLED_TARGET_STABLE_ID: i64 = 7_056_203_534_889_944_332;
const CALIBRATION_LAUNCH_TIMEOUT: Duration = Duration::from_secs(30);
const CALIBRATION_OBSERVATION_TIMEOUT: Duration = Duration::from_secs(60);
const ROUTE_OWNER_RELEASE_TIMEOUT: Duration = Duration::from_secs(120);
const CALIBRATION_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);
const CALIBRATION_CLEANUP_TIMEOUT: Duration = Duration::from_secs(15);
const WARM_RESTART_POLL_INTERVAL: Duration = Duration::from_millis(250);
const SESSION_CA_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);
const PLAN_ID_PREFIX: &str = "plan-v1:";
static NEXT_SESSION_NONCE: AtomicU64 = AtomicU64::new(1);

fn calibration_phase(value: DeepCaptureCalibrationArg) -> CalibrationPhase {
    match value {
        DeepCaptureCalibrationArg::Reachability => CalibrationPhase::Reachability,
        DeepCaptureCalibrationArg::Tls => CalibrationPhase::Tls,
    }
}

fn calibration_protocol(value: DeepCaptureCalibrationProtocolArg) -> CompatibilityProtocol {
    match value {
        DeepCaptureCalibrationProtocolArg::Routing => CompatibilityProtocol::Routing,
        DeepCaptureCalibrationProtocolArg::Http1 => CompatibilityProtocol::Http1,
        DeepCaptureCalibrationProtocolArg::Https => CompatibilityProtocol::Https,
        DeepCaptureCalibrationProtocolArg::Http2 => CompatibilityProtocol::Http2,
        DeepCaptureCalibrationProtocolArg::Websocket => CompatibilityProtocol::WebSocket,
        DeepCaptureCalibrationProtocolArg::Sse => CompatibilityProtocol::Sse,
        DeepCaptureCalibrationProtocolArg::Grpc => CompatibilityProtocol::Grpc,
        DeepCaptureCalibrationProtocolArg::GenericTcp => CompatibilityProtocol::GenericTcp,
        DeepCaptureCalibrationProtocolArg::NonHttpTls => CompatibilityProtocol::NonHttpTls,
        DeepCaptureCalibrationProtocolArg::Socks5Tcp => CompatibilityProtocol::Socks5Tcp,
        DeepCaptureCalibrationProtocolArg::Socks5Udp => CompatibilityProtocol::Socks5Udp,
        DeepCaptureCalibrationProtocolArg::GenericUdp => CompatibilityProtocol::GenericUdp,
        DeepCaptureCalibrationProtocolArg::Quic => CompatibilityProtocol::Quic,
        DeepCaptureCalibrationProtocolArg::Http3 => CompatibilityProtocol::Http3,
    }
}

fn compatibility_address_family(value: DeepCaptureProxyFamilyArg) -> CompatibilityAddressFamily {
    match value {
        DeepCaptureProxyFamilyArg::Ipv4 => CompatibilityAddressFamily::Ipv4,
        DeepCaptureProxyFamilyArg::Ipv6 => CompatibilityAddressFamily::Ipv6,
    }
}

#[cfg(test)]
pub(crate) fn current_compatibility_case(
    launch_case: CompatibilityLaunchCase,
    family: DeepCaptureProxyFamilyArg,
    protocol: CompatibilityProtocol,
) -> CompatibilityCase {
    current_scoped_compatibility_case(
        launch_case,
        family,
        protocol,
        CompatibilityRequestedInspectionScope::LaunchChain,
        CompatibilityInspectionScope::LaunchChain,
        CompatibilityMiddlewareHandling::Inspected,
        "launch-chain-v2",
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn current_scoped_compatibility_case(
    launch_case: CompatibilityLaunchCase,
    family: DeepCaptureProxyFamilyArg,
    protocol: CompatibilityProtocol,
    requested_scope: CompatibilityRequestedInspectionScope,
    effective_scope: CompatibilityInspectionScope,
    middleware_handling: CompatibilityMiddlewareHandling,
    inspection_policy_id: &str,
) -> CompatibilityCase {
    CompatibilityCase {
        launch_case,
        proxy_backend: "fragcap-native".to_string(),
        proxy_backend_version: env!("CARGO_PKG_VERSION").to_string(),
        routing_strategy: CompatibilityRoutingStrategy::ChildEnvironment,
        route_identity: fragcap::targets::CompatibilityRouteIdentity::ChildEnvironmentV1,
        address_family: compatibility_address_family(family),
        protocol,
        fragcap_version: env!("CARGO_PKG_VERSION").to_string(),
        target_version: None,
        requested_scope,
        effective_scope,
        middleware_handling,
        inspection_policy_id: inspection_policy_id.to_string(),
    }
}

fn requested_compatibility_case(
    args: &DeepCaptureArgs,
    mut case: CompatibilityCase,
) -> CompatibilityCase {
    case.route_identity = planned_route_identity(args);
    case.routing_strategy = planned_compatibility_strategy(args);
    case
}

fn planned_compatibility_strategy(args: &DeepCaptureArgs) -> CompatibilityRoutingStrategy {
    if launcher_exposure(args) == deep_capture_api::LauncherProxyExposure::Native
        && effective_direct_route(args)
    {
        CompatibilityRoutingStrategy::DirectSocket
    } else {
        CompatibilityRoutingStrategy::ChildEnvironment
    }
}

fn compatibility_strategy_for_route(
    route: &deep_capture_api::RoutingPlan,
) -> CompatibilityRoutingStrategy {
    if route.effects.is_empty() && route.direct_socket.is_some() {
        CompatibilityRoutingStrategy::DirectSocket
    } else {
        CompatibilityRoutingStrategy::ChildEnvironment
    }
}

fn effective_direct_route(args: &DeepCaptureArgs) -> bool {
    args.direct_route || (!args.controlled_target && args.calibrate.is_none())
}

fn validate_proxy_bypass(args: &DeepCaptureArgs) -> Result<(), CliError> {
    if effective_direct_route(args) {
        deep_capture_api::BypassPolicy::validate_direct_inputs(&args.proxy_bypass)
    } else {
        deep_capture_api::BypassPolicy::validate_inputs(&args.proxy_bypass)
    }
    .map_err(cli_error_from_library_refusal)
}

fn launcher_exposure(args: &DeepCaptureArgs) -> deep_capture_api::LauncherProxyExposure {
    match args.launcher_proxy {
        Some(LauncherProxyArg::Native) => deep_capture_api::LauncherProxyExposure::Native,
        Some(LauncherProxyArg::SocksOnly) => deep_capture_api::LauncherProxyExposure::SocksOnly,
        Some(LauncherProxyArg::HttpAndSocks) => {
            deep_capture_api::LauncherProxyExposure::HttpAndSocks
        }
        None if args.inspect_scope == InspectionScopeArg::LaunchChain => {
            deep_capture_api::LauncherProxyExposure::SocksOnly
        }
        None if args.controlled_target && !effective_direct_route(args) => {
            deep_capture_api::LauncherProxyExposure::HttpAndSocks
        }
        None => deep_capture_api::LauncherProxyExposure::Native,
    }
}

fn planned_route_identity(args: &DeepCaptureArgs) -> CompatibilityRouteIdentity {
    match (launcher_exposure(args), effective_direct_route(args)) {
        (deep_capture_api::LauncherProxyExposure::Native, true) => {
            CompatibilityRouteIdentity::DirectSocketV1
        }
        (deep_capture_api::LauncherProxyExposure::SocksOnly, true) => {
            CompatibilityRouteIdentity::SocksOnlyDirectSocketV1
        }
        (deep_capture_api::LauncherProxyExposure::HttpAndSocks, true) => {
            CompatibilityRouteIdentity::ChildEnvironmentDirectSocketV1
        }
        (_, false) => CompatibilityRouteIdentity::ChildEnvironmentV1,
    }
}

fn direct_route_component_directory() -> Result<PathBuf, CliError> {
    std::env::current_exe()
        .map_err(|error| {
            CliError::failure(format!("cannot locate direct-route executable: {error}"))
        })?
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| CliError::failure("direct-route executable has no parent directory"))
}

fn selected_routing_adapter(
    args: &DeepCaptureArgs,
    observations: deep_capture_api::NativeObservationContext,
    bundle: &Path,
) -> Result<Box<dyn deep_capture_api::RoutingAdapter>, CliError> {
    if effective_direct_route(args) {
        #[cfg(all(windows, feature = "direct-route"))]
        {
            return Ok(Box::new(
                fragcap::deep_capture::NativeDirectRouting::new(
                    direct_route_component_directory()?,
                    observations,
                )
                .with_route_path(bundle.join("route.jsonl")),
            ));
        }
        #[cfg(not(all(windows, feature = "direct-route")))]
        {
            let _ = observations;
            let _ = bundle;
            return Err(CliError::usage(
                "direct route requires a Windows build with the direct-route feature",
            ));
        }
    }
    let _ = observations;
    let _ = bundle;
    Ok(Box::new(deep_capture_api::ChildEnvironmentRouting))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ResolvedCliInspectionScope {
    pub(crate) requested: CompatibilityRequestedInspectionScope,
    pub(crate) effective: CompatibilityInspectionScope,
    pub(crate) middleware_handling: CompatibilityMiddlewareHandling,
    pub(crate) policy_id: &'static str,
    pub(crate) recommendation_source: &'static str,
}

pub(crate) fn compatibility_requested_scope(
    value: InspectionScopeArg,
) -> CompatibilityRequestedInspectionScope {
    match value {
        InspectionScopeArg::Auto => CompatibilityRequestedInspectionScope::Auto,
        InspectionScopeArg::Game => CompatibilityRequestedInspectionScope::ExactGame,
        InspectionScopeArg::LaunchChain => CompatibilityRequestedInspectionScope::LaunchChain,
    }
}

pub(crate) fn resolve_cli_inspection_scope(
    value: InspectionScopeArg,
) -> ResolvedCliInspectionScope {
    let requested = compatibility_requested_scope(value);
    let (effective, recommendation_source) = match requested {
        CompatibilityRequestedInspectionScope::ExactGame => {
            (CompatibilityInspectionScope::ExactGame, "explicit")
        }
        CompatibilityRequestedInspectionScope::LaunchChain => {
            (CompatibilityInspectionScope::LaunchChain, "explicit")
        }
        CompatibilityRequestedInspectionScope::Auto => {
            (CompatibilityInspectionScope::ExactGame, "default")
        }
    };
    ResolvedCliInspectionScope {
        requested,
        effective,
        middleware_handling: match effective {
            CompatibilityInspectionScope::ExactGame => CompatibilityMiddlewareHandling::BlindRelay,
            CompatibilityInspectionScope::LaunchChain => CompatibilityMiddlewareHandling::Inspected,
        },
        policy_id: match effective {
            CompatibilityInspectionScope::ExactGame => "exact-game-v2",
            CompatibilityInspectionScope::LaunchChain => "launch-chain-v2",
        },
        recommendation_source,
    }
}

pub(crate) fn library_launch_case(value: CompatibilityLaunchCase) -> deep_capture_api::LaunchCase {
    use deep_capture_api::LaunchCase;
    match value {
        CompatibilityLaunchCase::SteamProtocolWarm => LaunchCase::SteamProtocolWarm,
        CompatibilityLaunchCase::SteamProtocolCold => LaunchCase::SteamProtocolCold,
        CompatibilityLaunchCase::DirectExeWarm => LaunchCase::DirectExeWarm,
        CompatibilityLaunchCase::DirectExeCold => LaunchCase::DirectExeCold,
        CompatibilityLaunchCase::PublisherLauncher => LaunchCase::PublisherLauncher,
        CompatibilityLaunchCase::PublisherLauncherWarm => LaunchCase::PublisherLauncherWarm,
        CompatibilityLaunchCase::PublisherLauncherGameStartCleanWarm => {
            LaunchCase::PublisherLauncherGameStartCleanWarm
        }
        CompatibilityLaunchCase::PublisherLauncherCold => LaunchCase::PublisherLauncherCold,
    }
}

impl From<DeepCaptureLaunchCaseArg> for CompatibilityLaunchCase {
    fn from(value: DeepCaptureLaunchCaseArg) -> Self {
        match value {
            DeepCaptureLaunchCaseArg::SteamProtocolWarm => Self::SteamProtocolWarm,
            DeepCaptureLaunchCaseArg::SteamProtocolCold => Self::SteamProtocolCold,
            DeepCaptureLaunchCaseArg::DirectExeWarm => Self::DirectExeWarm,
            DeepCaptureLaunchCaseArg::DirectExeCold => Self::DirectExeCold,
            DeepCaptureLaunchCaseArg::PublisherLauncher => Self::PublisherLauncher,
            DeepCaptureLaunchCaseArg::PublisherLauncherWarm => Self::PublisherLauncherWarm,
            DeepCaptureLaunchCaseArg::PublisherLauncherGameStartCleanWarm => {
                Self::PublisherLauncherGameStartCleanWarm
            }
            DeepCaptureLaunchCaseArg::PublisherLauncherCold => Self::PublisherLauncherCold,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct AuthorizationTargetAuthority {
    row_id: Option<i64>,
    stable_id: i64,
    handle: String,
    name: String,
    anchor: Option<String>,
    install_root: Option<String>,
    launch_entries: Option<Value>,
    launch_case: CompatibilityLaunchCase,
    resolved_launch: Value,
    inspection_scope: ResolvedCliInspectionScope,
}

impl AuthorizationTargetAuthority {
    fn from_target(
        target: &TargetEntry,
        launch_case: CompatibilityLaunchCase,
        inspection_scope: ResolvedCliInspectionScope,
    ) -> Self {
        Self {
            row_id: target.id,
            stable_id: target.stable_id,
            handle: target.handle.clone(),
            name: target.name.clone(),
            anchor: target.anchor.clone(),
            install_root: target.install_root.clone(),
            launch_entries: target.launch_entries.clone(),
            launch_case,
            resolved_launch: Value::Null,
            inspection_scope,
        }
    }

    fn canonical_value(&self) -> Value {
        json!({
            "anchor": self.anchor,
            "handle": self.handle,
            "install_root": self.install_root,
            "launch_case": self.launch_case.as_str(),
            "launch_entries": self.launch_entries,
            "name": self.name,
            "resolved_launch": self.resolved_launch,
            "row_id": self.row_id,
            "stable_id": self.stable_id,
            "inspection": {
                "requested_scope": self.inspection_scope.requested.as_str(),
                "effective_scope": self.inspection_scope.effective.as_str(),
                "middleware_handling": self.inspection_scope.middleware_handling.as_str(),
                "policy_id": self.inspection_scope.policy_id,
                "recommendation_source": self.inspection_scope.recommendation_source,
            },
        })
    }
}

#[derive(Clone, Debug)]
struct AuthorizationPlan {
    id: String,
    canonical: Value,
    canonical_json: String,
    target_authority: AuthorizationTargetAuthority,
    authority_expires: SystemTime,
    route_selection: Option<AuthorizedRouteSelection>,
}

#[derive(Clone, Debug)]
struct AuthorizedRouteSelection {
    exposure: deep_capture_api::LauncherProxyExposure,
    direct_socket: bool,
    bypass_inputs: Vec<String>,
    target_id: i64,
}

#[derive(Clone, Debug)]
pub(crate) struct InheritedRetryAuthorization {
    predecessor_plan_id: String,
    target_authority: AuthorizationTargetAuthority,
}

impl AuthorizationPlan {
    fn new(
        canonical: Value,
        target_authority: AuthorizationTargetAuthority,
        authority_expires: SystemTime,
    ) -> Self {
        let canonical_json = serde_json::to_string(&canonical)
            .expect("the authorization plan contains only serializable values");
        let digest = blake3::hash(canonical_json.as_bytes()).to_hex();
        Self {
            id: format!("{PLAN_ID_PREFIX}{digest}"),
            canonical,
            canonical_json,
            target_authority,
            authority_expires,
            route_selection: None,
        }
    }

    fn with_route_selection(mut self, selection: AuthorizedRouteSelection) -> Self {
        self.route_selection = Some(selection);
        self
    }

    fn validate_prepared_route(
        &self,
        plan: &deep_capture_api::SessionPlan,
    ) -> Result<(), CliError> {
        let selection = self.route_selection.as_ref().ok_or_else(|| {
            CliError::usage(
                "the authorization plan omitted its route selection; no effects were applied",
            )
        })?;
        if plan.target.id != selection.target_id {
            return Err(CliError::usage(
                "the prepared route target differs from authorization; no effects were applied",
            ));
        }
        let expected = deep_capture_api::RoutingPlan::selected(
            plan.endpoint,
            &selection.bypass_inputs,
            &plan.target,
            selection.exposure,
            selection.direct_socket,
        )
        .map_err(cli_error_from_library_refusal)?;
        if plan.routing != expected {
            return Err(CliError::usage(
                "the prepared route effects differ from authorization; no effects were applied",
            ));
        }
        Ok(())
    }

    fn emit(&self, emitter: &mut Emitter) -> Result<(), CliError> {
        emitter
            .event_checked(&Event::DeepCaptureAuthorizationPlan {
                plan_id: self.id.clone(),
                canonical_json: self.canonical_json.clone(),
            })
            .map_err(|error| {
                CliError::usage(format!(
                    "could not write the Deep Capture authorization plan: {error}"
                ))
            })?;
        let rendered = serde_json::to_string_pretty(&self.canonical)
            .expect("the authorization plan contains only serializable values");
        let proxy = &self.canonical["proxy"];
        let exclusions = if proxy["direct_socket"]["bypass"].is_object() {
            proxy["normalized_bypass_rules"]
                .as_array()
                .filter(|rules| !rules.is_empty())
                .map(|rules| {
                    let destinations = rules.iter().filter_map(Value::as_str).collect::<Vec<_>>();
                    format!(
                        "Final-client traffic matching {} stays on its original route without proxy inspection.\n",
                        destinations.join(", ")
                    )
                })
                .unwrap_or_default()
        } else {
            String::new()
        };
        emitter
            .required_human_checked(&format!(
                "{}{exclusions}Deep Capture authorization plan\n{}{}\n",
                session_ux::authorization_summary(
                    &self.canonical,
                    crate::display::selected_stderr_width(std::io::stderr().is_terminal()),
                ),
                crate::display::render_fields(
                    2,
                    &[("plan id:".into(), self.id.clone())],
                    usize::MAX
                ),
                rendered
            ))
            .map_err(|error| {
                CliError::usage(format!(
                    "could not write the Deep Capture authorization plan: {error}"
                ))
            })
    }

    fn inherited_retry_authorization(&self) -> InheritedRetryAuthorization {
        InheritedRetryAuthorization {
            predecessor_plan_id: self.id.clone(),
            target_authority: self.target_authority.clone(),
        }
    }
}

fn authorization_answer_is_exact(response: &[u8], expected: &str) -> bool {
    let Some(candidate) = response.strip_suffix(b"\n") else {
        return false;
    };
    candidate.len() == expected.len() && candidate.ct_eq(expected.as_bytes()).unwrap_u8().eq(&1)
}

fn authorization_outcome(
    emitter: &mut Emitter,
    plan: &AuthorizationPlan,
    status: &str,
    reason: &str,
) -> Result<(), CliError> {
    emitter
        .event_checked(&Event::DeepCaptureAuthorization {
            plan_id: plan.id.clone(),
            status: status.to_string(),
            reason: reason.to_string(),
        })
        .and_then(|()| {
            emitter.required_human_checked(&format!(
                "Deep Capture authorization: {status} ({reason})\n"
            ))
        })
        .map_err(|error| {
            CliError::usage(format!(
                "could not write the Deep Capture authorization outcome: {error}"
            ))
        })
}

fn interrupted_authorization_requested(
    emitter: &mut Emitter,
    plan: &AuthorizationPlan,
) -> Result<bool, CliError> {
    if crate::orchestrator::INTERRUPT.load(Ordering::Relaxed) {
        authorization_outcome(
            emitter,
            plan,
            "interrupted",
            "interrupt requested before authorization completed",
        )?;
        Ok(true)
    } else {
        Ok(false)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AuthorizationDecision {
    Authorized,
    Declined,
    Interrupted,
}

fn emit_interrupted_authorization(
    emitter: &mut Emitter,
    plan: &AuthorizationPlan,
) -> Result<AuthorizationDecision, CliError> {
    authorization_outcome(
        emitter,
        plan,
        "interrupted",
        "authorization input was interrupted before completion",
    )?;
    Ok(AuthorizationDecision::Interrupted)
}

fn authorize_plan(
    args: &DeepCaptureArgs,
    authorization: &mut dyn DeepCaptureAuthorizationInput,
    emitter: &mut Emitter,
    plan: &AuthorizationPlan,
) -> Result<AuthorizationDecision, CliError> {
    plan.emit(emitter)?;
    if interrupted_authorization_requested(emitter, plan)? {
        return Ok(AuthorizationDecision::Interrupted);
    }
    if args.authorize_stdin {
        emitter.flush().map_err(|error| {
            CliError::usage(format!(
                "could not flush the authorization plan before input: {error}"
            ))
        })?;
        let response = match authorization.read_response(&plan.id, true) {
            Ok(response) => response,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {
                return emit_interrupted_authorization(emitter, plan);
            }
            Err(error) => {
                authorization_outcome(emitter, plan, "invalid", "authorization input failed")?;
                return Err(CliError::usage(format!(
                    "could not read exact plan authorization: {error}"
                )));
            }
        };
        if interrupted_authorization_requested(emitter, plan)? {
            return Ok(AuthorizationDecision::Interrupted);
        }
        if authorization_answer_is_exact(&response, &plan.id) {
            return Ok(AuthorizationDecision::Authorized);
        }
        let status = if response.is_empty() {
            "closed"
        } else {
            "invalid"
        };
        authorization_outcome(
            emitter,
            plan,
            status,
            "exact current plan identifier was not supplied",
        )?;
        return Err(CliError::usage(
            "Deep Capture authorization did not match the exact current plan identifier; no effects were applied",
        ));
    }

    emitter
        .required_human_checked(&format!("Authorize exact plan {}? [y/N] ", plan.id))
        .map_err(|error| {
            CliError::usage(format!(
                "could not write the Deep Capture authorization prompt: {error}"
            ))
        })?;
    emitter.flush().map_err(|error| {
        CliError::usage(format!(
            "could not flush the authorization plan before input: {error}"
        ))
    })?;
    let response = match authorization.read_response(&plan.id, false) {
        Ok(response) => response,
        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {
            return emit_interrupted_authorization(emitter, plan);
        }
        Err(error) => {
            authorization_outcome(emitter, plan, "invalid", "authorization input failed")?;
            return Err(CliError::usage(format!(
                "could not read plan authorization: {error}"
            )));
        }
    };
    if interrupted_authorization_requested(emitter, plan)? {
        return Ok(AuthorizationDecision::Interrupted);
    }
    if response.is_empty() {
        authorization_outcome(emitter, plan, "closed", "authorization input closed")?;
        return Ok(AuthorizationDecision::Declined);
    }
    let Some(answer) = complete_authorization_line(&response) else {
        authorization_outcome(
            emitter,
            plan,
            "closed",
            "authorization input closed before a complete line",
        )?;
        return Ok(AuthorizationDecision::Declined);
    };
    if calibration_answer_is_affirmative(answer) {
        Ok(AuthorizationDecision::Authorized)
    } else {
        authorization_outcome(emitter, plan, "declined", "operator declined exact plan")?;
        Ok(AuthorizationDecision::Declined)
    }
}

fn authorization_authority_is_current(expires: SystemTime, now: SystemTime) -> bool {
    now < expires
}

fn complete_authorization_line(response: &[u8]) -> Option<&str> {
    std::str::from_utf8(response.strip_suffix(b"\n")?).ok()
}

#[derive(Clone, Copy, Debug)]
struct CalibrationDeadlines {
    launch: Duration,
    observation: Duration,
    route_owner_release: Duration,
    shutdown: Duration,
    cleanup: Duration,
}

impl CalibrationDeadlines {
    fn from_args(args: &DeepCaptureArgs) -> Self {
        Self {
            launch: args.wait.unwrap_or(CALIBRATION_LAUNCH_TIMEOUT),
            observation: args.duration.unwrap_or(CALIBRATION_OBSERVATION_TIMEOUT),
            route_owner_release: ROUTE_OWNER_RELEASE_TIMEOUT,
            shutdown: CALIBRATION_SHUTDOWN_TIMEOUT,
            cleanup: CALIBRATION_CLEANUP_TIMEOUT,
        }
    }

    fn for_launch_case(
        mut self,
        args: &DeepCaptureArgs,
        launch_case: CompatibilityLaunchCase,
    ) -> Self {
        let multi_stage = matches!(
            launch_case,
            CompatibilityLaunchCase::SteamProtocolCold
                | CompatibilityLaunchCase::SteamProtocolWarm
                | CompatibilityLaunchCase::PublisherLauncher
                | CompatibilityLaunchCase::PublisherLauncherCold
                | CompatibilityLaunchCase::PublisherLauncherWarm
                | CompatibilityLaunchCase::PublisherLauncherGameStartCleanWarm
        );
        if multi_stage {
            self.launch = args.wait.unwrap_or(Duration::from_secs(180));
            self.observation = args.duration.unwrap_or(Duration::from_secs(120));
        }
        self
    }

    fn seconds(duration: Duration) -> u64 {
        u64::try_from(duration.as_millis().saturating_add(999) / 1_000).unwrap_or(u64::MAX)
    }

    fn milliseconds(duration: Duration) -> u64 {
        u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
    }

    fn capture_attempt_ceiling(self) -> Duration {
        self.launch
            .saturating_add(self.observation)
            .saturating_add(fragcap::deep_capture::CAPTURE_PREPARE_ALLOWANCE)
            .saturating_add(fragcap::deep_capture::CAPTURE_RETURN_ALLOWANCE)
    }

    fn total_attempt_ceiling(self) -> Duration {
        self.launch
            .saturating_add(self.capture_attempt_ceiling())
            .saturating_add(self.route_owner_release)
            .saturating_add(self.shutdown)
            .saturating_add(self.cleanup)
    }
}

fn validate_requested_deadlines(args: &DeepCaptureArgs) -> Result<(), CliError> {
    if args.duration.is_some_and(|duration| {
        duration.is_zero() || duration > fragcap::deep_capture::MAX_ORDINARY_OBSERVATION
    }) {
        return Err(CliError::usage(
            "Deep Capture --duration must be greater than zero and at most 10m; no session effects were applied",
        ));
    }
    if args
        .wait
        .is_some_and(|wait| wait.is_zero() || wait > fragcap::deep_capture::MAX_MANAGED_LAUNCH_WAIT)
    {
        return Err(CliError::usage(
            "Deep Capture --wait must be greater than zero and at most 5m; no session effects were applied",
        ));
    }
    Ok(())
}

fn calibration_answer_is_affirmative(answer: &str) -> bool {
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

fn confirm_warm_restart(emitter: &mut Emitter, prompt: &str) -> Result<bool, CliError> {
    if emitter.is_json() {
        return Err(CliError::usage(
            "JSON warm restart is unavailable because the operator-close step requires a terminal",
        ));
    }
    if !std::io::stdin().is_terminal() {
        return Err(CliError::usage("warm restart requires interactive input"));
    }
    emitter.required_human(prompt);
    emitter
        .flush()
        .map_err(|error| CliError::usage(format!("could not flush warm restart plan: {error}")))?;
    let stdin = std::io::stdin();
    read_warm_restart_answer(&mut stdin.lock())
}

fn read_warm_restart_answer(input: &mut dyn std::io::BufRead) -> Result<bool, CliError> {
    let mut answer = String::new();
    match input.read_line(&mut answer) {
        Ok(0) => Err(CliError::failure(
            "warm restart confirmation input closed before an answer",
        )),
        Err(error) => Err(CliError::failure(format!(
            "could not read warm restart confirmation: {error}"
        ))),
        Ok(_) => Ok(calibration_answer_is_affirmative(&answer)),
    }
}

#[derive(Clone, Debug)]
struct WarmRestartContext {
    target: String,
    authority: WarmRestartAuthority,
    plan: fragcap::deep_capture::WarmRestartPlan,
}

#[derive(Clone, Debug, PartialEq)]
struct WarmRestartAuthority {
    stable_id: i64,
    anchor: Option<String>,
    install_root: Option<String>,
    launch_entries: Option<serde_json::Value>,
}

impl WarmRestartAuthority {
    fn from_target(target: &TargetEntry) -> Self {
        Self {
            stable_id: target.stable_id,
            anchor: target.anchor.clone(),
            install_root: target.install_root.clone(),
            launch_entries: target.launch_entries.clone(),
        }
    }
}

fn steam_restart_images(target: &TargetEntry) -> Vec<String> {
    platform_restart_images(entry_windows_clients(target))
}

fn platform_restart_images(client_images: Vec<String>) -> Vec<String> {
    let mut images = Vec::with_capacity(client_images.len() + 1);
    images.push("steam.exe".to_string());
    images.extend(client_images);
    images
}

fn warm_restart_images(
    target: &TargetEntry,
    launch_case: CompatibilityLaunchCase,
) -> Result<Vec<String>, CliError> {
    match launch_case {
        CompatibilityLaunchCase::SteamProtocolWarm => Ok(steam_restart_images(target)),
        CompatibilityLaunchCase::DirectExeWarm => Ok(entry_windows_clients(target)),
        CompatibilityLaunchCase::PublisherLauncherWarm
        | CompatibilityLaunchCase::PublisherLauncherGameStartCleanWarm => {
            match capture::resolve_association(target)? {
                capture::Association::Stored {
                    launch: fragcap::managed_launch::ManagedLaunch::Publisher(publisher),
                    ..
                } => Ok(publisher
                    .stages()
                    .iter()
                    .map(|stage| stage.image_name().to_string_lossy().into_owned())
                    .collect()),
                _ => Err(CliError::failure(
                    "warm publisher state did not reprepare as a publisher chain",
                )),
            }
        }
        _ => Ok(Vec::new()),
    }
}

fn emit_restart_outcome(
    emitter: &mut Emitter,
    context: &WarmRestartContext,
    stage: &str,
    status: &str,
    cold_case: Option<deep_capture_api::LaunchCase>,
    reason: &str,
) {
    emitter.event(&Event::DeepCaptureRestart {
        target: context.target.clone(),
        stage: stage.to_string(),
        status: status.to_string(),
        warm_case: context.plan.warm_case().as_str().to_string(),
        cold_case: cold_case.map(|case| case.as_str().to_string()),
        reason: reason.to_string(),
    });
}

fn warm_restart_interrupted(interrupt: &AtomicBool) -> bool {
    interrupt.load(Ordering::Relaxed)
}

fn run_warm_restart(
    args: &DeepCaptureArgs,
    store: &Store,
    emitter: &mut Emitter,
) -> Result<Option<WarmRestartContext>, CliError> {
    if !args.restart_warm {
        return Ok(None);
    }
    let target = resolve_target(store, args)?;
    let observed = launch_case(&target)?;
    let images = warm_restart_images(&target, observed)?;
    if images.is_empty() {
        emitter.progress("warm restart was requested, but the selected target is already cold");
        return Ok(None);
    }
    let plan = fragcap::deep_capture::WarmRestartPlan::new(
        library_launch_case(observed),
        images,
        args.wait,
    )
    .map_err(|error| CliError::usage(error.to_string()))?;
    let context = WarmRestartContext {
        target: target.handle.clone(),
        authority: WarmRestartAuthority::from_target(&target),
        plan,
    };
    emitter.event(&Event::DeepCaptureRestartPlan {
        target: context.target.clone(),
        warm_case: context.plan.warm_case().as_str().to_string(),
        images: context.plan.images().to_vec(),
        deadline_secs: CalibrationDeadlines::seconds(context.plan.deadline()),
    });
    let fields = vec![
        ("target:".into(), context.target.clone()),
        (
            "observed case:".into(),
            context.plan.warm_case().as_str().into(),
        ),
        ("declared images:".into(), context.plan.images().join(", ")),
        (
            "identity:".into(),
            "image-name observation only; ownership is not proven".into(),
        ),
        (
            "deadline:".into(),
            format!(
                "{}s",
                CalibrationDeadlines::seconds(context.plan.deadline())
            ),
        ),
        (
            "action:".into(),
            "close the application through its normal Exit or Quit control".into(),
        ),
        (
            "process control:".into(),
            "none; fragcap will never force kill or signal it".into(),
        ),
    ];
    emitter.required_human(&format!(
        "Warm-to-cold restart plan\n{}",
        crate::display::render_fields(2, &fields, usize::MAX)
    ));
    crate::orchestrator::install_interrupt_handler();
    if !confirm_warm_restart(
        emitter,
        "Wait while you close the application normally? [y/N] ",
    )? {
        if warm_restart_interrupted(&crate::orchestrator::INTERRUPT) {
            emit_restart_outcome(
                emitter,
                &context,
                "wait-authorization",
                "interrupted",
                None,
                "the operator interrupted warm restart; no effects were applied",
            );
            return Err(CliError::failure(
                "warm restart was interrupted; no effects were applied",
            ));
        }
        emit_restart_outcome(
            emitter,
            &context,
            "wait-authorization",
            "declined",
            None,
            "operator declined the close-and-retry wait; no effects were applied",
        );
        return Err(CliError::usage(
            "warm restart was declined; no effects were applied",
        ));
    }
    emit_restart_outcome(
        emitter,
        &context,
        "waiting",
        "active",
        None,
        "operator authorized bounded observation while performing normal shutdown",
    );
    emitter.progress("Waiting for every declared image to become absent...");
    let started = Instant::now();
    loop {
        if warm_restart_interrupted(&crate::orchestrator::INTERRUPT) {
            emit_restart_outcome(
                emitter,
                &context,
                "waiting",
                "interrupted",
                None,
                "the operator interrupted the bounded wait; no effects were applied",
            );
            return Err(CliError::failure(
                "warm restart was interrupted; no effects were applied",
            ));
        }
        let present = match process_images_running(context.plan.images()) {
            Ok(present) => present,
            Err(error) => {
                emit_restart_outcome(
                    emitter,
                    &context,
                    "waiting",
                    "inventory-failed",
                    None,
                    "the process image snapshot could not be read",
                );
                return Err(error);
            }
        };
        if context.plan.snapshot_is_cold(&present) {
            break;
        }
        if started.elapsed() >= context.plan.deadline() {
            emit_restart_outcome(
                emitter,
                &context,
                "waiting",
                "timeout",
                None,
                "one or more declared images remained present at the deadline",
            );
            return Err(CliError::failure(format!(
                "warm restart timed out after {} seconds; fragcap did not stop any process",
                CalibrationDeadlines::seconds(context.plan.deadline())
            )));
        }
        std::thread::sleep(
            WARM_RESTART_POLL_INTERVAL
                .min(context.plan.deadline().saturating_sub(started.elapsed())),
        );
    }
    let refreshed = match resolve_target(store, args) {
        Ok(target) => target,
        Err(error) => {
            emit_restart_outcome(
                emitter,
                &context,
                "reprepare",
                "target-resolution-failed",
                None,
                "the selected target could not be resolved again after shutdown",
            );
            return Err(CliError::usage(format!(
                "warm restart reached an observed cold state, but target re-resolution failed: {error}"
            )));
        }
    };
    if WarmRestartAuthority::from_target(&refreshed) != context.authority {
        emit_restart_outcome(
            emitter,
            &context,
            "reprepare",
            "changed-target",
            None,
            "the selected target's launch authority changed after shutdown",
        );
        return Err(CliError::usage(
            "the selected target launch declaration changed during warm restart; no effects were applied",
        ));
    }
    let cold = match launch_case(&refreshed) {
        Ok(case) => library_launch_case(case),
        Err(error) => {
            emit_restart_outcome(
                emitter,
                &context,
                "reprepare",
                "launch-preparation-failed",
                None,
                "current launch facts could not be prepared after shutdown",
            );
            return Err(error);
        }
    };
    if cold != context.plan.cold_case() {
        emit_restart_outcome(
            emitter,
            &context,
            "reprepare",
            "not-cold",
            Some(cold),
            "fresh launch-state resolution did not produce the corresponding cold case",
        );
        return Err(CliError::usage(format!(
            "warm restart did not produce the expected {} state; observed {}",
            context.plan.cold_case().as_str(),
            cold.as_str()
        )));
    }
    Ok(Some(context))
}

struct LibraryTargetAdapter<'a, 'e, 'w> {
    args: &'a DeepCaptureArgs,
    store: Rc<RefCell<Store>>,
    authorized: AuthorizationTargetAuthority,
    bundle: PathBuf,
    deadlines: CalibrationDeadlines,
    emitter: Rc<RefCell<&'e mut Emitter<'w>>>,
    prepared_capture: Rc<RefCell<Option<(CaptureArgs, capture::PreparedCapture)>>>,
    selected: Rc<RefCell<Option<TargetEntry>>>,
    selected_launch_case: Rc<RefCell<Option<CompatibilityLaunchCase>>>,
}

fn require_authorized_target(
    authorized: &AuthorizationTargetAuthority,
    current: &AuthorizationTargetAuthority,
) -> Result<(), deep_capture_api::PreflightRefusal> {
    if current == authorized {
        Ok(())
    } else {
        Err(deep_capture_api::PreflightRefusal::new(
            "authorization-target-drift",
            "facade preflight resolved a different target launch authority than the reviewed plan",
        ))
    }
}

fn stored_target_authority_matches(
    authorized: &AuthorizationTargetAuthority,
    current: &AuthorizationTargetAuthority,
) -> bool {
    let mut current = current.clone();
    current.resolved_launch = authorized.resolved_launch.clone();
    &current == authorized
}

fn inherited_retry_target_matches(
    predecessor: &AuthorizationTargetAuthority,
    successor: &AuthorizationTargetAuthority,
) -> bool {
    if predecessor.inspection_scope.effective != CompatibilityInspectionScope::LaunchChain
        || successor.inspection_scope.requested != CompatibilityRequestedInspectionScope::ExactGame
        || successor.inspection_scope.effective != CompatibilityInspectionScope::ExactGame
    {
        return false;
    }
    let mut successor = successor.clone();
    successor.inspection_scope = predecessor.inspection_scope;
    &successor == predecessor
}

impl deep_capture_api::TargetResolver for LibraryTargetAdapter<'_, '_, '_> {
    fn resolve(
        &mut self,
        _config: &deep_capture_api::SessionConfig,
    ) -> Result<deep_capture_api::PreparedTarget, deep_capture_api::PreflightRefusal> {
        let target = resolve_target(&self.store.borrow(), self.args)
            .map_err(|error| library_refusal("target-resolution", error))?;
        let id = target.id.ok_or_else(|| {
            deep_capture_api::PreflightRefusal::new(
                "target-id-missing",
                "resolved target has no local row id",
            )
        })?;
        let launch_case = selected_launch_case(&target, self.args)
            .map_err(|error| library_refusal("launch-case", error))?;
        let mut current_authority = AuthorizationTargetAuthority::from_target(
            &target,
            launch_case,
            self.authorized.inspection_scope,
        );
        if self.args.controlled_target {
            current_authority.resolved_launch = controlled_launch_authority();
        } else {
            let (capture_args, prepared, authority) = prepare_capture_authority(
                self.args,
                &target,
                &self.bundle,
                self.deadlines,
                launch_case,
                &mut self.emitter.borrow_mut(),
            )
            .map_err(|error| library_refusal("capture-authority", error))?;
            current_authority.resolved_launch = authority;
            *self.prepared_capture.borrow_mut() = Some((capture_args, prepared));
        }
        require_authorized_target(&self.authorized, &current_authority)?;
        *self.selected_launch_case.borrow_mut() = Some(launch_case);
        let prepared = deep_capture_api::PreparedTarget {
            id,
            handle: target.handle.clone(),
            launch_case: library_launch_case(launch_case),
        };
        *self.selected.borrow_mut() = Some(target);
        Ok(prepared)
    }

    fn validate_compatibility(
        &mut self,
        target: &deep_capture_api::PreparedTarget,
        config: &deep_capture_api::SessionConfig,
    ) -> Result<(), deep_capture_api::PreflightRefusal> {
        let facts = self
            .store
            .borrow()
            .compatibility_facts_for_target(target.id)
            .map_err(|error| {
                deep_capture_api::PreflightRefusal::new("compatibility-read", error.to_string())
            })?;
        if self.args.controlled_target {
            require_controlled_target(
                self.selected
                    .borrow()
                    .as_ref()
                    .expect("resolved target retained"),
            )
            .map_err(|error| library_refusal("controlled-target", error))?;
        }
        deep_capture_api::validate_compatibility_prerequisites(
            config.mode,
            self.args.controlled_target,
            &facts,
            target.launch_case,
            &requested_compatibility_case(
                self.args,
                current_scoped_compatibility_case(
                    self.selected_launch_case
                        .borrow()
                        .expect("resolved launch case retained"),
                    self.args.proxy_family,
                    config
                        .calibration_protocol
                        .unwrap_or(CompatibilityProtocol::Routing),
                    self.authorized.inspection_scope.requested,
                    self.authorized.inspection_scope.effective,
                    self.authorized.inspection_scope.middleware_handling,
                    self.authorized.inspection_scope.policy_id,
                ),
            ),
        )?;
        Ok(())
    }
}

fn library_refusal(code: &'static str, error: CliError) -> deep_capture_api::PreflightRefusal {
    deep_capture_api::PreflightRefusal::new(code, error.to_string())
}

struct LibraryEndpointAdapter {
    family: DeepCaptureProxyFamilyArg,
    reservation: deep_capture_api::NativeListenerReservation,
}

impl deep_capture_api::EndpointAllocator for LibraryEndpointAdapter {
    fn select(
        &mut self,
    ) -> Result<deep_capture_api::LoopbackEndpoint, deep_capture_api::PreflightRefusal> {
        self.reservation.reserve(loopback_bind_address(self.family))
    }
}

struct LibraryIdentifierAdapter {
    session_id: Option<String>,
    plan_id: Option<String>,
}

impl deep_capture_api::IdentifierSource for LibraryIdentifierAdapter {
    fn next_id(
        &mut self,
        kind: &'static str,
    ) -> Result<String, deep_capture_api::PreflightRefusal> {
        let value = match kind {
            "session" => self.session_id.take(),
            "plan" => self.plan_id.take(),
            _ => None,
        };
        value.ok_or_else(|| {
            deep_capture_api::PreflightRefusal::new(
                "identifier-consumed",
                format!("the authorized {kind} identifier is unavailable or already consumed"),
            )
        })
    }
}

struct LibraryClockAdapter {
    started: Instant,
}

impl deep_capture_api::SessionClock for LibraryClockAdapter {
    fn wall_now(&mut self) -> SystemTime {
        SystemTime::now()
    }

    fn monotonic_elapsed(&mut self) -> Duration {
        self.started.elapsed()
    }
}

/// Packet loss measured by the managed Capture pipeline. Driver counts are
/// available only when every selected interface returned a report. An absent
/// driver report cannot be folded into a numeric zero.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PacketLossSummary {
    buffer_dropped: u64,
    sink_dropped: u64,
    filter_gaps: u64,
    /// Gate admissions with no proven process owner. Packet bytes may be
    /// complete while target ownership coverage remains limited.
    scope_unresolved_admitted: u64,
    sink_failures: usize,
    selected_interfaces: usize,
    unavailable_interfaces: Vec<InterfaceId>,
    /// Preserve measured rows even when another selected interface has no
    /// driver report. A partial sum cannot be published as a complete total.
    available_source_stats: Vec<(InterfaceId, fragcap::SourceStats)>,
    driver_dropped: Option<(u64, u64)>,
}

impl PacketLossSummary {
    fn from_report(report: &fragcap::PipelineReport, scope_unresolved_admitted: u64) -> Self {
        let expected: Vec<_> = report
            .retirements
            .iter()
            .map(|retirement| retirement.interface)
            .collect();
        let mut summary = Self::from_stats(&report.stats, &expected);
        summary.sink_failures = report.sink_failures.len();
        summary.scope_unresolved_admitted = scope_unresolved_admitted;
        summary
    }

    fn from_stats(stats: &CaptureStats, expected: &[InterfaceId]) -> Self {
        let unavailable_interfaces = expected
            .iter()
            .copied()
            .filter(|interface| stats.source_for(*interface).is_none())
            .collect();
        let available_source_stats: Vec<_> = expected
            .iter()
            .filter_map(|interface| {
                stats
                    .source_for(*interface)
                    .map(|source| (*interface, source))
            })
            .collect();
        let driver_dropped = if expected.is_empty() || !stats.source_stats_complete(expected) {
            None
        } else {
            Some(
                available_source_stats
                    .iter()
                    .fold((0_u64, 0_u64), |sum, (_, source)| {
                        (
                            sum.0.saturating_add(source.kernel_dropped),
                            sum.1.saturating_add(source.interface_dropped),
                        )
                    }),
            )
        };
        Self {
            buffer_dropped: stats.buffer_dropped,
            sink_dropped: stats.sink_dropped,
            filter_gaps: stats.filter_gaps,
            scope_unresolved_admitted: 0,
            sink_failures: 0,
            selected_interfaces: expected.len(),
            unavailable_interfaces,
            available_source_stats,
            driver_dropped,
        }
    }

    fn complete(&self) -> bool {
        self.buffer_dropped == 0
            && self.sink_dropped == 0
            && self.filter_gaps == 0
            && self.sink_failures == 0
            && self.driver_dropped == Some((0, 0))
    }

    fn loss_json(&self) -> Value {
        let observed = self.buffer_dropped > 0
            || self.sink_dropped > 0
            || self
                .available_source_stats
                .iter()
                .any(|(_, source)| source.total_dropped() > 0);
        let mut loss = json!({
            "state": if observed { "observed" } else if self.driver_dropped.is_none() || self.sink_failures > 0 { "unknown" } else { "none" },
            "buffer_dropped": self.buffer_dropped,
            "sink_dropped": self.sink_dropped,
            "coverage_state": if self.filter_gaps > 0 { "limited" } else if self.scope_unresolved_admitted > 0 { "limited-unresolved-ownership" } else { "no-observed-filter-gap" },
            "coverage_gaps": self.filter_gaps,
            "selected_interfaces": self.selected_interfaces,
            "source_stats_status": if self.driver_dropped.is_some() { "available" } else { "unavailable" },
        });
        if let Some((kernel, interface)) = self.driver_dropped {
            loss["kernel_dropped"] = json!(kernel);
            loss["interface_dropped"] = json!(interface);
        } else if !self.available_source_stats.is_empty() {
            loss["source_stats_available"] = json!(self
                .available_source_stats
                .iter()
                .map(|(id, source)| json!({
                    "interface": id.index(),
                    "received": source.received,
                    "kernel_dropped": source.kernel_dropped,
                    "interface_dropped": source.interface_dropped,
                }))
                .collect::<Vec<_>>());
        }
        if self.sink_failures > 0 {
            loss["sink_failures"] = json!(self.sink_failures);
        }
        if self.scope_unresolved_admitted > 0 {
            loss["scope_unresolved_admitted"] = json!(self.scope_unresolved_admitted);
            loss["ownership_coverage_state"] = json!("limited-unresolved-ownership");
        }
        if !self.unavailable_interfaces.is_empty() {
            loss["unavailable_interfaces"] = json!(self
                .unavailable_interfaces
                .iter()
                .map(|id| id.index())
                .collect::<Vec<_>>());
        }
        loss
    }
}

fn retained_target_packet_count(
    report: &fragcap::PipelineReport,
    scope_unresolved_admitted: u64,
) -> Option<u64> {
    // The aggregate sink counter cannot identify which packet or which file
    // missed a write. When any sink failed, gate admission is not proof that
    // the named packet artifact retained every target packet.
    if report.stats.sink_dropped != 0 || !report.sink_failures.is_empty() {
        return None;
    }
    report
        .stats
        .packets_captured
        .checked_sub(report.stats.gate_dropped)?
        .checked_sub(report.stats.buffer_dropped)?
        .checked_sub(scope_unresolved_admitted)
}

#[derive(Default)]
struct LibraryRuntime {
    dispatch: Option<fragcap::deep_capture::DispatchOutcome>,
    launch_attempted: bool,
    controlled_child_started: bool,
    gameplay: Option<bool>,
    outcomes: Option<fragcap::deep_capture::OutcomeSummary>,
    output_access: Option<fragcap::deep_capture::BundleAccessVerification>,
    diagnostics: Option<deep_capture_api::TerminalDiagnostics>,
    phase_timing: Vec<deep_capture_api::PhaseTiming>,
    managed_capture_entered: bool,
    existing_platform_root: bool,
    process_evidence: Option<fragcap::deep_capture::CaptureProcessEvidence>,
    process_release_watch: Option<crate::orchestrator::ProcessReleaseWatch>,
    retained_target_packets: Option<u64>,
    packet_loss: Option<PacketLossSummary>,
    capture_terminal_failure: Option<String>,
    flow_summaries: Vec<fragcap::FlowSummary>,
    globally_unretained_flow_observations: u64,
    interrupted: bool,
    backend: Option<ProxyBackend>,
    trust: Option<TrustOutcome>,
    listen_endpoint: Option<SocketAddr>,
    started_at: Option<SystemTime>,
}

fn library_stage_failure(
    stage: deep_capture_api::Stage,
    code: &'static str,
    error: CliError,
) -> deep_capture_api::StageFailure {
    deep_capture_api::StageFailure::new(stage, code, error.to_string())
}

fn library_cleanup_resource(value: CleanupResource) -> deep_capture_api::CleanupResult {
    deep_capture_api::CleanupResult {
        resource: value.resource,
        status: match value.status.as_str() {
            "succeeded" => deep_capture_api::CleanupStatus::Released,
            "not-needed" => deep_capture_api::CleanupStatus::NotNeeded,
            _ => deep_capture_api::CleanupStatus::Failed,
        },
        reason: value.reason,
    }
}

struct LibraryTrustAdapter {
    controlled: bool,
    runtime: Rc<RefCell<LibraryRuntime>>,
}

impl deep_capture_api::TrustManager for LibraryTrustAdapter {
    fn is_session_resource(&self) -> bool {
        self.controlled
    }

    fn acquire(
        &mut self,
        _plan: &deep_capture_api::SessionPlan,
        route: &deep_capture_api::ProxyRoute,
        _budget: deep_capture_api::Budget,
    ) -> Result<Box<dyn deep_capture_api::TrustLease>, deep_capture_api::StageFailure> {
        let mut manager: Box<dyn TrustManager> = if self.controlled {
            Box::new(ControlledTrustManager)
        } else {
            if route.ca_der().is_empty() || route.ca_sha1_thumbprint().is_empty() {
                return Err(deep_capture_api::StageFailure::new(
                    deep_capture_api::Stage::Trust,
                    "ca-material-missing",
                    "the proxy did not expose session CA material",
                ));
            }
            platform_trust_manager(
                route.ca_der().to_vec(),
                route.ca_sha1_thumbprint().to_string(),
            )
            .map_err(|error| {
                library_stage_failure(deep_capture_api::Stage::Trust, "manager", error)
            })?
        };
        let outcome = manager.ensure_trusted(true).map_err(|error| {
            library_stage_failure(deep_capture_api::Stage::Trust, "acquire", error)
        })?;
        self.runtime.borrow_mut().trust = Some(outcome);
        Ok(Box::new(LibraryTrustLease {
            manager,
            session_resource: self.controlled,
        }))
    }
}

struct LibraryTrustLease {
    manager: Box<dyn TrustManager>,
    session_resource: bool,
}

impl deep_capture_api::TrustLease for LibraryTrustLease {
    fn is_session_resource(&self) -> bool {
        self.session_resource
    }

    fn cleanup(&mut self, budget: deep_capture_api::Budget) -> deep_capture_api::CleanupResult {
        library_cleanup_resource(self.manager.cleanup(budget.remaining()))
    }

    fn retain_for_unresolved_owner(&self) -> bool {
        self.manager.installed_this_session()
    }
}

struct LibraryLaunchAdapter;

impl deep_capture_api::LaunchAdapter for LibraryLaunchAdapter {
    fn launch(
        &mut self,
        _target: &deep_capture_api::PreparedTarget,
        _launch_case: deep_capture_api::LaunchCase,
        _route: &deep_capture_api::AppliedRoute,
        _budget: deep_capture_api::Budget,
    ) -> Result<Box<dyn deep_capture_api::LaunchLease>, deep_capture_api::StageFailure> {
        Ok(Box::new(LibraryLaunchLease))
    }
}

struct LibraryLaunchLease;

impl deep_capture_api::LaunchLease for LibraryLaunchLease {
    fn cleanup(&mut self, _budget: deep_capture_api::Budget) -> deep_capture_api::CleanupResult {
        deep_capture_api::CleanupResult {
            resource: "managed-launch".to_string(),
            status: deep_capture_api::CleanupStatus::NotNeeded,
            reason: "exact owned shutdown and exit verification are reported by the separate route-owner release".to_string(),
        }
    }
}

#[cfg(windows)]
fn process_image_name_eq(left: &str, right: &str) -> bool {
    left.to_lowercase() == right.to_lowercase()
}

struct LibraryCaptureAdapter<'a, 'e, 'w> {
    args: &'a DeepCaptureArgs,
    emitter: Rc<RefCell<&'e mut Emitter<'w>>>,
    prepared: Rc<RefCell<Option<(CaptureArgs, capture::PreparedCapture)>>>,
    selected: Rc<RefCell<Option<TargetEntry>>>,
    runtime: Rc<RefCell<LibraryRuntime>>,
    observation_context: deep_capture_api::NativeObservationContext,
    mode: deep_capture_api::SessionMode,
    route_owner_steps: Vec<Value>,
    phase_timing: Vec<deep_capture_api::PhaseTiming>,
    capture_deadlines: deep_capture_api::Deadlines,
}

impl deep_capture_api::CaptureRunner for LibraryCaptureAdapter<'_, '_, '_> {
    fn prepare(
        &mut self,
        config: &deep_capture_api::SessionConfig,
        _target: &deep_capture_api::PreparedTarget,
        endpoint: deep_capture_api::LoopbackEndpoint,
    ) -> Result<deep_capture_api::PreparedCapture, deep_capture_api::PreflightRefusal> {
        self.mode = config.mode;
        self.capture_deadlines = config.deadlines;
        if !self.args.controlled_target && self.prepared.borrow().is_none() {
            return Err(deep_capture_api::PreflightRefusal::new(
                "capture-authority-missing",
                "target preflight did not retain the exact authorized Capture preparation",
            ));
        }
        if let Some((_, prepared)) = self.prepared.borrow_mut().as_mut() {
            let selected = self.selected.borrow();
            let target = selected.as_ref().ok_or_else(|| {
                deep_capture_api::PreflightRefusal::new(
                    "shutdown-scope-unavailable",
                    "target shutdown scope was not retained by preparation",
                )
            })?;
            prepared.prepare_shutdown_scope(target).map_err(|error| {
                deep_capture_api::PreflightRefusal::new("shutdown-scope-invalid", error.message())
            })?;
            prepared.with_proxy_acquisition(endpoint).map_err(|error| {
                deep_capture_api::PreflightRefusal::new(
                    "capture-acquisition-prerequisite",
                    error.message(),
                )
            })?;
        }
        Ok(deep_capture_api::PreparedCapture {
            token: "ordinary-capture".to_string(),
        })
    }

    fn run(
        &mut self,
        _prepared: &deep_capture_api::PreparedCapture,
        route: &deep_capture_api::AppliedRoute,
        budget: deep_capture_api::Budget,
    ) -> Result<deep_capture_api::CaptureRunResult, deep_capture_api::StageFailure> {
        let adapter_started = Instant::now();
        if self.args.controlled_target {
            let phase = match self.mode {
                deep_capture_api::SessionMode::Capture => None,
                deep_capture_api::SessionMode::ReachabilityCalibration => {
                    Some(CalibrationPhase::Reachability)
                }
                deep_capture_api::SessionMode::TlsCalibration => Some(CalibrationPhase::Tls),
                _ => None,
            };
            let runtime = Rc::clone(&self.runtime);
            let context = self.observation_context.clone();
            let acquired_at = Rc::new(Cell::new(None));
            let acquired_for_callback = Rc::clone(&acquired_at);
            runtime.borrow_mut().launch_attempted = true;
            let process_id = run_controlled_target_harness(
                route,
                phase,
                budget.remaining(),
                move |process_id| {
                    context.record_controlled_process_id(process_id);
                    runtime.borrow_mut().controlled_child_started = true;
                    acquired_for_callback.set(Some(adapter_started.elapsed()));
                },
            );
            if let Some(acquisition_elapsed) = acquired_at.get() {
                self.phase_timing.push(deep_capture_api::PhaseTiming::ended(
                    "acquisition",
                    self.capture_deadlines.launch,
                    acquisition_elapsed,
                    "completed",
                ));
                self.phase_timing.push(deep_capture_api::PhaseTiming::ended(
                    "observation",
                    self.capture_deadlines.observation,
                    adapter_started
                        .elapsed()
                        .saturating_sub(acquisition_elapsed),
                    if process_id.is_ok() {
                        "completed"
                    } else {
                        "failed"
                    },
                ));
            }
            let process_id = process_id.map_err(|error| {
                library_stage_failure(deep_capture_api::Stage::Capture, "controlled-target", error)
            })?;
            self.runtime.borrow_mut().process_evidence =
                Some(controlled_process_evidence(process_id));
            return Ok(deep_capture_api::CaptureRunResult {
                observations: Vec::new(),
                interrupted: false,
            });
        }
        let preparation = (|| {
            let (mut capture_args, mut prepared) =
                self.prepared.borrow_mut().take().ok_or_else(|| {
                    deep_capture_api::StageFailure::new(
                        deep_capture_api::Stage::Capture,
                        "capture-not-prepared",
                        "ordinary Capture preparation was not retained",
                    )
                })?;
            prepared
                .with_launch_environment(route.environment())
                .map_err(|error| {
                    library_stage_failure(
                        deep_capture_api::Stage::Launch,
                        "launch-route-environment",
                        error,
                    )
                })?;
            prepared
                .without_launch_environment(route.removed_environment())
                .map_err(|error| {
                    library_stage_failure(
                        deep_capture_api::Stage::Launch,
                        "launch-route-environment-removal",
                        error,
                    )
                })?;
            let retained_roles = if self.args.inspect_scope == InspectionScopeArg::LaunchChain {
                None
            } else {
                Some(vec![prepared.terminal_packet_role().ok_or_else(|| {
                    deep_capture_api::StageFailure::new(
                        deep_capture_api::Stage::Capture,
                        "exact-game-terminal-role-unavailable",
                        "the prepared exact-game profile has no terminal process role",
                    )
                })?])
            };
            prepared.retain_managed_packet_roles(retained_roles);
            let duration = bound_real_capture_duration(
                &capture_args,
                budget.remaining().saturating_sub(adapter_started.elapsed()),
            )?;
            let effective_duration = prepared.bound_duration(duration);
            if effective_duration != duration {
                return Err(deep_capture_api::StageFailure::new(
                    deep_capture_api::Stage::Capture,
                    "prepared-duration-shorter-than-authorized",
                    "prepared Capture duration is shorter than the authorized observation interval",
                ));
            }
            capture_args.duration = Some(effective_duration);
            Ok((capture_args, prepared))
        })();
        let (capture_args, prepared) = match preparation {
            Ok(preparation) => preparation,
            Err(error) => {
                self.phase_timing.push(deep_capture_api::PhaseTiming::ended(
                    "capture-preparation",
                    fragcap::deep_capture::CAPTURE_PREPARE_ALLOWANCE,
                    adapter_started.elapsed(),
                    "failed",
                ));
                return Err(error);
            }
        };
        let registry = self.observation_context.flow_registry();
        {
            let mut runtime = self.runtime.borrow_mut();
            runtime.managed_capture_entered = true;
            runtime.existing_platform_root = prepared.existing_platform_root();
        }
        let outer_prepare_elapsed = adapter_started.elapsed();
        let RealCaptureResult {
            result,
            launch_failure,
            launch_attempted,
            process_evidence,
            process_release_watch,
            interrupted,
            retained_target_packets,
            capture_timing,
            capture_statuses,
            dispatch,
            capture_preparation_completed,
        } = run_real_capture(
            &capture_args,
            prepared,
            Arc::clone(&registry),
            self.observation_context.clone(),
            &mut self.emitter.borrow_mut(),
        );
        self.phase_timing.push(deep_capture_api::PhaseTiming::ended(
            "capture-preparation",
            fragcap::deep_capture::CAPTURE_PREPARE_ALLOWANCE,
            outer_prepare_elapsed.saturating_add(capture_timing[0].unwrap_or_default()),
            if capture_preparation_completed {
                "completed"
            } else {
                "failed"
            },
        ));
        for ((phase, budget), elapsed) in [
            ("acquisition", self.capture_deadlines.launch),
            ("observation", self.capture_deadlines.observation),
            (
                "capture-return",
                fragcap::deep_capture::CAPTURE_RETURN_ALLOWANCE,
            ),
        ]
        .into_iter()
        .zip(capture_timing.into_iter().skip(1).zip(capture_statuses))
        {
            if let (Some(elapsed), Some(recorded_status)) = elapsed {
                let status = if elapsed > budget {
                    "failed"
                } else {
                    recorded_status
                };
                self.phase_timing.push(deep_capture_api::PhaseTiming::ended(
                    phase, budget, elapsed, status,
                ));
            }
        }
        self.observation_context
            .record_process_evidence(&process_evidence);
        {
            let mut runtime = self.runtime.borrow_mut();
            runtime.process_evidence = Some(process_evidence);
            runtime.dispatch = dispatch.or(runtime.dispatch);
            runtime.launch_attempted = launch_attempted;
            runtime.process_release_watch = process_release_watch;
            runtime.retained_target_packets = retained_target_packets;
            runtime.flow_summaries = registry.summaries();
            runtime.globally_unretained_flow_observations = registry.globally_unretained();
            runtime.interrupted = interrupted;
        }
        result.map_err(|error| {
            library_stage_failure(
                deep_capture_api::Stage::Capture,
                launch_failure.unwrap_or("capture-run"),
                error,
            )
        })?;
        Ok(deep_capture_api::CaptureRunResult {
            observations: Vec::new(),
            interrupted,
        })
    }

    fn take_phase_timing(&mut self) -> Vec<deep_capture_api::PhaseTiming> {
        std::mem::take(&mut self.phase_timing)
    }

    fn release_route_owners(
        &mut self,
        budget: deep_capture_api::Budget,
    ) -> deep_capture_api::CleanupResult {
        if !self.runtime.borrow().managed_capture_entered {
            return deep_capture_api::CleanupResult {
                resource: "route-owner".to_string(),
                status: deep_capture_api::CleanupStatus::NotNeeded,
                reason: "no routed managed launch was attempted".to_string(),
            };
        }
        let mut runtime = self.runtime.borrow_mut();
        let mut packet_report = None;
        let mut timing_steps = Vec::new();
        let timing_step = |phase: &'static str, started: Instant| {
            serde_json::json!({
                "action": "release-timing",
                "phase": phase,
                "elapsed_us": u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
            })
        };
        let outcome = if let LibraryRuntime {
            process_evidence: Some(process),
            process_release_watch: Some(watch),
            ..
        } = &mut *runtime
        {
            let started = Instant::now();
            let outcome = if process.existing_platform_root {
                shutdown::existing_platform_not_controlled()
            } else {
                shutdown::release(process, budget, watch)
            };
            timing_steps.push(timing_step("shutdown-release", started));
            let started = Instant::now();
            watch.finish_into(process);
            timing_steps.push(timing_step("etw-finalize", started));
            let started = Instant::now();
            packet_report = watch.finish_packet_capture(&mut self.emitter.borrow_mut());
            timing_steps.push(timing_step("packet-finalize", started));
            timing_steps.extend(watch.take_release_timings().into_iter().map(|timing| {
                serde_json::json!({
                    "action": "release-timing",
                    "phase": timing.phase,
                    "elapsed_us": timing.elapsed_us,
                })
            }));
            self.observation_context.record_process_evidence(process);
            outcome
        } else {
            shutdown::missing_evidence()
        };
        if let Some((report, scope_unresolved_admitted)) = packet_report {
            runtime.packet_loss = Some(PacketLossSummary::from_report(
                &report,
                scope_unresolved_admitted,
            ));
            if !matches!(report.ended, fragcap::EndReason::Stopped) {
                runtime.capture_terminal_failure = Some(format!(
                    "managed packet capture ended before verified route release: {}",
                    report.ended
                ));
            } else if !report.sink_failures.is_empty() {
                runtime.capture_terminal_failure = Some(format!(
                    "{} packet sink(s) failed while the managed route was active",
                    report.sink_failures.len()
                ));
            }
            runtime.retained_target_packets =
                retained_target_packet_count(&report, scope_unresolved_admitted);
            let registry = self.observation_context.flow_registry();
            runtime.flow_summaries = registry.summaries();
            runtime.globally_unretained_flow_observations = registry.globally_unretained();
        } else {
            runtime.capture_terminal_failure =
                Some("managed packet capture did not return a final report".to_string());
        }
        runtime.process_release_watch.take();
        drop(runtime);
        self.route_owner_steps = outcome.steps;
        self.route_owner_steps.extend(timing_steps);
        if outcome.result.status == deep_capture_api::CleanupStatus::Failed {
            self.emitter.borrow_mut().error(&format!(
                "Route-owner cleanup is unresolved ({}).",
                outcome.result.reason
            ));
        }
        outcome.result
    }

    fn take_route_owner_steps(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.route_owner_steps)
    }

    fn route_owner_exit_prerequisite(&self) -> Option<Vec<(u32, i64)>> {
        let runtime = self.runtime.borrow();
        if runtime.existing_platform_root {
            return None;
        }
        shutdown::owner_exit_prerequisite(runtime.process_evidence.as_ref()?)
    }

    fn stop(&mut self, _budget: deep_capture_api::Budget) -> deep_capture_api::CleanupResult {
        match self.runtime.borrow().capture_terminal_failure.as_ref() {
            Some(reason) => deep_capture_api::CleanupResult {
                resource: "capture".to_string(),
                status: deep_capture_api::CleanupStatus::Failed,
                reason: reason.clone(),
            },
            None => deep_capture_api::CleanupResult {
                resource: "capture".to_string(),
                status: deep_capture_api::CleanupStatus::NotNeeded,
                reason: "capture already finalized after the finite route-owner decision"
                    .to_string(),
            },
        }
    }
}

/// Leave finite wall-clock time for the real runner's stop and artifact return.
/// The facade still checks the outer deadline after this cooperative bound.
fn bound_real_capture_duration(
    args: &CaptureArgs,
    remaining: Duration,
) -> Result<Duration, deep_capture_api::StageFailure> {
    let reserve = (remaining / 10)
        .min(Duration::from_secs(5))
        .max(Duration::from_millis(100));
    let available = remaining.saturating_sub(reserve);
    if available.is_zero() {
        return Err(deep_capture_api::StageFailure::new(
            deep_capture_api::Stage::Capture,
            "observation-budget-exhausted",
            "no finite observation time remains after reserving Capture completion",
        ));
    }
    match args.duration {
        Some(requested)
            if args.wait.unwrap_or_default().saturating_add(requested) > available =>
        {
            Err(deep_capture_api::StageFailure::new(
                deep_capture_api::Stage::Capture,
                "observation-budget-shorter-than-authorized",
                "the remaining Capture budget cannot provide acquisition and the authorized observation interval",
            ))
        }
        Some(requested) => Ok(requested),
        None => Ok(available),
    }
}

/// The reviewed method stays on the plan. A successful alternate has its own
/// compatibility case and must never lend a positive fact to the first choice.
fn executed_launch_case(
    selected: CompatibilityLaunchCase,
    evidence: Option<&fragcap::deep_capture::CaptureProcessEvidence>,
) -> CompatibilityLaunchCase {
    if selected == CompatibilityLaunchCase::SteamProtocolCold
        && evidence.is_some_and(|evidence| evidence.direct_alternate_used)
    {
        CompatibilityLaunchCase::DirectExeCold
    } else {
        selected
    }
}

impl LibraryRuntime {
    /// A platform PID proves only that Steam was present. Its title dispatch
    /// has a separate outcome, including when a warm root was reused.
    fn observed_launch(&self, selected: CompatibilityLaunchCase) -> &'static str {
        use fragcap::deep_capture::DispatchOutcome;
        let actual = executed_launch_case(selected, self.process_evidence.as_ref());
        if actual != selected || self.controlled_child_started {
            return actual.as_str();
        }
        if let Some(dispatch) = self.dispatch {
            match dispatch {
                DispatchOutcome::Issued => return selected.as_str(),
                DispatchOutcome::Failed | DispatchOutcome::Withheld => return "failed",
                DispatchOutcome::NotAttempted
                    if self.launch_attempted
                        && self
                            .process_evidence
                            .as_ref()
                            .is_none_or(|e| e.launch_pid.is_none()) =>
                {
                    return "failed"
                }
                DispatchOutcome::NotAttempted => return "not-attempted",
                DispatchOutcome::NotApplicable => {}
                _ => return "unknown",
            }
        }
        if self
            .process_evidence
            .as_ref()
            .is_some_and(|e| e.launch_pid.is_some())
        {
            selected.as_str()
        } else if self.launch_attempted {
            "failed"
        } else {
            "not-attempted"
        }
    }
}

struct LibraryFactAdapter {
    store: Rc<RefCell<Store>>,
    selected_launch_case: Rc<RefCell<Option<CompatibilityLaunchCase>>>,
    runtime: Rc<RefCell<LibraryRuntime>>,
    controlled: bool,
    family: DeepCaptureProxyFamilyArg,
    inspection_scope: ResolvedCliInspectionScope,
    route_identity: CompatibilityRouteIdentity,
}

impl deep_capture_api::CompatibilityRepository for LibraryFactAdapter {
    fn append(
        &mut self,
        target: &deep_capture_api::PreparedTarget,
        fact: &deep_capture_api::CompatibilityFact,
        observations: &[Observation],
        evidence_windows: &[deep_capture_api::EvidenceWindow],
    ) -> deep_capture_api::FactWriteStatus {
        let key = match CompatibilityFactKey::parse(&fact.kind) {
            Ok(key) => key,
            Err(error) => {
                return deep_capture_api::FactWriteStatus::Failed {
                    code: "fact-key".to_string(),
                    detail: error.to_string(),
                }
            }
        };
        let launch_case = match *self.selected_launch_case.borrow() {
            Some(value) => value,
            None => {
                return deep_capture_api::FactWriteStatus::Failed {
                    code: "launch-case".to_string(),
                    detail: "the resolved launch case is unavailable".to_string(),
                }
            }
        };
        let runtime = self.runtime.borrow();
        let backend = match runtime.backend.as_ref() {
            Some(value) => value,
            None => {
                return deep_capture_api::FactWriteStatus::Failed {
                    code: "proxy-backend".to_string(),
                    detail: "the selected proxy backend is unavailable".to_string(),
                }
            }
        };
        let candidate_owner = fact
            .final_owner_index
            .and_then(|index| observations.get(index));
        let direct_positive = matches!(
            self.route_identity,
            CompatibilityRouteIdentity::ChildEnvironmentDirectSocketV1
                | CompatibilityRouteIdentity::DirectSocketV1
                | CompatibilityRouteIdentity::SocksOnlyDirectSocketV1
        ) && key == CompatibilityFactKey::ProxyRouting
            && fact.value == "reached-client";
        let direct_owner = direct_positive
            .then(|| {
                observations
                    .iter()
                    .zip(evidence_windows)
                    .rfind(|(observation, window)| {
                        **window == deep_capture_api::EvidenceWindow::Observation
                            && exact_direct_client_receipt(observation)
                    })
                    .map(|(observation, _)| observation)
            })
            .flatten();
        if direct_positive && direct_owner.is_none() {
            return deep_capture_api::FactWriteStatus::Skipped {
                reason:
                    "no exact final-client direct-route receipt with packet or client transfer evidence"
                        .into(),
            };
        }
        let final_owner = if direct_positive {
            direct_owner
        } else {
            candidate_owner
        };
        let result = insert_fact(
            &mut self.store.borrow_mut(),
            key,
            &fact.value,
            FactContext {
                target_id: target.id,
                launch_case: executed_launch_case(launch_case, runtime.process_evidence.as_ref()),
                backend,
                controlled: self.controlled,
                final_owner,
                phase: fact.phase,
                address_family: compatibility_address_family(self.family),
                protocol: fact.protocol,
                inspection_scope: self.inspection_scope,
                route_identity: self.route_identity,
            },
        );
        match result {
            Ok(()) => deep_capture_api::FactWriteStatus::Appended,
            Err(error) => deep_capture_api::FactWriteStatus::Failed {
                code: "fact-append".to_string(),
                detail: error.to_string(),
            },
        }
    }
}

fn exact_direct_client_receipt(observation: &Observation) -> bool {
    fragcap::deep_capture::observation_has_direct_client_transfer(observation)
        || (observation.attribution.as_deref() == Some("direct-route-receipt")
            && observation.correlation_state == deep_capture_api::CorrelationState::Matched
            && observation.flow_id.is_some()
            && observation.packet_observations > 0
            && observation.role.as_deref() == Some("client")
            && observation.process_id.is_some())
}

struct LibraryArtifactAdapter<'a, 'e, 'w> {
    gameplay_input: Option<&'a mut dyn DeepCaptureAuthorizationInput>,
    recipient: Rc<fragcap::deep_capture::OutputRecipient>,
    emitter: Rc<RefCell<&'e mut Emitter<'w>>>,
    selected: Rc<RefCell<Option<TargetEntry>>>,
    selected_launch_case: Rc<RefCell<Option<CompatibilityLaunchCase>>>,
    runtime: Rc<RefCell<LibraryRuntime>>,
    deadlines: CalibrationDeadlines,
    requested_launch: Option<Duration>,
    requested_observation: Option<Duration>,
    family: DeepCaptureProxyFamilyArg,
    protocol: Option<CompatibilityProtocol>,
    inspection_scope: ResolvedCliInspectionScope,
    routing: Option<deep_capture_api::RoutingPlan>,
    owner_lease: Option<crate::doctor::residue::SessionOwnerLease>,
}

impl deep_capture_api::ArtifactSink for LibraryArtifactAdapter<'_, '_, '_> {
    fn phase_timing(&mut self, timing: &[deep_capture_api::PhaseTiming]) {
        self.runtime.borrow_mut().phase_timing = timing.to_vec();
    }

    fn validate_destination(
        &mut self,
        path: &Path,
    ) -> Result<(), deep_capture_api::PreflightRefusal> {
        validate_bundle_root(path).map_err(|error| library_refusal("bundle-destination", error))
    }

    fn prepare(
        &mut self,
        plan: &deep_capture_api::SessionPlan,
    ) -> Result<(), deep_capture_api::StageFailure> {
        self.routing = Some(plan.routing.clone());
        self.recipient
            .revalidate()
            .and_then(|()| {
                fragcap::deep_capture::prepare_bundle_for_recipient(&plan.bundle, &self.recipient)
            })
            .and_then(|()| {
                if let Some(root) = paths::deep_capture_session_dir() {
                    self.owner_lease = Some(crate::doctor::fix::register_session_owner(
                        &root,
                        &plan.bundle,
                    )?);
                }
                Ok(())
            })
            .and_then(|()| {
                fragcap::deep_capture::write_crash_prefix(&plan.bundle, &plan.session_id)
            })
            .and_then(|()| {
                crate::session_gc::declare_retention(
                    &plan.bundle,
                    plan.artifacts.sensitive_retention
                        == deep_capture_api::SensitiveRetention::ManagedHistory,
                )
            })
            .map_err(|error| {
                deep_capture_api::StageFailure::new(
                    deep_capture_api::Stage::Bundle,
                    "bundle-protection-failed",
                    error.to_string(),
                )
            })
    }

    fn finalize(
        &mut self,
        bundle: &Path,
        snapshot: &deep_capture_api::TerminalSnapshot,
    ) -> Vec<deep_capture_api::ArtifactResult> {
        self.emitter.borrow_mut().progress(session_ux::wrapped(
            "Finalizing retained evidence and reconciling artifact, loss, process, and cleanup facts...",
            crate::display::selected_stderr_width(std::io::stderr().is_terminal()),
        ).trim_end());
        if let Err(error) = fs::create_dir_all(bundle) {
            return vec![deep_capture_api::ArtifactResult {
                role: "bundle-finalization".to_string(),
                path: bundle.to_path_buf(),
                sensitivity: deep_capture_api::Sensitivity::Metadata,
                required: true,
                status: deep_capture_api::ArtifactStatus::Failed {
                    code: "bundle-create".to_string(),
                    detail: error.to_string(),
                },
            }];
        }
        if let Some(input) = self.gameplay_input.take() {
            self.runtime.borrow_mut().gameplay =
                outcomes::ask(input, &mut self.emitter.borrow_mut(), &snapshot.session_id);
        }
        let runtime = self.runtime.borrow();
        let target = self
            .selected
            .borrow()
            .as_ref()
            .expect("preflight retained the target")
            .clone();
        let backend = runtime.backend.clone().unwrap_or_else(|| ProxyBackend {
            name: "unavailable".to_string(),
            version: "unavailable".to_string(),
        });
        let launch_case = self
            .selected_launch_case
            .borrow()
            .unwrap_or(CompatibilityLaunchCase::SteamProtocolCold);
        let session = DeepCaptureSession {
            session_id: snapshot.session_id.clone(),
            bundle: bundle.to_path_buf(),
            target,
            target_id: snapshot.target.id,
            backend,
            launch_case,
            address_family: compatibility_address_family(self.family),
            protocol: self.protocol,
            routing: self
                .routing
                .clone()
                .expect("bundle preparation retained the authorized routing plan"),
            listen_addr: runtime
                .listen_endpoint
                .map(|endpoint| endpoint.ip().to_string())
                .unwrap_or_default(),
            listen_port: runtime
                .listen_endpoint
                .map(|endpoint| endpoint.port())
                .unwrap_or_default(),
            started_at: runtime.started_at.unwrap_or(snapshot.finished_at),
        };
        let trust = runtime.trust.clone().unwrap_or(TrustOutcome {
            state: "not-requested".to_string(),
            action: "none".to_string(),
            thumbprint: None,
            fingerprint: None,
        });
        let fact_writes: Vec<FactWriteResult> = snapshot
            .fact_writes
            .iter()
            .map(|write| FactWriteResult {
                key: write.fact.kind.clone(),
                value: write.fact.value.clone(),
                protocol: write.fact.protocol.as_str().to_string(),
                status: match write.status {
                    deep_capture_api::FactWriteStatus::Appended => "performed",
                    deep_capture_api::FactWriteStatus::Skipped { .. } => "skipped",
                    deep_capture_api::FactWriteStatus::Failed { .. } => "failed",
                    _ => "failed",
                }
                .to_string(),
                reason: match &write.status {
                    deep_capture_api::FactWriteStatus::Appended => None,
                    deep_capture_api::FactWriteStatus::Skipped { reason } => Some(reason.clone()),
                    deep_capture_api::FactWriteStatus::Failed { detail, .. } => {
                        Some(detail.clone())
                    }
                    _ => Some("unrecognized library fact-write status".to_string()),
                },
            })
            .collect();
        let calibration = match snapshot.mode {
            deep_capture_api::SessionMode::ReachabilityCalibration => {
                Some(CalibrationPhase::Reachability)
            }
            deep_capture_api::SessionMode::TlsCalibration => Some(CalibrationPhase::Tls),
            deep_capture_api::SessionMode::Capture => None,
            _ => None,
        };
        let outcome = calibration.map(|phase| {
            deep_capture_api::terminal_calibration_outcome_in_windows(
                phase,
                self.protocol.expect("calibration protocol retained"),
                &snapshot.observations,
                runtime
                    .diagnostics
                    .as_ref()
                    .map_or(&[], |value| value.observation_windows.as_slice()),
                runtime.interrupted,
                !snapshot.failures.is_empty(),
            )
        });
        let session_state = match snapshot.outcome {
            deep_capture_api::SessionOutcome::Complete => "complete",
            deep_capture_api::SessionOutcome::Partial
            | deep_capture_api::SessionOutcome::Interrupted => "partial",
            deep_capture_api::SessionOutcome::Failed => "failed",
            _ => "failed",
        };
        let route = session.routing.direct_socket.as_ref().and_then(|_| {
            fragcap::deep_capture::read_route_prefix(&bundle.join("route.jsonl")).ok()
        });
        let context = BundleContext {
            session: &session,
            observed_launch: runtime.observed_launch(launch_case),
            direct_route: session
                .routing
                .direct_socket
                .as_ref()
                .map(|_| DirectRouteEvidence::from_prefix(&session.session_id, route.as_ref())),
            controlled: snapshot.controlled,
            har_requested: snapshot.artifacts.har,
            key_log_requested: snapshot.artifacts.key_log,
            sensitive_retention: snapshot.artifacts.sensitive_retention,
            observations: &snapshot.observations,
            trust: &trust,
            session_state,
            process_evidence: runtime.process_evidence.as_ref(),
            flow_summaries: &runtime.flow_summaries,
            globally_unretained_flow_observations: runtime.globally_unretained_flow_observations,
            packet_loss: runtime.packet_loss.as_ref(),
            calibration,
            calibration_outcome: outcome,
            deadlines: self.deadlines,
            requested_launch: self.requested_launch,
            requested_observation: self.requested_observation,
            fact_writes: &fact_writes,
            phase_timing: &runtime.phase_timing,
            inspection_scope: self.inspection_scope,
            failures: &snapshot.failures,
        };
        let input = fragcap::deep_capture::OutcomeInput {
            route: route.as_ref(),
            ..outcomes::input(
                &runtime,
                snapshot,
                route_identity_for_plan(&session.routing).as_str(),
            )
        };
        let mut summary = None;
        let write_result = write_bundle(
            &context,
            &mut self.emitter.borrow_mut(),
            input,
            &mut summary,
        );
        drop(runtime);
        self.runtime.borrow_mut().outcomes = summary;
        let roles = [
            (
                "pcapng",
                "capture.fcapng",
                deep_capture_api::Sensitivity::Metadata,
            ),
            (
                "application-jsonl",
                "application.jsonl",
                deep_capture_api::Sensitivity::Payload,
            ),
            (
                "proxy-lifecycle",
                "proxy.jsonl",
                deep_capture_api::Sensitivity::Payload,
            ),
            (
                "route-lifecycle",
                "route.jsonl",
                deep_capture_api::Sensitivity::Payload,
            ),
            (
                "cleanup-lifecycle",
                "cleanup.jsonl",
                deep_capture_api::Sensitivity::Metadata,
            ),
            (
                "resource-journal",
                "resource-journal.jsonl",
                deep_capture_api::Sensitivity::Secret,
            ),
            (
                "process-trace",
                "process-trace.jsonl",
                deep_capture_api::Sensitivity::Payload,
            ),
            (
                "compatibility",
                "compatibility.json",
                deep_capture_api::Sensitivity::Metadata,
            ),
            (
                "cleanup-summary",
                "cleanup.json",
                deep_capture_api::Sensitivity::Metadata,
            ),
            (
                "manifest",
                "manifest.json",
                deep_capture_api::Sensitivity::Metadata,
            ),
            ("har", "http.har", deep_capture_api::Sensitivity::Payload),
            (
                "tls-key-log",
                "tls-keylog.log",
                deep_capture_api::Sensitivity::Secret,
            ),
        ];
        let mut results: Vec<_> = roles
            .into_iter()
            .map(|(role, path, sensitivity)| {
                let full = bundle.join(path);
                let selected = match role {
                    "har" => snapshot.artifacts.har,
                    "tls-key-log" => snapshot.artifacts.key_log,
                    "route-lifecycle" => session.routing.direct_socket.is_some(),
                    _ => true,
                };
                let status = if !selected {
                    deep_capture_api::ArtifactStatus::Omitted {
                        reason: "artifact was not requested".to_string(),
                    }
                } else if full.is_file() {
                    deep_capture_api::ArtifactStatus::Written
                } else if let Err(error) = &write_result {
                    deep_capture_api::ArtifactStatus::Failed {
                        code: "bundle-write".to_string(),
                        detail: error.to_string(),
                    }
                } else {
                    deep_capture_api::ArtifactStatus::Omitted {
                        reason: "artifact was not produced".to_string(),
                    }
                };
                deep_capture_api::ArtifactResult {
                    role: role.to_string(),
                    path: full,
                    sensitivity,
                    required: !matches!(role, "har" | "tls-key-log")
                        && (role != "route-lifecycle" || session.routing.direct_socket.is_some())
                        && (role != "pcapng" || session_state == "complete"),
                    status,
                }
            })
            .collect();
        if let Err(error) = write_result {
            results.push(deep_capture_api::ArtifactResult {
                role: "bundle-finalization".to_string(),
                path: bundle.to_path_buf(),
                sensitivity: deep_capture_api::Sensitivity::Metadata,
                required: true,
                status: deep_capture_api::ArtifactStatus::Failed {
                    code: "bundle-write".to_string(),
                    detail: error.to_string(),
                },
            });
        }
        results
    }

    fn reconcile(
        &mut self,
        bundle: &Path,
        snapshot: &deep_capture_api::TerminalSnapshot,
    ) -> Vec<deep_capture_api::ArtifactResult> {
        let result = (|| -> Result<(), CliError> {
            let cleanup = cleanup_from_lifecycle(&bundle.join("cleanup.jsonl"))?;
            write_file(
                bundle.join("cleanup.json"),
                cleanup_json(&snapshot.session_id, &cleanup)?.as_bytes(),
            )?;
            let mut runtime = self.runtime.borrow_mut();
            let status = cleanup.outcome();
            let changed = runtime.outcomes.as_mut().is_some_and(|summary| {
                let changed = summary.cleanup != status;
                summary.cleanup = status;
                changed
            });
            for name in ["manifest.json", "compatibility.json"] {
                let path = bundle.join(name);
                if !path.is_file() || (!changed && name == "compatibility.json") {
                    continue;
                }
                let mut document: Value =
                    serde_json::from_slice(&fs::read(&path).map_err(|error| {
                        CliError::failure(format!(
                            "cannot read {} for reconciliation: {error}",
                            path.display()
                        ))
                    })?)
                    .map_err(|error| CliError::failure(error.to_string()))?;
                if document["session_id"] != snapshot.session_id {
                    return Err(CliError::failure(
                        "cannot reconcile evidence from a different session",
                    ));
                }
                if name == "manifest.json" {
                    document["cleanup"]["status"] = json!(status.as_str());
                }
                if let Some(outcomes) = document.get_mut("outcomes") {
                    outcomes["cleanup"] = json!(status.as_str());
                }
                let bytes = serde_json::to_vec_pretty(&document)
                    .map_err(|error| CliError::failure(error.to_string()))?;
                write_file(path, &bytes)?;
            }
            Ok(())
        })();
        match result {
            Ok(()) => {
                let verification =
                    fragcap::deep_capture::verify_bundle_access(bundle, &self.recipient);
                let failure = match verification {
                    Ok(access) => {
                        let verified = access.is_verified();
                        self.runtime.borrow_mut().output_access = Some(access);
                        (!verified).then(|| {
                            "actual output recipient access remains unresolved".to_string()
                        })
                    }
                    Err(error) => Some(error.to_string()),
                };
                failure.map_or_else(Vec::new, |detail| {
                    vec![deep_capture_api::ArtifactResult {
                        role: "output-access".into(),
                        path: bundle.to_path_buf(),
                        sensitivity: deep_capture_api::Sensitivity::Metadata,
                        required: true,
                        status: deep_capture_api::ArtifactStatus::Failed {
                            code: "output-access-unresolved".into(),
                            detail,
                        },
                    }]
                })
            }
            Err(error) => vec![deep_capture_api::ArtifactResult {
                role: "lifecycle-reconciliation".to_string(),
                path: bundle.to_path_buf(),
                sensitivity: deep_capture_api::Sensitivity::Metadata,
                required: true,
                status: deep_capture_api::ArtifactStatus::Failed {
                    code: "lifecycle-reconciliation".to_string(),
                    detail: error.to_string(),
                },
            }],
        }
    }
}

struct LibraryEventAdapter<'a, 'e, 'w> {
    args: &'a DeepCaptureArgs,
    emitter: Rc<RefCell<&'e mut Emitter<'w>>>,
    selected: Rc<RefCell<Option<TargetEntry>>>,
    selected_launch_case: Rc<RefCell<Option<CompatibilityLaunchCase>>>,
    runtime: Rc<RefCell<LibraryRuntime>>,
    bundle: PathBuf,
    progress: session_ux::SessionProgress,
}

impl deep_capture_api::EventSink for LibraryEventAdapter<'_, '_, '_> {
    fn emit(
        &mut self,
        event: &deep_capture_api::DeepCaptureEvent,
    ) -> Result<(), deep_capture_api::StageFailure> {
        let mut emitter = self.emitter.borrow_mut();
        let width = crate::display::selected_stderr_width(std::io::stderr().is_terminal());
        if let Some(text) = session_ux::lifecycle_progress(event, width) {
            emitter.progress(text.trim_end());
        }
        match event {
            deep_capture_api::DeepCaptureEvent::Plan { plan, .. } => {
                {
                    let mut runtime = self.runtime.borrow_mut();
                    runtime.backend = Some(ProxyBackend {
                        name: plan.proxy_backend.name.clone(),
                        version: plan.proxy_backend.version.clone(),
                    });
                    runtime.listen_endpoint = Some(plan.endpoint.address());
                    runtime.started_at = Some(SystemTime::now());
                }
                let target = self
                    .selected
                    .borrow()
                    .as_ref()
                    .expect("preflight retained target")
                    .clone();
                emitter.event(&Event::DeepCapturePreflight {
                    status: "ready".to_string(),
                    blockers: 0,
                    warnings: 0,
                    target: target.handle.clone(),
                    proxy_backend: plan.proxy_backend.name.clone(),
                    trust_state: "confirmation-present".to_string(),
                });
                if let Some(phase) = self.args.calibrate.map(calibration_phase) {
                    let protocol = self
                        .args
                        .calibration_protocol
                        .map(calibration_protocol)
                        .expect("calibration protocol validated");
                    let launch_case = self
                        .selected_launch_case
                        .borrow()
                        .expect("calibration launch case retained");
                    emitter.event(&Event::DeepCaptureCalibrationPhase {
                        session_id: Some(plan.session_id.clone()),
                        target: target.handle.clone(),
                        phase: phase.as_str().to_string(),
                        launch_case: launch_case.as_str().to_string(),
                        proxy_backend: plan.proxy_backend.name.clone(),
                        proxy_backend_version: plan.proxy_backend.version.clone(),
                        routing_strategy: CompatibilityRoutingStrategy::ChildEnvironment
                            .as_str()
                            .to_string(),
                        address_family: compatibility_address_family(self.args.proxy_family)
                            .as_str()
                            .to_string(),
                        protocol: protocol.as_str().to_string(),
                        fragcap_version: env!("CARGO_PKG_VERSION").to_string(),
                        target_version: None,
                        stage: "confirmed".to_string(),
                        status: "started".to_string(),
                        reason: "operator confirmed the displayed calibration plan".to_string(),
                    });
                }
            }
            deep_capture_api::DeepCaptureEvent::ProxyStarted { session_id, .. } => {
                let runtime = self.runtime.borrow();
                let backend = runtime
                    .backend
                    .as_ref()
                    .expect("proxy start retained backend");
                emitter.event(&Event::DeepCaptureProxyStarted {
                    session_id: session_id.clone(),
                    backend: backend.name.clone(),
                    version: backend.version.clone(),
                    listen_addr: runtime
                        .listen_endpoint
                        .map(|endpoint| endpoint.ip().to_string())
                        .unwrap_or_default(),
                    listen_port: runtime
                        .listen_endpoint
                        .map(|endpoint| endpoint.port())
                        .unwrap_or_default(),
                });
                if self.args.key_log {
                    emitter.event(&Event::DeepCaptureKeyLogReady {
                        session_id: session_id.clone(),
                        path: self.bundle.join("tls-keylog.log").display().to_string(),
                    });
                }
            }
            deep_capture_api::DeepCaptureEvent::TrustAcquired { session_id, .. } => {
                let runtime = self.runtime.borrow();
                let trust = runtime.trust.clone().unwrap_or(TrustOutcome {
                    state: "not-requested".to_string(),
                    action: "none".to_string(),
                    thumbprint: None,
                    fingerprint: None,
                });
                emitter.event(&Event::DeepCaptureTrust {
                    session_id: session_id.clone(),
                    state: trust.state.clone(),
                    action: trust.action.clone(),
                    thumbprint: trust.thumbprint,
                });
                emitter.progress(
                    session_ux::wrapped(
                        &format!(
                            "Session trust state: {}; action: {}.",
                            trust.state, trust.action
                        ),
                        width,
                    )
                    .trim_end(),
                );
            }
            deep_capture_api::DeepCaptureEvent::LaunchStarted { session_id, .. } => {
                let target = self
                    .selected
                    .borrow()
                    .as_ref()
                    .expect("preflight retained target")
                    .clone();
                emitter.event(&Event::DeepCaptureLaunch {
                    session_id: session_id.clone(),
                    launch_case: self
                        .selected_launch_case
                        .borrow()
                        .map(|value| value.as_str().to_string())
                        .unwrap_or_else(|| "unknown".to_string()),
                    scoped_proxy: true,
                    target: target.handle,
                });
            }
            deep_capture_api::DeepCaptureEvent::Started { .. } => {}
            deep_capture_api::DeepCaptureEvent::Diagnostics {
                session_id,
                diagnostics,
                ..
            } => {
                self.runtime.borrow_mut().diagnostics = Some((**diagnostics).clone());
                emitter.event(&Event::DeepCaptureDiagnostics {
                    session_id: session_id.clone(),
                    diagnostics: crate::commands::assessment::diagnostics_json(diagnostics),
                });
            }
            deep_capture_api::DeepCaptureEvent::PhaseTiming { timing, .. } => {
                self.runtime.borrow_mut().phase_timing = timing.clone();
            }
            deep_capture_api::DeepCaptureEvent::Observation {
                session_id,
                observation,
                ..
            } => {
                emitter.event(&Event::DeepCaptureApplication {
                    session_id: session_id.clone(),
                    flow_id: observation.flow_id.map(|flow_id| flow_id.to_string()),
                    proxy_connection_id: observation.proxy_connection_id.clone(),
                    protocol: observation.protocol.clone(),
                    inspectability: observation.inspectability.as_str().to_string(),
                    classification_schema_version: observation.classification.schema_version(),
                    family: observation.classification.family().as_str().to_string(),
                    detection: observation.classification.detection().as_str().to_string(),
                    classification_reason: observation
                        .classification
                        .reason()
                        .map(|reason| reason.as_str().to_string()),
                });
                if let Some(text) = self
                    .progress
                    .observe(observation.classification.inspectability(), width)
                {
                    emitter.progress(text.trim_end());
                }
            }
            deep_capture_api::DeepCaptureEvent::Cleanup { .. } => {}
            deep_capture_api::DeepCaptureEvent::Terminal { report, .. } => {
                let classification_summary = report.classification_summary();
                if let Some(phase) = self.args.calibrate.map(calibration_phase) {
                    let runtime = self.runtime.borrow();
                    let outcome = deep_capture_api::terminal_calibration_outcome_in_windows(
                        phase,
                        self.args
                            .calibration_protocol
                            .map(calibration_protocol)
                            .expect("calibration protocol validated"),
                        &report.observations,
                        runtime
                            .diagnostics
                            .as_ref()
                            .map_or(&[], |value| value.observation_windows.as_slice()),
                        runtime.interrupted,
                        !report.failures.is_empty(),
                    );
                    emitter.event(&Event::DeepCaptureCalibrationPhase {
                        session_id: Some(report.session_id.clone()),
                        target: self
                            .selected
                            .borrow()
                            .as_ref()
                            .expect("terminal target retained")
                            .handle
                            .clone(),
                        phase: phase.as_str().to_string(),
                        launch_case: self
                            .selected_launch_case
                            .borrow()
                            .expect("terminal launch case retained")
                            .as_str()
                            .to_string(),
                        proxy_backend: runtime
                            .backend
                            .as_ref()
                            .expect("terminal backend retained")
                            .name
                            .clone(),
                        proxy_backend_version: runtime
                            .backend
                            .as_ref()
                            .expect("terminal backend retained")
                            .version
                            .clone(),
                        routing_strategy: CompatibilityRoutingStrategy::ChildEnvironment
                            .as_str()
                            .to_string(),
                        address_family: compatibility_address_family(self.args.proxy_family)
                            .as_str()
                            .to_string(),
                        protocol: self
                            .args
                            .calibration_protocol
                            .map(calibration_protocol)
                            .expect("calibration protocol validated")
                            .as_str()
                            .to_string(),
                        fragcap_version: env!("CARGO_PKG_VERSION").to_string(),
                        target_version: None,
                        stage: "complete".to_string(),
                        status: outcome.to_string(),
                        reason: calibration_outcome_reason(phase, outcome).to_string(),
                    });
                }
                let status = match report.outcome {
                    deep_capture_api::SessionOutcome::Complete => "complete",
                    deep_capture_api::SessionOutcome::Partial
                    | deep_capture_api::SessionOutcome::Interrupted => "partial",
                    _ => "failed",
                };
                let mut runtime = self.runtime.borrow_mut();
                if runtime.outcomes.is_none() {
                    // Even when publication failed, retain the independent in-memory evidence.
                    runtime.outcomes = Some(fragcap::deep_capture::OutcomeSummary::derive(
                        outcomes::input(
                            &runtime,
                            report,
                            planned_route_identity(self.args).as_str(),
                        ),
                    ));
                }
                let summary = runtime
                    .outcomes
                    .as_ref()
                    .expect("terminal summary assigned");
                emitter.terminal_human(&outcomes::human(summary));
                let bundle_location = paths::observe_storage(
                    "retained bundle",
                    self.bundle.clone(),
                    if self.args.bundle.is_some() {
                        "--bundle"
                    } else {
                        "current-user default"
                    },
                );
                emitter.event(&Event::DeepCaptureComplete {
                    session_id: report.session_id.clone(),
                    manifest: "manifest.json".to_string(),
                    bundle_selected: bundle_location.selected.display().to_string(),
                    bundle_effective: bundle_location
                        .effective
                        .as_ref()
                        .map(|path| path.display().to_string()),
                    bundle_redirected: bundle_location.redirected,
                    bundle_verification_reason: bundle_location.reason.clone(),
                    status: status.to_string(),
                    cleanup_status: summary.cleanup.as_str().to_string(),
                    outcomes: summary.as_json(),
                    requested_launch_duration_ms: self
                        .args
                        .wait
                        .map(CalibrationDeadlines::milliseconds),
                    launch_duration_ms: CalibrationDeadlines::milliseconds(report.deadlines.launch),
                    requested_observation_duration_ms: self
                        .args
                        .duration
                        .map(CalibrationDeadlines::milliseconds),
                    observation_duration_ms: CalibrationDeadlines::milliseconds(
                        report.deadlines.observation,
                    ),
                    capture_return_allowance_ms: CalibrationDeadlines::milliseconds(
                        fragcap::deep_capture::CAPTURE_RETURN_ALLOWANCE,
                    ),
                    phase_timing: phase_timing_json(&runtime.phase_timing),
                    inspectable: *classification_summary
                        .by_inspectability
                        .get("full")
                        .unwrap_or(&0),
                    metadata_only: *classification_summary
                        .by_inspectability
                        .get("metadata-only")
                        .unwrap_or(&0),
                    unsupported: *classification_summary
                        .by_detection
                        .get("unsupported")
                        .unwrap_or(&0),
                    unknown: *classification_summary
                        .by_detection
                        .get("unknown")
                        .unwrap_or(&0),
                    failed: *classification_summary
                        .by_detection
                        .get("failed")
                        .unwrap_or(&0),
                    decrypted_unknown: *classification_summary
                        .by_inspectability
                        .get("decrypted-unknown")
                        .unwrap_or(&0),
                    encrypted_opaque: *classification_summary
                        .by_inspectability
                        .get("encrypted-opaque")
                        .unwrap_or(&0),
                    unavailable: *classification_summary
                        .by_inspectability
                        .get("unavailable")
                        .unwrap_or(&0),
                    classification_reasons: classification_summary
                        .by_reason
                        .iter()
                        .map(|(reason, count)| ((*reason).to_string(), *count))
                        .collect(),
                    unclassified_lost: classification_summary.unclassified_lost,
                });
                emitter.progress(&format!(
                    "Retained bundle: selected={}, effective={}",
                    bundle_location.selected.display(),
                    bundle_location.effective.as_ref().map_or_else(
                        || "unverified".to_string(),
                        |path| path.display().to_string()
                    )
                ));
                let reasons = if classification_summary.by_reason.is_empty() {
                    "none".to_string()
                } else {
                    classification_summary
                        .by_reason
                        .iter()
                        .map(|(reason, count)| format!("{reason}={count}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                emitter.progress(&format!(
                    "Protocol classification: observations={}, identified={}, unknown={}, unsupported={}, failed={}, unclassified_lost={}, reasons={reasons}",
                    classification_summary.observations,
                    classification_summary
                        .by_detection
                        .get("identified")
                        .unwrap_or(&0),
                    classification_summary
                        .by_detection
                        .get("unknown")
                        .unwrap_or(&0),
                    classification_summary
                        .by_detection
                        .get("unsupported")
                        .unwrap_or(&0),
                    classification_summary.by_detection.get("failed").unwrap_or(&0),
                    classification_summary.unclassified_lost,
                ));
                for timing in &runtime.phase_timing {
                    emitter.progress(&format!(
                        "Phase {}: {}, budget={} ms, elapsed={}, remaining={}",
                        timing.phase,
                        timing.status,
                        CalibrationDeadlines::milliseconds(timing.budget),
                        timing
                            .elapsed
                            .map(CalibrationDeadlines::milliseconds)
                            .map_or_else(
                                || "unavailable".to_string(),
                                |value| format!("{value} ms")
                            ),
                        timing
                            .remaining
                            .map(CalibrationDeadlines::milliseconds)
                            .map_or_else(
                                || "unavailable".to_string(),
                                |value| format!("{value} ms")
                            ),
                    ));
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Run `deep-capture` through the public library coordinator.
fn load_client_identity(
    args: &DeepCaptureArgs,
) -> Result<Option<deep_capture_api::ClientIdentity>, CliError> {
    let (Some(certificate_path), Some(private_key_path)) =
        (&args.client_certificate, &args.client_private_key)
    else {
        return Ok(None);
    };
    let mut certificate = fs::read(certificate_path).map_err(|error| {
        CliError::failure(format!(
            "could not read client certificate {}: {error}",
            certificate_path.display()
        ))
    })?;
    let mut private_key = fs::read(private_key_path).map_err(|error| {
        CliError::failure(format!(
            "could not read client private key {}: {error}",
            private_key_path.display()
        ))
    })?;
    let identity = deep_capture_api::ClientIdentity::from_bytes(&certificate, &private_key)
        .map_err(|error| CliError::failure(format!("client identity is invalid: {}", error.code)));
    certificate.fill(0);
    private_key.fill(0);
    identity.map(Some)
}

fn session_mode_name(mode: deep_capture_api::SessionMode) -> &'static str {
    match mode {
        deep_capture_api::SessionMode::Capture => "capture",
        deep_capture_api::SessionMode::ReachabilityCalibration => "reachability-calibration",
        deep_capture_api::SessionMode::TlsCalibration => "tls-calibration",
        _ => "future",
    }
}

struct AuthorizationPlanContext<'a> {
    recipient: &'a fragcap::deep_capture::OutputRecipient,
    args: &'a DeepCaptureArgs,
    mode: deep_capture_api::SessionMode,
    protocol: Option<CompatibilityProtocol>,
    session_id: &'a str,
    bundle: &'a Path,
    deadlines: CalibrationDeadlines,
    target_authority: AuthorizationTargetAuthority,
    authority_created: SystemTime,
}

fn build_authorization_plan(
    context: AuthorizationPlanContext<'_>,
    authority: &deep_capture_api::PreparedNativeAuthority,
) -> Result<AuthorizationPlan, CliError> {
    let AuthorizationPlanContext {
        recipient,
        args,
        mode,
        protocol,
        session_id,
        bundle,
        deadlines,
        target_authority,
        authority_created,
    } = context;
    let endpoint =
        deep_capture_api::LoopbackEndpoint::new(loopback_bind_address(args.proxy_family))
            .map_err(cli_error_from_library_refusal)?;
    let prepared_target = deep_capture_api::PreparedTarget {
        id: target_authority
            .row_id
            .ok_or_else(|| CliError::usage("Deep Capture requires an exact stored target row"))?,
        handle: target_authority.handle.clone(),
        launch_case: library_launch_case(target_authority.launch_case),
    };
    if effective_direct_route(args) {
        let directory = direct_route_component_directory()?;
        fragcap::deep_capture::verify_windivert_component(&directory).map_err(|detail| {
            CliError::usage(format!("direct route component unavailable: {detail}"))
        })?;
    }
    let routing = deep_capture_api::RoutingPlan::selected(
        endpoint,
        &args.proxy_bypass,
        &prepared_target,
        launcher_exposure(args),
        effective_direct_route(args),
    )
    .map_err(cli_error_from_library_refusal)?;
    let direct_component = routing
        .direct_socket
        .as_ref()
        .map(direct_component_authority);
    let bypass = routing
        .bypass
        .as_ref()
        .expect("implemented routing plan carries bypass policy");
    let operator_rules = bypass
        .operator_rules()
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    if args.proxy_allow_destination.iter().any(|address| {
        address.port() == 0
            || address.ip().is_unspecified()
            || address.ip().is_multicast()
            || address.ip() == std::net::IpAddr::V4(std::net::Ipv4Addr::BROADCAST)
    }) {
        return Err(CliError::usage(
            "--proxy-allow-destination needs unicast IP:port endpoints with nonzero ports",
        ));
    }
    let mut exact_upstream_grants = args
        .proxy_allow_destination
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    exact_upstream_grants.sort();
    exact_upstream_grants.dedup();
    let environment_variables = routing
        .effects
        .iter()
        .map(|effect| effect.destination.clone())
        .collect::<Vec<_>>();
    let environment_effects = routing
        .effects
        .iter()
        .map(|effect| {
            json!({
                "name": effect.destination,
                "action": if matches!(effect.value, deep_capture_api::RouteValueSource::Remove) { "remove" } else { "set" },
                "source": match effect.value {
                    deep_capture_api::RouteValueSource::SessionProxyUrl => "session-http-proxy-url",
                    deep_capture_api::RouteValueSource::SessionSocks5hUrl => "session-socks-url",
                    deep_capture_api::RouteValueSource::SessionProxyAuthorization => "session-authorization",
                    deep_capture_api::RouteValueSource::Literal(_) => "declared-literal",
                    deep_capture_api::RouteValueSource::Remove => "inherited-environment",
                    _ => "unknown",
                },
            })
        })
        .collect::<Vec<_>>();
    let trust = if mode == deep_capture_api::SessionMode::ReachabilityCalibration {
        json!({
            "action": "verify installation CA; no TLS inspection",
            "certificate_fingerprint_sha256": authority.sha256_fingerprint(),
            "certificate_thumbprint_sha1": authority.sha1_thumbprint(),
            "store": "LocalMachine/Root",
        })
    } else {
        json!({
            "action": "use retained installation CA; no session trust mutation",
            "certificate_fingerprint_sha256": authority.sha256_fingerprint(),
            "certificate_thumbprint_sha1": authority.sha1_thumbprint(),
            "not_after": rfc3339_utc(authority.not_after()),
            "not_before": rfc3339_utc(authority.not_before()),
            "store": "LocalMachine/Root",
        })
    };
    let canonical = json!({
        "artifacts": {
            "output_recipient_sid": recipient.sid(),
            "output_recipient_proof": recipient.proof_kind(),
            "output_access": "verify actual recipient enumeration and reads after final reconciliation",
            "application_jsonl": bundle.join("application.jsonl").display().to_string(),
            "bundle": bundle.display().to_string(),
            "capture": bundle.join("capture.fcapng").display().to_string(),
            "client_certificate": args.client_certificate.as_ref().map(|path| path.display().to_string()),
            "client_identity_ownership": if args.client_certificate.is_some() { "validated and retained in process before authorization" } else { "none" },
            "client_private_key": args.client_private_key.as_ref().map(|path| path.display().to_string()),
            "har": if args.har { Some(bundle.join("http.har").display().to_string()) } else { None },
            "key_log": if args.key_log { Some(bundle.join("tls-keylog.log").display().to_string()) } else { None },
            "sensitivity": "bundle may contain plaintext application traffic and credentials",
            "retention": selected_retention(args).as_str(),
            "retention_limits": if selected_retention(args) == deep_capture_api::SensitiveRetention::ManagedHistory {
                json!({"max_age_seconds":2592000,"max_sessions":20,"max_bytes":2147483648_u64,"ordering":"oldest eligible first","age_origin":"terminal manifest publication"})
            } else { serde_json::Value::Null },
            "preserve_empty_container": true,
            "maintenance_boundary": "after authorized effectful session finalization, excluding this returned bundle",
        },
        "capture": {
            "interfaces": args.interface,
            "max_bytes": args.max_bytes,
            "max_packets": args.max_packets,
            "payload_retention": !args.no_payload,
            "scope": target_authority.inspection_scope.effective.as_str(),
            "window": "launch inception through verified route-owner release or finite release deadline",
            "pending_packet_bytes_ceiling": 33_553_920_u64,
        },
        "cleanup": [
            "request graceful close of exact session-created launch descendants, including undeclared helpers after client acquisition; force still-owned generations after grace and verify exit within the route-owner release deadline while proxy and packet capture remain active",
            "stop proxy and capture within their deadlines",
            "retain installation CA trust across sessions and ordinary uninstall",
            "zero process-local private authority material when ownership ends",
            "retain truthful recovery records for any incomplete obligation"
        ],
        "deadlines_milliseconds": {
            "cleanup": CalibrationDeadlines::milliseconds(deadlines.cleanup),
            "launch": CalibrationDeadlines::milliseconds(deadlines.launch),
            "observation": CalibrationDeadlines::milliseconds(deadlines.observation),
            "capture_prepare_allowance": CalibrationDeadlines::milliseconds(fragcap::deep_capture::CAPTURE_PREPARE_ALLOWANCE),
            "capture_return_allowance": CalibrationDeadlines::milliseconds(fragcap::deep_capture::CAPTURE_RETURN_ALLOWANCE),
            "route_owner_release": CalibrationDeadlines::milliseconds(deadlines.route_owner_release),
            "shutdown": CalibrationDeadlines::milliseconds(deadlines.shutdown),
        },
        "phase_budget": {
            "startup_starts": "after exact plan authorization",
            "startup_budget_ms": CalibrationDeadlines::milliseconds(deadlines.launch),
            "acquisition_starts": "capture arm",
            "observation_starts": "verified current terminal-client acquisition; resets only on a proven managed handoff",
            "route_owner_release_starts": "effective observation end or another named true terminal condition",
            "proxy_shutdown_starts": "after route-owner release",
            "cleanup_starts": "after proxy shutdown",
            "guaranteed_observation_if_client_remains_owned_ms": CalibrationDeadlines::milliseconds(deadlines.observation),
            "maximum_post_acquisition_observation_ms": CalibrationDeadlines::milliseconds(deadlines.observation),
            "capture_attempt_ceiling_ms": CalibrationDeadlines::milliseconds(deadlines.capture_attempt_ceiling()),
            "total_attempt_ceiling_ms": CalibrationDeadlines::milliseconds(deadlines.total_attempt_ceiling()),
            "early_terminal_conditions": ["client exit without a proven handoff", "acquisition timeout", "incomplete handoff", "operator interrupt", "volume bound", "sink or process watcher failure"],
        },
        "requested_deadlines_milliseconds": {
            "launch": args.wait.map(CalibrationDeadlines::milliseconds),
            "observation": args.duration.map(CalibrationDeadlines::milliseconds),
        },
        "facts": {
            "authority": "append-only directly observed compatibility facts",
            "possible_protocol": protocol.map(|value| value.as_str()),
            "target_stable_id": target_authority.stable_id,
        },
        "launch": {
            "declared_case": args.launch_case.map(CompatibilityLaunchCase::from).map(|value| value.as_str()),
            "observed_case": target_authority.launch_case.as_str(),
            "direct_alternate": target_authority.resolved_launch.pointer("/managed_launch/direct_alternate").cloned().unwrap_or(Value::Null),
            "process_control": if args.controlled_target || target_authority.launch_case == CompatibilityLaunchCase::SteamProtocolWarm { "none" } else { "automatic graceful close and bounded force for exact receipt-backed causal descendants, including undeclared helpers, after observation" },
            "shutdown_scope": if args.controlled_target { Value::Null } else { target_authority.resolved_launch.pointer("/shutdown_scope").cloned().unwrap_or(Value::Null) },
            "additional_shutdown_class": if args.controlled_target || target_authority.launch_case == CompatibilityLaunchCase::SteamProtocolWarm { "none" } else { "same-account, same-session, canonical-path and generation-proven descendants of the exact created root; incomplete proof receives no control and blocks release" },
            "grace_seconds": if args.controlled_target || target_authority.launch_case == CompatibilityLaunchCase::SteamProtocolWarm { Value::Null } else { json!(60) },
            "force_by_seconds": if args.controlled_target || target_authority.launch_case == CompatibilityLaunchCase::SteamProtocolWarm { Value::Null } else { json!(90) },
            "release_ceiling_seconds": if args.controlled_target || target_authority.launch_case == CompatibilityLaunchCase::SteamProtocolWarm { Value::Null } else { json!(120) },
            "unsaved_progress": if args.controlled_target || target_authority.launch_case == CompatibilityLaunchCase::SteamProtocolWarm { "game remains running; existing routed connections may close when the finite route is torn down" } else { "automatic close or force may discard unsaved application progress" },
        },
        "mode": session_mode_name(mode),
        "proxy": {
            "address_family": compatibility_address_family(args.proxy_family).as_str(),
            "backend": "fragcap-native",
            "backend_version": env!("CARGO_PKG_VERSION"),
            "dns_policy": dns_policy(&routing),
            "environment_variables": environment_variables,
            "environment_effects": environment_effects,
            "inspection": {
                "requested_scope": target_authority.inspection_scope.requested.as_str(),
                "effective_scope": target_authority.inspection_scope.effective.as_str(),
                "middleware_handling": target_authority.inspection_scope.middleware_handling.as_str(),
                "recommendation_source": target_authority.inspection_scope.recommendation_source,
                "policy_id": target_authority.inspection_scope.policy_id,
                "unresolved_owner_handling": if target_authority.inspection_scope.effective == CompatibilityInspectionScope::ExactGame { "blind-relay" } else { "inspect-launch-chain" },
            },
            "fallback": {
                "game_scope_retry_allowed": args.retry_game_scope,
                "packet_capture_allowed": args.fallback_capture,
                "maximum_game_scope_successors": if args.retry_game_scope { 1 } else { 0 },
            },
            "listener": "exact loopback address; concrete ephemeral port selected after authorization",
            "normalized_bypass_rules": operator_rules,
            "exact_upstream_grants": exact_upstream_grants,
            "routing_scope": launcher_exposure(args).as_str(),
            "route_identity": planned_route_identity(args).as_str(),
            "direct_socket": direct_component,
            "system_proxy_change": false,
        },
        "refusal_boundaries": [
            "target or launch authority drift",
            "listener reservation or routing collision",
            "compatibility prerequisite failure",
            "certificate trust mismatch",
            "capture preparation failure"
        ],
        "schema": 1,
        "session_id": session_id,
        "target": target_authority.canonical_value(),
        "trust": trust,
        "versions": {
            "fragcap": env!("CARGO_PKG_VERSION"),
            "proxy": env!("CARGO_PKG_VERSION"),
        },
    });
    Ok(AuthorizationPlan::new(
        canonical,
        target_authority,
        authority_created + authority.lifetime(),
    )
    .with_route_selection(AuthorizedRouteSelection {
        exposure: launcher_exposure(args),
        direct_socket: effective_direct_route(args),
        bypass_inputs: args.proxy_bypass.clone(),
        target_id: prepared_target.id,
    }))
}

fn dns_policy(plan: &deep_capture_api::RoutingPlan) -> &'static str {
    if plan.direct_socket.is_some() {
        "direct routing refuses DNS bypass rules. The proxy checks every resolved answer"
    } else {
        "match requested authority before resolution and check every answer"
    }
}

fn bypass_dns_matching(plan: &deep_capture_api::RoutingPlan) -> &'static str {
    if plan.direct_socket.is_some() {
        "refused-for-direct-bypass"
    } else {
        "requested-authority-before-resolution"
    }
}

fn direct_bypass_policy() -> Value {
    json!({
        "scope": "exact-final-client",
        "matching": "destination-ip-and-port",
        "action": "keep-original-route",
        "dns_rules": "refused",
    })
}

fn direct_component_authority(component: &fragcap::deep_capture::DirectSocketComponent) -> Value {
    json!({
        "target_id": component.target_id,
        "bypass": direct_bypass_policy(),
        "final_role": component.final_role,
        "tcp": component.tcp,
        "udp": component.udp,
        "max_flows": component.max_flows,
        "max_packets": component.max_packets,
        "administrator_required": component.administrator_required,
        "component_version": component.component_version,
        "candidate_wait_ms": fragcap::deep_capture::DIRECT_CANDIDATE_DECISION_WAIT_MS,
        "selected_retirement_grace_ms": fragcap::deep_capture::DIRECT_SELECTED_RETIRE_GRACE_MS,
        "component_identity": "certified WinDivert 2.2.2-A x64 exact SHA-256 set",
    })
}

fn validate_authorization_target(
    store: &Store,
    args: &DeepCaptureArgs,
    mode: deep_capture_api::SessionMode,
    protocol: Option<CompatibilityProtocol>,
) -> Result<AuthorizationTargetAuthority, CliError> {
    let target = resolve_target(store, args)?;
    let target_id = target
        .id
        .ok_or_else(|| CliError::usage("resolved target has no local row id"))?;
    if args.controlled_target {
        require_controlled_target(&target)?;
    }
    let launch_case = selected_launch_case(&target, args)?;
    let inspection_scope = resolve_cli_inspection_scope(args.inspect_scope);
    if args
        .launch_case
        .map(CompatibilityLaunchCase::from)
        .is_some_and(|declared| declared != launch_case)
    {
        return Err(CliError::usage(
            "declared launch case does not match the resolved target",
        ));
    }
    let facts = store
        .compatibility_facts_for_target(target_id)
        .map_err(|error| CliError::failure(error.to_string()))?;
    deep_capture_api::validate_compatibility_prerequisites(
        mode,
        args.controlled_target,
        &facts,
        library_launch_case(launch_case),
        &requested_compatibility_case(
            args,
            current_scoped_compatibility_case(
                launch_case,
                args.proxy_family,
                protocol.unwrap_or(CompatibilityProtocol::Routing),
                inspection_scope.requested,
                inspection_scope.effective,
                inspection_scope.middleware_handling,
                inspection_scope.policy_id,
            ),
        ),
    )
    .map_err(cli_error_from_library_refusal)?;
    Ok(AuthorizationTargetAuthority::from_target(
        &target,
        launch_case,
        inspection_scope,
    ))
}

pub fn run(
    args: &DeepCaptureArgs,
    authorization: &mut dyn DeepCaptureAuthorizationInput,
    emitter: &mut Emitter,
) -> Result<Exit, CliError> {
    let mut outcome = match run_with_outcome(args, authorization, emitter, None) {
        Ok(outcome) => outcome,
        Err(error) if !emitter.is_json() => {
            let target = crate::workflow_help::target_reference(
                args.selector.as_deref(),
                args.target.as_deref(),
                args.id,
            );
            let command_context = crate::workflow_help::CalibrationCommandContext::for_deep_capture(
                args,
                local_store_path(args.local_db.as_deref()).ok(),
            );
            return Err(crate::workflow_help::actionable_error(
                error,
                target,
                None,
                crate::workflow_help::WorkflowVerb::DeepCapture,
                Some(&command_context),
            ));
        }
        Err(error) => return Err(error),
    };
    if outcome.inspection_recovery_needed()
        && args.retry_game_scope
        && outcome.inspection_scope.effective == CompatibilityInspectionScope::LaunchChain
    {
        let retry_args = game_scope_retry_args(args)?;
        let predecessor_attempt = outcome.authorization_plan_id.clone();
        let predecessor_bundle = outcome.bundle.clone();
        let retry_outcome = run_with_outcome(
            &retry_args,
            authorization,
            emitter,
            Some(&outcome.retry_authorization),
        )?;
        emitter.event(&Event::DeepCaptureScopeRetry {
            predecessor_attempt,
            successor_attempt: retry_outcome.authorization_plan_id.clone(),
            predecessor_scope: CompatibilityInspectionScope::LaunchChain
                .as_str()
                .to_string(),
            successor_scope: CompatibilityInspectionScope::ExactGame.as_str().to_string(),
            predecessor_bundle: predecessor_bundle
                .as_ref()
                .map(|path| path.display().to_string()),
            successor_bundle: retry_outcome
                .bundle
                .as_ref()
                .map(|path| path.display().to_string()),
        });
        emitter.progress(
            "The reviewed plan permits one fresh exact-game successor. The failed launch-chain result and bundle remain unchanged.",
        );
        outcome = retry_outcome;
    }
    if outcome.inspection_recovery_needed()
        && args.fallback_capture
        && outcome.passive_fallback_ready
    {
        let retained_target_packets = outcome.retained_target_packets.unwrap_or(0);
        let (evidence_windows, omissions) = passive_fallback_lineage(&outcome);
        emitter.event(&Event::DeepCaptureFallback {
            attempt_identity: outcome.authorization_plan_id.clone(),
            effective_mode: "capture".to_string(),
            reason: "deep-capture-failed-passive-evidence-retained".to_string(),
            retained_target_packets,
            evidence_windows,
            omissions,
        });
        emitter.progress(&format!(
            "Deep Capture did not establish application inspection. Packet-only Capture evidence remains under the observed window (retained target packets: {retained_target_packets}); no positive inspection fact was created."
        ));
        return Ok(Exit::SUCCESS);
    }
    match outcome.terminal_error {
        Some(error) if !emitter.is_json() && outcome.disposition == RunDisposition::Interrupted => {
            let target = crate::workflow_help::target_reference(
                args.selector.as_deref(),
                args.target.as_deref(),
                args.id,
            );
            let command_context = crate::workflow_help::CalibrationCommandContext::for_deep_capture(
                args,
                local_store_path(args.local_db.as_deref()).ok(),
            );
            Err(crate::workflow_help::actionable_error(
                error,
                target,
                Some(crate::workflow_help::FirstRunRefusal::Authorization),
                crate::workflow_help::WorkflowVerb::DeepCapture,
                Some(&command_context),
            ))
        }
        Some(error) => Err(error),
        None => {
            if outcome.disposition == RunDisposition::Declined && !emitter.is_json() {
                let target = crate::workflow_help::target_reference(
                    args.selector.as_deref(),
                    args.target.as_deref(),
                    args.id,
                );
                let command_context =
                    crate::workflow_help::CalibrationCommandContext::for_deep_capture(
                        args,
                        local_store_path(args.local_db.as_deref()).ok(),
                    );
                emitter.progress(&format!(
                    "Next command:  {}",
                    crate::workflow_help::next_command(
                        crate::workflow_help::FirstRunRefusal::Authorization,
                        target,
                        Some(&command_context),
                    )
                ));
            }
            Ok(Exit::SUCCESS)
        }
    }
}

fn game_scope_retry_args(args: &DeepCaptureArgs) -> Result<DeepCaptureArgs, CliError> {
    let mut retry = args.clone();
    retry.inspect_scope = InspectionScopeArg::Game;
    retry.launcher_proxy = None;
    retry.retry_game_scope = false;
    retry.bundle = game_scope_retry_bundle(args.bundle.as_deref())?;
    Ok(retry)
}

fn game_scope_retry_bundle(base: Option<&Path>) -> Result<Option<PathBuf>, CliError> {
    let Some(base) = base else {
        return Ok(None);
    };
    let file_name = base.file_name().ok_or_else(|| {
        CliError::usage(format!(
            "the Deep Capture bundle path {} cannot identify a game-scope retry destination",
            base.display()
        ))
    })?;
    let mut sibling = file_name.to_os_string();
    sibling.push("-game-scope-retry");
    Ok(Some(
        base.parent().unwrap_or_else(|| Path::new("")).join(sibling),
    ))
}

pub(crate) fn passive_fallback_lineage(outcome: &RunOutcome) -> (Vec<String>, Vec<String>) {
    let mut evidence_windows = outcome
        .observation_windows
        .iter()
        .map(|window| window.as_str().to_string())
        .collect::<Vec<_>>();
    evidence_windows.sort();
    evidence_windows.dedup();
    let mut omissions = vec!["application-inspection-not-established".to_string()];
    if evidence_windows.is_empty()
        || evidence_windows
            .iter()
            .any(|window| window == "unavailable")
    {
        omissions.push("passive-evidence-window-unavailable".to_string());
    }
    (evidence_windows, omissions)
}

fn passive_fallback_evidence_is_usable(
    retained_target_packets: Option<u64>,
    cleanup: &[deep_capture_api::CleanupResult],
    artifacts: &[deep_capture_api::ArtifactResult],
    event_failures: &[deep_capture_api::EventDeliveryFailure],
) -> bool {
    retained_target_packets.is_some()
        && event_failures.is_empty()
        && cleanup.iter().all(|result| {
            matches!(
                result.status,
                deep_capture_api::CleanupStatus::Released
                    | deep_capture_api::CleanupStatus::NotNeeded
            )
        })
        && artifacts.iter().all(|artifact| {
            !artifact.required
                || matches!(artifact.status, deep_capture_api::ArtifactStatus::Written)
        })
        && artifacts.iter().any(|artifact| {
            artifact.role == "pcapng"
                && matches!(artifact.status, deep_capture_api::ArtifactStatus::Written)
        })
}

pub(crate) struct RunOutcome {
    pub observation_windows: Vec<deep_capture_api::EvidenceWindow>,
    pub disposition: RunDisposition,
    pub terminal_error: Option<CliError>,
    pub retained_target_packets: Option<u64>,
    pub inspection_scope: ResolvedCliInspectionScope,
    pub authorization_plan_id: String,
    pub bundle: Option<PathBuf>,
    pub retry_authorization: InheritedRetryAuthorization,
    pub passive_fallback_ready: bool,
    inspection_succeeded: bool,
}

impl RunOutcome {
    pub(crate) fn inspection_recovery_needed(&self) -> bool {
        inspection_recovery_needed(self.disposition, self.inspection_succeeded)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RunDisposition {
    Declined,
    Completed,
    Interrupted,
    Failed,
}

fn inspection_recovery_needed(disposition: RunDisposition, inspection_succeeded: bool) -> bool {
    disposition == RunDisposition::Failed
        || (disposition == RunDisposition::Completed && !inspection_succeeded)
}

fn require_prior_recovery_settled_at(root: &Path) -> Result<(), CliError> {
    let root = match root.canonicalize() {
        Ok(root) => root,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => root.to_path_buf(),
        Err(error) => {
            return Err(CliError::failure(format!(
                "cannot inspect prior Deep Capture sessions: {error}"
            )))
        }
    };
    let pending =
        crate::doctor::fix::pending_all_deep_capture_recovery(&root).map_err(|errors| {
            CliError::failure(format!(
            "cannot prove prior Deep Capture sessions are settled; run `fragcap doctor --fix`: {}",
            errors.join("; ")
        ))
        })?;
    if pending.is_empty() {
        Ok(())
    } else {
        Err(CliError::usage(format!(
            "prior Deep Capture recovery is required before a new plan can be authorized; run `fragcap doctor --fix`: {}",
            pending.join("; ")
        )))
    }
}

pub(crate) fn require_prior_recovery_settled() -> Result<(), CliError> {
    let root = paths::deep_capture_session_dir()
        .ok_or_else(|| CliError::failure("current-user session storage path is unavailable"))?;
    require_prior_recovery_settled_at(&root)
}

pub(crate) fn run_with_outcome(
    args: &DeepCaptureArgs,
    authorization: &mut dyn DeepCaptureAuthorizationInput,
    emitter: &mut Emitter,
    inherited_authorization: Option<&InheritedRetryAuthorization>,
) -> Result<RunOutcome, CliError> {
    if !args.launch {
        return Err(CliError::usage(
            "Deep Capture requires --launch: fragcap must start the selected game to bind its exact process generation and route",
        ));
    }
    if args.inspect_scope != InspectionScopeArg::LaunchChain
        && matches!(
            args.launcher_proxy,
            Some(LauncherProxyArg::SocksOnly | LauncherProxyArg::HttpAndSocks)
        )
    {
        return Err(CliError::usage(
            "launcher proxy exposure requires explicit --inspect-scope launch-chain",
        ));
    }
    if args.legacy_trust_ca || args.legacy_yes {
        return Err(CliError::usage(
            "Deep Capture --trust-ca and --yes no longer authorize a session; review the complete interactive plan or use --authorize-stdin and return its exact plan identifier",
        ));
    }
    if args.restart_warm && args.authorize_stdin {
        return Err(CliError::usage(
            "--restart-warm requires its operator-close step in an interactive terminal and cannot use --authorize-stdin",
        ));
    }
    let calibration = args.calibrate.map(calibration_phase);
    let selected_protocol = args.calibration_protocol.map(calibration_protocol);
    if calibration.is_some() && selected_protocol.is_none() {
        return Err(CliError::usage(
            "compatibility calibration requires --calibration-protocol",
        ));
    }
    if calibration == Some(CalibrationPhase::Reachability)
        && selected_protocol != Some(CompatibilityProtocol::Routing)
    {
        return Err(CliError::usage(
            "reachability calibration requires --calibration-protocol routing",
        ));
    }
    if calibration == Some(CalibrationPhase::Tls)
        && selected_protocol == Some(CompatibilityProtocol::Routing)
    {
        return Err(CliError::usage(
            "TLS calibration requires one concrete protocol, not routing",
        ));
    }
    validate_requested_deadlines(args)?;
    validate_proxy_bypass(args)?;
    if calibration == Some(CalibrationPhase::Reachability) && (args.har || args.key_log) {
        return Err(CliError::usage(
            "reachability calibration does not change trust or produce HAR or TLS key logs",
        ));
    }
    if emitter.is_json() && !args.authorize_stdin {
        return Err(CliError::usage(
            "JSON Deep Capture requires --authorize-stdin and the exact emitted plan identifier",
        ));
    }
    if !args.authorize_stdin && !authorization.is_terminal() {
        return Err(CliError::usage(
            "Deep Capture requires an interactive terminal or --authorize-stdin",
        ));
    }
    if effective_direct_route(args) && !cfg!(all(windows, feature = "direct-route")) {
        return Err(CliError::usage(
            "direct route requires a Windows build with the direct-route feature",
        ));
    }
    let mode = match calibration {
        None => deep_capture_api::SessionMode::Capture,
        Some(CalibrationPhase::Reachability) => {
            deep_capture_api::SessionMode::ReachabilityCalibration
        }
        Some(CalibrationPhase::Tls) => deep_capture_api::SessionMode::TlsCalibration,
    };
    let target_label = args
        .selector
        .as_deref()
        .or(args.target.as_deref())
        .map(str::to_string)
        .or_else(|| args.id.map(|id| id.to_string()))
        .unwrap_or_default();
    if !args.controlled_target {
        crate::ca::load_for_deep_capture()?;
    }
    let store = Rc::new(RefCell::new(open_local_store(args.local_db.as_deref())?));
    let restart = run_warm_restart(args, &store.borrow(), emitter)?;
    let pending_session_id = session_id();
    let bundle = bundle_root(args.bundle.as_deref(), &pending_session_id)?;
    validate_bundle_root(&bundle)?;
    require_prior_recovery_settled()?;
    let mut target_authority =
        validate_authorization_target(&store.borrow(), args, mode, selected_protocol)?;
    let resolved_inspection_scope = target_authority.inspection_scope;
    let deadlines =
        CalibrationDeadlines::from_args(args).for_launch_case(args, target_authority.launch_case);
    if args.controlled_target {
        target_authority.resolved_launch = controlled_launch_authority();
    } else {
        let target = resolve_target(&store.borrow(), args)?;
        let (_, prepared, authority) = prepare_capture_authority(
            args,
            &target,
            &bundle,
            deadlines,
            target_authority.launch_case,
            emitter,
        )?;
        target_authority.resolved_launch = authority;
        drop(prepared);
    }
    // Read-only target preflight precedes recipient authentication; the proof
    // still precedes authorization, output creation and every session effect.
    let recipient = Rc::new(super::bundle::resolve_output_recipient(
        args.output_recipient.as_deref(),
        &bundle,
        args.controlled_target,
        |access| {
            emitter.event_checked(&Event::DeepCaptureOutputAccess {stage:"recipient-authentication".into(),access:access.clone()})
                .and_then(|()| emitter.required_human_checked(&format!("Authenticate the exact output recipient from a normal desktop within 60 seconds:\n{}\n", access["command"].as_str().unwrap_or("unavailable"))))
                .and_then(|()| emitter.flush())
                .map_err(|error| CliError::failure(error.to_string()))
        },
    )?);
    let client_identity = load_client_identity(args)?;
    let authority_created = SystemTime::now();
    let prepared_authority = if args.controlled_target {
        deep_capture_api::NativeProxyAdapter::prepare_authority(
            authority_created,
            SESSION_CA_LIFETIME,
        )
        .map_err(cli_error_from_library_refusal)?
    } else {
        crate::ca::load_for_deep_capture()?
    };
    let authorization_plan = build_authorization_plan(
        AuthorizationPlanContext {
            recipient: &recipient,
            args,
            mode,
            protocol: selected_protocol,
            session_id: &pending_session_id,
            bundle: &bundle,
            deadlines,
            target_authority,
            authority_created,
        },
        &prepared_authority,
    )?;
    crate::orchestrator::install_interrupt_handler();
    if let Some(inherited) = inherited_authorization {
        authorization_plan.emit(emitter)?;
        if !inherited_retry_target_matches(
            &inherited.target_authority,
            &authorization_plan.target_authority,
        ) {
            authorization_outcome(
                emitter,
                &authorization_plan,
                "drifted",
                "target launch authority differs from the predecessor authorization",
            )?;
            return Err(CliError::usage(
                "the target launch authority changed after the predecessor authorization; no successor effects were applied",
            ));
        }
    } else {
        match authorize_plan(args, authorization, emitter, &authorization_plan)? {
            AuthorizationDecision::Authorized => {}
            AuthorizationDecision::Declined => {
                emitter.progress("Deep Capture declined; no effects were applied");
                return Ok(RunOutcome {
                    observation_windows: Vec::new(),
                    disposition: RunDisposition::Declined,
                    terminal_error: None,
                    retained_target_packets: None,
                    inspection_scope: resolved_inspection_scope,
                    authorization_plan_id: authorization_plan.id.clone(),
                    bundle: None,
                    retry_authorization: authorization_plan.inherited_retry_authorization(),
                    passive_fallback_ready: false,
                    inspection_succeeded: false,
                });
            }
            AuthorizationDecision::Interrupted => {
                return Ok(RunOutcome {
                    observation_windows: Vec::new(),
                    disposition: RunDisposition::Interrupted,
                    retained_target_packets: None,
                    inspection_scope: resolved_inspection_scope,
                    authorization_plan_id: authorization_plan.id.clone(),
                    bundle: None,
                    retry_authorization: authorization_plan.inherited_retry_authorization(),
                    passive_fallback_ready: false,
                    inspection_succeeded: false,
                    terminal_error: Some(CliError::failure(
                        "Deep Capture authorization was interrupted; no effects were applied",
                    )),
                });
            }
        }
    }
    recipient.revalidate().map_err(|error| {
        CliError::failure(format!(
            "output recipient proof changed after authorization: {error}; no effects were applied"
        ))
    })?;
    let current_target_authority =
        validate_authorization_target(&store.borrow(), args, mode, selected_protocol)?;
    if !stored_target_authority_matches(
        &authorization_plan.target_authority,
        &current_target_authority,
    ) {
        authorization_outcome(
            emitter,
            &authorization_plan,
            "drifted",
            "target launch authority changed after authorization",
        )?;
        return Err(CliError::usage(
            "the target launch authority changed after authorization; no effects were applied",
        ));
    }
    if !authorization_authority_is_current(authorization_plan.authority_expires, SystemTime::now())
    {
        authorization_outcome(
            emitter,
            &authorization_plan,
            "expired",
            "prepared certificate authority expired before execution",
        )?;
        return Err(CliError::usage(
            "the Deep Capture authorization plan expired before execution; prepare and authorize a fresh plan",
        ));
    }
    if !args.controlled_target {
        let current = crate::ca::load_for_deep_capture()?;
        if current.sha256_fingerprint() != prepared_authority.sha256_fingerprint() {
            return Err(CliError::failure("installation CA changed after authorization; no effects were applied; run elevated `fragcap ca repair`"));
        }
    }
    let authorization_reason = if let Some(inherited) = inherited_authorization {
        format!(
            "predecessor plan {} authorized this one bounded exact-game successor",
            inherited.predecessor_plan_id
        )
    } else if args.authorize_stdin {
        "exact plan identifier matched and target authority remained current".to_string()
    } else {
        "operator approved exact plan and target authority remained current".to_string()
    };
    authorization_outcome(
        emitter,
        &authorization_plan,
        "authorized",
        &authorization_reason,
    )?;
    let config = deep_capture_api::SessionConfig {
        target: target_label,
        launch_case: args
            .launch_case
            .map(CompatibilityLaunchCase::from)
            .map(library_launch_case),
        mode,
        calibration_protocol: selected_protocol,
        controlled: args.controlled_target,
        bundle: bundle.clone(),
        trust_ca: calibration != Some(CalibrationPhase::Reachability),
        har: args.har,
        key_log: args.key_log,
        client_identity: args.client_certificate.is_some(),
        proxy_bypass: args.proxy_bypass.clone(),
        launcher_exposure: launcher_exposure(args),
        direct_socket: effective_direct_route(args),
        sensitive_retention: selected_retention(args),
        deadlines: deep_capture_api::Deadlines {
            launch: deadlines.launch,
            observation: deadlines.observation,
            route_owner_release: deadlines.route_owner_release,
            shutdown: deadlines.shutdown,
            cleanup: deadlines.cleanup,
        },
    };

    let selected = Rc::new(RefCell::new(None));
    let selected_launch_case = Rc::new(RefCell::new(None));
    let runtime = Rc::new(RefCell::new(LibraryRuntime {
        dispatch: (!args.controlled_target
            && matches!(
                authorization_plan.target_authority.launch_case,
                CompatibilityLaunchCase::SteamProtocolCold
                    | CompatibilityLaunchCase::SteamProtocolWarm
            ))
        .then_some(fragcap::deep_capture::DispatchOutcome::NotAttempted),
        output_access: Some(fragcap::deep_capture::BundleAccessVerification {
            recipient_sid: recipient.sid().into(),
            proof_kind: recipient.proof_kind().into(),
            state: "unresolved".into(),
            paths: Vec::new(),
            limitations: vec!["Final recipient verification has not completed.".into()],
        }),
        ..LibraryRuntime::default()
    }));
    let observation_context = deep_capture_api::NativeObservationContext::default();
    let listener_reservation = deep_capture_api::NativeListenerReservation::default();
    let emitter = Rc::new(RefCell::new(emitter));
    let prepared_capture = Rc::new(RefCell::new(None));
    let mut adapters = deep_capture_api::AdapterSet {
        boundaries: Box::new(fragcap::deep_capture::AllowBoundaries),
        targets: Box::new(LibraryTargetAdapter {
            args,
            store: Rc::clone(&store),
            authorized: authorization_plan.target_authority.clone(),
            bundle: bundle.clone(),
            deadlines,
            emitter: Rc::clone(&emitter),
            prepared_capture: Rc::clone(&prepared_capture),
            selected: Rc::clone(&selected),
            selected_launch_case: Rc::clone(&selected_launch_case),
        }),
        endpoints: Box::new(LibraryEndpointAdapter {
            family: args.proxy_family,
            reservation: listener_reservation.clone(),
        }),
        clock: Box::new(LibraryClockAdapter {
            started: Instant::now(),
        }),
        identifiers: Box::new(LibraryIdentifierAdapter {
            session_id: Some(pending_session_id.clone()),
            plan_id: Some(authorization_plan.id.clone()),
        }),
        proxy: Box::new({
            let mut proxy = deep_capture_api::NativeProxyAdapter::default()
                .with_prepared_authority(prepared_authority)
                .with_observation_context(observation_context.clone())
                .with_exact_upstream_grants(args.proxy_allow_destination.clone())
                .with_application_artifact(bundle.join("application.jsonl"))
                .with_proxy_lifecycle_artifact(bundle.join("proxy.jsonl"))
                .with_key_log_artifact(bundle.join("tls-keylog.log"))
                .with_listener_reservation(listener_reservation)
                .with_payload_capture(!args.no_payload);
            if let Some(identity) = client_identity {
                proxy = proxy.with_client_identity(identity);
            }
            if !args.controlled_target {
                use deep_capture_api::RequestedInspectionScope;
                let requested = match authorization_plan
                    .target_authority
                    .inspection_scope
                    .requested
                {
                    CompatibilityRequestedInspectionScope::Auto => RequestedInspectionScope::Auto,
                    CompatibilityRequestedInspectionScope::ExactGame => {
                        RequestedInspectionScope::ExactGame
                    }
                    CompatibilityRequestedInspectionScope::LaunchChain => {
                        RequestedInspectionScope::LaunchChain
                    }
                };
                if let Some(decider) = deep_capture_api::ExactGameDecider::for_session(
                    observation_context.clone(),
                    requested,
                    config.direct_socket,
                    &pending_session_id,
                ) {
                    proxy = proxy.with_inspection_decider(Arc::new(decider));
                }
            }
            proxy
        }),
        trust: Box::new(LibraryTrustAdapter {
            controlled: args.controlled_target,
            runtime: Rc::clone(&runtime),
        }),
        routing: selected_routing_adapter(args, observation_context.clone(), &bundle)?,
        launch: Box::new(LibraryLaunchAdapter),
        capture: Box::new(LibraryCaptureAdapter {
            args,
            emitter: Rc::clone(&emitter),
            prepared: Rc::clone(&prepared_capture),
            selected: Rc::clone(&selected),
            runtime: Rc::clone(&runtime),
            observation_context,
            mode,
            route_owner_steps: Vec::new(),
            phase_timing: Vec::new(),
            capture_deadlines: deep_capture_api::Deadlines::default(),
        }),
        facts: Box::new(LibraryFactAdapter {
            store: Rc::clone(&store),
            selected_launch_case: Rc::clone(&selected_launch_case),
            runtime: Rc::clone(&runtime),
            controlled: args.controlled_target,
            family: args.proxy_family,
            inspection_scope: authorization_plan.target_authority.inspection_scope,
            route_identity: planned_route_identity(args),
        }),
        artifacts: Box::new(LibraryArtifactAdapter {
            gameplay_input: args.report_gameplay.then_some(authorization),
            recipient: Rc::clone(&recipient),
            emitter: Rc::clone(&emitter),
            selected: Rc::clone(&selected),
            selected_launch_case: Rc::clone(&selected_launch_case),
            runtime: Rc::clone(&runtime),
            deadlines,
            requested_launch: args.wait,
            requested_observation: args.duration,
            family: args.proxy_family,
            protocol: selected_protocol,
            inspection_scope: authorization_plan.target_authority.inspection_scope,
            routing: None,
            owner_lease: None,
        }),
        events: Box::new(LibraryEventAdapter {
            args,
            emitter: Rc::clone(&emitter),
            selected: Rc::clone(&selected),
            selected_launch_case: Rc::clone(&selected_launch_case),
            runtime: Rc::clone(&runtime),
            bundle: bundle.clone(),
            progress: session_ux::SessionProgress::default(),
        }),
    };
    let preflight = deep_capture_api::DeepCapture::preflight(config, &mut adapters);
    let prepared = match preflight {
        Ok(prepared) => prepared,
        Err(refusal) => {
            if let Some(restart) = &restart {
                emit_restart_outcome(
                    &mut emitter.borrow_mut(),
                    restart,
                    "preflight",
                    "refused",
                    Some(restart.plan.cold_case()),
                    "ordinary Deep Capture preflight refused the freshly resolved cold plan",
                );
            }
            return Err(cli_error_from_library_refusal(refusal));
        }
    };

    authorization_plan.validate_prepared_route(prepared.plan())?;

    let routing = &prepared.plan().routing;
    let bypass = routing
        .bypass
        .as_ref()
        .expect("implemented routing plan carries bypass policy");
    let operator_rules = bypass
        .operator_rules()
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    let environment_variables = routing
        .effects
        .iter()
        .map(|effect| effect.destination.clone())
        .collect::<Vec<_>>();
    emitter.borrow_mut().event(&Event::DeepCaptureRoutingPlan {
        operator_rules: operator_rules.clone(),
        infrastructure: bypass.infrastructure(),
        environment_variables,
        dns_matching: bypass_dns_matching(routing),
        direct_bypass: routing
            .direct_socket
            .as_ref()
            .map(|_| direct_bypass_policy()),
    });
    let environment_summary = if routing.effects.is_empty() {
        "none (managed launcher uses its native environment)".to_string()
    } else {
        routing
            .effects
            .iter()
            .map(|effect| {
                format!(
                    "{}:{}",
                    effect.destination,
                    if matches!(effect.value, deep_capture_api::RouteValueSource::Remove) {
                        "remove"
                    } else {
                        "set"
                    }
                )
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    emitter.borrow_mut().required_human(&format!(
        "Deep Capture routing plan\n  proxy bypass rules: {}\n  session infrastructure: {}\n  managed environment: {}\n  DNS policy: {}\n  fallback: {}\n",
        if operator_rules.is_empty() {
            "none".to_string()
        } else {
            operator_rules.join(", ")
        },
        bypass.infrastructure(),
        environment_summary,
        dns_policy(routing),
        if authorization_plan.target_authority.resolved_launch.pointer("/managed_launch/direct_alternate").is_some_and(|value| !value.is_null()) {
            "one exact direct client attempt if cold platform creation fails before title dispatch and no game process is present"
        } else {
            "none"
        },
    ));

    if let Some(restart) = &restart {
        let preflight_case = selected_launch_case
            .borrow()
            .expect("successful preflight retained its exact launch case");
        let same_authority = {
            let preflight_target = selected.borrow();
            let preflight_target = preflight_target
                .as_ref()
                .expect("successful preflight retained its exact target");
            WarmRestartAuthority::from_target(preflight_target) == restart.authority
        };
        if !same_authority || library_launch_case(preflight_case) != restart.plan.cold_case() {
            emit_restart_outcome(
                &mut emitter.borrow_mut(),
                restart,
                "preflight",
                "changed-target",
                Some(library_launch_case(preflight_case)),
                "preflight resolved a different target launch authority than the cold transition",
            );
            return Err(CliError::usage(
                "the target launch declaration changed before authorization; no effects were applied",
            ));
        }
        emit_restart_outcome(
            &mut emitter.borrow_mut(),
            restart,
            "preflight",
            "cold-ready",
            Some(restart.plan.cold_case()),
            "ordinary preflight retained the exact cold target authority and accepted the plan",
        );
        emit_restart_outcome(
            &mut emitter.borrow_mut(),
            restart,
            "launch-authorization",
            "authorized",
            Some(restart.plan.cold_case()),
            "the exact re-prepared cold plan was authorized by the common session decision",
        );
    }

    let authorization = deep_capture_api::Authorization::approved(prepared.plan().id.clone());
    let report = prepared
        .into_session(adapters)
        .run_to_completion(authorization);
    let assessment = calibration.map(|phase| {
        let runtime = runtime.borrow();
        let mut assessment = crate::commands::assessment::AttemptAssessment::from_report(
            &report,
            phase,
            args.calibration_protocol
                .map(calibration_protocol)
                .expect("calibration protocol validated"),
            runtime.process_evidence.as_ref(),
            runtime.retained_target_packets,
            runtime.diagnostics.as_ref(),
        )
        .with_phase_timing(&runtime.phase_timing);
        assessment.process_completeness =
            session_ux::artifact_process_completeness(&report.artifacts);
        let mut value = assessment.json();
        value["artifact_access"] = json!(runtime
            .output_access
            .as_ref()
            .map_or("unresolved", |access| access.state.as_str()));
        value["output_access"] = runtime
            .output_access
            .as_ref()
            .map_or(serde_json::Value::Null, |access| access.as_json());
        emitter.borrow_mut().event(&Event::CalibrationAttempt {
            assessment: value.clone(),
        });
        emitter.borrow_mut().calibration_attempt(value.clone());
        emitter
            .borrow_mut()
            .terminal_human(&session_ux::attempt_diagnosis(
                &value,
                crate::display::selected_stderr_width(std::io::stderr().is_terminal()),
            ));
        assessment
    });
    let inspection_succeeded = assessment.as_ref().map_or_else(
        || {
            runtime
                .borrow()
                .outcomes
                .as_ref()
                .is_some_and(fragcap::deep_capture::OutcomeSummary::inspection_succeeded)
        },
        |assessment| {
            matches!(
                assessment.outcome,
                CalibrationOutcome::ReachedClient | CalibrationOutcome::LocalCaAccepted
            )
        },
    );
    let mut access = runtime.borrow().output_access.as_ref().map(|access| access.as_json())
        .unwrap_or_else(|| json!({"state":"unresolved","recipient_sid":recipient.sid(),"proof_kind":recipient.proof_kind()}));
    if access["state"] != "verified" {
        access["next_command"] = serde_json::Value::Null;
        access["guidance"] = json!(session_ux::UNRESOLVED_ACCESS_GUIDANCE);
    }
    emitter.borrow_mut().event(&Event::DeepCaptureOutputAccess {
        stage: "final-reconciliation".into(),
        access,
    });
    emitter
        .borrow_mut()
        .terminal_human(&session_ux::terminal_summary_with_access(
            report.snapshot.outcome,
            report.is_complete(),
            &report.artifacts,
            &report.snapshot.cleanup,
            runtime.borrow().output_access.as_ref(),
            crate::display::selected_stderr_width(std::io::stderr().is_terminal()),
        ));
    emitter.borrow_mut().terminal_human(&format!(
        "Requested launch: {}; effective launch: {} ms from capture arm; requested observation: {}; effective observation: {} ms from verified client acquisition; Capture preparation allowance: {} ms; return allowance: {} ms; capture attempt ceiling: {} ms; total phase ceiling: {} ms\n",
        args.wait.map(|value| format!("{} ms", CalibrationDeadlines::milliseconds(value))).unwrap_or_else(|| "default".to_string()),
        CalibrationDeadlines::milliseconds(report.snapshot.deadlines.launch),
        args.duration.map(|value| format!("{} ms", CalibrationDeadlines::milliseconds(value))).unwrap_or_else(|| "default".to_string()),
        CalibrationDeadlines::milliseconds(report.snapshot.deadlines.observation),
        CalibrationDeadlines::milliseconds(fragcap::deep_capture::CAPTURE_PREPARE_ALLOWANCE),
        CalibrationDeadlines::milliseconds(fragcap::deep_capture::CAPTURE_RETURN_ALLOWANCE),
        CalibrationDeadlines::milliseconds(deadlines.capture_attempt_ceiling()),
        CalibrationDeadlines::milliseconds(deadlines.total_attempt_ceiling()),
    ));
    let observation_windows = runtime
        .borrow()
        .diagnostics
        .as_ref()
        .map_or_else(Vec::new, |value| value.observation_windows.clone());
    let retained_target_packets = runtime.borrow().retained_target_packets;
    let passive_fallback_ready = passive_fallback_evidence_is_usable(
        retained_target_packets,
        &report.snapshot.cleanup,
        &report.artifacts,
        &report.event_failures,
    );
    if let Some(root) = paths::deep_capture_session_dir() {
        let maintenance = match crate::session_gc::maintenance(&root, Some(&bundle)) {
            Ok(value) => value,
            Err(error) => {
                json!({"schema_version":1,"complete":false,"limitations":[error.to_string()]})
            }
        };
        emitter.borrow_mut().event(&Event::SessionCollection {
            report: maintenance.clone(),
        });
        emitter
            .borrow_mut()
            .terminal_human(&session_ux::collection_summary(
                &maintenance,
                crate::display::selected_stderr_width(std::io::stderr().is_terminal()),
            ));
    }
    append_attempt_history(
        &mut store.borrow_mut(),
        args,
        &authorization_plan,
        &pending_session_id,
        &report,
        &runtime.borrow(),
        &mut emitter.borrow_mut(),
    )?;
    if report.is_complete() {
        Ok(RunOutcome {
            observation_windows,
            disposition: RunDisposition::Completed,
            terminal_error: None,
            retained_target_packets,
            inspection_scope: resolved_inspection_scope,
            authorization_plan_id: authorization_plan.id.clone(),
            bundle: Some(bundle.clone()),
            retry_authorization: authorization_plan.inherited_retry_authorization(),
            passive_fallback_ready,
            inspection_succeeded,
        })
    } else {
        let disposition =
            if report.snapshot.outcome == deep_capture_api::SessionOutcome::Interrupted {
                RunDisposition::Interrupted
            } else {
                RunDisposition::Failed
            };
        let detail = report
            .snapshot
            .failures
            .first()
            .map(|failure| failure.detail.clone())
            .unwrap_or_else(|| "Deep Capture completed with partial results".to_string());
        Ok(RunOutcome {
            observation_windows,
            disposition,
            terminal_error: Some(CliError::failure(detail)),
            retained_target_packets,
            inspection_scope: resolved_inspection_scope,
            authorization_plan_id: authorization_plan.id.clone(),
            bundle: Some(bundle.clone()),
            retry_authorization: authorization_plan.inherited_retry_authorization(),
            passive_fallback_ready,
            inspection_succeeded,
        })
    }
}

fn append_attempt_history(
    store: &mut Store,
    args: &DeepCaptureArgs,
    plan: &AuthorizationPlan,
    session_id: &str,
    report: &deep_capture_api::TerminalReport,
    runtime: &LibraryRuntime,
    emitter: &mut Emitter,
) -> Result<(), CliError> {
    let recorded_at = report
        .snapshot
        .finished_at
        .duration_since(UNIX_EPOCH)
        .map_err(|error| CliError::failure(format!("capture history clock is invalid: {error}")))?
        .as_secs()
        .min(i64::MAX as u64) as i64;
    let scope = plan.target_authority.inspection_scope;
    let selected = plan.target_authority.launch_case;
    let actual = executed_launch_case(selected, runtime.process_evidence.as_ref());
    let selected_launch = selected.as_str();
    let route = planned_route_identity(args).as_str();
    let mut row = CaptureHistory::new(
        report.snapshot.target.id,
        recorded_at,
        env!("CARGO_PKG_VERSION"),
        selected_launch,
        route,
        scope.requested.as_str(),
        scope.effective.as_str(),
    );
    row.session_id = Some(session_id.to_string());
    row.observed_launch = runtime.observed_launch(selected).to_string();
    if report
        .snapshot
        .route_verification
        .as_ref()
        .is_some_and(|value| {
            value.state == deep_capture_api::RouteVerificationState::ReachedSocketOwner
        })
    {
        row.observed_route = route.to_string();
    } else if report.snapshot.route_verification.is_none() {
        row.observed_route = "unavailable".to_string();
    }
    if let Some(summary) = &runtime.outcomes {
        row.process_proof = if summary.exact_receipt_proven() {
            "exact"
        } else if summary.acquisition == fragcap::deep_capture::AcquisitionOutcome::Acquired {
            "partial"
        } else {
            "unknown"
        }
        .to_string();
        if summary.transfer_proven() {
            row.observed_route = summary.route_identity.into();
            row.transfer = "bidirectional".into();
        }
        row.inspection = outcomes::history_inspection(
            summary.inspection,
            report.snapshot.classification_records_lost,
        )
        .into();
        row.cleanup = summary.cleanup.as_str().into();
    }
    row.failure = report
        .snapshot
        .failures
        .first()
        .map(|failure| failure.code.clone());
    if row.failure.is_none() && !report.is_complete() {
        row.failure = Some("session-incomplete".to_string());
    }
    let launch_issue = if actual != selected {
        Some("associated-root-create-failed")
    } else {
        plan.target_authority
            .resolved_launch
            .pointer("/association/reason")
            .and_then(Value::as_str)
    };
    if actual != selected && row.failure.is_none() {
        row.failure = launch_issue.map(str::to_owned);
    }
    row.loss = if report.snapshot.classification_records_lost > 0
        || runtime.process_evidence.as_ref().is_some_and(|evidence| {
            evidence.events_unretained > 0 || evidence.unparseable_events > 0
        }) {
        "observed"
    } else {
        "unknown"
    }
    .to_string();
    let previous = store
        .capture_history_for_target(row.target_id)
        .map_err(|error| CliError::failure(format!("cannot read capture history: {error}")))?
        .into_iter()
        .last();
    let comparison = previous.as_ref().map(|older| older.compare(&row));
    let appended = store.append_capture_history(&row).map_err(|error| {
        emitter.event(&Event::DeepCaptureHistory {
            report: json!({"status":"failed","reason":error.to_string(),"session_id":session_id}),
        });
        CliError::failure(format!(
            "capture history append failed after session cleanup: {error}"
        ))
    })?;
    let drift = match comparison {
        None => json!({"state":"first-attempt"}),
        Some(HistoryComparison::Incomparable(reason)) => {
            json!({"state":"incomparable","reason":reason})
        }
        Some(HistoryComparison::Comparable {
            build_unverified,
            changes,
        }) => {
            json!({"state":"comparable","build_unverified":build_unverified,"changes":changes})
        }
    };
    emitter.event(&Event::DeepCaptureHistory {
        report: json!({"status":"appended","id":appended.id,"pruned":appended.pruned,"session_id":session_id,"drift":drift,
            "selected_launch": selected_launch, "observed_launch": row.observed_launch, "launch_issue": launch_issue,
            "outcome":if report.is_complete() { "completed" } else { row.failure.as_deref().unwrap_or("session-incomplete") }}),
    });
    if let Some(reason) = launch_issue {
        emitter.terminal_human(&format!(
            "Launch method: selected {selected_launch}, observed {} ({reason})\n",
            row.observed_launch
        ));
    }
    emitter.terminal_human(&format!(
        "Capture history: attempt {} retained; {} older rows pruned; drift {}\n",
        appended.id,
        appended.pruned,
        drift["state"].as_str().unwrap_or("unknown")
    ));
    Ok(())
}

fn selected_retention(args: &DeepCaptureArgs) -> deep_capture_api::SensitiveRetention {
    if args.bundle.is_some() || args.retain_bundle {
        deep_capture_api::SensitiveRetention::Retain
    } else {
        deep_capture_api::SensitiveRetention::ManagedHistory
    }
}

fn cli_error_from_library_refusal(refusal: deep_capture_api::PreflightRefusal) -> CliError {
    match refusal.code.as_str() {
        "launch-case-mismatch"
        | "launch-case"
        | "controlled-target"
        | "compatibility"
        | "routing-prerequisite"
        | "capture-prepare"
        | "bundle-destination"
        | "reachability-tls-options"
        | "trust-not-authorized"
        | "proxy-bypass-invalid"
        | "proxy-bypass-infrastructure-collision" => CliError::usage(refusal.detail),
        _ => CliError::failure(refusal.detail),
    }
}

struct DeepCaptureSession {
    session_id: String,
    bundle: PathBuf,
    target: TargetEntry,
    target_id: i64,
    backend: ProxyBackend,
    launch_case: CompatibilityLaunchCase,
    address_family: CompatibilityAddressFamily,
    protocol: Option<CompatibilityProtocol>,
    routing: deep_capture_api::RoutingPlan,
    listen_addr: String,
    listen_port: u16,
    started_at: SystemTime,
}

#[derive(Clone, Debug)]
struct ProxyBackend {
    name: String,
    version: String,
}

#[derive(Clone)]
struct TrustOutcome {
    state: String,
    action: String,
    thumbprint: Option<String>,
    fingerprint: Option<String>,
}

#[derive(Clone)]
struct CleanupResource {
    resource: String,
    status: String,
    reason: String,
}

impl CleanupResource {
    fn new(resource: &str, status: &str, reason: &str) -> Self {
        Self {
            resource: resource.to_string(),
            status: status.to_string(),
            reason: reason.to_string(),
        }
    }
}

struct CleanupReport {
    resources: Vec<CleanupResource>,
}

impl CleanupReport {
    fn new(resources: Vec<CleanupResource>) -> Self {
        Self { resources }
    }

    fn outcome(&self) -> fragcap::deep_capture::CleanupOutcome {
        outcomes::cleanup(
            self.resources
                .iter()
                .map(|resource| resource.status.as_str()),
        )
    }

    fn status(&self) -> &'static str {
        self.outcome().as_str()
    }
}

trait TrustManager {
    fn ensure_trusted(&mut self, confirmed: bool) -> Result<TrustOutcome, CliError>;
    fn cleanup(&mut self, timeout: Duration) -> CleanupResource;
    fn installed_this_session(&self) -> bool;
}

struct ControlledTrustManager;

impl TrustManager for ControlledTrustManager {
    fn installed_this_session(&self) -> bool {
        false
    }

    fn ensure_trusted(&mut self, confirmed: bool) -> Result<TrustOutcome, CliError> {
        if !confirmed {
            return Err(CliError::usage(
                "controlled Deep Capture trust was not confirmed",
            ));
        }
        Ok(TrustOutcome {
            state: "simulated-current-user".to_string(),
            action: "simulated-by-controlled-harness".to_string(),
            thumbprint: Some("controlled-thumbprint".to_string()),
            fingerprint: None,
        })
    }

    fn cleanup(&mut self, _timeout: Duration) -> CleanupResource {
        CleanupResource::new(
            "trust-entry",
            "not-needed",
            "controlled trust manager made no operating-system change",
        )
    }
}

#[cfg(windows)]
fn platform_trust_manager(
    der: Vec<u8>,
    thumbprint: String,
) -> Result<Box<dyn TrustManager>, CliError> {
    Ok(Box::new(WindowsInstallationTrustManager {
        der,
        thumbprint,
    }))
}

#[cfg(not(windows))]
fn platform_trust_manager(
    _der: Vec<u8>,
    _thumbprint: String,
) -> Result<Box<dyn TrustManager>, CliError> {
    Err(CliError::failure(
        "Deep Capture installation CA trust is implemented only on Windows",
    ))
}

#[cfg(windows)]
// WindowsCurrentUserTrustManager is the historical matrix marker. S185 replaces
// its session-root mutation with installation trust verification; the frozen
// v0.10.8 physical reference is not S185 installation evidence.
struct WindowsInstallationTrustManager {
    der: Vec<u8>,
    thumbprint: String,
}

#[cfg(windows)]
impl TrustManager for WindowsInstallationTrustManager {
    fn installed_this_session(&self) -> bool {
        false
    }

    fn ensure_trusted(&mut self, _confirmed: bool) -> Result<TrustOutcome, CliError> {
        let current = crate::ca::load_for_deep_capture()?;
        if current.der() != self.der || current.sha1_thumbprint() != self.thumbprint {
            return Err(CliError::failure("installation CA changed before proxy trust acquisition; run elevated `fragcap ca repair`"));
        }
        Ok(TrustOutcome {
            state: "installation-machine-trusted".to_string(),
            action: "retained-installation-ca".to_string(),
            thumbprint: Some(self.thumbprint.clone()),
            fingerprint: Some(current.sha256_fingerprint().to_string()),
        })
    }

    fn cleanup(&mut self, _timeout: Duration) -> CleanupResource {
        CleanupResource::new(
            "trust-entry",
            "not-needed",
            "installation CA remains trusted across sessions",
        )
    }
}

pub(crate) fn local_store_path(flag: Option<&Path>) -> Result<PathBuf, CliError> {
    paths::local_db_path(flag)
        .or_else(paths::default_local_db_path)
        .ok_or_else(|| CliError::usage("no local store is available; pass --local-db"))
}

pub(crate) fn open_local_store(flag: Option<&Path>) -> Result<Store, CliError> {
    let path = local_store_path(flag)?;
    if paths::local_db_path(flag).is_none() {
        crate::storage_transition::prepare_database(&path).map_err(CliError::failure)?;
    }
    if !path.is_file() {
        return Err(CliError::usage(format!(
            "the local target store {} does not exist; register a target before Deep Capture",
            path.display()
        )));
    }
    Store::open(&path).map_err(|e| CliError::failure(format!("cannot open local store: {e}")))
}

pub(crate) fn validate_bundle_root(path: &Path) -> Result<(), CliError> {
    if !path.exists() {
        return Ok(());
    }
    if !path.is_dir() {
        return Err(CliError::usage(format!(
            "the Deep Capture bundle path {} is not a directory",
            path.display()
        )));
    }
    let mut entries = fs::read_dir(path).map_err(|e| {
        CliError::failure(format!(
            "cannot inspect Deep Capture bundle directory {}: {e}",
            path.display()
        ))
    })?;
    if entries.next().is_some() {
        return Err(CliError::usage(format!(
            "the Deep Capture bundle directory {} is not empty",
            path.display()
        )));
    }
    Ok(())
}

pub(crate) fn resolve_target(
    store: &Store,
    args: &DeepCaptureArgs,
) -> Result<TargetEntry, CliError> {
    resolve_target_input(
        store,
        args.selector.as_deref(),
        args.target.as_deref(),
        args.id,
    )
}

pub(crate) fn resolve_target_input(
    store: &Store,
    positional: Option<&str>,
    explicit: Option<&str>,
    id: Option<i64>,
) -> Result<TargetEntry, CliError> {
    let selector = positional.or(explicit);
    match select_target_input(store, positional, explicit, id)? {
        Selection::Resolved(t) => Ok(*t),
        Selection::NoMatch => Err(CliError::usage(target_resolve::no_match_message(
            store, selector,
        ))),
        Selection::Ambiguous(matches) => {
            let mut msg = format!(
                "the selector is ambiguous ({} targets match); select by handle or `--id`:",
                matches.len()
            );
            for t in &matches {
                msg.push_str(&format!("\n  {}\t{}\t{}", t.handle, t.stable_id, t.name));
            }
            Err(CliError::usage(msg))
        }
    }
}

/// Resolve the target selector without collapsing a clean miss into display text.
///
/// Guided calibration needs the typed `NoMatch` branch to decide whether installed
/// target discovery is permitted. Every other caller keeps using
/// [`resolve_target_input`], so the established diagnostics remain centralized.
pub(crate) fn select_target_input(
    store: &Store,
    positional: Option<&str>,
    explicit: Option<&str>,
    id: Option<i64>,
) -> Result<Selection, CliError> {
    let selector = positional.or(explicit);
    let selection = match (selector, id) {
        (Some(selector), None) => resolve_positional(store, selector),
        (None, Some(id)) => resolve_id(store, id),
        _ => {
            return Err(CliError::usage(
                "exactly one of a target selector, --target, or --id is required",
            ))
        }
    }
    .map_err(|e| CliError::failure(e.to_string()))?;
    Ok(selection)
}

fn loopback_bind_address(family: DeepCaptureProxyFamilyArg) -> SocketAddr {
    match family {
        DeepCaptureProxyFamilyArg::Ipv4 => SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        DeepCaptureProxyFamilyArg::Ipv6 => SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 0),
    }
}

pub(crate) fn require_controlled_target(target: &TargetEntry) -> Result<(), CliError> {
    let test_identity = target.handle == CONTROLLED_TARGET_HANDLE
        && target.stable_id == CONTROLLED_TARGET_STABLE_ID;
    let discovered_test_identity = target.anchor.as_deref() == Some("steam:75000")
        && target.stable_id == fragcap::targets::identifier::anchored_id("steam:75000")
        && target.name == "Sample Target";
    let package_identity = target.handle == PACKAGE_CONTROLLED_TARGET_HANDLE
        && target.stable_id == PACKAGE_CONTROLLED_TARGET_STABLE_ID
        && target.anchor.as_deref() == Some("package:certification");
    if test_identity || discovered_test_identity || package_identity {
        Ok(())
    } else {
        Err(CliError::usage(
            "the controlled Deep Capture harness accepts only its reserved synthetic target",
        ))
    }
}

fn bundle_root(flag: Option<&Path>, session_id: &str) -> Result<PathBuf, CliError> {
    if let Some(path) = flag {
        return std::path::absolute(path).map_err(|error| {
            CliError::usage(format!("cannot resolve exact bundle destination: {error}"))
        });
    }
    let root = paths::deep_capture_session_dir().ok_or_else(|| {
        CliError::usage("no Deep Capture session directory is available; pass --bundle")
    })?;
    Ok(root.join(session_id))
}

fn session_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let nonce = NEXT_SESSION_NONCE.fetch_add(1, Ordering::Relaxed);
    format!("fcap-session-{nanos}-{}-{nonce}", std::process::id())
}

fn launch_case(target: &TargetEntry) -> Result<CompatibilityLaunchCase, CliError> {
    use crate::orchestrator::{exact_launch_instances, running_launch_paths};
    use capture::Association;
    use fragcap::managed_launch::ManagedLaunch;

    match capture::resolve_association(target)? {
        Association::Steam { executable, .. } => {
            let matches = exact_launch_instances(&executable)?;
            if matches.len() > 1 {
                return Err(CliError::usage(
                    "more than one exact associated platform process is running",
                ));
            }
            Ok(steam_launch_case(!matches.is_empty()))
        }
        Association::Stored {
            launch: ManagedLaunch::Direct(client),
            ..
        } => Ok(direct_launch_case(
            !exact_launch_instances(client.executable())?.is_empty(),
        )),
        Association::Stored {
            launch: ManagedLaunch::Publisher(publisher),
            ..
        } => {
            let paths: Vec<_> = publisher
                .stages()
                .iter()
                .map(|stage| stage.executable())
                .collect();
            Ok(classify_publisher_processes(&running_launch_paths(&paths)?))
        }
        Association::Stored { .. } => Err(CliError::usage(
            "no verified direct or publisher launch is available",
        )),
    }
}

fn classify_publisher_processes(running: &[bool]) -> CompatibilityLaunchCase {
    debug_assert!(running.len() >= 2, "publisher chains have root and client");
    if !running[0] && running.iter().skip(1).all(|present| !present) {
        return CompatibilityLaunchCase::PublisherLauncherCold;
    }
    if running[0] && !running[running.len() - 1] {
        return CompatibilityLaunchCase::PublisherLauncherGameStartCleanWarm;
    }
    CompatibilityLaunchCase::PublisherLauncherWarm
}

fn effective_launch_case(
    target: &TargetEntry,
    controlled: bool,
) -> Result<CompatibilityLaunchCase, CliError> {
    if controlled {
        Ok(CompatibilityLaunchCase::DirectExeWarm)
    } else {
        launch_case(target)
    }
}

fn selected_launch_case(
    target: &TargetEntry,
    args: &DeepCaptureArgs,
) -> Result<CompatibilityLaunchCase, CliError> {
    if args.controlled_target {
        Ok(args
            .launch_case
            .map(CompatibilityLaunchCase::from)
            .unwrap_or(effective_launch_case(target, true)?))
    } else {
        effective_launch_case(target, false)
    }
}

fn steam_launch_case(steam_running: bool) -> CompatibilityLaunchCase {
    if steam_running {
        CompatibilityLaunchCase::SteamProtocolWarm
    } else {
        CompatibilityLaunchCase::SteamProtocolCold
    }
}

fn direct_launch_case(client_running: bool) -> CompatibilityLaunchCase {
    if client_running {
        CompatibilityLaunchCase::DirectExeWarm
    } else {
        CompatibilityLaunchCase::DirectExeCold
    }
}

#[cfg(windows)]
fn process_images_running(images: &[String]) -> Result<Vec<bool>, CliError> {
    let observed = process_image_snapshot()?;
    Ok(images
        .iter()
        .map(|image| {
            observed
                .iter()
                .any(|observed| process_image_name_eq(observed, image))
        })
        .collect())
}

/// Return one complete query-only process image inventory. The Tool Help handle
/// represents the snapshot itself and never grants rights to a target process.
#[cfg(windows)]
pub(crate) fn process_image_snapshot() -> Result<Vec<String>, CliError> {
    process_entries_snapshot().map(|entries| entries.into_iter().map(|(_, image)| image).collect())
}

pub(crate) fn existing_platform_identity(executable: &Path) -> Result<(u32, i128), CliError> {
    match crate::orchestrator::exact_launch_instances(executable)?.as_slice() {
        [identity] => Ok(*identity),
        [] => Err(CliError::usage(
            "no exact current-user associated platform process is running",
        )),
        _ => Err(CliError::usage(
            "more than one exact associated platform process is running",
        )),
    }
}

/// Return one complete query-only process identity inventory.
#[cfg(windows)]
pub(crate) fn process_entries_snapshot() -> Result<Vec<(u32, String)>, CliError> {
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let mut images = Vec::new();

    // This is a handle to a read-only process snapshot, not to any process. It
    // supplies the image names needed to distinguish a cold launch from a warm
    // protocol dispatch without requesting rights against Steam or a target.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE || snapshot == 0 {
        return Err(CliError::failure(format!(
            "cannot determine whether declared target processes are already running: {}",
            std::io::Error::last_os_error()
        )));
    }

    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    // SAFETY: the snapshot is live and entry declares its platform structure size.
    if unsafe { Process32FirstW(snapshot, &mut entry) } == 0 {
        let error = std::io::Error::last_os_error();
        // SAFETY: the snapshot handle is closed exactly once before returning.
        unsafe { CloseHandle(snapshot) };
        return Err(CliError::failure(format!(
            "cannot enumerate processes while checking the declared target chain: {error}"
        )));
    }

    loop {
        let end = entry
            .szExeFile
            .iter()
            .position(|value| *value == 0)
            .unwrap_or(entry.szExeFile.len());
        let observed = String::from_utf16_lossy(&entry.szExeFile[..end]);
        images.push((entry.th32ProcessID, observed));
        // SAFETY: the same live snapshot and initialized entry remain valid.
        if unsafe { Process32NextW(snapshot, &mut entry) } == 0 {
            // SAFETY: read immediately after the failed enumeration call.
            let code = unsafe { GetLastError() };
            // SAFETY: the snapshot handle is closed exactly once before returning.
            unsafe { CloseHandle(snapshot) };
            if code == ERROR_NO_MORE_FILES {
                return Ok(images);
            }
            return Err(CliError::failure(format!(
                "cannot finish enumerating processes while checking the declared target chain: {}",
                std::io::Error::from_raw_os_error(code as i32)
            )));
        }
    }
}

#[cfg(not(windows))]
fn process_images_running(_images: &[String]) -> Result<Vec<bool>, CliError> {
    Err(CliError::usage(
        "Deep Capture managed publisher launch is only supported on Windows",
    ))
}

fn real_capture_args(
    args: &DeepCaptureArgs,
    bundle: &Path,
    deadlines: CalibrationDeadlines,
) -> CaptureArgs {
    CaptureArgs {
        selector: args.selector.clone(),
        target: args.target.clone(),
        id: args.id,
        process: None,
        path: None,
        path_regex: None,
        catalog_db: args.catalog_db.clone(),
        local_db: args.local_db.clone(),
        out: Some(bundle.join("capture.fcapng")),
        mode: None,
        sink: Vec::new(),
        duration: Some(deadlines.observation),
        wait: Some(deadlines.launch),
        max_packets: args.max_packets,
        max_bytes: args.max_bytes,
        roles: None,
        scope: ScopeArg::Target,
        direction: Direction::Both,
        interface: args.interface.clone(),
        loopback: true,
        no_payload: args.no_payload,
        ring: None,
        launch: true,
        offline: OfflineArgs::default(),
    }
}

fn controlled_launch_authority() -> Value {
    json!({"kind": "controlled-test-harness"})
}

fn prepare_capture_authority(
    args: &DeepCaptureArgs,
    target: &TargetEntry,
    bundle: &Path,
    deadlines: CalibrationDeadlines,
    launch_case: CompatibilityLaunchCase,
    emitter: &mut Emitter,
) -> Result<(CaptureArgs, capture::PreparedCapture, Value), CliError> {
    let mut capture_args = real_capture_args(args, bundle, deadlines);
    if matches!(
        launch_case,
        CompatibilityLaunchCase::SteamProtocolCold | CompatibilityLaunchCase::SteamProtocolWarm
    ) {
        capture_args.wait = owned_platform_wait(capture_args.wait, deadlines.launch);
    }
    let allow_alternate = effective_direct_route(args)
        && launcher_exposure(args) == deep_capture_api::LauncherProxyExposure::Native
        && resolve_cli_inspection_scope(args.inspect_scope).effective
            == CompatibilityInspectionScope::ExactGame;
    let mut prepared = capture::prepare_managed_target(
        &capture_args,
        target,
        emitter,
        launch_case,
        allow_alternate,
    )?;
    prepared.prepare_shutdown_scope(target)?;
    let authority = prepared.authorization_authority();
    Ok((capture_args, prepared, authority))
}

fn owned_platform_wait(current: Option<Duration>, launch_deadline: Duration) -> Option<Duration> {
    Some(current.map_or(launch_deadline, |value| value.min(launch_deadline)))
}

struct RealCaptureResult {
    dispatch: Option<fragcap::deep_capture::DispatchOutcome>,
    launch_failure: Option<&'static str>,
    launch_attempted: bool,
    result: Result<(), CliError>,
    process_evidence: fragcap::deep_capture::CaptureProcessEvidence,
    process_release_watch: Option<crate::orchestrator::ProcessReleaseWatch>,
    interrupted: bool,
    retained_target_packets: Option<u64>,
    capture_timing: [Option<Duration>; 4],
    capture_statuses: [Option<&'static str>; 3],
    capture_preparation_completed: bool,
}

fn run_real_capture(
    capture_args: &CaptureArgs,
    prepared: capture::PreparedCapture,
    flow_registry: Arc<FlowRegistry>,
    inspection_context: deep_capture_api::NativeObservationContext,
    emitter: &mut Emitter,
) -> RealCaptureResult {
    let mut timing = crate::orchestrator::CaptureTiming::default();
    let mut result = capture::run_prepared_with_flow_registry(
        capture_args,
        emitter,
        prepared,
        Arc::clone(&flow_registry),
        inspection_context,
        &mut timing,
    );
    let process_release_watch = result
        .as_mut()
        .ok()
        .and_then(|outcome| outcome.process_release_watch.take());
    let interrupted = result
        .as_ref()
        .is_ok_and(|outcome| outcome.stop_reason == Some(StopReason::Interrupt));
    let process_evidence = result
        .as_ref()
        .map(|outcome| outcome.process_evidence.clone())
        .unwrap_or_default();
    let retained_target_packets = result
        .as_ref()
        .ok()
        .and_then(|outcome| outcome.retained_packets);
    let capture_timing = timing.intervals();
    let capture_statuses = timing.phase_statuses();
    let result = result.and_then(|outcome| {
        if outcome.exit == Exit::SUCCESS {
            Ok(())
        } else {
            Err(CliError::failure(capture_failure_message(&outcome)))
        }
    });
    RealCaptureResult {
        dispatch: timing.dispatch,
        launch_failure: timing.launch_failure,
        launch_attempted: timing.launch_attempted,
        result,
        process_evidence,
        process_release_watch,
        interrupted,
        retained_target_packets,
        capture_timing,
        capture_statuses,
        capture_preparation_completed: timing.capture_prepare_completed,
    }
}

fn capture_failure_message(outcome: &crate::orchestrator::CaptureOutcome) -> String {
    let Some(
        reason @ (fragcap::StopReason::AcquisitionTimeout
        | fragcap::StopReason::HandoffIncomplete
        | fragcap::StopReason::AmbiguousStageMatch
        | fragcap::StopReason::PlatformExitedBeforeClient
        | fragcap::StopReason::EscapedPlatformClient
        | fragcap::StopReason::PlatformDispatchFailed
        | fragcap::StopReason::PlatformStartFailed
        | fragcap::StopReason::ProcessWatcherLost),
    ) = outcome.stop_reason
    else {
        return format!(
            "packet capture ended with exit code {}",
            outcome.exit.code()
        );
    };
    let reason_code = format!("{reason:?}").to_ascii_lowercase();
    let mut message = format!("packet capture stopped: {reason_code}");
    if reason == fragcap::StopReason::AcquisitionTimeout
        && !outcome.process_evidence.stage_path_limitations.is_empty()
    {
        let reasons = outcome
            .process_evidence
            .stage_path_limitations
            .keys()
            .copied()
            .collect::<Vec<_>>()
            .join(", ");
        message.push_str(&format!("; managed stage identity unverified ({reasons})"));
    }
    message
}

fn controlled_process_evidence(process_id: u32) -> fragcap::deep_capture::CaptureProcessEvidence {
    let started = Timestamp::from_nanos(1);
    let exited = Timestamp::from_nanos(2);
    fragcap::deep_capture::CaptureProcessEvidence {
        launch_pid: Some(process_id),
        launch_at: Some(started),
        events: vec![
            fragcap::ProcessEvent::started(
                process_id,
                0,
                "client.exe",
                "controlled-target",
                started,
            ),
            fragcap::ProcessEvent::Exited {
                pid: process_id,
                at: exited,
            },
        ],
        stage_transitions: vec![
            deep_capture_api::StageTransition {
                kind: deep_capture_api::StageTransitionKind::Matched,
                pid: process_id,
                role: "client".to_string(),
                stage: Some("client".to_string()),
                at: started,
            },
            deep_capture_api::StageTransition {
                kind: deep_capture_api::StageTransitionKind::Exited,
                pid: process_id,
                role: "client".to_string(),
                stage: Some("client".to_string()),
                at: exited,
            },
        ],
        terminal_state: "complete".to_string(),
        stop_reason: Some("controlled-target-exited".to_string()),
        ..fragcap::deep_capture::CaptureProcessEvidence::default()
    }
}

fn run_controlled_target_harness(
    route: &deep_capture_api::AppliedRoute,
    calibration: Option<CalibrationPhase>,
    execution_timeout: Duration,
    on_started: impl FnOnce(u32),
) -> Result<u32, CliError> {
    let proxy = route.proxy();
    let executable = std::env::var_os("FRAGCAP_CONTROLLED_TARGET_EXECUTABLE")
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
        .ok_or_else(|| CliError::failure("cannot locate the controlled target executable"))?;
    let mut command = std::process::Command::new(executable);
    let (http_origin, https_origin) = proxy
        .controlled_origins()
        .ok_or_else(|| CliError::failure("native controlled protocol lab is unavailable"))?;
    command.arg("__controlled-target");
    for (name, value) in route.environment() {
        command.env(name, value);
    }
    for name in route.removed_environment() {
        command.env_remove(name);
    }
    command
        .env(
            "FRAGCAP_NATIVE_PROXY_ENDPOINT",
            proxy.endpoint().address().to_string(),
        )
        .env(
            "FRAGCAP_NATIVE_PROXY_AUTHORIZATION",
            proxy.proxy_authorization(),
        )
        .env("FRAGCAP_CONTROLLED_HTTP_ORIGIN", http_origin.to_string())
        .env("FRAGCAP_CONTROLLED_HTTPS_ORIGIN", https_origin.to_string())
        .env("FRAGCAP_CONTROLLED_CA_DER", encode_hex(proxy.ca_der()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    if calibration == Some(CalibrationPhase::Reachability) {
        command.env("FRAGCAP_CONTROLLED_REQUEST_LIMIT", "1");
    }
    #[cfg(windows)]
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    let mut child = command
        .spawn()
        .map_err(|e| CliError::failure(format!("cannot start controlled target: {e}")))?;
    let process_id = child.id();
    on_started(process_id);
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < execution_timeout => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(None) => {
                let _ = child.kill();
                return Err(CliError::failure(format!(
                    "controlled target exceeded its {} second combined launch and observation deadline",
                    CalibrationDeadlines::seconds(execution_timeout)
                )));
            }
            Err(err) => {
                return Err(CliError::failure(format!(
                    "cannot wait for controlled target: {err}"
                )));
            }
        }
    };
    if status.success() {
        Ok(process_id)
    } else {
        let mut detail = String::new();
        if let Some(stderr) = child.stderr.take() {
            let _ = stderr.take(4096).read_to_string(&mut detail);
        }
        Err(CliError::failure(format!(
            "controlled target exited with status {status}: {detail}"
        )))
    }
}

/// Run the hidden placeholder target used by deterministic Deep Capture tests.
pub fn run_controlled_target(_args: &ControlledTargetArgs) -> Result<Exit, CliError> {
    let proxy = std::env::var("HTTP_PROXY")
        .map_err(|_| CliError::failure("controlled target did not inherit HTTP_PROXY"))?;
    if std::env::var("HTTPS_PROXY").as_deref() != Ok(proxy.as_str()) {
        return Err(CliError::failure(
            "controlled target did not inherit HTTPS_PROXY",
        ));
    }
    if std::env::var("http_proxy").as_deref() != Ok(proxy.as_str())
        || std::env::var("https_proxy").as_deref() != Ok(proxy.as_str())
    {
        return Err(CliError::failure(
            "controlled target did not inherit lowercase HTTP proxy ownership",
        ));
    }
    let socks = std::env::var("ALL_PROXY")
        .map_err(|_| CliError::failure("controlled target did not inherit ALL_PROXY"))?;
    if !socks.starts_with("socks5h://fragcap:") {
        return Err(CliError::failure(
            "controlled target ALL_PROXY is not the authenticated SOCKS5 route",
        ));
    }
    if std::env::var("all_proxy").as_deref() != Ok(socks.as_str()) {
        return Err(CliError::failure(
            "controlled target did not inherit lowercase SOCKS proxy ownership",
        ));
    }
    let address = controlled_env_address("FRAGCAP_NATIVE_PROXY_ENDPOINT")?;
    let expected_no_proxy = address.to_string();
    let no_proxy = std::env::var("NO_PROXY")
        .map_err(|_| CliError::failure("controlled target did not inherit NO_PROXY"))?;
    if std::env::var("no_proxy").as_deref() != Ok(no_proxy.as_str())
        || !no_proxy.split(',').any(|rule| rule == expected_no_proxy)
    {
        return Err(CliError::failure(
            "controlled target did not inherit the exact session bypass value",
        ));
    }
    if !address.ip().is_loopback() {
        return Err(CliError::failure(
            "controlled target proxy endpoint is not loopback",
        ));
    }
    let request_limit = std::env::var("FRAGCAP_CONTROLLED_REQUEST_LIMIT")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(2);
    let authorization = std::env::var("FRAGCAP_NATIVE_PROXY_AUTHORIZATION")
        .map_err(|_| CliError::failure("controlled target did not inherit proxy authorization"))?;
    let http_origin = controlled_env_address("FRAGCAP_CONTROLLED_HTTP_ORIGIN")?;
    let https_origin = controlled_env_address("FRAGCAP_CONTROLLED_HTTPS_ORIGIN")?;
    let ca_der = decode_hex(
        &std::env::var("FRAGCAP_CONTROLLED_CA_DER")
            .map_err(|_| CliError::failure("controlled target did not inherit the session CA"))?,
    )?;
    if std::env::var_os("FRAGCAP_CONTROLLED_TARGET_SKIP_REQUESTS").is_some() {
        return Ok(Exit::SUCCESS);
    }
    deep_capture_api::run_controlled_native_requests(
        address,
        &authorization,
        http_origin,
        https_origin,
        ca_der,
        request_limit > 1,
    )
    .map_err(|error| CliError::failure(format!("controlled native request failed: {error}")))?;
    if std::env::var("FRAGCAP_CONTROLLED_TARGET_FAIL_AFTER")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .is_some_and(|checkpoint| checkpoint <= request_limit)
    {
        return Err(CliError::failure(
            "controlled target stopped at the requested test checkpoint",
        ));
    }
    if let Some(delay_ms) = std::env::var("FRAGCAP_CONTROLLED_TARGET_CHAIN_DELAY_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
    {
        // The installed-package fixture uses this hidden mode as a real
        // launcher-to-client tree. Only the child makes the final request after
        // the delay; the parent has already exercised the early routed path.
        std::thread::sleep(Duration::from_millis(delay_ms));
        let mut child = std::process::Command::new(std::env::current_exe().map_err(|error| {
            CliError::failure(format!("cannot locate the controlled client: {error}"))
        })?);
        child
            .arg("__controlled-target")
            .env_remove("FRAGCAP_CONTROLLED_TARGET_CHAIN_DELAY_MS")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        child.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        let status = child
            .status()
            .map_err(|error| CliError::failure(format!("controlled client failed: {error}")))?;
        return if status.success() {
            Ok(Exit::SUCCESS)
        } else {
            Err(CliError::failure(format!(
                "controlled client exited with status {status}"
            )))
        };
    }
    if let Some(milliseconds) = std::env::var("FRAGCAP_CONTROLLED_TARGET_HOLD_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
    {
        std::thread::sleep(Duration::from_millis(milliseconds));
    }
    Ok(Exit::SUCCESS)
}

fn controlled_env_address(key: &str) -> Result<SocketAddr, CliError> {
    std::env::var(key)
        .map_err(|_| CliError::failure(format!("controlled target did not inherit {key}")))?
        .parse()
        .map_err(|_| CliError::failure(format!("controlled target received invalid {key}")))
}

fn encode_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn decode_hex(value: &str) -> Result<Vec<u8>, CliError> {
    if value.len() & 1 == 1 {
        return Err(CliError::failure(
            "controlled target received invalid CA material",
        ));
    }
    value
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            std::str::from_utf8(pair)
                .ok()
                .and_then(|text| u8::from_str_radix(text, 16).ok())
                .ok_or_else(|| CliError::failure("controlled target received invalid CA material"))
        })
        .collect()
}

/// Read the native journal once for both artifacts and the terminal summary.
/// The proxy alone cannot observe a packet kept on its original route.
struct DirectRouteEvidence {
    artifact: Value,
    exclusions: Value,
}

impl DirectRouteEvidence {
    fn from_prefix(session: &str, prefix: Option<&fragcap::deep_capture::RoutePrefix>) -> Self {
        use fragcap::deep_capture::{operator_exclusion_evidence, LifecycleStreamStatus};
        let prefix = prefix.filter(|route| !session.is_empty() && route.session_id == session);
        let mut route = artifact(
            "route-lifecycle",
            "route.jsonl",
            "route-lifecycle-events",
            "sensitive",
            "application/x-ndjson",
            true,
        );
        if let Some(prefix) = prefix {
            route["finalization"] = json!(match prefix.status {
                LifecycleStreamStatus::Complete => "complete",
                LifecycleStreamStatus::CrashPrefix => "crash-prefix",
                LifecycleStreamStatus::UnknownVersion => "unknown-version",
            });
            route["completeness"] = json!(if prefix.complete() {
                "complete"
            } else {
                "partial"
            });
            route["loss"] = match prefix.dropped_events {
                Some(0) if prefix.complete() => json!({"state":"none","dropped_events":0}),
                Some(0) | None => json!({"state":"unknown"}),
                Some(count) => json!({"state":"observed","dropped_events":count}),
            };
        } else {
            route["finalization"] = json!("unavailable");
            route["completeness"] = json!("unavailable");
            route["loss"] = json!({"state":"unknown"});
        }
        Self {
            artifact: route,
            exclusions: operator_exclusion_evidence(prefix),
        }
    }

    fn exclusion_summary(&self) -> String {
        let evidence = &self.exclusions;
        match evidence["state"].as_str() {
            Some("unobserved") => "No operator exclusions were observed.\n".into(),
            Some(state @ ("observed" | "partial")) => format!(
                "Operator exclusions ({state} evidence) covered {} candidate packets, with {} reinjected and {} lost. Peer delivery is unverified.\n",
                evidence["observed"], evidence["reinjected"], evidence["lost"],
            ),
            _ => "Operator exclusion evidence is unavailable.\n".into(),
        }
    }
}

struct BundleContext<'a> {
    session: &'a DeepCaptureSession,
    observed_launch: &'static str,
    direct_route: Option<DirectRouteEvidence>,
    controlled: bool,
    har_requested: bool,
    key_log_requested: bool,
    sensitive_retention: deep_capture_api::SensitiveRetention,
    observations: &'a [Observation],
    trust: &'a TrustOutcome,
    session_state: &'a str,
    process_evidence: Option<&'a fragcap::deep_capture::CaptureProcessEvidence>,
    flow_summaries: &'a [fragcap::FlowSummary],
    globally_unretained_flow_observations: u64,
    packet_loss: Option<&'a PacketLossSummary>,
    calibration: Option<CalibrationPhase>,
    calibration_outcome: Option<CalibrationOutcome>,
    deadlines: CalibrationDeadlines,
    requested_launch: Option<Duration>,
    requested_observation: Option<Duration>,
    fact_writes: &'a [FactWriteResult],
    phase_timing: &'a [deep_capture_api::PhaseTiming],
    inspection_scope: ResolvedCliInspectionScope,
    failures: &'a [deep_capture_api::StageFailure],
}

fn write_bundle(
    ctx: &BundleContext<'_>,
    emitter: &mut Emitter,
    input: fragcap::deep_capture::OutcomeInput<'_>,
    result: &mut Option<fragcap::deep_capture::OutcomeSummary>,
) -> Result<(), CliError> {
    let packet_truth = ctx.session.bundle.join("capture.fcapng");
    if ctx.controlled {
        write_controlled_pcapng(&packet_truth, ctx.observations)?;
    } else if !packet_truth.is_file() && ctx.session_state == "complete" {
        return Err(CliError::failure(format!(
            "packet capture did not produce {}",
            packet_truth.display()
        )));
    }
    let packet_truth_produced = packet_truth.is_file();
    let application = ctx.session.bundle.join("application.jsonl");
    if !application.is_file() {
        write_file(
            application.clone(),
            application_jsonl(
                &ctx.session.session_id,
                ctx.session.target_id,
                ctx.observations,
                ctx.session_state,
            )
            .as_bytes(),
        )?;
    }
    let mut har_produced = false;
    let mut har_partial = false;
    let mut har_omission_reason = ManifestOmissionReason::NotRequested;
    if ctx.har_requested {
        match fragcap::deep_capture::project_application_har(&application) {
            Ok(projection) if projection.standard_entries + projection.partial_entries > 0 => {
                har_partial = projection.partial_entries > 0;
                match projection.publish(&ctx.session.bundle.join("http.har")) {
                    Ok(_) => har_produced = true,
                    Err(_) => har_omission_reason = ManifestOmissionReason::WriterFailed,
                }
            }
            Ok(_) => har_omission_reason = ManifestOmissionReason::NoHttpSemantics,
            Err(_) => har_omission_reason = ManifestOmissionReason::ProjectionFailed,
        }
    }
    let unavailable_evidence = fragcap::deep_capture::CaptureProcessEvidence::default();
    let process_trace =
        fragcap::deep_capture::build_process_trace(fragcap::deep_capture::ProcessTraceInput {
            session_id: &ctx.session.session_id,
            target_id: ctx.session.target.id,
            target_handle: &ctx.session.target.handle,
            launch_case: ctx.session.launch_case.as_str(),
            evidence: ctx.process_evidence.unwrap_or(&unavailable_evidence),
            flows: ctx.flow_summaries,
            globally_unretained_flow_observations: ctx.globally_unretained_flow_observations,
        });
    write_file(
        ctx.session.bundle.join("process-trace.jsonl"),
        process_trace.jsonl.as_bytes(),
    )?;
    let process_trace_summary = fragcap::deep_capture::read_process_trace(&process_trace.jsonl)
        .ok_or_else(|| CliError::failure("written process trace has no valid final trailer"))?;
    let application_prefix = fragcap::deep_capture::read_application_prefix(&application).ok();
    let final_cleanup = cleanup_from_lifecycle(&ctx.session.bundle.join("cleanup.jsonl"))?;
    let summary = result.insert(fragcap::deep_capture::OutcomeSummary::derive(
        fragcap::deep_capture::OutcomeInput {
            application: application_prefix.as_ref(),
            process_trace: ctx.process_evidence.map(|_| &process_trace_summary),
            cleanup: final_cleanup.outcome(),
            ..input
        },
    ));
    write_file(
        ctx.session.bundle.join("compatibility.json"),
        compatibility_json(ctx, &process_trace_summary, summary)?.as_bytes(),
    )?;
    let key_log_path = ctx.session.bundle.join("tls-keylog.log");
    let key_log_produced = key_log_path
        .metadata()
        .is_ok_and(|metadata| metadata.len() > 0);
    if key_log_path.is_file() && !key_log_produced {
        fs::remove_file(&key_log_path).map_err(|error| {
            CliError::failure(format!(
                "empty TLS key-log cleanup failed for {}: {error}",
                key_log_path.display()
            ))
        })?;
    }
    write_file(
        ctx.session.bundle.join("cleanup.json"),
        cleanup_json(&ctx.session.session_id, &final_cleanup)?.as_bytes(),
    )?;
    let manifest = manifest_json(
        ctx,
        &final_cleanup,
        har_produced,
        har_partial,
        har_omission_reason,
        key_log_produced,
        packet_truth_produced,
        &process_trace_summary,
        summary,
        application_prefix.as_ref(),
    )?;
    fragcap::deep_capture::publish_final(&ctx.session.bundle, manifest.as_bytes())
        .map_err(|error| CliError::failure(format!("cannot publish final manifest: {error}")))?;

    if let Some(direct) = &ctx.direct_route {
        let report = fragcap::deep_capture::build_route_debug_report(&ctx.session.bundle).map_err(
            |error| CliError::failure(format!("cannot summarize direct route: {error}")),
        )?;
        let route = &report["route"];
        let selected = route["selected_flows"].as_u64().unwrap_or(0);
        let reachable = route["client_reachable_flows"].as_u64().unwrap_or(0);
        let bidirectional = route["bidirectional_flows"].as_u64().unwrap_or(0);
        let zero_byte = route["zero_byte_connected_flows"].as_u64().unwrap_or(0);
        emitter.event(&Event::DeepCaptureRouteSummary {
            session_id: ctx.session.session_id.clone(),
            summary: json!({
                "selected_flows": selected,
                "client_reachable_flows": reachable,
                "bidirectional_flows": bidirectional,
                "zero_byte_connected_flows": zero_byte,
                "stream_state": route["state"],
                "dropped_events": route["dropped_events"],
                "operator_exclusions": direct.exclusions,
            }),
        });
        emitter.terminal_human(&direct.exclusion_summary());
        emitter.terminal_human(&format!(
            "Direct route: {selected} selected, {reachable} reached a client, {bidirectional} transferred bytes both ways, {zero_byte} upstream-connected with zero bytes; evidence {}. Run `fragcap bundle debug-report <bundle> --out <new-file>` for details.\n",
            route["state"].as_str().unwrap_or("unavailable"),
        ));
    }

    let mut produced_artifacts = vec![
        ("application-jsonl", "sensitive"),
        ("proxy-lifecycle", "sensitive"),
        ("cleanup-lifecycle", "ordinary"),
        ("resource-journal", "secret-adjacent"),
        ("process-trace", "sensitive"),
        ("compatibility", "ordinary"),
        ("cleanup-summary", "ordinary"),
        ("manifest", "ordinary"),
    ];
    if ctx.session.routing.direct_socket.is_some()
        && ctx.session.bundle.join("route.jsonl").is_file()
    {
        produced_artifacts.push(("route-lifecycle", "sensitive"));
    }
    if packet_truth_produced {
        produced_artifacts.insert(0, ("pcapng", "ordinary"));
    }
    for (role, sensitivity) in produced_artifacts {
        emitter.event(&Event::DeepCaptureBundle {
            session_id: ctx.session.session_id.clone(),
            role: role.to_string(),
            path: artifact_path(role).to_string(),
            sensitivity: sensitivity.to_string(),
            required: true,
        });
    }
    if har_produced {
        emitter.event(&Event::DeepCaptureBundle {
            session_id: ctx.session.session_id.clone(),
            role: "har".to_string(),
            path: "http.har".to_string(),
            sensitivity: "sensitive".to_string(),
            required: false,
        });
    }
    if key_log_produced {
        emitter.event(&Event::DeepCaptureBundle {
            session_id: ctx.session.session_id.clone(),
            role: "tls-key-log".to_string(),
            path: "tls-keylog.log".to_string(),
            sensitivity: "secret-adjacent".to_string(),
            required: false,
        });
    }
    for resource in &final_cleanup.resources {
        emitter.event(&Event::DeepCaptureCleanup {
            session_id: ctx.session.session_id.clone(),
            resource: resource.resource.clone(),
            status: resource.status.clone(),
            reason: resource.reason.clone(),
        });
    }
    Ok(())
}

fn cleanup_from_lifecycle(path: &Path) -> Result<CleanupReport, CliError> {
    let prefix = fragcap::deep_capture::read_lifecycle_prefix(path).map_err(|error| {
        CliError::failure(format!(
            "cannot read cleanup chronology {}: {error}",
            path.display()
        ))
    })?;
    if prefix.status != fragcap::deep_capture::LifecycleStreamStatus::Complete {
        return Err(CliError::failure(format!(
            "cleanup chronology {} has no reconciling trailer",
            path.display()
        )));
    }
    let mut resources = std::collections::BTreeMap::new();
    for record in prefix
        .records
        .iter()
        .filter(|record| record["type"] == "cleanup.result")
    {
        let fields = &record["fields"];
        let Some(resource) = fields["resource_id"].as_str() else {
            continue;
        };
        let state = fields["state"].as_str().unwrap_or("failed");
        let status = match state {
            "released" | "not-applied" => "succeeded",
            "retained" => "retained",
            "timed-out" => "timed-out",
            _ => "failed",
        };
        resources.insert(
            resource.to_string(),
            CleanupResource::new(
                resource,
                status,
                fields["detail"]
                    .as_str()
                    .unwrap_or("cleanup result lacked detail"),
            ),
        );
    }
    for record in prefix
        .records
        .iter()
        .filter(|record| record["type"] == "cleanup.adapter-result")
    {
        let fields = &record["fields"];
        let Some(resource) = fields["resource_id"].as_str() else {
            continue;
        };
        resources.insert(
            resource.to_string(),
            CleanupResource::new(
                resource,
                fields["status"].as_str().unwrap_or("failed"),
                fields["reason"]
                    .as_str()
                    .unwrap_or("cleanup result lacked reason"),
            ),
        );
    }
    if resources.is_empty() {
        return Err(CliError::failure(
            "cleanup chronology contains no terminal results",
        ));
    }
    Ok(CleanupReport::new(resources.into_values().collect()))
}

fn artifact_path(role: &str) -> &'static str {
    match role {
        "pcapng" => "capture.fcapng",
        "application-jsonl" => "application.jsonl",
        "proxy-lifecycle" => "proxy.jsonl",
        "route-lifecycle" => "route.jsonl",
        "cleanup-lifecycle" => "cleanup.jsonl",
        "resource-journal" => "resource-journal.jsonl",
        "process-trace" => "process-trace.jsonl",
        "compatibility" => "compatibility.json",
        "cleanup-summary" => "cleanup.json",
        "manifest" => "manifest.json",
        _ => "",
    }
}

fn write_file(path: PathBuf, bytes: &[u8]) -> Result<(), CliError> {
    fs::write(&path, bytes)
        .map_err(|e| CliError::failure(format!("cannot write {}: {e}", path.display())))
}

fn application_jsonl(
    session_id: &str,
    target_id: i64,
    observations: &[Observation],
    writer_status: &str,
) -> String {
    let summary = ClassificationSummary::from_classifications(
        observations
            .iter()
            .map(|observation| &observation.classification),
        0,
    );
    let mut out = String::new();
    out.push_str(
        &json!({
            "type": "application.header",
            "session_id": session_id,
            "manifest_version": 1,
            "classification_schema_version": fragcap::deep_capture::CLASSIFICATION_SCHEMA_VERSION,
        })
        .to_string(),
    );
    out.push('\n');
    for observation in observations {
        let flow_id = observation.flow_id.map(|flow_id| flow_id.to_string());
        let has_http = observation.method.is_some() && observation.url.is_some();
        let record_type = if has_http {
            "application.http"
        } else if observation.inspectability == Inspectability::Unsupported {
            "application.unsupported"
        } else {
            "application.metadata"
        };
        let correlation_reason = observation.flow_id.is_none().then_some(
            "flow correlation unavailable: proxy endpoints were absent or not present in packet truth",
        );
        let reason = match (observation.reason.as_deref(), correlation_reason) {
            (Some(observation), Some(correlation)) => Some(format!("{observation}; {correlation}")),
            (Some(observation), None) => Some(observation.to_string()),
            (None, Some(correlation)) => Some(correlation.to_string()),
            (None, None) => None,
        };
        let line = json!({
            "type": record_type,
            "session_id": session_id,
            "target_id": target_id,
            "flow_id": flow_id,
            "proxy_connection_id": observation.proxy_connection_id,
            "started_at": observation.observed_at,
            "ended_at": observation.observed_at,
            "direction": "outbound",
            "protocol": observation.protocol,
            "inspectability": observation.inspectability.as_str(),
            "classification": classification_json(&observation.classification),
            "process_id": observation.process_id,
            "process_image": observation.process_image,
            "role": observation.role,
            "attribution": observation.attribution.as_deref().unwrap_or_else(|| if observation.flow_id.is_some() { "packet-flow-only" } else { "proxy-only" }),
            "packet_observations": observation.packet_observations,
            "packet_observations_unretained": observation.packet_observations_unretained,
            "correlation_state": observation.correlation_state.as_str(),
            "correlation_reason": observation.correlation_reason,
            "direct_route": observation.direct_route.as_ref().map(direct_route_json),
            "http": has_http.then(|| json!({
                "method": observation.method,
                "url": observation.url,
                "status": observation.status,
            })),
            "reason": reason,
        });
        out.push_str(&line.to_string());
        out.push('\n');
    }
    out.push_str(
        &json!({
            "type": "application.trailer",
            "session_id": session_id,
            "records": observations.len(),
            "writer_status": writer_status,
            "classification_schema_version": fragcap::deep_capture::CLASSIFICATION_SCHEMA_VERSION,
            "classified_records": summary.observations,
            "classification_records_lost": summary.unclassified_lost,
            "classifications_by_family": summary.by_family,
            "classifications_by_detection": summary.by_detection,
            "classifications_by_inspectability": summary.by_inspectability,
            "classifications_by_reason": summary.by_reason,
        })
        .to_string(),
    );
    out.push('\n');
    out
}

fn direct_route_json(value: &deep_capture_api::DirectRouteCorrelation) -> serde_json::Value {
    json!({
        "schema_version": value.schema_version,
        "receipt_state": value.receipt_state,
        "selected_packet_disposition": value.selected_packet_disposition,
        "route_state": value.route_state,
        "original_packet_state": value.original_packet_state,
        "packet_history_state": value.packet_history_state,
        "process_instance_id": value.process_instance_id,
        "original_tuple": value.original_tuple,
    })
}

fn direct_route_summary_json(observations: &[Observation]) -> serde_json::Value {
    let mut routes = BTreeMap::<&str, u64>::new();
    let mut originals = BTreeMap::<&str, u64>::new();
    let mut dispositions = BTreeMap::<&str, u64>::new();
    let mut history = BTreeMap::<&str, u64>::new();
    for evidence in observations
        .iter()
        .filter_map(|item| item.direct_route.as_ref())
    {
        *routes.entry(evidence.route_state).or_default() += 1;
        *originals.entry(evidence.original_packet_state).or_default() += 1;
        *dispositions
            .entry(evidence.selected_packet_disposition)
            .or_default() += 1;
        *history.entry(evidence.packet_history_state).or_default() += 1;
    }
    json!({
        "schema_version": 2,
        "records": routes.values().sum::<u64>(),
        "route_states": routes,
        "original_packet_states": originals,
        "selected_packet_dispositions": dispositions,
        "packet_history_states": history,
    })
}

fn classification_json(value: &deep_capture_api::ProtocolClassification) -> serde_json::Value {
    json!({
        "schema_version": value.schema_version(),
        "family": value.family().as_str(),
        "detection": value.detection().as_str(),
        "inspectability": value.inspectability().as_str(),
        "reason": value.reason().map(|reason| reason.as_str()),
    })
}

fn routing_policy_json(plan: &deep_capture_api::RoutingPlan) -> serde_json::Value {
    let bypass = plan
        .bypass
        .as_ref()
        .expect("implemented routing plan carries bypass policy");
    json!({
        "policy_version": 1,
        "route_identity": route_identity_for_plan(plan).as_str(),
        "direct_socket": plan.direct_socket.as_ref().map(|component| json!({
            "target_id": component.target_id,
            "bypass": direct_bypass_policy(),
            "final_role": component.final_role,
            "tcp": component.tcp,
            "udp": component.udp,
            "max_flows": component.max_flows,
            "max_packets": component.max_packets,
            "component_version": component.component_version,
        })),
        "operator_rules": bypass
            .operator_rules()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        "infrastructure": [bypass.infrastructure()],
        "environment_variables": plan
            .effects
            .iter()
            .map(|effect| effect.destination.as_str())
            .collect::<Vec<_>>(),
        "dns_matching": bypass_dns_matching(plan),
        "resolved_address_policy": "evaluate-every-answer-every-attempt",
        "fallback": "none",
    })
}

fn route_identity_for_plan(plan: &deep_capture_api::RoutingPlan) -> CompatibilityRouteIdentity {
    let socks = plan.effects.iter().any(|effect| {
        matches!(
            effect.value,
            deep_capture_api::RouteValueSource::SessionSocks5hUrl
        )
    });
    let http = plan.effects.iter().any(|effect| {
        matches!(
            effect.value,
            deep_capture_api::RouteValueSource::SessionProxyUrl
        )
    });
    match (plan.direct_socket.is_some(), socks, http) {
        (true, false, false) => CompatibilityRouteIdentity::DirectSocketV1,
        (true, true, false) => CompatibilityRouteIdentity::SocksOnlyDirectSocketV1,
        (true, true, true) => CompatibilityRouteIdentity::ChildEnvironmentDirectSocketV1,
        _ => CompatibilityRouteIdentity::ChildEnvironmentV1,
    }
}

fn routing_decisions_json(
    observations: &[Observation],
    direct: Option<&DirectRouteEvidence>,
) -> serde_json::Value {
    let mut proxied = 0_u64;
    let mut infrastructure = 0_u64;
    let mut refused = 0_u64;
    let mut undetermined = 0_u64;
    for observation in observations {
        match observation.reason.as_deref() {
            None => proxied += 1,
            Some("proxy-listener") => infrastructure += 1,
            Some("destination-refused" | "local-destination-refused") => refused += 1,
            Some("http" | "tls" | "tcp-opaque" | "udp-association")
                if observation.protocol == "socks5" =>
            {
                proxied += 1;
            }
            Some(_) => undetermined += 1,
        }
    }
    let mut decisions = json!({
        "authority": "retained-proxy-observations",
        "proxied": proxied,
        "bypassed": serde_json::Value::Null,
        "bypassed_state": "unavailable-without-localized-packet-destination",
        "infrastructure": infrastructure,
        "refused": refused,
        "undetermined": undetermined,
        "bypass_proxy_loss": 0,
        "unobserved_bypass_traffic": "not-inferable-from-proxy-evidence",
    });
    if let Some(direct) = direct {
        decisions["operator_exclusions"] = direct.exclusions.clone();
    }
    decisions
}

fn compatibility_json(
    ctx: &BundleContext<'_>,
    process_trace: &fragcap::deep_capture::ProcessTraceSummary,
    summary: &fragcap::deep_capture::OutcomeSummary,
) -> Result<String, CliError> {
    serde_json::to_string_pretty(&json!({
        "correlation_contract_version": 3,
        "outcomes": summary.as_json(),
        "session_id": ctx.session.session_id,
        "target": {
            "id": ctx.session.target.id,
            "handle": ctx.session.target.handle,
        },
        "launch_case": ctx.session.launch_case.as_str(),
        "observed_launch": ctx.observed_launch,
        "proxy_backend": ctx.session.backend.name,
        "proxy_backend_version": ctx.session.backend.version,
        "routing_strategy": compatibility_strategy_for_route(&ctx.session.routing).as_str(),
        "route_identity": route_identity_for_plan(&ctx.session.routing).as_str(),
        "address_family": ctx.session.address_family.as_str(),
        "protocol": ctx.session.protocol.map(CompatibilityProtocol::as_str),
        "inspection": {
            "requested_scope": ctx.inspection_scope.requested.as_str(),
            "effective_scope": ctx.inspection_scope.effective.as_str(),
            "middleware_handling": ctx.inspection_scope.middleware_handling.as_str(),
            "policy_id": ctx.inspection_scope.policy_id,
            "recommendation_source": ctx.inspection_scope.recommendation_source,
        },
        "routing_policy": routing_policy_json(&ctx.session.routing),
        "routing_decisions": routing_decisions_json(ctx.observations, ctx.direct_route.as_ref()),
        "direct_route_correlation": direct_route_summary_json(ctx.observations),
        "process_trace": {
            "finalization": process_trace.finalization,
            "completeness": process_trace.completeness,
            "process_instances": process_trace.process_instances,
            "flow_owner_intervals": process_trace.flow_owner_intervals,
            "post_exit_reset_tails": process_trace.post_exit_reset_tails,
            "post_exit_contiguous_tails": process_trace.post_exit_contiguous_tails,
            "limitations": process_trace.limitations,
            "unparseable_events": process_trace.unparseable_events,
            "stage_transitions_unretained": process_trace.stage_transitions_unretained,
            "unresolved_flow_owners": process_trace.unresolved_flow_owners,
        },
        "calibration": ctx.calibration.map(|phase| json!({
            "phase": phase.as_str(),
            "outcome": ctx.calibration_outcome.map(|outcome| outcome.to_string()),
            "trust_action": if phase == CalibrationPhase::Tls {
                "session-owned-current-user-ca"
            } else {
                "none"
            },
            "proxy_mode": ctx.session.routing.strategy.as_str(),
            "system_proxy_change": false,
            "published": false,
            "deadlines_seconds": {
                "launch": CalibrationDeadlines::seconds(ctx.deadlines.launch),
                "observation": CalibrationDeadlines::seconds(ctx.deadlines.observation),
                "route_owner_release": CalibrationDeadlines::seconds(ctx.deadlines.route_owner_release),
                "shutdown": CalibrationDeadlines::seconds(ctx.deadlines.shutdown),
                "cleanup": CalibrationDeadlines::seconds(ctx.deadlines.cleanup),
            },
        })),
        "fact_writes": ctx.fact_writes.iter().map(|write| json!({
            "key": write.key,
            "value": write.value,
            "routing_strategy": compatibility_strategy_for_route(&ctx.session.routing).as_str(),
            "address_family": ctx.session.address_family.as_str(),
            "protocol": write.protocol,
            "status": write.status,
            "reason": write.reason,
        })).collect::<Vec<_>>(),
        "observations": ctx.observations.iter().map(|o| {
            json!({
                "flow_id": o.flow_id.map(|id| id.to_string()),
                "proxy_connection_id": o.proxy_connection_id,
                "process_id": o.process_id,
                "process_image": o.process_image,
                "role": o.role,
                "attribution": o.attribution,
                "packet_observations": o.packet_observations,
                "packet_observations_unretained": o.packet_observations_unretained,
                "correlation_state": o.correlation_state.as_str(),
                "correlation_reason": o.correlation_reason,
                "direct_route": o.direct_route.as_ref().map(direct_route_json),
                "protocol": o.protocol,
                "inspectability": o.inspectability.as_str(),
                "classification": classification_json(&o.classification),
            })
        }).collect::<Vec<_>>(),
    }))
    .map_err(|e| CliError::failure(e.to_string()))
}

fn cleanup_json(session_id: &str, cleanup: &CleanupReport) -> Result<String, CliError> {
    serde_json::to_string_pretty(&json!({
        "session_id": session_id,
        "status": cleanup.status(),
        "resources": cleanup.resources.iter().map(|resource| json!({
            "resource": resource.resource,
            "status": resource.status,
            "reason": resource.reason,
        })).collect::<Vec<_>>(),
    }))
    .map_err(|e| CliError::failure(e.to_string()))
}

fn phase_timing_json(timings: &[deep_capture_api::PhaseTiming]) -> Value {
    Value::Object(
        timings
            .iter()
            .map(|timing| {
                (
                    timing.phase.to_string(),
                    json!({
                        "status": timing.status,
                        "budget_ms": CalibrationDeadlines::milliseconds(timing.budget),
                        "elapsed_ms": timing.elapsed.map(CalibrationDeadlines::milliseconds),
                        "remaining_ms": timing.remaining.map(CalibrationDeadlines::milliseconds),
                    }),
                )
            })
            .collect(),
    )
}

#[allow(clippy::too_many_arguments)]
fn manifest_json(
    ctx: &BundleContext<'_>,
    cleanup: &CleanupReport,
    har_produced: bool,
    har_partial: bool,
    har_omission_reason: ManifestOmissionReason,
    key_log_produced: bool,
    packet_truth_produced: bool,
    process_trace: &fragcap::deep_capture::ProcessTraceSummary,
    summary: &fragcap::deep_capture::OutcomeSummary,
    application: Option<&fragcap::deep_capture::ApplicationPrefix>,
) -> Result<String, CliError> {
    let key_log_cleanup_failed = cleanup
        .resources
        .iter()
        .any(|resource| resource.resource == "tls-key-log" && resource.status == "failed");
    let key_log_state = match (
        ctx.key_log_requested,
        key_log_produced,
        key_log_cleanup_failed,
    ) {
        (false, _, _) => "not-requested",
        (true, false, true) => "failed",
        (true, false, false) => "empty",
        (true, true, true) => "partial",
        (true, true, false) => "retained",
    };
    let mut application_artifact = artifact(
        "application-jsonl",
        "application.jsonl",
        "application-events",
        "sensitive",
        "application/x-ndjson",
        true,
    );
    apply_application_truth(&mut application_artifact, application);
    let mut process_artifact = artifact(
        "process-trace",
        "process-trace.jsonl",
        "process-events",
        "sensitive",
        "application/x-ndjson",
        true,
    );
    process_artifact["finalization"] = json!(process_trace.finalization);
    process_artifact["completeness"] = json!(process_trace.completeness);
    process_artifact["loss"] = if process_trace.events_lost == 0
        && process_trace.buffers_lost == 0
        && process_trace.unparseable_events == 0
        && process_trace.events_unretained == 0
        && process_trace.stage_transitions_unretained == 0
    {
        json!({"state":"none"})
    } else {
        json!({"state":"observed","events_lost":process_trace.events_lost,"buffers_lost":process_trace.buffers_lost,"unparseable_events":process_trace.unparseable_events,"events_unretained":process_trace.events_unretained,"stage_transitions_unretained":process_trace.stage_transitions_unretained})
    };
    process_artifact["correlation"] = json!({
        "state": if process_trace.completeness == "complete" && process_trace.unresolved_flow_owners == 0 && process_trace.flow_owner_intervals > 0 { "complete" } else if process_trace.flow_owner_intervals > 0 { "partial" } else { "unavailable" },
        "flow_owner_intervals": process_trace.flow_owner_intervals,
        "unresolved_flow_owners": process_trace.unresolved_flow_owners,
        "post_exit_reset_tails": process_trace.post_exit_reset_tails,
        "post_exit_contiguous_tails": process_trace.post_exit_contiguous_tails,
    });
    let mut artifacts = vec![
        application_artifact,
        artifact(
            "proxy-lifecycle",
            "proxy.jsonl",
            "proxy-lifecycle-events",
            "sensitive",
            "application/x-ndjson",
            true,
        ),
        artifact(
            "cleanup-lifecycle",
            "cleanup.jsonl",
            "cleanup-lifecycle-events",
            "ordinary",
            "application/x-ndjson",
            true,
        ),
        artifact(
            "resource-journal",
            "resource-journal.jsonl",
            "resource-ownership-journal",
            "secret-adjacent",
            "application/x-ndjson",
            true,
        ),
        process_artifact,
        artifact(
            "compatibility",
            "compatibility.json",
            "compatibility-updates",
            "ordinary",
            "application/json",
            true,
        ),
        artifact(
            "cleanup-summary",
            "cleanup.json",
            "cleanup-projection",
            "ordinary",
            "application/json",
            true,
        ),
        artifact(
            "manifest",
            "manifest.json",
            "bundle-index",
            "ordinary",
            "application/json",
            true,
        ),
    ];
    let mut omissions = Vec::new();
    if let Some(direct) = &ctx.direct_route {
        artifacts.push(direct.artifact.clone());
    } else {
        omissions.push(fragcap::deep_capture::manifest_omission(
            "route-lifecycle",
            ManifestOmissionReason::NotRequested,
        ));
        artifacts.push(omitted_artifact(
            "route-lifecycle",
            "route-lifecycle-events",
            "sensitive",
            "application/x-ndjson",
            false,
            "not-requested",
        ));
    }
    if packet_truth_produced {
        let mut packet_artifact = artifact(
            "pcapng",
            "capture.fcapng",
            "packet-truth",
            "ordinary",
            "application/x-pcapng",
            true,
        );
        if ctx.controlled {
            // The controlled fixture writes its own synthetic pcapng. It has no
            // managed packet-report source and retains its established contract.
            packet_artifact["loss"] = json!({"state":"reported-in-artifact"});
        } else if let Some(loss) = ctx.packet_loss {
            packet_artifact["loss"] = loss.loss_json();
            if !loss.complete() {
                packet_artifact["completeness"] = json!("partial");
            }
        } else {
            packet_artifact["completeness"] = json!("unavailable");
            packet_artifact["loss"] =
                json!({"state":"unknown","reason":"capture-report-unavailable"});
        }
        artifacts.insert(0, packet_artifact);
    } else {
        omissions.push(fragcap::deep_capture::manifest_omission(
            "pcapng",
            ManifestOmissionReason::WriterFailed,
        ));
        artifacts.push(omitted_artifact(
            "pcapng",
            "packet-truth",
            "ordinary",
            "application/x-pcapng",
            true,
            "writer-failed",
        ));
    }
    if har_produced {
        let mut har = artifact(
            "har",
            "http.har",
            "http-projection",
            "sensitive",
            "application/json",
            false,
        );
        if har_partial {
            har["completeness"] = json!("partial");
        }
        artifacts.push(har);
    } else if ctx.har_requested {
        omissions.push(fragcap::deep_capture::manifest_omission(
            "har",
            har_omission_reason,
        ));
        artifacts.push(omitted_artifact(
            "har",
            "http-projection",
            "sensitive",
            "application/json",
            false,
            har_omission_reason.as_str(),
        ));
    } else {
        omissions.push(fragcap::deep_capture::manifest_omission(
            "har",
            ManifestOmissionReason::NotRequested,
        ));
        artifacts.push(omitted_artifact(
            "har",
            "http-projection",
            "sensitive",
            "application/json",
            false,
            "not-requested",
        ));
    }
    if ctx.key_log_requested && key_log_produced {
        artifacts.push(artifact(
            "tls-key-log",
            "tls-keylog.log",
            "analyzer-aid",
            "secret-adjacent",
            "text/plain",
            false,
        ));
    } else if ctx.key_log_requested {
        omissions.push(fragcap::deep_capture::manifest_omission(
            "tls-key-log",
            ManifestOmissionReason::NotProduced,
        ));
        artifacts.push(omitted_artifact(
            "tls-key-log",
            "analyzer-aid",
            "secret-adjacent",
            "text/plain",
            false,
            ManifestOmissionReason::NotProduced.as_str(),
        ));
    } else {
        omissions.push(fragcap::deep_capture::manifest_omission(
            "tls-key-log",
            ManifestOmissionReason::NotRequested,
        ));
        artifacts.push(omitted_artifact(
            "tls-key-log",
            "analyzer-aid",
            "secret-adjacent",
            "text/plain",
            false,
            "not-requested",
        ));
    }
    let manifest_state = aggregate_manifest_state(ctx.session_state, &artifacts, &omissions);
    serde_json::to_string_pretty(&json!({
        "$schema": "https://fragcap.dev/schema/deep-capture-manifest.v2.json",
        "manifest_version": 2,
        "product": {
            "name": "fragcap",
            "version": env!("CARGO_PKG_VERSION"),
        },
        "session_id": ctx.session.session_id,
        "outcomes": summary.as_json(),
        "mode": "deep-capture",
        "state": manifest_state,
        "failures": ctx.failures.iter().map(|failure| json!({"stage":format!("{:?}", failure.stage),"code":failure.code})).collect::<Vec<_>>(),
        "target": {
            "id": ctx.session.target.id,
            "stable_id": ctx.session.target.stable_id,
            "handle": ctx.session.target.handle,
        },
        "started_at": rfc3339_utc(ctx.session.started_at),
        "stopped_at": rfc3339_utc(SystemTime::now()),
        "deadlines_milliseconds": {
            "requested_launch": ctx.requested_launch.map(CalibrationDeadlines::milliseconds),
            "effective_launch": CalibrationDeadlines::milliseconds(ctx.deadlines.launch),
            "requested_observation": ctx.requested_observation.map(CalibrationDeadlines::milliseconds),
            "effective_observation": CalibrationDeadlines::milliseconds(ctx.deadlines.observation),
            "capture_prepare_allowance": CalibrationDeadlines::milliseconds(fragcap::deep_capture::CAPTURE_PREPARE_ALLOWANCE),
            "capture_return_allowance": CalibrationDeadlines::milliseconds(fragcap::deep_capture::CAPTURE_RETURN_ALLOWANCE),
        },
        "phase_budget": {
            "startup_starts": "after exact plan authorization",
            "startup_budget_ms": CalibrationDeadlines::milliseconds(ctx.deadlines.launch),
            "acquisition_starts": "capture arm",
            "observation_starts": "verified current terminal-client acquisition",
            "route_owner_release_starts": "effective observation end or named terminal condition",
            "guaranteed_observation_if_client_remains_owned_ms": CalibrationDeadlines::milliseconds(ctx.deadlines.observation),
            "capture_attempt_ceiling_ms": CalibrationDeadlines::milliseconds(ctx.deadlines.capture_attempt_ceiling()),
            "total_attempt_ceiling_ms": CalibrationDeadlines::milliseconds(ctx.deadlines.total_attempt_ceiling()),
        },
        "phase_timing": phase_timing_json(ctx.phase_timing),
        "proxy": {
            "backend": ctx.session.backend.name,
            "version": ctx.session.backend.version,
            "mode": ctx.session.routing.strategy.as_str(),
            "route_identity": route_identity_for_plan(&ctx.session.routing).as_str(),
            "listen_addr": ctx.session.listen_addr,
            "listen_port": ctx.session.listen_port,
            "routing_policy": routing_policy_json(&ctx.session.routing),
            "routing_decisions": routing_decisions_json(ctx.observations, ctx.direct_route.as_ref()),
            "inspection": {
                "requested_scope": ctx.inspection_scope.requested.as_str(),
                "effective_scope": ctx.inspection_scope.effective.as_str(),
                "middleware_handling": ctx.inspection_scope.middleware_handling.as_str(),
                "policy_id": ctx.inspection_scope.policy_id,
                "recommendation_source": ctx.inspection_scope.recommendation_source,
            },
        },
        "trust": {
            "state": ctx.trust.state,
            "action": ctx.trust.action,
            "thumbprint": ctx.trust.thumbprint,
            "installation_ca_sha256": ctx.trust.fingerprint,
        },
        "launch": {
            "case": ctx.session.launch_case.as_str(),
            "observed": ctx.observed_launch,
            "scoped_proxy": !ctx.session.routing.effects.is_empty(),
        },
        "calibration": ctx.calibration.map(|phase| json!({
            "phase": phase.as_str(),
            "routing_strategy": compatibility_strategy_for_route(&ctx.session.routing).as_str(),
            "route_identity": route_identity_for_plan(&ctx.session.routing).as_str(),
            "address_family": ctx.session.address_family.as_str(),
            "protocol": ctx.session.protocol.map(CompatibilityProtocol::as_str),
            "fragcap_version": env!("CARGO_PKG_VERSION"),
            "target_version": serde_json::Value::Null,
        })),
        "artifacts": artifacts,
        "omissions": omissions,
        "correlation": {
            "contract_version": 3,
            "direct_route": direct_route_summary_json(ctx.observations),
            "flow_ids": ctx.observations
                .iter()
                .filter_map(|observation| observation.flow_id.map(|flow_id| flow_id.to_string()))
                .collect::<Vec<_>>(),
            "process_roles": if ctx.controlled { json!(["client"]) } else {
                json!(ctx.observations.iter()
                    .filter(|observation| {
                        fragcap::deep_capture::observation_has_direct_client_transfer(observation)
                            || (observation.correlation_state == deep_capture_api::CorrelationState::Matched
                            && observation.flow_id.is_some()
                            && observation.process_id.is_some()
                            && observation.packet_observations > 0
                            && matches!(observation.attribution.as_deref(), Some("live" | "retained")))
                    })
                    .filter_map(|observation| observation.role.as_deref())
                    .collect::<BTreeSet<_>>())
            },
        },
        "cleanup": {
            "status": cleanup.status(),
            "report": "cleanup.json",
            "updated_at": rfc3339_utc(SystemTime::now()),
        },
        "sensitive_artifacts": {
            "retention": ctx.sensitive_retention.as_str(),
            "preserve_empty_container": true,
            "retention_metadata": ".session-retention.json",
            "collection_command": "fragcap bundle collect",
            "cleanup_command": "fragcap bundle cleanup <bundle> --yes",
            "journal": ".sensitive-actions.jsonl",
            "tls_key_log": {
                "requested": ctx.key_log_requested,
                "state": key_log_state,
            },
        },
    }))
    .map_err(|e| CliError::failure(e.to_string()))
}

fn aggregate_manifest_state<'a>(
    session_state: &'a str,
    artifacts: &[Value],
    omissions: &[Value],
) -> &'a str {
    if session_state == "complete"
        && (artifacts.iter().any(|artifact| {
            matches!(
                artifact["completeness"].as_str(),
                Some("partial" | "truncated" | "failed" | "pending" | "unavailable")
            ) || (artifact["required"] == true && artifact["completeness"] == "omitted")
        }) || omissions
            .iter()
            .any(|omission| omission["severity"] == "error"))
    {
        "partial"
    } else {
        session_state
    }
}

fn artifact(
    role: &str,
    path: &str,
    authority: &str,
    sensitivity: &str,
    content_type: &str,
    required: bool,
) -> serde_json::Value {
    json!({
        "role": role,
        "path": path,
        "authority": authority_contract(authority),
        "sensitivity": sensitivity,
        "content_type": content_type,
        "required": required,
        "finalization": "complete",
        "completeness": "complete",
        "loss": {"state": "none"},
        "correlation": if role == "application-jsonl" || role == "har" || role == "pcapng" {
            json!({"state": "partial", "reason": "reported-by-correlation-accounting"})
        } else {
            json!({"state": "not-applicable"})
        },
    })
}

fn omitted_artifact(
    role: &str,
    authority: &str,
    sensitivity: &str,
    content_type: &str,
    required: bool,
    reason: &str,
) -> serde_json::Value {
    json!({
        "role": role,
        "authority": authority_contract(authority),
        "sensitivity": sensitivity,
        "content_type": content_type,
        "required": required,
        "finalization": "complete",
        "completeness": "omitted",
        "omission_reason": reason,
        "loss": {"state":"not-applicable"},
        "correlation": {"state":"not-applicable"},
    })
}

fn authority_contract(authority: &str) -> serde_json::Value {
    let (kind, source_role) = match authority {
        "packet-truth"
        | "application-events"
        | "proxy-lifecycle-events"
        | "route-lifecycle-events" => ("primary-evidence", None),
        "http-projection" => ("derived-projection", Some("application-jsonl")),
        "cleanup-projection" => ("derived-projection", Some("cleanup-lifecycle")),
        "bundle-index" => ("bundle-index", None),
        "analyzer-aid" => ("analyzer-aid", None),
        _ => ("operational-record", None),
    };
    json!({"kind":kind,"owner":authority,"source_role":source_role})
}

fn apply_application_truth(
    artifact: &mut serde_json::Value,
    prefix: Option<&fragcap::deep_capture::ApplicationPrefix>,
) {
    let Some(prefix) = prefix else {
        artifact["finalization"] = json!("failed");
        artifact["completeness"] = json!("failed");
        artifact["loss"] = json!({"state":"unknown"});
        artifact["correlation"] =
            json!({"state":"unavailable","reason":"application-stream-unreadable"});
        return;
    };
    let finalization = match prefix.status {
        fragcap::deep_capture::ApplicationStreamStatus::Complete => "complete",
        fragcap::deep_capture::ApplicationStreamStatus::Incomplete => "incomplete",
        fragcap::deep_capture::ApplicationStreamStatus::UnknownVersion => "failed",
    };
    let trailer = prefix
        .records
        .last()
        .filter(|record| record["type"] == "application.trailer");
    let dropped = trailer
        .and_then(|record| record["dropped_records"].as_u64())
        .unwrap_or(0);
    let truncated = trailer
        .map(|record| {
            record["body_bytes_truncated"]
                .as_u64()
                .unwrap_or(0)
                .saturating_add(record["streaming_bytes_truncated"].as_u64().unwrap_or(0))
        })
        .unwrap_or(0);
    let unretained_connections = trailer
        .and_then(|record| record["correlation_connections_unretained"].as_u64())
        .unwrap_or(0);
    let correlations: Vec<_> = prefix
        .records
        .iter()
        .filter(|record| record["type"] == "application.correlation")
        .collect();
    let correlation_state = application_correlation_state(&correlations, unretained_connections);
    artifact["finalization"] = json!(finalization);
    let counters: BTreeMap<_, _> = prefix.loss_counters().collect();
    let reconciled = finalization == "complete"
        && trailer.is_some_and(|end| end["dropped_records"] == 0 && end["writer_failures"] == 0);
    artifact["completeness"] = json!(application_completeness(
        finalization,
        truncated,
        !counters.is_empty() || !reconciled
    ));
    artifact["loss"] = if !counters.is_empty() {
        json!({"state":"observed","dropped_records":dropped,"truncated_bytes":truncated,"unretained_connections":unretained_connections,"counters":counters})
    } else if reconciled {
        json!({"state":"none"})
    } else {
        json!({"state":"unknown"})
    };
    artifact["correlation"] = json!({"state":correlation_state,"records":correlations.len()});
}

fn application_correlation_state(
    correlations: &[&serde_json::Value],
    unretained_connections: u64,
) -> &'static str {
    if unretained_connections > 0 {
        "partial"
    } else if correlations.is_empty() {
        "unavailable"
    } else if correlations
        .iter()
        .all(|record| record["correlation_state"] == "matched")
    {
        "complete"
    } else {
        "partial"
    }
}

fn application_completeness(finalization: &str, truncated: u64, incomplete: bool) -> &'static str {
    if finalization != "complete" {
        "partial"
    } else if truncated > 0 {
        "truncated"
    } else if incomplete {
        "partial"
    } else {
        "complete"
    }
}

struct FactWriteResult {
    key: String,
    value: String,
    protocol: String,
    status: String,
    reason: Option<String>,
}

fn insert_fact(
    store: &mut Store,
    key: CompatibilityFactKey,
    value: &str,
    ctx: FactContext<'_>,
) -> Result<(), CliError> {
    let mut fact = CompatibilityFact::new(
        ctx.target_id,
        key,
        value,
        CompatibilityEvidenceSource::ObservedRun,
    )
    .map_err(|e| CliError::failure(e.to_string()))?;
    fact.launch_case = Some(ctx.launch_case);
    fact.observed_at = Some(rfc3339_utc(SystemTime::now()));
    fact.fragcap_version = Some(env!("CARGO_PKG_VERSION").to_string());
    fact.proxy_backend = Some(ctx.backend.name.clone());
    fact.proxy_backend_version = Some(ctx.backend.version.clone());
    fact.proxy_mode = Some(ctx.route_identity.as_str().to_string());
    fact.routing_strategy = Some(
        if ctx.route_identity == CompatibilityRouteIdentity::DirectSocketV1 {
            CompatibilityRoutingStrategy::DirectSocket
        } else {
            CompatibilityRoutingStrategy::ChildEnvironment
        },
    );
    fact.route_identity = Some(ctx.route_identity);
    fact.address_family = Some(ctx.address_family);
    fact.protocol = Some(ctx.protocol);
    fact.requested_scope = Some(ctx.inspection_scope.requested);
    fact.effective_scope = Some(ctx.inspection_scope.effective);
    fact.middleware_handling = Some(ctx.inspection_scope.middleware_handling);
    fact.inspection_policy_id = Some(ctx.inspection_scope.policy_id.to_string());
    fact.final_owner_executable = ctx
        .final_owner
        .and_then(|owner| owner.process_image.clone());
    fact.final_owner_handoff = ctx
        .final_owner
        .and_then(|owner| owner.attribution.as_deref())
        .is_some_and(|attribution| attribution.contains("handoff"));
    fact.note = Some(format!(
        "scrubbed Deep Capture {} observation{}",
        ctx.phase.as_str(),
        if ctx.controlled {
            " from controlled target"
        } else {
            ""
        }
    ));
    store
        .insert_compatibility_fact(&fact)
        .map_err(|e| CliError::failure(format!("cannot write Deep Capture facts: {e}")))?;
    Ok(())
}

struct FactContext<'a> {
    target_id: i64,
    launch_case: CompatibilityLaunchCase,
    backend: &'a ProxyBackend,
    controlled: bool,
    final_owner: Option<&'a Observation>,
    phase: CalibrationPhase,
    address_family: CompatibilityAddressFamily,
    protocol: CompatibilityProtocol,
    inspection_scope: ResolvedCliInspectionScope,
    route_identity: CompatibilityRouteIdentity,
}

fn write_controlled_pcapng(path: &Path, observations: &[Observation]) -> Result<(), CliError> {
    let file = fs::File::create(path).map_err(|e| {
        CliError::failure(format!(
            "cannot create controlled packet truth {}: {e}",
            path.display()
        ))
    })?;
    let mut writer = PcapngWriter::new(file)
        .map_err(|e| CliError::failure(format!("cannot start controlled pcapng: {e}")))?;
    writer
        .declare_interface(&InterfaceDeclaration::new(
            LinkType::ETHERNET,
            65_535,
            "controlled-loopback",
        ))
        .map_err(|e| CliError::failure(format!("cannot declare controlled interface: {e}")))?;

    for (index, _observation) in observations.iter().enumerate() {
        let ordinal = u16::try_from(index + 1).expect("the controlled corpus has four records");
        let raw = RawPacket::new(
            Timestamp::from_parts(1, u32::from(ordinal) * 1_000),
            Payload::from(vec![0u8; 60]),
            60,
        );
        let mut packet = CapturedPacket::from_raw(raw, InterfaceId::default());
        let endpoint_a: SocketAddr = format!("127.0.0.1:{}", 8_000 + ordinal)
            .parse()
            .expect("controlled endpoint parses");
        let endpoint_b: SocketAddr = format!("127.0.0.1:{}", 40_000 + ordinal)
            .parse()
            .expect("controlled endpoint parses");
        packet.flow = Some(FlowKey::new(Proto::Tcp, endpoint_a, endpoint_b));
        packet.flow_id = fragcap::FlowId::new(index as u64 + 1);
        writer
            .write(&packet)
            .map_err(|e| CliError::failure(format!("cannot write controlled packet: {e}")))?;
    }
    Box::new(writer)
        .finish(&CaptureStats::default())
        .map_err(|e| CliError::failure(format!("cannot finish controlled pcapng: {e}")))
}

#[cfg(test)]
mod tests {
    #[test]
    fn acquisition_failure_names_the_reason_and_stage_limitation() {
        use fragcap::deep_capture as dc;
        let mut process_evidence = fragcap::deep_capture::CaptureProcessEvidence::default();
        process_evidence.note_stage_limitation(dc::StagePathLimitation::PathUnavailable);
        let outcome = crate::orchestrator::CaptureOutcome {
            exit: crate::exit::Exit::FAILURE,
            observed_holder: None,
            stop_reason: Some(fragcap::StopReason::AcquisitionTimeout),
            process_evidence,
            process_release_watch: None,
            retained_packets: Some(0),
            capture_prepare_elapsed: None,
            acquisition_elapsed: None,
            observation_elapsed: None,
            capture_return_elapsed: None,
        };
        let message = super::capture_failure_message(&outcome);
        assert!(message.contains("acquisitiontimeout"), "{message}");
        assert!(message.contains("stage-path-unavailable"), "{message}");
        let sink_failed_after_duration = crate::orchestrator::CaptureOutcome {
            stop_reason: Some(fragcap::StopReason::DurationReached),
            process_evidence: fragcap::deep_capture::CaptureProcessEvidence::default(),
            ..outcome
        };
        assert_eq!(
            super::capture_failure_message(&sink_failed_after_duration),
            "packet capture ended with exit code 1"
        );
    }

    #[test]
    fn real_capture_receives_an_inner_duration_with_finite_return_budget() {
        use crate::cli::{Cli, Command};
        use clap::Parser;
        let Some(Command::DeepCapture(args)) = Cli::try_parse_from([
            "fragcap",
            "deep-capture",
            "target",
            "--launch",
            "--duration",
            "60s",
        ])
        .unwrap()
        .command
        else {
            panic!("expected Deep Capture");
        };
        let capture = super::real_capture_args(
            &args,
            std::path::Path::new("bundle"),
            super::CalibrationDeadlines::from_args(&args),
        );
        assert_eq!(capture.duration, Some(std::time::Duration::from_secs(60)));
        assert!(
            super::bound_real_capture_duration(&capture, std::time::Duration::from_secs(60))
                .is_err()
        );
        let short = super::real_capture_args(
            &args,
            std::path::Path::new("bundle"),
            super::CalibrationDeadlines::from_args(&args),
        );
        assert!(
            super::bound_real_capture_duration(&short, std::time::Duration::from_secs(2)).is_err()
        );
        assert_eq!(
            super::bound_real_capture_duration(&short, std::time::Duration::from_secs(95)).unwrap(),
            std::time::Duration::from_secs(60)
        );
        assert!(super::bound_real_capture_duration(&short, std::time::Duration::ZERO,).is_err());
    }

    #[test]
    fn real_deep_capture_packet_artifact_inherits_metadata_only_request() {
        use crate::cli::{Cli, Command};
        use clap::Parser;
        let Some(Command::DeepCapture(args)) = Cli::try_parse_from([
            "fragcap",
            "deep-capture",
            "target",
            "--launch",
            "--no-payload",
        ])
        .unwrap()
        .command
        else {
            panic!("expected Deep Capture");
        };
        let capture = super::real_capture_args(
            &args,
            std::path::Path::new("bundle"),
            super::CalibrationDeadlines::from_args(&args),
        );
        assert!(capture.no_payload);
        assert_eq!(
            capture.out,
            Some(std::path::Path::new("bundle").join("capture.fcapng"))
        );
    }

    #[test]
    fn generated_history_is_finite_and_saved_or_custom_evidence_is_retained() {
        use crate::cli::{Cli, Command};
        use clap::Parser;
        for (flags, expected) in [
            (
                vec![],
                super::deep_capture_api::SensitiveRetention::ManagedHistory,
            ),
            (
                vec!["--retain-bundle"],
                super::deep_capture_api::SensitiveRetention::Retain,
            ),
            (
                vec!["--bundle", "custom-output"],
                super::deep_capture_api::SensitiveRetention::Retain,
            ),
        ] {
            let mut argv = vec!["fragcap", "deep-capture", "target", "--launch"];
            argv.extend(flags);
            let Some(Command::DeepCapture(args)) = Cli::try_parse_from(argv).unwrap().command
            else {
                panic!("expected Deep Capture");
            };
            assert_eq!(super::selected_retention(&args), expected);
        }
    }

    #[test]
    fn explicit_game_scope_retry_uses_a_distinct_sibling_bundle() {
        let base = Path::new("C:\\evidence\\session.bundle");
        assert_eq!(
            game_scope_retry_bundle(Some(base)).unwrap(),
            Some(PathBuf::from(
                "C:\\evidence\\session.bundle-game-scope-retry"
            ))
        );
        assert_eq!(game_scope_retry_bundle(None).unwrap(), None);
        assert!(game_scope_retry_bundle(Some(Path::new("/"))).is_err());
    }

    #[test]
    fn game_scope_retry_clears_advanced_launcher_exposure() {
        use crate::cli::{Cli, Command};
        use clap::Parser;
        let cli = Cli::try_parse_from([
            "fragcap",
            "deep-capture",
            "target",
            "--launch",
            "--inspect-scope",
            "launch-chain",
            "--launcher-proxy",
            "socks-only",
            "--retry-game-scope",
        ])
        .unwrap();
        let Some(Command::DeepCapture(args)) = cli.command else {
            panic!("expected Deep Capture");
        };
        let retry = game_scope_retry_args(&args).unwrap();
        assert_eq!(retry.inspect_scope, InspectionScopeArg::Game);
        assert_eq!(retry.launcher_proxy, None);
        assert_eq!(
            launcher_exposure(&retry),
            deep_capture_api::LauncherProxyExposure::Native
        );
        assert!(!retry.retry_game_scope);
        let mut controlled = args;
        controlled.controlled_target = true;
        let controlled_retry = game_scope_retry_args(&controlled).unwrap();
        assert_eq!(
            launcher_exposure(&controlled_retry),
            deep_capture_api::LauncherProxyExposure::HttpAndSocks
        );
    }

    use super::*;

    struct BrokenWarmRead;

    impl std::io::Read for BrokenWarmRead {
        fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("broken input"))
        }
    }

    impl std::io::BufRead for BrokenWarmRead {
        fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
            Err(std::io::Error::other("broken input"))
        }

        fn consume(&mut self, _amount: usize) {}
    }

    #[test]
    fn warm_restart_read_distinguishes_answers_from_input_failure() {
        for (answer, expected) in [("y\n", true), ("YES\r\n", true), ("n\n", false)] {
            assert_eq!(
                read_warm_restart_answer(&mut std::io::Cursor::new(answer)).unwrap(),
                expected
            );
        }
        assert!(read_warm_restart_answer(&mut std::io::Cursor::new("")).is_err());
        assert!(read_warm_restart_answer(&mut BrokenWarmRead).is_err());
    }

    #[test]
    fn prior_recovery_gate_reports_an_interrupted_session_before_new_work() {
        use fragcap::deep_capture::{
            ResourceJournal, ResourceKind, ResourceState, ResourceTransition,
        };

        let root = tempfile::tempdir().expect("root");
        let bundle = root.path().join("interrupted-session");
        std::fs::create_dir(&bundle).expect("bundle");
        let lease = crate::doctor::fix::register_session_owner(root.path(), &bundle)
            .expect("register owner");
        let mut journal = ResourceJournal::create(&bundle, "session", "plan").expect("journal");
        journal
            .append(ResourceTransition::new(
                "session-ca",
                ResourceKind::Trust,
                "thumbprint",
                "session:session",
                "remove-current-user-root",
                ResourceState::Applied,
                "trusted",
            ))
            .expect("applied");
        drop(journal);
        drop(lease);

        let error = require_prior_recovery_settled_at(root.path())
            .expect_err("pending recovery must stop new work");
        assert_eq!(error.exit(), Exit::USAGE);
        assert!(error.message().contains("fragcap doctor --fix"));
        let prefix = fragcap::deep_capture::read_resource_journal(
            &bundle.join(fragcap::deep_capture::RESOURCE_JOURNAL),
        )
        .expect("unchanged journal");
        assert_eq!(prefix.latest()["session-ca"].state, ResourceState::Applied);
    }

    fn authorization_target() -> AuthorizationTargetAuthority {
        AuthorizationTargetAuthority {
            row_id: Some(7),
            stable_id: 77,
            handle: "target".to_string(),
            name: "Target".to_string(),
            anchor: Some("test:77".to_string()),
            install_root: Some("C:\\Games\\Target".to_string()),
            launch_entries: Some(json!([{"path":"target.exe","role":"client"}])),
            launch_case: CompatibilityLaunchCase::DirectExeCold,
            resolved_launch: json!({"kind":"direct"}),
            inspection_scope: ResolvedCliInspectionScope {
                requested: CompatibilityRequestedInspectionScope::Auto,
                effective: CompatibilityInspectionScope::LaunchChain,
                middleware_handling: CompatibilityMiddlewareHandling::Inspected,
                policy_id: "launch-chain-v2",
                recommendation_source: "default",
            },
        }
    }

    #[test]
    fn exact_authorization_input_accepts_only_the_current_identifier_and_lf() {
        let id = format!("{PLAN_ID_PREFIX}{}", "a".repeat(64));
        assert!(authorization_answer_is_exact(
            format!("{id}\n").as_bytes(),
            &id
        ));
        for invalid in [
            id.as_bytes().to_vec(),
            format!(" {id}\n").into_bytes(),
            format!("{id} \n").into_bytes(),
            format!("{}\n", id.to_ascii_uppercase()).into_bytes(),
            format!("{id}\r\n").into_bytes(),
            format!("{id}\n{id}\n").into_bytes(),
            b"\xff\n".to_vec(),
        ] {
            assert!(!authorization_answer_is_exact(&invalid, &id));
        }
    }

    #[test]
    fn interactive_authorization_requires_a_complete_utf8_line() {
        assert_eq!(complete_authorization_line(b"yes\n"), Some("yes"));
        assert_eq!(complete_authorization_line(b"yes"), None);
        assert_eq!(complete_authorization_line(b"\xff\n"), None);
    }

    #[test]
    fn authorization_expires_with_the_prepared_certificate_authority() {
        let expires = UNIX_EPOCH + Duration::from_secs(60);
        assert!(authorization_authority_is_current(
            expires,
            expires - Duration::from_secs(1)
        ));
        assert!(!authorization_authority_is_current(expires, expires));
        assert!(!authorization_authority_is_current(
            expires,
            expires + Duration::from_secs(1)
        ));
    }

    #[test]
    fn facade_target_resolution_must_match_the_authorized_authority() {
        let authorized = authorization_target();
        assert!(require_authorized_target(&authorized, &authorized).is_ok());
        let mut changed = authorized.clone();
        changed.launch_entries = Some(json!([{"path":"changed.exe","role":"client"}]));
        let refusal = require_authorized_target(&authorized, &changed).unwrap_err();
        assert_eq!(refusal.code, "authorization-target-drift");

        let mut changed = authorized.clone();
        changed.resolved_launch = json!({
            "kind": "platform",
            "root": {"executable": "C:\\Changed\\steam.exe"}
        });
        let refusal = require_authorized_target(&authorized, &changed).unwrap_err();
        assert_eq!(refusal.code, "authorization-target-drift");
    }

    #[test]
    fn inherited_retry_accepts_only_the_same_target_and_launch_authority() {
        let predecessor = authorization_target();
        let mut successor = predecessor.clone();
        successor.inspection_scope = ResolvedCliInspectionScope {
            requested: CompatibilityRequestedInspectionScope::ExactGame,
            effective: CompatibilityInspectionScope::ExactGame,
            middleware_handling: CompatibilityMiddlewareHandling::BlindRelay,
            policy_id: "exact-game-v2",
            recommendation_source: "explicit",
        };
        assert!(inherited_retry_target_matches(&predecessor, &successor));

        let mut changed_target = successor.clone();
        changed_target.launch_entries = Some(json!([{"path":"changed.exe","role":"client"}]));
        assert!(!inherited_retry_target_matches(
            &predecessor,
            &changed_target
        ));

        let mut changed_launch = successor;
        changed_launch.resolved_launch = json!({"kind":"direct","executable":"changed.exe"});
        assert!(!inherited_retry_target_matches(
            &predecessor,
            &changed_launch
        ));
    }

    #[test]
    fn inspection_recovery_is_independent_from_lifecycle_completion() {
        assert!(inspection_recovery_needed(RunDisposition::Completed, false));
        assert!(!inspection_recovery_needed(RunDisposition::Completed, true));
        assert!(inspection_recovery_needed(RunDisposition::Failed, true));
        assert!(!inspection_recovery_needed(
            RunDisposition::Interrupted,
            false
        ));
        assert!(!inspection_recovery_needed(RunDisposition::Declined, false));
    }

    #[test]
    fn passive_fallback_requires_reconciled_cleanup_and_written_outputs() {
        let cleanup = vec![deep_capture_api::CleanupResult {
            resource: "native-proxy-listener".to_string(),
            status: deep_capture_api::CleanupStatus::Released,
            reason: "released".to_string(),
        }];
        let artifacts = vec![
            deep_capture_api::ArtifactResult {
                role: "pcapng".to_string(),
                path: "capture.fcapng".into(),
                sensitivity: deep_capture_api::Sensitivity::Metadata,
                required: false,
                status: deep_capture_api::ArtifactStatus::Written,
            },
            deep_capture_api::ArtifactResult {
                role: "manifest".to_string(),
                path: "manifest.json".into(),
                sensitivity: deep_capture_api::Sensitivity::Metadata,
                required: true,
                status: deep_capture_api::ArtifactStatus::Written,
            },
        ];
        assert!(passive_fallback_evidence_is_usable(
            Some(0),
            &cleanup,
            &artifacts,
            &[]
        ));

        let mut failed_cleanup = cleanup.clone();
        failed_cleanup[0].status = deep_capture_api::CleanupStatus::Failed;
        assert!(!passive_fallback_evidence_is_usable(
            Some(1),
            &failed_cleanup,
            &artifacts,
            &[]
        ));

        let mut failed_artifacts = artifacts.clone();
        failed_artifacts[1].status = deep_capture_api::ArtifactStatus::Failed {
            code: "manifest-write".to_string(),
            detail: "controlled failure".to_string(),
        };
        assert!(!passive_fallback_evidence_is_usable(
            Some(1),
            &cleanup,
            &failed_artifacts,
            &[]
        ));

        let mut missing_capture = artifacts;
        missing_capture[0].status = deep_capture_api::ArtifactStatus::Omitted {
            reason: "not produced".to_string(),
        };
        assert!(!passive_fallback_evidence_is_usable(
            Some(1),
            &cleanup,
            &missing_capture,
            &[]
        ));
    }

    #[test]
    fn authorization_digest_is_deterministic_and_sensitive_to_each_plan_section() {
        let base = json!({
            "artifacts": {"bundle":"bundle"},
            "capture": {"payload_retention":true},
            "cleanup": ["cleanup"],
            "deadlines_milliseconds": {"launch":30000},
            "facts": {"authority":"append-only"},
            "launch": {"declared_case":"direct-exe-cold"},
            "mode": "capture",
            "proxy": {"address_family":"ipv4"},
            "refusal_boundaries": ["drift"],
            "schema": 1,
            "session_id": "session",
            "target": authorization_target().canonical_value(),
            "trust": {"action":"ensure"},
            "versions": {"fragcap":"0.9.0"},
        });
        let expires = UNIX_EPOCH + Duration::from_secs(60);
        let first = AuthorizationPlan::new(base.clone(), authorization_target(), expires);
        let second = AuthorizationPlan::new(base.clone(), authorization_target(), expires);
        assert_eq!(first.id, second.id);
        assert_eq!(first.canonical_json, second.canonical_json);

        for key in base.as_object().unwrap().keys() {
            let mut changed = base.clone();
            changed
                .as_object_mut()
                .unwrap()
                .insert(key.clone(), json!({"changed":true}));
            let changed = AuthorizationPlan::new(changed, authorization_target(), expires);
            assert_ne!(first.id, changed.id, "section {key} must bind the id");
        }
    }

    #[test]
    fn authorized_route_refuses_effect_drift_but_accepts_late_listener_port() {
        use deep_capture_api::{
            ArtifactRequests, BackendDescriptor, Deadlines, LaunchCase, LauncherProxyExposure,
            LoopbackEndpoint, PlanId, PreparedTarget, RoutingPlan, SensitiveRetention, SessionMode,
            SessionPlan,
        };

        let target = PreparedTarget {
            id: 7,
            handle: "target".into(),
            launch_case: LaunchCase::DirectExeCold,
        };
        let endpoint = LoopbackEndpoint::new("127.0.0.1:40123".parse().unwrap()).unwrap();
        let route =
            RoutingPlan::selected(endpoint, &[], &target, LauncherProxyExposure::Native, true)
                .unwrap();
        let mut prepared = SessionPlan {
            id: PlanId::new("prepared"),
            session_id: "session".into(),
            target,
            mode: SessionMode::Capture,
            calibration_protocol: None,
            controlled: false,
            proxy_backend: BackendDescriptor {
                name: "native".into(),
                version: "1".into(),
            },
            endpoint,
            bundle: PathBuf::from("bundle"),
            routing: route,
            trust_ca: true,
            client_identity: false,
            artifacts: ArtifactRequests {
                har: false,
                key_log: false,
                sensitive_retention: SensitiveRetention::Retain,
            },
            deadlines: Deadlines::default(),
        };
        let authorization = AuthorizationPlan::new(
            json!({"proxy":{"launcher_exposure":"native","direct_socket":true}}),
            authorization_target(),
            UNIX_EPOCH + Duration::from_secs(60),
        )
        .with_route_selection(AuthorizedRouteSelection {
            exposure: LauncherProxyExposure::Native,
            direct_socket: true,
            bypass_inputs: Vec::new(),
            target_id: 7,
        });
        assert!(authorization.validate_prepared_route(&prepared).is_ok());
        prepared.routing = RoutingPlan::selected(
            prepared.endpoint,
            &["192.0.2.7:443".into()],
            &prepared.target,
            LauncherProxyExposure::Native,
            true,
        )
        .unwrap();
        assert!(authorization.validate_prepared_route(&prepared).is_err());
        prepared.routing = RoutingPlan::selected(
            endpoint,
            &[],
            &prepared.target,
            LauncherProxyExposure::HttpAndSocks,
            true,
        )
        .unwrap();
        assert!(authorization.validate_prepared_route(&prepared).is_err());
        prepared.endpoint = LoopbackEndpoint::new("127.0.0.1:40234".parse().unwrap()).unwrap();
        prepared.routing = RoutingPlan::selected(
            prepared.endpoint,
            &[],
            &prepared.target,
            LauncherProxyExposure::Native,
            true,
        )
        .unwrap();
        assert!(authorization.validate_prepared_route(&prepared).is_ok());
        prepared.target.id = 8;
        assert!(authorization.validate_prepared_route(&prepared).is_err());
    }

    #[test]
    fn publisher_process_inventory_keeps_cold_and_warm_states_distinct() {
        assert_eq!(
            classify_publisher_processes(&[false, false, false]),
            CompatibilityLaunchCase::PublisherLauncherCold
        );
        assert_eq!(
            classify_publisher_processes(&[true, false, false]),
            CompatibilityLaunchCase::PublisherLauncherGameStartCleanWarm
        );
        assert_eq!(
            classify_publisher_processes(&[true, true, false]),
            CompatibilityLaunchCase::PublisherLauncherGameStartCleanWarm
        );
        assert_eq!(
            classify_publisher_processes(&[false, true, false]),
            CompatibilityLaunchCase::PublisherLauncherWarm
        );
        assert_eq!(
            classify_publisher_processes(&[false, false, true]),
            CompatibilityLaunchCase::PublisherLauncherWarm
        );
    }

    #[test]
    fn direct_process_inventory_returns_typed_warm_and_cold_states() {
        assert_eq!(
            direct_launch_case(true),
            CompatibilityLaunchCase::DirectExeWarm
        );
        assert_eq!(
            direct_launch_case(false),
            CompatibilityLaunchCase::DirectExeCold
        );
    }

    #[test]
    fn history_inspection_preserves_distinct_states_and_loss() {
        use fragcap::deep_capture::InspectionOutcome::*;
        for (inspection, expected) in [
            (Inspected, "full"),
            (DecryptedUnknown, "decrypted-unknown"),
            (Mixed, "partial"),
            (Opaque, "opaque"),
            (Refused, "failed"),
            (Unknown, "unknown"),
        ] {
            assert_eq!(outcomes::history_inspection(inspection, 0), expected);
            assert_eq!(outcomes::history_inspection(inspection, 1), "incomplete");
        }
    }

    #[test]
    fn steam_restart_waits_for_platform_and_declared_client_images() {
        assert_eq!(
            platform_restart_images(vec!["Game.exe".to_string()]),
            ["steam.exe", "Game.exe"]
        );
    }

    #[test]
    fn changed_launch_authority_is_not_the_same_target_plan() {
        let original = WarmRestartAuthority {
            stable_id: 1,
            anchor: Some("steam:1".to_string()),
            install_root: Some("C:\\game".to_string()),
            launch_entries: Some(serde_json::json!([
                {"os": "windows", "executable": "Game.exe"}
            ])),
        };

        let mut changed = original.clone();
        changed.install_root = Some("C:\\changed".to_string());
        assert_ne!(changed, original);

        let mut changed = original.clone();
        changed.launch_entries = Some(serde_json::json!([
            {"os": "windows", "executable": "Changed.exe"}
        ]));
        assert_ne!(changed, original);
    }

    #[test]
    fn warm_restart_observes_an_injected_interrupt_flag() {
        let interrupt = AtomicBool::new(false);
        assert!(!warm_restart_interrupted(&interrupt));
        interrupt.store(true, Ordering::Relaxed);
        assert!(warm_restart_interrupted(&interrupt));
    }

    fn observation() -> Observation {
        Observation {
            flow_id: FlowId::new(1),
            proxy_connection_id: "proxy-test".to_string(),
            client_peer: None,
            proxy_local: None,
            observed_at: "2026-01-01T00:00:00Z".to_string(),
            process_id: None,
            process_image: None,
            role: None,
            attribution: None,
            packet_observations: 1,
            packet_observations_unretained: 0,
            correlation_state: deep_capture_api::CorrelationState::FlowOnly,
            correlation_reason: "test-flow".to_string(),
            direct_route: None,
            protocol: "https".to_string(),
            inspectability: Inspectability::Full,
            method: Some("GET".to_string()),
            url: Some("https://127.0.0.1/controlled".to_string()),
            status: Some(200),
            reason: None,
            classification: deep_capture_api::ProtocolClassification::new(
                deep_capture_api::TrafficFamily::Https,
                deep_capture_api::DetectionState::Identified,
                deep_capture_api::InspectabilityState::Full,
                None,
            )
            .unwrap(),
        }
    }

    #[test]
    fn auto_inspection_scope_is_exact_game_for_every_launch_case() {
        let resolved = resolve_cli_inspection_scope(InspectionScopeArg::Auto);
        assert_eq!(resolved.effective, CompatibilityInspectionScope::ExactGame);
        assert_eq!(resolved.recommendation_source, "default");
        assert_eq!(resolved.policy_id, "exact-game-v2");
    }

    #[test]
    fn launch_chain_defaults_to_socks_only_launcher_exposure() {
        use crate::cli::{Cli, Command};
        use clap::Parser;
        let Some(Command::DeepCapture(args)) = Cli::try_parse_from([
            "fragcap",
            "deep-capture",
            "target",
            "--launch",
            "--inspect-scope",
            "launch-chain",
        ])
        .unwrap()
        .command
        else {
            panic!("expected Deep Capture");
        };
        assert_eq!(
            launcher_exposure(&args),
            deep_capture_api::LauncherProxyExposure::SocksOnly
        );
        assert_eq!(
            planned_route_identity(&args),
            CompatibilityRouteIdentity::SocksOnlyDirectSocketV1
        );
    }

    #[test]
    fn bypass_names_require_a_name_aware_route_without_direct_sockets() {
        use crate::cli::{Cli, Command};
        use clap::Parser;
        let Some(Command::DeepCapture(mut args)) = Cli::try_parse_from([
            "fragcap",
            "deep-capture",
            "target",
            "--launch",
            "--proxy-bypass",
            "192.0.2.7:443,example.test",
        ])
        .unwrap()
        .command
        else {
            panic!("expected Deep Capture");
        };
        assert_eq!(
            validate_proxy_bypass(&args).unwrap_err().exit(),
            Exit::USAGE
        );
        args.inspect_scope = InspectionScopeArg::LaunchChain;
        assert_eq!(
            validate_proxy_bypass(&args).unwrap_err().exit(),
            Exit::USAGE
        );
        args.controlled_target = true;
        validate_proxy_bypass(&args).unwrap();
        args.direct_route = true;
        assert_eq!(
            validate_proxy_bypass(&args).unwrap_err().exit(),
            Exit::USAGE
        );
        args.proxy_bypass = vec!["192.0.2.7:443,2001:db8::/32".into()];
        validate_proxy_bypass(&args).unwrap();
    }

    #[test]
    fn direct_exclusions_are_visible_on_native_and_combined_plans() {
        use deep_capture_api::{
            LaunchCase, LauncherProxyExposure, LoopbackEndpoint, PreparedTarget,
        };
        let target = PreparedTarget {
            id: 7,
            handle: "target".into(),
            launch_case: LaunchCase::DirectExeCold,
        };
        let endpoint = LoopbackEndpoint::new("127.0.0.1:41000".parse().unwrap()).unwrap();
        for exposure in [
            LauncherProxyExposure::Native,
            LauncherProxyExposure::SocksOnly,
            LauncherProxyExposure::HttpAndSocks,
        ] {
            let route = deep_capture_api::RoutingPlan::selected(
                endpoint,
                &["192.0.2.7:443,192.0.2.7:443".into()],
                &target,
                exposure,
                true,
            )
            .unwrap();
            let authority = direct_component_authority(route.direct_socket.as_ref().unwrap());
            let policy = routing_policy_json(&route);
            assert_eq!(policy["operator_rules"], json!(["192.0.2.7:443"]));
            assert_eq!(authority["bypass"]["matching"], "destination-ip-and-port");
            assert_eq!(authority["bypass"]["scope"], "exact-final-client");
            assert_eq!(authority["bypass"]["action"], "keep-original-route");
            assert_eq!(authority["bypass"]["dns_rules"], "refused");
            assert_eq!(policy["direct_socket"]["bypass"], authority["bypass"]);
        }
    }

    #[test]
    fn direct_plan_timing_uses_the_runtime_contract_and_names_retirement_separately() {
        let component = fragcap::deep_capture::DirectSocketComponent {
            target_id: 7,
            final_role: "client",
            tcp: true,
            udp: true,
            max_flows: 256,
            max_packets: 4096,
            administrator_required: true,
            component_version: "test-component",
        };
        let authority = direct_component_authority(&component);
        assert_eq!(
            authority["candidate_wait_ms"],
            fragcap::deep_capture::DIRECT_CANDIDATE_DECISION_WAIT_MS
        );
        assert_eq!(
            authority["selected_retirement_grace_ms"],
            fragcap::deep_capture::DIRECT_SELECTED_RETIRE_GRACE_MS
        );
        assert_ne!(
            authority["candidate_wait_ms"],
            authority["selected_retirement_grace_ms"]
        );
        assert!(authority.get("physical_hold_max_ms").is_none());
    }

    #[test]
    fn direct_positive_requires_exact_receipt_proxy_and_packet_join() {
        let mut record = observation();
        record.process_id = Some(42);
        record.role = Some("client".into());
        record.correlation_state = deep_capture_api::CorrelationState::Matched;
        record.attribution = Some("live".into());
        assert!(!exact_direct_client_receipt(&record));
        record.attribution = Some("direct-route-receipt".into());
        assert!(exact_direct_client_receipt(&record));
        record.packet_observations = 0;
        assert!(!exact_direct_client_receipt(&record));
        record.flow_id = None;
        record.correlation_reason =
            "direct-route-client-transfer-original-packet-unavailable".into();
        assert!(exact_direct_client_receipt(&record));
        record.correlation_reason =
            "direct-route-client-handshake-original-packet-unavailable".into();
        assert!(!exact_direct_client_receipt(&record));
        record.correlation_reason =
            "direct-route-client-datagram-response-original-packet-unavailable".into();
        assert!(exact_direct_client_receipt(&record));
        record.correlation_reason = "direct-original-packet-not-retained".into();
        assert!(!exact_direct_client_receipt(&record));
        record.flow_id = fragcap::FlowId::new(1);
        record.packet_observations = 1;
        record.role = Some("launcher".into());
        assert!(!exact_direct_client_receipt(&record));
    }

    #[test]
    fn direct_route_summary_preserves_transfer_and_original_packet_absence() {
        let mut record = observation();
        record.direct_route = Some(deep_capture_api::DirectRouteCorrelation {
            schema_version: 2,
            receipt_state: "consumed",
            selected_packet_disposition: "consumed",
            route_state: "transferred",
            original_packet_state: "unavailable",
            packet_history_state: "complete",
            process_instance_id: Some("process-42-100".into()),
            original_tuple: Some("tcp:192.0.2.1:4->198.51.100.1:5".into()),
        });
        let summary = direct_route_summary_json(&[record]);
        assert_eq!(summary["records"], 1);
        assert_eq!(summary["route_states"]["transferred"], 1);
        assert_eq!(summary["original_packet_states"]["unavailable"], 1);
        assert_eq!(summary["selected_packet_dispositions"]["consumed"], 1);
    }

    #[test]
    fn platform_process_does_not_imply_title_dispatch() {
        use fragcap::deep_capture::{CaptureProcessEvidence, DispatchOutcome};
        let selected = CompatibilityLaunchCase::SteamProtocolCold;
        let evidence = CaptureProcessEvidence {
            launch_pid: Some(42),
            ..Default::default()
        };
        let mut runtime = LibraryRuntime {
            managed_capture_entered: true,
            process_evidence: Some(evidence),
            ..Default::default()
        };
        for (state, expected) in [
            (DispatchOutcome::NotAttempted, "not-attempted"),
            (DispatchOutcome::Issued, selected.as_str()),
            (DispatchOutcome::Unknown, "unknown"),
            (DispatchOutcome::Failed, "failed"),
            (DispatchOutcome::Withheld, "failed"),
        ] {
            runtime.dispatch = Some(state);
            assert_eq!(runtime.observed_launch(selected), expected);
        }
        runtime.dispatch = Some(DispatchOutcome::NotAttempted);
        runtime.process_evidence.as_mut().unwrap().launch_pid = None;
        assert_eq!(runtime.observed_launch(selected), "not-attempted");
        runtime.launch_attempted = true;
        assert_eq!(runtime.observed_launch(selected), "failed");
        runtime
            .process_evidence
            .as_mut()
            .unwrap()
            .direct_alternate_used = true;
        assert_eq!(runtime.observed_launch(selected), "direct-exe-cold");
    }

    #[test]
    fn direct_positive_fact_uses_coordinator_observations_at_append() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open(root.path().join("facts.db")).unwrap();
        let target_id = store
            .insert_target(&TargetEntry {
                id: None,
                stable_id: 75_000,
                handle: "sample-target".into(),
                name: "Sample Target".into(),
                classification: fragcap::targets::TargetClassification::Game,
                classification_source: fragcap::targets::ClassificationSource::User,
                fidelity: fragcap::profile::FidelityTier::Authored,
                provenance: None,
                anchor: None,
                launch_entries: Some(fragcap::targets::resolved_client_launch("client.exe")),
                install_root: None,
                evidence: None,
                detection_scan: None,
                folder_name: None,
                executable_hint: Some("client.exe".into()),
            })
            .unwrap();
        let store = Rc::new(RefCell::new(store));
        let runtime = Rc::new(RefCell::new(LibraryRuntime {
            backend: Some(ProxyBackend {
                name: "fragcap-native".into(),
                version: env!("CARGO_PKG_VERSION").into(),
            }),
            ..LibraryRuntime::default()
        }));
        let mut adapter = LibraryFactAdapter {
            store: Rc::clone(&store),
            selected_launch_case: Rc::new(RefCell::new(Some(
                CompatibilityLaunchCase::DirectExeCold,
            ))),
            runtime,
            controlled: false,
            family: DeepCaptureProxyFamilyArg::Ipv4,
            inspection_scope: resolve_cli_inspection_scope(InspectionScopeArg::Auto),
            route_identity: CompatibilityRouteIdentity::ChildEnvironmentDirectSocketV1,
        };
        let target = deep_capture_api::PreparedTarget {
            id: target_id,
            handle: "sample-target".into(),
            launch_case: deep_capture_api::LaunchCase::DirectExeCold,
        };
        let fact = deep_capture_api::CompatibilityFact {
            kind: CompatibilityFactKey::ProxyRouting.as_str().into(),
            value: "reached-client".into(),
            evidence: "exact direct route".into(),
            phase: CalibrationPhase::Reachability,
            protocol: CompatibilityProtocol::Routing,
            final_owner_index: Some(0),
        };
        let mut record = observation();
        record.process_id = Some(42);
        record.process_image = Some("client.exe".into());
        record.role = Some("client".into());
        record.correlation_state = deep_capture_api::CorrelationState::Matched;
        record.attribution = Some("child-environment".into());
        assert!(matches!(
            deep_capture_api::CompatibilityRepository::append(
                &mut adapter,
                &target,
                &fact,
                &[record.clone()],
                &[deep_capture_api::EvidenceWindow::Observation],
            ),
            deep_capture_api::FactWriteStatus::Skipped { .. }
        ));
        assert!(store
            .borrow()
            .compatibility_facts_for_target(target_id)
            .unwrap()
            .is_empty());

        record.attribution = Some("direct-route-receipt".into());
        assert!(matches!(
            deep_capture_api::CompatibilityRepository::append(
                &mut adapter,
                &target,
                &fact,
                &[record.clone()],
                &[deep_capture_api::EvidenceWindow::PreClient],
            ),
            deep_capture_api::FactWriteStatus::Skipped { .. }
        ));
        assert_eq!(
            deep_capture_api::CompatibilityRepository::append(
                &mut adapter,
                &target,
                &fact,
                &[record.clone()],
                &[deep_capture_api::EvidenceWindow::Observation],
            ),
            deep_capture_api::FactWriteStatus::Appended
        );
        let facts = store
            .borrow()
            .compatibility_facts_for_target(target_id)
            .unwrap();
        assert_eq!(facts.len(), 1);
        assert_eq!(
            facts[0].route_identity,
            Some(CompatibilityRouteIdentity::ChildEnvironmentDirectSocketV1)
        );
        assert_eq!(
            facts[0].evidence_source,
            CompatibilityEvidenceSource::ObservedRun
        );

        for route in [
            CompatibilityRouteIdentity::DirectSocketV1,
            CompatibilityRouteIdentity::SocksOnlyDirectSocketV1,
        ] {
            adapter.route_identity = route;
            record.attribution = Some("child-environment".into());
            assert!(matches!(
                deep_capture_api::CompatibilityRepository::append(
                    &mut adapter,
                    &target,
                    &fact,
                    &[record.clone()],
                    &[deep_capture_api::EvidenceWindow::Observation],
                ),
                deep_capture_api::FactWriteStatus::Skipped { .. }
            ));
            record.attribution = Some("direct-route-receipt".into());
            assert_eq!(
                deep_capture_api::CompatibilityRepository::append(
                    &mut adapter,
                    &target,
                    &fact,
                    &[record.clone()],
                    &[deep_capture_api::EvidenceWindow::Observation],
                ),
                deep_capture_api::FactWriteStatus::Appended
            );
        }
        let facts = store
            .borrow()
            .compatibility_facts_for_target(target_id)
            .unwrap();
        assert_eq!(facts.len(), 3);
        assert_eq!(
            facts[1].route_identity,
            Some(CompatibilityRouteIdentity::DirectSocketV1)
        );
        assert_eq!(
            facts[2].route_identity,
            Some(CompatibilityRouteIdentity::SocksOnlyDirectSocketV1)
        );

        // A direct alternate cannot confer a successful Steam observation.
        let selected = CompatibilityLaunchCase::SteamProtocolCold;
        *adapter.selected_launch_case.borrow_mut() = Some(selected);
        let target = deep_capture_api::PreparedTarget {
            launch_case: library_launch_case(selected),
            ..target
        };
        adapter.route_identity = CompatibilityRouteIdentity::DirectSocketV1;
        for alternate in [false, true] {
            adapter.runtime.borrow_mut().process_evidence =
                Some(fragcap::deep_capture::CaptureProcessEvidence {
                    direct_alternate_used: alternate,
                    ..Default::default()
                });
            assert_eq!(
                deep_capture_api::CompatibilityRepository::append(
                    &mut adapter,
                    &target,
                    &fact,
                    &[record.clone()],
                    &[deep_capture_api::EvidenceWindow::Observation],
                ),
                deep_capture_api::FactWriteStatus::Appended
            );
        }
        let facts = store
            .borrow()
            .compatibility_facts_for_target(target_id)
            .unwrap();
        assert_eq!(facts[3].launch_case, Some(selected));
        assert_eq!(
            facts[4].launch_case,
            Some(CompatibilityLaunchCase::DirectExeCold)
        );
        assert_eq!(*adapter.selected_launch_case.borrow(), Some(selected));
    }

    #[test]
    fn retained_target_count_excludes_unknown_owners_and_requires_sink_delivery() {
        let mut report = fragcap::PipelineReport {
            stats: CaptureStats {
                packets_captured: 6,
                gate_dropped: 1,
                buffer_dropped: 1,
                ..CaptureStats::default()
            },
            ended: fragcap::EndReason::Stopped,
            sink_failures: Vec::new(),
            retirements: Vec::new(),
        };
        assert_eq!(retained_target_packet_count(&report, 1), Some(3));
        report.stats.sink_dropped = 1;
        assert_eq!(
            retained_target_packet_count(&report, 1),
            None,
            "one sink refusal cannot be labeled retained target evidence"
        );
        report.stats.sink_dropped = 0;
        assert_eq!(
            retained_target_packet_count(&report, 5),
            None,
            "inconsistent counters must not become a fabricated zero"
        );
    }

    #[test]
    fn managed_packet_loss_preserves_unknown_driver_counts_and_partial_manifest_state() {
        let interfaces = [InterfaceId::new(0), InterfaceId::new(1)];
        let mut stats = CaptureStats {
            buffer_dropped: 7,
            sink_dropped: 2,
            ..CaptureStats::default()
        };
        stats.set_source(
            interfaces[0],
            fragcap::SourceStats {
                received: 30,
                kernel_dropped: 3,
                ..fragcap::SourceStats::default()
            },
        );
        let missing = PacketLossSummary::from_stats(&stats, &interfaces);
        assert!(!missing.complete());
        assert_eq!(missing.unavailable_interfaces, vec![interfaces[1]]);
        let loss = missing.loss_json();
        assert_eq!(loss["state"], "observed");
        assert_eq!(loss["buffer_dropped"], 7);
        assert_eq!(loss["sink_dropped"], 2);
        assert_eq!(loss["source_stats_status"], "unavailable");
        assert_eq!(loss["unavailable_interfaces"], json!([1]));
        assert!(loss.get("kernel_dropped").is_none());
        assert!(loss.get("interface_dropped").is_none());

        // No later-stage loss may mask a measured driver drop on a different
        // interface whose final driver report is unavailable.
        stats.buffer_dropped = 0;
        stats.sink_dropped = 0;
        let driver_only = PacketLossSummary::from_stats(&stats, &interfaces);
        assert!(!driver_only.complete());
        let loss = driver_only.loss_json();
        assert_eq!(loss["state"], "observed");
        assert_eq!(loss["source_stats_status"], "unavailable");
        assert_eq!(loss["unavailable_interfaces"], json!([1]));
        assert_eq!(
            loss["source_stats_available"],
            json!([{
                "interface": 0,
                "received": 30,
                "kernel_dropped": 3,
                "interface_dropped": 0,
            }])
        );
        assert!(loss.get("kernel_dropped").is_none());
        assert!(loss.get("interface_dropped").is_none());

        stats.set_source(interfaces[1], fragcap::SourceStats::default());
        let measured = PacketLossSummary::from_stats(&stats, &interfaces);
        assert_eq!(measured.loss_json()["kernel_dropped"], 3);
        assert_eq!(measured.loss_json()["interface_dropped"], 0);
        assert!(!measured.complete());

        let mut packet = artifact(
            "pcapng",
            "capture.fcapng",
            "packet-truth",
            "ordinary",
            "application/x-pcapng",
            true,
        );
        for incomplete in ["partial", "unavailable"] {
            packet["completeness"] = json!(incomplete);
            assert_eq!(
                aggregate_manifest_state("complete", &[packet.clone()], &[]),
                "partial"
            );
        }
        packet["completeness"] = json!("complete");
        assert_eq!(
            aggregate_manifest_state("complete", &[packet], &[]),
            "complete"
        );

        let no_report = PacketLossSummary::from_stats(&CaptureStats::default(), &interfaces);
        assert!(!no_report.complete());
        assert_eq!(no_report.loss_json()["state"], "unknown");

        let mut clean_stats = CaptureStats::default();
        clean_stats.set_source(interfaces[0], fragcap::SourceStats::default());
        clean_stats.set_source(interfaces[1], fragcap::SourceStats::default());
        let clean = PacketLossSummary::from_stats(&clean_stats, &interfaces);
        assert!(clean.complete());
        assert_eq!(clean.loss_json()["state"], "none");
        let mut failed_sink = clean.clone();
        failed_sink.sink_failures = 1;
        assert!(!failed_sink.complete());
        assert_eq!(failed_sink.loss_json()["state"], "unknown");
        assert_eq!(failed_sink.loss_json()["sink_failures"], 1);

        let mut gap_stats = CaptureStats {
            filter_gaps: 1,
            ..CaptureStats::default()
        };
        gap_stats.set_source(interfaces[0], fragcap::SourceStats::default());
        gap_stats.set_source(interfaces[1], fragcap::SourceStats::default());
        let gap = PacketLossSummary::from_stats(&gap_stats, &interfaces);
        assert!(!gap.complete());
        assert_eq!(gap.loss_json()["state"], "none");
        assert_eq!(gap.loss_json()["coverage_state"], "limited");
        assert_eq!(gap.loss_json()["coverage_gaps"], 1);

        let mut owner_unknown = clean.clone();
        owner_unknown.scope_unresolved_admitted = 2;
        assert!(owner_unknown.complete(), "raw packet bytes remain complete");
        let ownership = owner_unknown.loss_json();
        assert_eq!(
            ownership["state"], "none",
            "unknown owner is not packet loss"
        );
        assert_eq!(ownership["scope_unresolved_admitted"], 2);
        assert_eq!(ownership["coverage_state"], "limited-unresolved-ownership");
        assert_eq!(
            ownership["ownership_coverage_state"],
            "limited-unresolved-ownership"
        );
    }

    #[test]
    fn manifest_reports_observed_roles_without_promoting_missing_ownership_or_partial_trace() {
        let root = tempfile::tempdir().unwrap();
        let listener =
            deep_capture_api::LoopbackEndpoint::new("127.0.0.1:41000".parse().unwrap()).unwrap();
        let session = DeepCaptureSession {
            session_id: "s169-manifest".to_string(),
            bundle: root.path().to_path_buf(),
            target: TargetEntry {
                id: Some(1),
                stable_id: 1,
                handle: "synthetic-client".to_string(),
                name: "Synthetic client".to_string(),
                classification: fragcap::targets::TargetClassification::Game,
                classification_source: fragcap::targets::ClassificationSource::User,
                fidelity: fragcap::profile::FidelityTier::Authored,
                provenance: None,
                anchor: None,
                launch_entries: None,
                install_root: None,
                evidence: None,
                detection_scan: None,
                folder_name: None,
                executable_hint: None,
            },
            target_id: 1,
            backend: ProxyBackend {
                name: "fragcap-native".to_string(),
                version: env!("CARGO_PKG_VERSION").to_string(),
            },
            launch_case: CompatibilityLaunchCase::SteamProtocolCold,
            address_family: CompatibilityAddressFamily::Ipv4,
            protocol: Some(CompatibilityProtocol::Http1),
            routing: deep_capture_api::RoutingPlan::child_environment(listener, &[]).unwrap(),
            listen_addr: "127.0.0.1".to_string(),
            listen_port: 41000,
            started_at: UNIX_EPOCH,
        };
        let trust = TrustOutcome {
            state: "not-requested".to_string(),
            action: "none".to_string(),
            thumbprint: None,
            fingerprint: None,
        };
        let mut client = observation();
        client.correlation_state = deep_capture_api::CorrelationState::Matched;
        client.process_id = Some(43);
        client.role = Some("client".to_string());
        client.attribution = Some("live".to_string());
        let mut platform = client.clone();
        platform.process_id = Some(42);
        platform.role = Some("platform".to_string());
        let mut unavailable = observation();
        unavailable.correlation_state = deep_capture_api::CorrelationState::Unavailable;
        unavailable.role = Some("unproven".to_string());
        let observations = [platform, client.clone(), client, unavailable];
        let mut ctx = BundleContext {
            session: &session,
            observed_launch: "direct-exe-cold",
            direct_route: None,
            controlled: false,
            har_requested: false,
            key_log_requested: false,
            sensitive_retention: deep_capture_api::SensitiveRetention::Retain,
            observations: &observations,
            trust: &trust,
            session_state: "complete",
            process_evidence: None,
            flow_summaries: &[],
            globally_unretained_flow_observations: 0,
            packet_loss: None,
            calibration: None,
            calibration_outcome: None,
            deadlines: CalibrationDeadlines {
                launch: CALIBRATION_LAUNCH_TIMEOUT,
                observation: CALIBRATION_OBSERVATION_TIMEOUT,
                route_owner_release: ROUTE_OWNER_RELEASE_TIMEOUT,
                shutdown: CALIBRATION_SHUTDOWN_TIMEOUT,
                cleanup: CALIBRATION_CLEANUP_TIMEOUT,
            },
            requested_launch: None,
            requested_observation: None,
            fact_writes: &[],
            phase_timing: &[],
            inspection_scope: ResolvedCliInspectionScope {
                requested: CompatibilityRequestedInspectionScope::Auto,
                effective: CompatibilityInspectionScope::ExactGame,
                middleware_handling: CompatibilityMiddlewareHandling::BlindRelay,
                policy_id: "exact-game-v2",
                recommendation_source: "explicit",
            },
            failures: &[],
        };
        let trace = fragcap::deep_capture::ProcessTraceSummary {
            finalization: "complete",
            completeness: "partial",
            records: 3,
            process_instances: 2,
            flow_owner_intervals: 2,
            limitations: 1,
            events_lost: 0,
            unparseable_events: 0,
            buffers_lost: 0,
            rundown_ignored: 0,
            events_unretained: 1,
            stage_transitions_unretained: 0,
            unresolved_flow_owners: 0,
            post_exit_reset_tails: 0,
            post_exit_contiguous_tails: 0,
        };
        let render = |ctx: &BundleContext<'_>| -> Value {
            serde_json::from_str(
                &manifest_json(
                    ctx,
                    &CleanupReport::new(vec![]),
                    false,
                    false,
                    ManifestOmissionReason::NotRequested,
                    false,
                    true,
                    &trace,
                    &fragcap::deep_capture::OutcomeSummary::derive(
                        fragcap::deep_capture::OutcomeInput {
                            session_id: &ctx.session.session_id,
                            observation_ended_at: None,
                            controlled: false,
                            dispatch: fragcap::deep_capture::DispatchOutcome::Unknown,
                            acquisition: fragcap::deep_capture::AcquisitionOutcome::Unknown,
                            route_identity: route_identity_for_plan(&ctx.session.routing).as_str(),
                            route: None,
                            application: None,
                            observations: &[],
                            windows: &[],
                            process_trace: Some(&trace),
                            packet_loss: None,
                            cleanup: fragcap::deep_capture::CleanupOutcome::Unknown,
                            gameplay: None,
                        },
                    ),
                    None,
                )
                .unwrap(),
            )
            .unwrap()
        };
        let manifest = render(&ctx);
        assert_eq!(manifest["launch"]["case"], "steam-protocol-cold");
        assert_eq!(manifest["launch"]["observed"], "direct-exe-cold");
        fragcap::deep_capture::validate_v2(&manifest).unwrap();
        assert_eq!(
            manifest["correlation"]["process_roles"],
            json!(["client", "platform"])
        );
        assert_eq!(manifest["state"], "partial");
        let process = manifest["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|artifact| artifact["role"] == "process-trace")
            .unwrap();
        assert_eq!(process["completeness"], "partial");
        assert_eq!(process["loss"]["events_unretained"], 1);
        let packet = manifest["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|artifact| artifact["role"] == "pcapng")
            .unwrap();
        assert_eq!(packet["completeness"], "unavailable");
        assert_eq!(packet["loss"]["state"], "unknown");
        let packet_loss = PacketLossSummary {
            buffer_dropped: 2,
            sink_dropped: 0,
            filter_gaps: 0,
            scope_unresolved_admitted: 0,
            sink_failures: 0,
            selected_interfaces: 1,
            unavailable_interfaces: Vec::new(),
            available_source_stats: vec![(InterfaceId::new(0), fragcap::SourceStats::default())],
            driver_dropped: Some((0, 0)),
        };
        ctx.packet_loss = Some(&packet_loss);
        let with_loss = render(&ctx);
        let packet = with_loss["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|artifact| artifact["role"] == "pcapng")
            .unwrap();
        assert_eq!(packet["completeness"], "partial");
        assert_eq!(packet["loss"]["buffer_dropped"], 2);
        assert_eq!(with_loss["state"], "partial");
        let owner_unknown = PacketLossSummary {
            buffer_dropped: 0,
            scope_unresolved_admitted: 1,
            ..packet_loss.clone()
        };
        ctx.packet_loss = Some(&owner_unknown);
        let with_unknown_owner = render(&ctx);
        let packet = with_unknown_owner["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|artifact| artifact["role"] == "pcapng")
            .unwrap();
        assert_eq!(packet["completeness"], "complete");
        assert_eq!(packet["loss"]["state"], "none");
        assert_eq!(packet["loss"]["scope_unresolved_admitted"], 1);
        assert_eq!(
            packet["loss"]["ownership_coverage_state"],
            "limited-unresolved-ownership"
        );
        ctx.observations = &observations[3..];
        assert_eq!(render(&ctx)["correlation"]["process_roles"], json!([]));
        ctx.controlled = true;
        assert_eq!(
            render(&ctx)["correlation"]["process_roles"],
            json!(["client"])
        );
    }

    #[test]
    fn operator_exclusions_require_same_session_evidence_and_disclose_gaps() {
        use fragcap::deep_capture::{LifecycleStreamStatus, RoutePrefix};
        let mut prefix = RoutePrefix {
            session_id: "session".into(),
            events: vec![],
            status: LifecycleStreamStatus::Complete,
            dropped_events: Some(0),
        };
        for input in [None, Some(&prefix)] {
            let evidence = DirectRouteEvidence::from_prefix("other", input);
            let decisions = routing_decisions_json(&[], Some(&evidence));
            assert_eq!(decisions["operator_exclusions"]["state"], "unavailable");
            assert!(decisions["operator_exclusions"].get("observed").is_none());
            assert!(decisions["bypassed"].is_null());
            assert_eq!(evidence.artifact["completeness"], "unavailable");
        }
        let valid = DirectRouteEvidence::from_prefix("session", Some(&prefix));
        assert_eq!(valid.exclusions["state"], "unobserved");
        prefix.status = LifecycleStreamStatus::CrashPrefix;
        let partial = DirectRouteEvidence::from_prefix("session", Some(&prefix));
        assert_eq!(partial.exclusions["state"], "partial");
        assert_eq!(partial.artifact["completeness"], "partial");
        assert_eq!(partial.artifact["loss"]["state"], "unknown");
        assert!(partial.artifact["loss"].get("dropped_events").is_none());
        assert!(routing_decisions_json(&[], None)
            .get("operator_exclusions")
            .is_none());
    }

    #[test]
    fn routing_summary_classifies_retained_terminal_outcomes() {
        let successful = observation();
        let mut refused = observation();
        refused.reason = Some("local-destination-refused".to_string());
        let mut infrastructure = observation();
        infrastructure.reason = Some("proxy-listener".to_string());
        let mut unknown_failure = observation();
        unknown_failure.reason = Some("connect-timeout".to_string());
        let summary = routing_decisions_json(
            &[successful, refused, infrastructure, unknown_failure],
            None,
        );
        assert_eq!(summary["proxied"], 1);
        assert_eq!(summary["refused"], 1);
        assert_eq!(summary["infrastructure"], 1);
        assert_eq!(summary["undetermined"], 1);
        assert!(summary["bypassed"].is_null());
        assert_eq!(
            summary["bypassed_state"],
            "unavailable-without-localized-packet-destination"
        );
        assert_eq!(summary["bypass_proxy_loss"], 0);
    }

    #[test]
    fn successful_socks_observations_are_proxied_routes() {
        for reason in ["http", "tls", "tcp-opaque", "udp-association"] {
            let mut value = observation();
            value.protocol = "socks5".to_string();
            value.reason = Some(reason.to_string());
            let summary = routing_decisions_json(&[value], None);
            assert_eq!(summary["proxied"], 1, "reason {reason}");
            assert_eq!(summary["undetermined"], 0, "reason {reason}");
        }
    }

    #[test]
    fn calibration_classification_keeps_outcomes_distinct() {
        let mut client = observation();
        client.role = Some("client".to_string());
        client.correlation_state = deep_capture_api::CorrelationState::Matched;
        client.correlation_reason = "exact-flow-and-owner".to_string();
        assert_eq!(
            calibration_outcome(CalibrationPhase::Reachability, &[client.clone()]),
            CalibrationOutcome::ReachedClient
        );

        let mut launcher = client.clone();
        launcher.role = Some("launcher".to_string());
        assert_eq!(
            calibration_outcome(CalibrationPhase::Reachability, &[launcher.clone()]),
            CalibrationOutcome::LauncherOnly
        );
        let mut platform = client.clone();
        platform.role = Some("platform".to_string());
        assert_eq!(
            calibration_outcome(CalibrationPhase::Reachability, &[platform.clone()]),
            CalibrationOutcome::LauncherOnly,
            "owned platform traffic does not prove final-client routing"
        );

        let mut escaped = client.clone();
        escaped.flow_id = None;
        escaped.role = None;
        escaped.reason = Some("escaped-tree".to_string());
        assert_eq!(
            calibration_outcome(CalibrationPhase::Reachability, &[escaped]),
            CalibrationOutcome::EscapedTree
        );
        assert_eq!(
            calibration_outcome(CalibrationPhase::Reachability, &[]),
            CalibrationOutcome::Inconclusive
        );
        let mut proxy_not_reached = observation();
        proxy_not_reached.flow_id = None;
        proxy_not_reached.role = None;
        proxy_not_reached.reason = Some("proxy-not-reached".to_string());
        assert_eq!(
            calibration_outcome(CalibrationPhase::Reachability, &[proxy_not_reached]),
            CalibrationOutcome::ProxyNotReached
        );

        assert_eq!(
            calibration_outcome(CalibrationPhase::Tls, &[client.clone()]),
            CalibrationOutcome::LocalCaAccepted
        );
        assert!(!observation_proves_final_client_ca_acceptance(&launcher));
        assert!(!observation_proves_final_client_ca_acceptance(&platform));
        assert_eq!(
            calibration_outcome(CalibrationPhase::Tls, &[launcher]),
            CalibrationOutcome::UnknownTrust
        );
        let mut pinned = client.clone();
        pinned.inspectability = Inspectability::Inconclusive;
        pinned.reason = Some("certificate-pinned".to_string());
        pinned.classification = deep_capture_api::ProtocolClassification::new(
            deep_capture_api::TrafficFamily::Https,
            deep_capture_api::DetectionState::Identified,
            deep_capture_api::InspectabilityState::Unavailable,
            Some(deep_capture_api::ClassificationReason::CertificatePinned),
        )
        .unwrap();
        assert_eq!(
            calibration_outcome(CalibrationPhase::Tls, &[pinned]),
            CalibrationOutcome::CertificatePinned
        );
        let mut metadata = client.clone();
        metadata.inspectability = Inspectability::MetadataOnly;
        metadata.protocol = "non-http-tls".to_string();
        metadata.classification = deep_capture_api::ProtocolClassification::new(
            deep_capture_api::TrafficFamily::NonHttpTls,
            deep_capture_api::DetectionState::Identified,
            deep_capture_api::InspectabilityState::MetadataOnly,
            None,
        )
        .unwrap();
        assert_eq!(
            calibration_outcome(CalibrationPhase::Tls, &[metadata]),
            CalibrationOutcome::MetadataOnly
        );
        let mut unsupported = client;
        unsupported.inspectability = Inspectability::Unsupported;
        unsupported.protocol = "quic".to_string();
        unsupported.classification = deep_capture_api::ProtocolClassification::new(
            deep_capture_api::TrafficFamily::Quic,
            deep_capture_api::DetectionState::Unsupported,
            deep_capture_api::InspectabilityState::Unavailable,
            Some(deep_capture_api::ClassificationReason::UnsupportedVersion),
        )
        .unwrap();
        assert_eq!(
            calibration_outcome(CalibrationPhase::Tls, &[unsupported]),
            CalibrationOutcome::UnsupportedProtocol
        );
    }

    #[test]
    fn calibration_confirmation_is_explicit_and_defaults_to_no() {
        assert!(calibration_answer_is_affirmative("y"));
        assert!(calibration_answer_is_affirmative(" YES \r\n"));
        assert!(!calibration_answer_is_affirmative(""));
        assert!(!calibration_answer_is_affirmative("no"));
        assert!(!calibration_answer_is_affirmative("later"));
    }

    #[test]
    fn calibration_deadlines_preserve_explicit_longer_values() {
        use crate::cli::{Cli, Command};
        use clap::Parser;
        let Some(Command::DeepCapture(args)) = Cli::try_parse_from([
            "fragcap",
            "deep-capture",
            "target",
            "--launch",
            "--duration",
            "2m",
            "--wait",
            "2m",
        ])
        .unwrap()
        .command
        else {
            panic!("expected Deep Capture");
        };
        let deadlines = CalibrationDeadlines::from_args(&args);
        assert_eq!(deadlines.launch, Duration::from_secs(120));
        assert_eq!(deadlines.observation, Duration::from_secs(120));
        assert!(validate_requested_deadlines(&args).is_ok());
    }

    #[test]
    fn ordinary_four_minute_request_is_not_capped_by_calibration() {
        use crate::cli::{Cli, Command};
        use clap::Parser;
        let Some(Command::DeepCapture(args)) = Cli::try_parse_from([
            "fragcap",
            "deep-capture",
            "target",
            "--launch",
            "--duration",
            "4m",
        ])
        .unwrap()
        .command
        else {
            panic!("expected Deep Capture");
        };
        let deadlines = CalibrationDeadlines::from_args(&args);
        assert_eq!(deadlines.observation, Duration::from_secs(240));
        let capture = real_capture_args(&args, std::path::Path::new("bundle"), deadlines);
        assert_eq!(capture.duration, Some(Duration::from_secs(240)));
        assert_eq!(
            bound_real_capture_duration(&capture, Duration::from_secs(275)).unwrap(),
            Duration::from_secs(240),
            "the separately authorized return allowance must not shorten Capture",
        );
    }

    #[test]
    fn ordinary_duration_range_refuses_before_session_effects() {
        use crate::cli::{Cli, Command};
        use clap::Parser;
        assert!(Cli::try_parse_from([
            "fragcap",
            "deep-capture",
            "target",
            "--launch",
            "--duration",
            "0s",
        ])
        .is_err());
        for (value, accepted) in [("4m", true), ("5m", true), ("10m", true), ("11m", false)] {
            let Some(Command::DeepCapture(args)) = Cli::try_parse_from([
                "fragcap",
                "deep-capture",
                "target",
                "--launch",
                "--duration",
                value,
            ])
            .unwrap()
            .command
            else {
                panic!("expected Deep Capture");
            };
            assert_eq!(
                validate_requested_deadlines(&args).is_ok(),
                accepted,
                "{value}"
            );
        }
    }

    #[test]
    fn explicit_launch_wait_above_five_minutes_refuses_before_effects() {
        use crate::cli::{Cli, Command};
        use clap::Parser;
        for (value, accepted) in [("2m", true), ("5m", true), ("6m", false)] {
            let Some(Command::DeepCapture(args)) = Cli::try_parse_from([
                "fragcap",
                "deep-capture",
                "target",
                "--launch",
                "--wait",
                value,
            ])
            .unwrap()
            .command
            else {
                panic!("expected Deep Capture");
            };
            assert_eq!(
                validate_requested_deadlines(&args).is_ok(),
                accepted,
                "{value}"
            );
        }
    }

    #[test]
    fn owned_platform_capture_inherits_the_finite_session_launch_deadline() {
        let deadline = Duration::from_secs(17);
        assert_eq!(owned_platform_wait(None, deadline), Some(deadline));
        assert_eq!(
            owned_platform_wait(Some(Duration::from_secs(3)), deadline),
            Some(Duration::from_secs(3)),
            "an explicit shorter operator deadline is retained"
        );
        assert_eq!(
            owned_platform_wait(Some(Duration::from_secs(30)), deadline),
            Some(deadline),
            "an operator value cannot exceed the session launch deadline"
        );
    }

    #[test]
    fn terminal_calibration_outcome_distinguishes_interrupt_and_failure() {
        assert_eq!(
            terminal_calibration_outcome(
                CalibrationPhase::Tls,
                CompatibilityProtocol::Https,
                &[],
                true,
                false,
            ),
            CalibrationOutcome::Interrupted
        );
        assert_eq!(
            terminal_calibration_outcome(
                CalibrationPhase::Tls,
                CompatibilityProtocol::Https,
                &[],
                false,
                true,
            ),
            CalibrationOutcome::Failed
        );
        assert_eq!(
            terminal_calibration_outcome(
                CalibrationPhase::Tls,
                CompatibilityProtocol::Https,
                &[],
                true,
                true,
            ),
            CalibrationOutcome::Interrupted
        );
    }

    #[test]
    fn terminal_calibration_outcome_requires_the_selected_protocol() {
        let mut https = observation();
        https.role = Some("client".to_string());
        https.attribution = Some("controlled-harness".to_string());
        assert_eq!(
            terminal_calibration_outcome(
                CalibrationPhase::Tls,
                CompatibilityProtocol::Http2,
                &[https],
                false,
                false,
            ),
            CalibrationOutcome::Inconclusive
        );
    }

    #[test]
    fn real_application_records_do_not_invent_process_identity() {
        let output = application_jsonl("session", 1, &[observation()], "complete");
        let value: serde_json::Value =
            serde_json::from_str(output.lines().nth(1).unwrap()).unwrap();
        assert!(value["process_id"].is_null());
        assert!(value["process_image"].is_null());
        assert!(value["role"].is_null());
        assert_eq!(value["attribution"], "packet-flow-only");
    }

    #[test]
    fn application_stream_has_contract_header_and_trailer() {
        let output = application_jsonl("session", 1, &[observation()], "complete");
        let records: Vec<serde_json::Value> = output
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(records[0]["type"], "application.header");
        assert_eq!(records[1]["flow_id"], "flow-00000001");
        assert_eq!(records[2]["type"], "application.trailer");
        assert_eq!(records[2]["records"], 1);
    }

    #[test]
    fn unretained_connection_history_keeps_application_truth_partial() {
        let matched = json!({"correlation_state":"matched"});
        let correlations = vec![&matched];
        assert_eq!(application_correlation_state(&correlations, 1), "partial");
        assert_eq!(application_completeness("complete", 0, true), "partial");
    }

    #[test]
    fn omitted_application_bytes_and_missing_trailers_cannot_look_lossless() {
        let mut prefix = fragcap::deep_capture::ApplicationPrefix {
            schema_version: 2,
            classification_schema_version: Some(1),
            classification_status: fragcap::deep_capture::ClassificationStreamStatus::Supported,
            records: vec![json!({"type":"application.trailer","dropped_records":0,
                "writer_failures":0,"generic_stream_bytes_omitted":1})],
            status: fragcap::deep_capture::ApplicationStreamStatus::Complete,
        };
        let mut artifact = json!({});
        apply_application_truth(&mut artifact, Some(&prefix));
        assert_eq!(artifact["loss"]["state"], "observed");
        assert_eq!(
            artifact["loss"]["counters"]["generic_stream_bytes_omitted"],
            1
        );
        assert_eq!(artifact["completeness"], "partial");
        prefix.records.clear();
        prefix.status = fragcap::deep_capture::ApplicationStreamStatus::Incomplete;
        apply_application_truth(&mut artifact, Some(&prefix));
        assert_eq!(artifact["loss"]["state"], "unknown");
        assert_eq!(artifact["completeness"], "partial");
    }

    #[test]
    fn absent_packet_flow_correlation_is_explicit() {
        let mut observation = observation();
        observation.flow_id = None;
        let output = application_jsonl("session", 1, &[observation], "complete");
        let value: serde_json::Value =
            serde_json::from_str(output.lines().nth(1).unwrap()).unwrap();
        assert!(value["flow_id"].is_null());
        assert!(value["reason"]
            .as_str()
            .unwrap()
            .contains("flow correlation unavailable"));
    }

    #[test]
    fn controlled_trust_manager_never_claims_an_os_mutation() {
        let mut manager = ControlledTrustManager;
        assert!(manager.ensure_trusted(false).is_err());
        let trust = manager.ensure_trusted(true).unwrap();
        assert_eq!(trust.state, "simulated-current-user");
        let cleanup = manager.cleanup(CALIBRATION_CLEANUP_TIMEOUT);
        assert_eq!(cleanup.resource, "trust-entry");
        assert_eq!(cleanup.status, "not-needed");
    }

    fn routing_facts(launch_case: CompatibilityLaunchCase, stale: bool) -> Vec<CompatibilityFact> {
        [
            (CompatibilityFactKey::ProxyRouting, "reached-client"),
            (CompatibilityFactKey::ProxyPropagation, "confirmed"),
        ]
        .into_iter()
        .map(|(key, value)| {
            let mut fact =
                CompatibilityFact::new(1, key, value, CompatibilityEvidenceSource::UserConfirmed)
                    .unwrap();
            fact.id = Some(if key == CompatibilityFactKey::ProxyRouting {
                1
            } else {
                2
            });
            fact.launch_case = Some(launch_case);
            fact.fragcap_version = Some(env!("CARGO_PKG_VERSION").to_string());
            fact.proxy_backend = Some("fragcap-native".to_string());
            fact.proxy_backend_version = Some(env!("CARGO_PKG_VERSION").to_string());
            fact.routing_strategy = Some(CompatibilityRoutingStrategy::ChildEnvironment);
            fact.route_identity = Some(CompatibilityRouteIdentity::ChildEnvironmentV1);
            fact.address_family = Some(CompatibilityAddressFamily::Ipv4);
            fact.protocol = Some(CompatibilityProtocol::NotApplicable);
            fact.requested_scope = Some(CompatibilityRequestedInspectionScope::LaunchChain);
            fact.effective_scope = Some(CompatibilityInspectionScope::LaunchChain);
            fact.middleware_handling = Some(CompatibilityMiddlewareHandling::Inspected);
            fact.inspection_policy_id = Some("launch-chain-v2".to_string());
            fact.stale = stale;
            fact
        })
        .collect()
    }

    #[test]
    fn ordinary_preflight_uses_current_launch_feasibility_not_historical_facts() {
        let selected = CompatibilityLaunchCase::SteamProtocolCold;
        let current = current_compatibility_case(
            selected,
            DeepCaptureProxyFamilyArg::Ipv4,
            CompatibilityProtocol::Https,
        );
        let validate = |facts: &[CompatibilityFact]| {
            deep_capture_api::validate_compatibility_prerequisites(
                deep_capture_api::SessionMode::Capture,
                false,
                facts,
                library_launch_case(selected),
                &current,
            )
        };
        assert!(validate(&routing_facts(selected, false)).is_ok());
        assert!(validate(&routing_facts(
            CompatibilityLaunchCase::DirectExeCold,
            false
        ),)
        .is_ok());
        assert!(validate(&routing_facts(selected, true)).is_ok());
        assert!(validate(&[]).is_ok());

        let mut superseded = routing_facts(selected, false);
        let mut latest = CompatibilityFact::new(
            1,
            CompatibilityFactKey::ProxyRouting,
            "inconclusive",
            CompatibilityEvidenceSource::ObservedRun,
        )
        .unwrap();
        latest.launch_case = Some(selected);
        latest.id = Some(3);
        latest.fragcap_version = Some(env!("CARGO_PKG_VERSION").to_string());
        latest.proxy_backend = Some("fragcap-native".to_string());
        latest.proxy_backend_version = Some(env!("CARGO_PKG_VERSION").to_string());
        latest.routing_strategy = Some(CompatibilityRoutingStrategy::ChildEnvironment);
        latest.route_identity = Some(CompatibilityRouteIdentity::ChildEnvironmentV1);
        latest.address_family = Some(CompatibilityAddressFamily::Ipv4);
        latest.protocol = Some(CompatibilityProtocol::NotApplicable);
        latest.requested_scope = Some(CompatibilityRequestedInspectionScope::LaunchChain);
        latest.effective_scope = Some(CompatibilityInspectionScope::LaunchChain);
        latest.middleware_handling = Some(CompatibilityMiddlewareHandling::Inspected);
        latest.inspection_policy_id = Some("launch-chain-v2".to_string());
        superseded.push(latest);
        assert!(validate(&superseded).is_ok());
        assert!(deep_capture_api::validate_compatibility_prerequisites(
            deep_capture_api::SessionMode::Capture,
            false,
            &superseded,
            deep_capture_api::LaunchCase::SteamProtocolWarm,
            &current,
        )
        .is_err());
    }

    #[test]
    fn steam_launch_state_selects_the_exact_compatibility_case() {
        assert_eq!(
            steam_launch_case(false),
            CompatibilityLaunchCase::SteamProtocolCold
        );
        assert_eq!(
            steam_launch_case(true),
            CompatibilityLaunchCase::SteamProtocolWarm
        );
    }

    #[test]
    fn compatibility_policy_accepts_exact_cold_managed_launches() {
        let validate = |launch_case| {
            let current = current_compatibility_case(
                launch_case,
                DeepCaptureProxyFamilyArg::Ipv4,
                CompatibilityProtocol::Https,
            );
            deep_capture_api::validate_compatibility_prerequisites(
                deep_capture_api::SessionMode::Capture,
                false,
                &routing_facts(launch_case, false),
                library_launch_case(launch_case),
                &current,
            )
        };
        assert!(validate(CompatibilityLaunchCase::SteamProtocolCold).is_ok());
        assert!(validate(CompatibilityLaunchCase::DirectExeCold).is_ok());
        assert!(validate(CompatibilityLaunchCase::PublisherLauncherCold).is_ok());
        for unsupported in [
            CompatibilityLaunchCase::SteamProtocolWarm,
            CompatibilityLaunchCase::DirectExeWarm,
            CompatibilityLaunchCase::PublisherLauncherWarm,
            CompatibilityLaunchCase::PublisherLauncherGameStartCleanWarm,
        ] {
            assert!(
                validate(unsupported).is_err(),
                "{} must be refused before side effects",
                unsupported.as_str()
            );
        }
    }

    #[test]
    fn real_calibration_accepts_a_cold_direct_executable() {
        for mode in [
            deep_capture_api::SessionMode::ReachabilityCalibration,
            deep_capture_api::SessionMode::TlsCalibration,
        ] {
            let current = current_compatibility_case(
                CompatibilityLaunchCase::DirectExeCold,
                DeepCaptureProxyFamilyArg::Ipv4,
                CompatibilityProtocol::Https,
            );
            let result = deep_capture_api::validate_compatibility_prerequisites(
                mode,
                false,
                &routing_facts(CompatibilityLaunchCase::DirectExeCold, false),
                deep_capture_api::LaunchCase::DirectExeCold,
                &current,
            );
            assert!(
                result.is_ok(),
                "{mode:?} must accept a cold direct executable"
            );
        }
    }
}
