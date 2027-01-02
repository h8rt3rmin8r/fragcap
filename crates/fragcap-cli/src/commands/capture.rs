// SPDX-License-Identifier: Apache-2.0

//! `capture`: identify a target, build the effective configuration, assemble the
//! pipeline and session, and capture. The single capture verb (section 17.2),
//! superseding the retired `run`, `tap`, and `watch`.
//!
//! The command is the front half; the capture engine in [`crate::orchestrator`]
//! is the shared back half. Identification and overlay decide what to capture and
//! with what options; the orchestrator arms, waits for the target, captures, stops
//! on a bound or interrupt, and reports. Stored-target resolution (a selector to a
//! validated one-stage [`fragcap::profile::Profile`]) lives in
//! [`crate::commands::target_resolve`], shared with the `extcap` capture path
//! (slice S058).
//!
//! `capture` has two mutually-exclusive, required target inputs (a clap group
//! enforces exactly one):
//!
//! - a positional selector or `--target <selector>` resolves a stored target from
//!   the user store (local.db) by an S051 selector; `--id` selects one by its
//!   durable identifier. A target carrying a Steam anchor is resolved through the
//!   install-layout cascade keyed on its app id, so its client executable and (for
//!   `--launch`) its app id are recovered; a target carrying a stored launch
//!   executable synthesizes directly from it. A basename-only ETW start may be
//!   verified with a short-lived, query-only process handle; process memory is
//!   never read (P-1).
//! - `--process <image>` names a raw process image directly, with optional
//!   `--path`/`--path-regex` anchors to disambiguate two processes sharing the
//!   name (the capability the retired `watch` carried).

use fragcap::profile::FidelityTier;
use fragcap::targets::{resolved_client_launch, Store, TargetEntry};
use fragcap::{CaptureScope, FlowRegistry};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::assemble;
use crate::attach;
use crate::cli::CaptureArgs;
use crate::commands::target_resolve::{self, Promotion, StoredRef, TargetInputs};
use crate::emit::Emitter;
use crate::exit::{CliError, Exit};
use crate::orchestrator;

mod association;
pub(crate) use association::{resolve_association, Association};

/// Run `capture`.
pub fn run(args: &CaptureArgs, emitter: &mut Emitter) -> Result<Exit, CliError> {
    run_inner(args, emitter, None)
}

/// A stored target and effective configuration validated before capture resources
/// are opened. Deep Capture prepares this value before starting its proxy or
/// changing trust, so an unsupported managed launch is a side-effect-free refusal.
pub(crate) struct PreparedCapture {
    profile: fragcap::Profile,
    promotion: Option<Promotion>,
    association: Option<Value>,
    config: assemble::EffectiveConfig,
    proxy_acquisition: Option<fragcap::deep_capture::LoopbackEndpoint>,
}

impl PreparedCapture {
    /// Tighten the effective duration that the orchestrator actually consumes.
    /// Preparation has already resolved CLI and profile defaults into `config`.
    pub(crate) fn bound_duration(&mut self, maximum: Duration) -> Duration {
        let duration = self
            .config
            .duration
            .map_or(maximum, |current| current.min(maximum));
        self.config.duration = Some(duration);
        duration
    }

    pub(crate) fn prepare_shutdown_scope(
        &mut self,
        target: &fragcap::targets::TargetEntry,
    ) -> Result<(), CliError> {
        let launch = self.config.launch.as_ref().ok_or_else(|| {
            CliError::usage("the prepared Deep Capture configuration has no managed launch")
        })?;
        // Refuse an existing game before the operator reviews a plan. Repeat
        // the same check at execution in case another process started meanwhile.
        orchestrator::verify_managed_start(launch)?;
        self.config.shutdown_scope = fragcap::managed_launch::shutdown_paths(target, launch)
            .map_err(|error| CliError::usage(error.to_string()))?;
        Ok(())
    }
    /// Retain exact session infrastructure for required loopback acquisition.
    pub(crate) fn with_proxy_acquisition(
        &mut self,
        endpoint: fragcap::deep_capture::LoopbackEndpoint,
    ) -> Result<(), CliError> {
        assemble::validate_proxy_acquisition(&self.config, endpoint)?;
        self.proxy_acquisition = Some(endpoint);
        Ok(())
    }

    /// Canonical, secret-free authority for the exact resolved profile and
    /// managed launch that this preparation would execute.
    pub(crate) fn authorization_authority(&self) -> Value {
        let mut authority = json!({
            "managed_launch": managed_launch_authority(self.config.launch.as_ref()),
            "profile": profile_authority(&self.profile),
            "shutdown_scope": self.config.shutdown_scope.iter().map(|path| path.display().to_string()).collect::<Vec<_>>(),
        });
        if let Some(association) = &self.association {
            authority["association"] = association.clone();
        }
        authority
    }

    /// Add child-only environment values to a retained direct launch.
    pub(crate) fn with_launch_environment<I, K, V>(&mut self, entries: I) -> Result<(), CliError>
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<std::ffi::OsString>,
        V: Into<std::ffi::OsString>,
    {
        let launch = self.config.launch.take().ok_or_else(|| {
            CliError::usage("the prepared Capture configuration has no managed launch")
        })?;
        self.config.launch = Some(
            launch
                .with_environment(entries)
                .map_err(|error| CliError::usage(error.to_string()))?,
        );
        Ok(())
    }

    pub(crate) fn without_launch_environment<I, K>(&mut self, keys: I) -> Result<(), CliError>
    where
        I: IntoIterator<Item = K>,
        K: Into<std::ffi::OsString>,
    {
        let launch = self.config.launch.take().ok_or_else(|| {
            CliError::usage("the prepared Capture configuration has no managed launch")
        })?;
        self.config.launch = Some(
            launch
                .without_environment(keys)
                .map_err(|error| CliError::usage(error.to_string()))?,
        );
        Ok(())
    }

    pub(crate) fn retain_managed_packet_roles(&mut self, roles: Option<Vec<String>>) {
        self.config.retained_packet_roles = roles;
    }

    /// The validated terminal stage is the actual packet role for exact-game
    /// retention. A direct executable can be `target`; launcher chains use
    /// their declared final `client` role.
    pub(crate) fn terminal_packet_role(&self) -> Option<String> {
        self.profile
            .terminal_stage()
            .map(|stage| stage.role().to_string())
    }

    pub(crate) fn existing_platform_root(&self) -> bool {
        matches!(
            self.config.launch.as_ref(),
            Some(fragcap::managed_launch::ManagedLaunch::Platform(platform))
                if matches!(platform.root_mode(), fragcap::managed_launch::PlatformRootMode::Existing { .. })
        )
    }
}

fn profile_authority(profile: &fragcap::Profile) -> Value {
    let game = profile.game();
    let stages = profile
        .stages()
        .iter()
        .map(|stage| {
            let predicates = stage.predicates();
            json!({
                "lifecycle": match stage.lifecycle() {
                    fragcap::profile::Lifecycle::Transient => "transient",
                    fragcap::profile::Lifecycle::Session => "session",
                    fragcap::profile::Lifecycle::Service => "service",
                },
                "match": {
                    "cmdline_contains": predicates.cmdline_contains(),
                    "descends_from": predicates.descends_from(),
                    "exe": predicates.exe().map(|value| value.as_str()),
                    "path_contains": predicates.path_contains(),
                    "path_regex": predicates.path_regex().map(|value| value.as_str()),
                },
                "role": stage.role(),
                "terminal": stage.is_terminal(),
            })
        })
        .collect::<Vec<_>>();
    json!({
        "fidelity": profile.fidelity().as_str(),
        "game": {
            "app_id": game.app_id(),
            "id": game.id().as_str(),
            "name": game.name(),
            "platform": game.platform(),
        },
        "stages": stages,
    })
}

fn direct_launch_authority(launch: &fragcap::managed_launch::DirectExecutableLaunch) -> Value {
    json!({
        "arguments": launch
            .arguments()
            .iter()
            .map(|value| value.to_string_lossy().into_owned())
            .collect::<Vec<_>>(),
        "executable": launch.executable().display().to_string(),
        "working_directory": launch.working_directory().display().to_string(),
    })
}

fn managed_launch_authority(launch: Option<&fragcap::managed_launch::ManagedLaunch>) -> Value {
    use fragcap::managed_launch::ManagedLaunch;

    match launch {
        None => Value::Null,
        Some(ManagedLaunch::Steam(request)) => json!({
            "application_id": request.app_id,
            "kind": "steam-protocol",
            "url": request.url,
        }),
        Some(ManagedLaunch::Platform(platform)) => json!({
            "application_id": platform.application_id(),
            "kind": "platform",
            "platform": platform.platform(),
            "root_mode": match platform.root_mode() {
                fragcap::managed_launch::PlatformRootMode::Created => json!({"kind":"created"}),
                fragcap::managed_launch::PlatformRootMode::Existing { pid, created_ns } =>
                    json!({"kind":"existing","pid":pid,"created_ns":created_ns.to_string()}),
            },
            "direct_alternate": platform.direct_alternate().map(|alternate| json!({
                "condition":"cold-platform-root-create-failed-before-title-dispatch-and-no-game-process-present",
                "root":direct_launch_authority(alternate),
            })),
            "root": direct_launch_authority(platform.root()),
            "stages": platform.stages().iter().map(|stage| json!({
                "executable": stage.executable().display().to_string(),
                "parent_role": stage.parent_role(),
                "role": stage.role(),
                "terminal": stage.is_terminal(),
            })).collect::<Vec<_>>(),
        }),
        Some(ManagedLaunch::Direct(direct)) => json!({
            "kind": "direct",
            "root": direct_launch_authority(direct),
        }),
        Some(ManagedLaunch::Publisher(publisher)) => json!({
            "kind": "publisher",
            "root": direct_launch_authority(publisher.root()),
            "stages": publisher
                .stages()
                .iter()
                .map(|stage| json!({
                    "executable": stage.executable().display().to_string(),
                    "parent_role": stage.parent_role(),
                    "role": stage.role(),
                    "terminal": stage.is_terminal(),
                }))
                .collect::<Vec<_>>(),
        }),
    }
}

/// Resolve the target and validate every effective Capture option, including the
/// managed launch request, without opening capture resources or launching anything.
pub(crate) fn prepare(
    args: &CaptureArgs,
    emitter: &mut Emitter,
) -> Result<PreparedCapture, CliError> {
    // Exactly one target input is present (the clap group guarantees it). A stored
    // target resolves against the local store (and, when Steam-anchored, through the
    // install-layout cascade); a raw process image synthesizes an identity directly.
    // The positional selector and `--target` are the same input by two spellings and
    // are mutually exclusive in the group, so at most one is set; prefer the
    // positional when present.
    let selector = args.selector.as_deref().or(args.target.as_deref());
    let inputs = TargetInputs {
        catalog_db: args.catalog_db.as_deref(),
        local_db: args.local_db.as_deref(),
        path_contains: args.path.as_deref(),
        path_regex: args.path_regex.as_deref(),
    };
    // A stored target may carry a promotion: an unresolved target (a `no`/`unsure`
    // authoring answer) captured in observe mode is promoted after the run once it
    // observes the real socket holder (slice S059). A `--process` synthesis and a
    // resolved target carry none.
    let (profile, promotion, stored_entry) = match (selector, args.id, &args.process) {
        (Some(selector), None, None) => {
            let resolved =
                target_resolve::resolve_stored(StoredRef::Selector(selector), &inputs, emitter)?;
            (resolved.profile, resolved.promotion, Some(resolved.entry))
        }
        (None, Some(id), None) => {
            let resolved = target_resolve::resolve_stored(StoredRef::Id(id), &inputs, emitter)?;
            (resolved.profile, resolved.promotion, Some(resolved.entry))
        }
        (None, None, Some(process)) => {
            let profile = target_resolve::synthesize_named_profile(
                process,
                args.path.as_deref(),
                args.path_regex.as_deref(),
            )?;
            (profile, None, None)
        }
        // The clap group guarantees exactly one target input; this documents it.
        _ => {
            return Err(CliError::usage(
                "exactly one of a target selector, --id, or --process is required",
            ))
        }
    };

    let config = assemble::effective_config_with_target(args, &profile, stored_entry.as_ref())?;
    Ok(PreparedCapture {
        profile,
        promotion,
        association: None,
        config,
        proxy_acquisition: None,
    })
}

/// Resolve again from current evidence so a change cannot substitute a new
/// launch method between the review, consent and the facade's preflight.
pub(crate) fn prepare_managed_target(
    args: &CaptureArgs,
    target: &TargetEntry,
    emitter: &mut Emitter,
    launch_case: fragcap::targets::CompatibilityLaunchCase,
    allow_direct_alternate: bool,
) -> Result<PreparedCapture, CliError> {
    let choice = association::resolve_with(target, fragcap::steam::installation_root, |message| {
        emitter.warn(message)
    })?;
    if let Some(reason) = choice.reason() {
        emitter.progress(&format!(
            "{reason}: reviewing the independently configured launch."
        ));
    }
    prepare_choice(args, target, choice, launch_case, allow_direct_alternate)
}

fn prepare_choice(
    args: &CaptureArgs,
    target: &TargetEntry,
    choice: Association,
    launch_case: fragcap::targets::CompatibilityLaunchCase,
    allow_direct_alternate: bool,
) -> Result<PreparedCapture, CliError> {
    use fragcap::managed_launch::{ManagedLaunch, PlatformLaunchAdapter, SteamPlatformAdapter};
    use fragcap::targets::CompatibilityLaunchCase as Case;

    let profile = target_resolve::managed_profile(args, target, &choice)?;
    let config = assemble::effective_config_with_target(args, &profile, Some(target))?;
    let mut prepared = PreparedCapture {
        profile,
        promotion: None,
        association: Some(choice.authority()),
        config,
        proxy_acquisition: None,
    };
    let drift = || CliError::usage("the resolved launch method or game changed during preparation");
    let (executable, launch) = match choice {
        Association::Stored { launch, .. } => {
            let expected = match launch {
                ManagedLaunch::Direct(_) => Case::DirectExeCold,
                ManagedLaunch::Publisher(_) => Case::PublisherLauncherCold,
                _ => return Err(drift()),
            };
            if launch_case != expected || prepared.config.launch.as_ref() != Some(&launch) {
                return Err(drift());
            }
            return Ok(prepared);
        }
        Association::Steam {
            executable,
            launch,
            app_id,
            ..
        } => {
            if !matches!(
                launch_case,
                Case::SteamProtocolCold | Case::SteamProtocolWarm
            ) || !matches!(&prepared.config.launch, Some(ManagedLaunch::Steam(request)) if request.app_id == app_id)
            {
                return Err(drift());
            }
            (executable, launch)
        }
    };
    let root = executable.parent().ok_or_else(drift)?;
    let mut platform = SteamPlatformAdapter::new(root.to_owned())
        .prepare(&prepared.profile)
        .and_then(|platform| platform.with_target_stages(target))
        .map_err(|error| CliError::usage(error.to_string()))?;
    if platform.root().executable() != executable
        || platform.stages().last().map(|stage| stage.executable())
            != Some(association::terminal_path(&launch))
    {
        return Err(drift());
    }
    if launch_case == Case::SteamProtocolWarm {
        let (pid, created_ns) =
            super::deep_capture::existing_platform_identity(platform.root().executable())?;
        platform = platform
            .with_existing_root(pid, created_ns)
            .map_err(|error| CliError::usage(error.to_string()))?;
    } else if allow_direct_alternate {
        if let Ok(candidate) = platform.clone().with_direct_alternate(target) {
            platform = candidate;
        }
    }
    prepared.profile = target_resolve::synthesize_platform_profile(&prepared.profile, &platform)?;
    prepared.config.launch = Some(ManagedLaunch::Platform(platform));
    prepared.config.exact_stage_ownership = true;
    Ok(prepared)
}

/// Run a capture that Deep Capture prepared before starting mutable session
/// resources. Preparation is consumed so the validated launch request is the one
/// the orchestrator executes.
pub(crate) fn run_prepared_with_flow_registry(
    args: &CaptureArgs,
    emitter: &mut Emitter,
    prepared: PreparedCapture,
    flow_registry: Arc<FlowRegistry>,
    inspection_context: fragcap::deep_capture::NativeObservationContext,
    timing: &mut orchestrator::CaptureTiming,
) -> Result<orchestrator::CaptureOutcome, CliError> {
    run_prepared_outcome(
        args,
        emitter,
        prepared,
        Some(flow_registry),
        Some(inspection_context),
        Some(timing),
    )
}

fn run_inner(
    args: &CaptureArgs,
    emitter: &mut Emitter,
    flow_registry: Option<Arc<FlowRegistry>>,
) -> Result<Exit, CliError> {
    let prepared = prepare(args, emitter)?;
    run_prepared(args, emitter, prepared, flow_registry)
}

fn run_prepared(
    args: &CaptureArgs,
    emitter: &mut Emitter,
    prepared: PreparedCapture,
    flow_registry: Option<Arc<FlowRegistry>>,
) -> Result<Exit, CliError> {
    run_prepared_outcome(args, emitter, prepared, flow_registry, None, None)
        .map(|outcome| outcome.exit)
}

fn run_prepared_outcome(
    args: &CaptureArgs,
    emitter: &mut Emitter,
    prepared: PreparedCapture,
    flow_registry: Option<Arc<FlowRegistry>>,
    inspection_context: Option<fragcap::deep_capture::NativeObservationContext>,
    mut timing: Option<&mut orchestrator::CaptureTiming>,
) -> Result<orchestrator::CaptureOutcome, CliError> {
    let PreparedCapture {
        profile,
        promotion,
        association: _,
        mut config,
        proxy_acquisition,
    } = prepared;
    // An observe-mode run cannot scope its output to a target it has not yet
    // identified. That is the whole point of the run: slice S059 promotes an
    // unresolved target to the socket holder this capture observes, and the
    // observation is `holder_tally`, which counts only packets the write gate
    // admitted. Scoping to the target would therefore starve the mechanism that
    // decides what the target is, and the run would write nothing and promote
    // nothing (issue #184's gate, meeting S059's promotion).
    //
    // So the scope widens, and the run says so. Overriding silently would be the
    // P-9 defect this slice exists to remove; an operator who asked for a scoped
    // file and got an unscoped one has to be told, and told why.
    if promotion.is_some() && config.scope != CaptureScope::All {
        emitter.warn(concat!(
            "this target's socket holder is not known yet, so this run captures ",
            "everything while it observes one; the scope you asked for applies ",
            "once the target is promoted",
        ));
        config.scope = CaptureScope::All;
    }
    let capture_prepare_started = Instant::now();
    let components_result =
        assemble::components_with_proxy_acquisition(&args.offline, &config, proxy_acquisition);
    let capture_prepare_elapsed = capture_prepare_started.elapsed();
    if let Some(timing) = timing.as_deref_mut() {
        timing.capture_prepare_elapsed = Some(capture_prepare_elapsed);
        timing.capture_prepare_completed = components_result.is_ok();
    }
    let mut components = components_result?;
    components.flow_registry = flow_registry;
    components.inspection_context = inspection_context;

    // Capture is launch-agnostic: report an already-running attach, and warn when a
    // resolved path anchor cannot be checked against the executable-only startup
    // snapshot, so acquisition is never silently impossible (review of PR #88).
    attach::report_attach_to_running(&profile, &components, emitter);

    orchestrator::install_interrupt_handler();
    let allowed_roles = config.roles.clone();
    let mut outcome = orchestrator::capture(
        profile,
        &config,
        components,
        emitter,
        &orchestrator::INTERRUPT,
        args.offline.fire_interrupt,
        allowed_roles,
        // A sink failure is an unrecoverable end for `capture`, not a clean stop.
        false,
        timing,
    )?;
    outcome.capture_prepare_elapsed = Some(capture_prepare_elapsed);

    // Capture-time promotion (slice S059): if this was an unresolved target and the
    // run observed a dominant socket holder, rewrite the stored launch chain to that
    // client and raise the target's fidelity. Observing nothing leaves it unchanged,
    // because promoting on no observation would fabricate a holder (P-9). Promotion
    // is a post-capture side effect on a run that already succeeded, so a write
    // failure is surfaced as a warning but never changes the capture's exit.
    if let Some(promotion) = promotion {
        promote_if_observed(&promotion, outcome.observed_holder.as_deref(), emitter);
    }

    Ok(outcome)
}

/// Promote an unresolved target after a run that observed its socket holder.
///
/// Reopens the local store the target was resolved from and rewrites its launch
/// chain to the observed client at `verified` fidelity. A run that observed nothing
/// (`observed_holder` is `None`) writes nothing (P-9). A promotion write failure is
/// surfaced as a warning rather than silently swallowed, but it does not change the
/// run's exit: the capture itself already succeeded and its file is written, so a
/// failure to update the stored target is not a capture failure.
fn promote_if_observed(
    promotion: &Promotion,
    observed_holder: Option<&str>,
    emitter: &mut Emitter,
) {
    let Some(image) = observed_holder else {
        emitter.progress(
            "observed no socket-holding process; the target is left unresolved for a later run",
        );
        return;
    };
    let mut store = match Store::open(&promotion.local_db) {
        Ok(store) => store,
        Err(e) => {
            emitter.warn(&format!(
                "captured, but could not open the local store to promote the target: {e}"
            ));
            return;
        }
    };
    match store.promote_target_launch(
        promotion.target_id,
        &resolved_client_launch(image),
        FidelityTier::Verified,
    ) {
        Ok(true) => emitter.progress(&format!(
            "promoted the target to its observed socket holder {image} (verified)"
        )),
        // The row was resolved for this run, so a missing row here is unexpected;
        // say so rather than silently pass.
        Ok(false) => emitter.warn(
            "captured, but the target row was not found to promote (it may have been removed)",
        ),
        Err(e) => emitter.warn(&format!("captured, but could not promote the target: {e}")),
    }
}

#[cfg(test)]
mod authorization_tests {
    use super::*;
    use crate::cli::{Cli, Command};
    use crate::emit::{Format, Verbosity};
    use clap::Parser;

    #[test]
    fn bounded_duration_reaches_the_prepared_configuration_consumed_by_runner() {
        let Some(Command::Capture(args)) = Cli::try_parse_from([
            "fragcap",
            "capture",
            "--process",
            "client.exe",
            "--out",
            "capture.pcapng",
            "--duration",
            "60s",
        ])
        .unwrap()
        .command
        else {
            panic!("expected Capture");
        };
        let mut stderr = Vec::new();
        let mut emitter = Emitter::new(&mut stderr, Format::Human, Verbosity::Normal);
        let mut prepared = prepare(&args, &mut emitter).unwrap();
        assert_eq!(prepared.config.duration, Some(Duration::from_secs(60)));
        assert_eq!(
            prepared.bound_duration(Duration::from_secs(55)),
            Duration::from_secs(55)
        );
        let PreparedCapture { config, .. } = prepared;
        assert_eq!(config.duration, Some(Duration::from_secs(55)));
    }

    #[test]
    fn exact_game_packet_role_follows_the_validated_terminal_stage() {
        let Some(Command::Capture(args)) = Cli::try_parse_from([
            "fragcap",
            "capture",
            "--process",
            "game.exe",
            "--out",
            "capture.pcapng",
        ])
        .unwrap()
        .command
        else {
            panic!("expected Capture");
        };
        let mut stderr = Vec::new();
        let mut emitter = Emitter::new(&mut stderr, Format::Human, Verbosity::Normal);
        let mut prepared = prepare(&args, &mut emitter).unwrap();
        assert_eq!(prepared.terminal_packet_role().as_deref(), Some("target"));
        prepared.profile = fragcap::Profile::parse(
            r#"{"schema":1,"kind":"profile","fidelity":"heuristic-unverified","game":{"id":"game","name":"Game","platform":"steam","app_id":"42"},"stage":[{"role":"platform","lifecycle":"session","terminal":false,"match":{"exe":"steam.exe"}},{"role":"client","lifecycle":"session","terminal":true,"match":{"exe":"game.exe","descends_from":"platform"}}]}"#,
        )
        .unwrap();
        assert_eq!(prepared.terminal_packet_role().as_deref(), Some("client"));
    }

    #[test]
    fn authorization_authority_names_profile_predicates_and_exact_launch() {
        let profile =
            target_resolve::synthesize_named_profile("client.exe", Some("\\Games\\Sample"), None)
                .expect("profile");
        let profile_value = profile_authority(&profile);
        assert_eq!(profile_value["stages"][0]["match"]["exe"], "client.exe");
        assert_eq!(
            profile_value["stages"][0]["match"]["path_contains"],
            "\\Games\\Sample"
        );

        let executable = std::env::current_exe().expect("current executable");
        let working_directory = executable
            .parent()
            .expect("executable parent")
            .to_path_buf();
        let direct = fragcap::managed_launch::DirectExecutableLaunch::new(
            executable.clone(),
            working_directory.clone(),
            vec!["--probe".into()],
        )
        .expect("direct launch");
        let value = managed_launch_authority(Some(
            &fragcap::managed_launch::ManagedLaunch::Direct(direct),
        ));
        assert_eq!(value["kind"], "direct");
        assert_eq!(
            value["root"]["executable"],
            executable.canonicalize().unwrap().display().to_string()
        );
        assert_eq!(
            value["root"]["working_directory"],
            working_directory
                .canonicalize()
                .unwrap()
                .display()
                .to_string()
        );
        assert_eq!(value["root"]["arguments"], json!(["--probe"]));
    }

    #[test]
    fn platform_authority_names_warm_identity_and_cold_direct_alternate_condition() {
        use fragcap::managed_launch::{
            DirectExecutableLaunch, ManagedLaunch, PlatformClientLaunch, PlatformDispatch,
        };
        use fragcap::profile::FidelityTier;
        use fragcap::targets::{ClassificationSource, TargetClassification, TargetEntry};

        let executable = std::env::current_exe().unwrap().canonicalize().unwrap();
        let directory = executable.parent().unwrap().to_path_buf();
        let entry = TargetEntry {
            id: Some(1),
            stable_id: 1,
            handle: "fixture".into(),
            name: "Fixture".into(),
            classification: TargetClassification::Game,
            classification_source: ClassificationSource::User,
            fidelity: FidelityTier::Authored,
            provenance: None,
            anchor: Some("steam:42".into()),
            launch_entries: Some(json!([{"executable": executable, "role":"client"}])),
            install_root: Some(directory.display().to_string()),
            evidence: None,
            detection_scan: None,
            folder_name: None,
            executable_hint: None,
        };
        let platform = PlatformClientLaunch::new(
            "steam",
            DirectExecutableLaunch::new(executable.clone(), directory, Vec::new()).unwrap(),
            PlatformDispatch::SteamApp {
                application_id: "42".into(),
            },
        )
        .unwrap()
        .with_target_stages(&entry)
        .unwrap()
        .with_direct_alternate(&entry)
        .unwrap();
        let cold = managed_launch_authority(Some(&ManagedLaunch::Platform(platform.clone())));
        assert_eq!(cold["root_mode"]["kind"], "created");
        assert_eq!(
            cold["direct_alternate"]["root"]["executable"],
            json!(executable.display().to_string())
        );
        assert_eq!(
            cold["direct_alternate"]["condition"],
            "cold-platform-root-create-failed-before-title-dispatch-and-no-game-process-present"
        );
        let warm = managed_launch_authority(Some(&ManagedLaunch::Platform(
            platform.with_existing_root(42, 123).unwrap(),
        )));
        assert_eq!(warm["root_mode"]["kind"], "existing");
        assert_eq!(warm["root_mode"]["pid"], 42);
        assert_eq!(warm["root_mode"]["created_ns"], "123");
    }
}
