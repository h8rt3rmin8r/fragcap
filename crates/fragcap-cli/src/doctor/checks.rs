// SPDX-License-Identifier: Apache-2.0

//! The pure per-check classifiers of specification section 26.3.
//!
//! Each is a function from the injected [`Inputs`] to one [`Check`], and
//! [`run`] assembles them in section order into a [`Report`]. The two npcap
//! options are separate checks, each naming its own remediation when absent
//! (the Licensing section's detect-never-install rule and slice S14 research
//! D-f), and the tracing check is a blocking fail only when the session is
//! elevated and the process-event session could not open.

use super::action::{Action, ActionKind, ExtcapScope};
use super::{
    Check, DeepCaptureCa, HumanPresentation, Inputs, NativeResourceContext, Privilege, Report,
    Subsystem,
};
use fragcap::core::WIRESHARK_DOWNLOAD_URL;

const IDENTITY: &str = "Identity";
const PLATFORM: &str = "Platform";
const DRIVER: &str = "Capture driver";
const TRACING: &str = "Tracing";
const INTERFACES: &str = "Interfaces";
const INTEGRATION: &str = "Integration";
const PREPARATION: &str = "Preparation";
const DEEP_CAPTURE: &str = "Deep Capture";

/// Where to obtain npcap. fragcap never installs it (the Licensing section). The
/// Wireshark URL is single-sourced from [`WIRESHARK_DOWNLOAD_URL`], whose
/// installer also provides npcap, so one download resolves both.
fn npcap_source() -> String {
    format!(
        "fragcap does not install npcap; obtain it from https://npcap.com, or install Wireshark \
         ({WIRESHARK_DOWNLOAD_URL}), whose installer also provides npcap, then run doctor again"
    )
}

/// Run every classifier in section order.
pub fn run(inputs: &Inputs) -> Report {
    let mut checks = identity(inputs);
    checks.extend([
        os(inputs),
        subsystem(inputs),
        privilege(inputs),
        npcap(inputs),
        loopback(inputs),
        winpcap_api(inputs),
        live_backend(inputs),
        socket_table_backend(inputs),
        tracing(inputs),
    ]);
    checks.extend(interfaces(inputs));
    checks.push(integration(inputs));
    // The two preparation checks surface a row only when there is something to do,
    // so a ready machine (a catalog present, at least one target entry) is
    // unchanged. Each carries the action the `--fix` layer performs (slice S056).
    checks.extend(catalog_store(inputs));
    checks.extend(target_entries(inputs));
    checks.extend(deep_capture(inputs));
    Report { checks }
}

/// The leading identity section: which fragcap produced this report and where it
/// keeps its data. Every row is informational (ok) and never changes the exit
/// status; a path is shown whether or not it exists yet, and an unresolvable one
/// renders as "undetermined" rather than an empty or wrong value.
fn identity(inputs: &Inputs) -> Vec<Check> {
    fn path_detail(path: &Option<std::path::PathBuf>) -> String {
        match path {
            Some(path) => path.display().to_string(),
            None => "undetermined".to_string(),
        }
    }
    // A store is created on first run, so its path is shown with whether it exists
    // yet; a missing store is normal before the first capture, not a fault.
    fn store_detail(path: &Option<std::path::PathBuf>, present: bool) -> String {
        match path {
            Some(path) => format!(
                "{} ({})",
                path.display(),
                if present { "present" } else { "absent" }
            ),
            None => "undetermined".to_string(),
        }
    }
    let mut checks = vec![
        Check::ok(IDENTITY, "version", inputs.fragcap_version.clone()),
        Check::ok(IDENTITY, "binary", path_detail(&inputs.binary_path)),
        Check::ok(
            IDENTITY,
            "catalog db",
            store_detail(&inputs.catalog_db_path, inputs.catalog_db_present),
        ),
        Check::ok(
            IDENTITY,
            "local db",
            store_detail(&inputs.local_db_path, inputs.local_db_present),
        ),
    ];
    for observation in &inputs.storage_observations {
        let effective = observation.effective.as_ref().map_or_else(
            || "unverified".to_string(),
            |path| path.display().to_string(),
        );
        let redirected = observation
            .redirected
            .map_or("unknown".to_string(), |value| value.to_string());
        let reason = observation.reason.as_deref().unwrap_or("none");
        let detail = format!(
            "selected={} | source={} | existence={} | effective={} | redirected={} | reason={}",
            observation.selected.display(),
            observation.source,
            observation.existence,
            effective,
            redirected,
            reason
        );
        let mut check = if observation.existence == "unavailable" {
            Check::fail(
                IDENTITY,
                &observation.name,
                detail,
                "Check the selected path and current-user profile access.",
            )
        } else {
            Check::ok(IDENTITY, &observation.name, detail)
        };
        check.storage = Some(observation.clone());
        checks.push(check);
    }
    checks
}

fn os(inputs: &Inputs) -> Check {
    Check::ok(PLATFORM, "os", inputs.os.clone())
}

fn subsystem(inputs: &Inputs) -> Check {
    match inputs.subsystem {
        Subsystem::Native => Check::ok(PLATFORM, "subsystem", "native"),
        Subsystem::Wsl => Check::warn(
            PLATFORM,
            "subsystem",
            "running under WSL; capture of Windows traffic is constrained",
        ),
    }
}

fn privilege(inputs: &Inputs) -> Check {
    match inputs.privilege {
        Privilege::Elevated => Check::ok(PLATFORM, "privilege", "elevated"),
        Privilege::NotElevated => Check::fail_action(
            PLATFORM,
            "privilege",
            "not elevated; this process cannot start live Capture or Deep Capture",
            "relaunch fragcap as Administrator from an elevated terminal, then run doctor again",
            Action::new(ActionKind::RelaunchElevated),
        ),
    }
}

fn npcap(inputs: &Inputs) -> Check {
    match &inputs.npcap {
        // The probe falls back to the literal "installed" when it cannot read a
        // real version; do not dress that up as "version installed", which would
        // claim a version it does not have (P-9).
        Some(info) if info.version == "installed" => Check::ok(DRIVER, "npcap", "installed"),
        Some(info) => Check::ok(DRIVER, "npcap", format!("version {}", info.version)),
        None => Check::fail_action(
            DRIVER,
            "npcap",
            "npcap is not installed",
            npcap_source(),
            Action::new(ActionKind::ObtainNpcap),
        ),
    }
}

fn loopback(inputs: &Inputs) -> Check {
    match &inputs.npcap {
        None => Check::skip(DRIVER, "loopback adapter", "npcap is not installed"),
        // Three-valued driver truth. Loopback is only needed with --loopback, so
        // neither absence nor an undetermined state blocks standalone doctor; the
        // run/extcap path that actually requests --loopback treats its absence as
        // blocking on that path. The old signal guessed from an unrelated file and
        // is gone; and current npcap installs loopback automatically, with no
        // installer checkbox, so the wording no longer tells the operator to pick
        // one.
        Some(info) => match info.loopback_supported {
            Some(true) => Check::ok(DRIVER, "loopback adapter", "loopback capture supported"),
            Some(false) => Check::warn(
                DRIVER,
                "loopback adapter",
                "loopback capture is not available; it is only needed when capturing \
                 loopback traffic with --loopback",
            ),
            None => Check::warn(
                DRIVER,
                "loopback adapter",
                "loopback support could not be determined",
            ),
        },
    }
}

/// Whether the live capture backend is compiled into this binary. Its absence
/// is blocking: the binary cannot capture at all, and reporting anything softer
/// would let the readiness verdict stay green over a binary that fails every
/// capture (P-9, and the interfaces check's "no interfaces" symptom).
fn live_backend(inputs: &Inputs) -> Check {
    match inputs.live_available {
        Some(_) => Check::ok(DRIVER, "live backend", "live capture backend is built in"),
        None => Check::fail(
            DRIVER,
            "live backend",
            "the live capture backend is not built into this binary",
            "install a build with the `live` feature (the official release enables it); \
             this binary cannot capture without it",
        ),
    }
}

/// Whether the socket-table attribution backend is compiled into this binary.
/// Absence degrades attribution rather than preventing capture, so it warns.
fn socket_table_backend(inputs: &Inputs) -> Check {
    match inputs.socket_table_available {
        Some(_) => Check::ok(
            DRIVER,
            "socket-table backend",
            "socket-table attribution is built in",
        ),
        None => Check::warn(
            DRIVER,
            "socket-table backend",
            "the socket-table attribution backend is not built into this binary; \
             attribution is degraded",
        ),
    }
}

fn winpcap_api(inputs: &Inputs) -> Check {
    match &inputs.packet_api {
        super::PacketApiReadiness::NotBuilt => Check::skip(
            DRIVER,
            "winpcap api mode",
            "the live packet backend is not built into this binary",
        ),
        super::PacketApiReadiness::Loadable { module } => Check::ok(
            DRIVER,
            "winpcap api mode",
            module.as_ref().map_or_else(
                || "effective WinPcap-compatible packet API loaded".to_string(),
                |path| {
                    format!(
                        "effective WinPcap-compatible packet API loaded from {}",
                        path.display()
                    )
                },
            ),
        ),
        super::PacketApiReadiness::Missing if inputs.npcap.is_none() => {
            Check::skip(DRIVER, "winpcap api mode", "npcap is not installed")
        }
        super::PacketApiReadiness::Missing => Check::fail_action(
            DRIVER,
            "winpcap api mode",
            "the effective WinPcap-compatible packet API is missing",
            "reinstall npcap with the \"Install Npcap in WinPcap API-compatible Mode\" option \
             enabled",
            Action::new(ActionKind::RelaunchNpcapInstaller),
        ),
        super::PacketApiReadiness::Unloadable(reason) => Check::fail(
            DRIVER,
            "winpcap api mode",
            format!("the effective WinPcap-compatible packet API is unloadable: {reason}"),
            "inspect the packet API load error and repair the Npcap installation before capture",
        ),
    }
}

fn tracing(inputs: &Inputs) -> Check {
    match inputs.etw_available {
        // The tracing capability is not built into this binary. A non-blocking
        // skip: attribution still works from the socket table.
        None => Check::skip(
            TRACING,
            "process events",
            "process-event tracing is not built into this binary",
        ),
        Some(true) => Check::ok(TRACING, "process events", "process-event session available"),
        // Elevated and the session could not open: attribution is degraded, so
        // this blocks. Not elevated and it could not open: not blocking, because
        // the session was never entitled to open one.
        Some(false) => match inputs.privilege {
            Privilege::Elevated => Check::fail(
                TRACING,
                "process events",
                "the process-event session could not open while elevated",
                "ensure no other tool holds the kernel process trace session, then run doctor \
                 again",
            ),
            Privilege::NotElevated => Check::warn(
                TRACING,
                "process events",
                "the process-event session is unavailable without elevation",
            ),
        },
    }
}

fn interfaces(inputs: &Inputs) -> Vec<Check> {
    // A probe that could not run is not an observed-empty machine. When
    // enumeration was attempted and failed, say so distinctly rather than
    // reporting "no interfaces were found", which would present a failed
    // observation as a successful one (P-9).
    if let Some(error) = &inputs.interface_error {
        return vec![Check::warn(
            INTERFACES,
            "adapters",
            format!("interface enumeration failed: {error}"),
        )];
    }
    if inputs.interfaces.is_empty() {
        // When the live backend is absent, the empty set is a consequence of the
        // missing backend, not an npcap/adapter fault. Name the real cause so the
        // operator is not sent chasing an adapter red herring.
        let detail = if inputs.live_available.is_none() {
            "no interfaces were enumerated because the live capture backend is not built \
             into this binary (see the live backend check above)"
        } else {
            "no interfaces were found"
        };
        return vec![Check::warn(INTERFACES, "adapters", detail)];
    }
    inputs
        .interfaces
        .iter()
        .map(|iface| {
            let marker = if iface.is_virtual { " (virtual)" } else { "" };
            // The interface name is folded into the detail: a Check's name is a
            // fixed &'static str slot, and the name is what tells two adapters
            // apart and says which interface an address belongs to.
            if iface.up {
                let addr = iface.addr.as_deref().unwrap_or("no address");
                Check::ok(
                    INTERFACES,
                    "adapter",
                    format!("{}  {}{}", iface.name, addr, marker),
                )
            } else {
                // Never a blocking failure: an interface being down is a warning,
                // because another interface may still carry the traffic.
                Check::warn(
                    INTERFACES,
                    "adapter",
                    format!("{}  down{}", iface.name, marker),
                )
            }
        })
        .collect()
}

fn integration(inputs: &Inputs) -> Check {
    // Registration can be per-user (%APPDATA%\Wireshark\extcap) or machine-wide
    // (Wireshark's system extcap directory, where the MSI's machine-wide option
    // installs it). The check is ok when either scope holds the binary, and the
    // detail names which scope, so a second user on a machine-wide install is not
    // told it is missing (specification section 14.5, FR-009).
    let user = inputs.extcap_dir.as_ref().map(|d| d.display().to_string());
    let system = inputs
        .extcap_system_dir
        .as_ref()
        .map(|d| d.display().to_string());
    match (inputs.extcap_installed, inputs.extcap_system_installed) {
        (true, true) => {
            let detail = match (&user, &system) {
                (Some(u), Some(s)) => {
                    format!("installed for the current user in {u} and machine-wide in {s}")
                }
                (Some(u), None) => {
                    format!("installed for the current user in {u} and machine-wide")
                }
                (None, Some(s)) => format!("installed machine-wide in {s}"),
                (None, None) => "installed for the current user and machine-wide".to_string(),
            };
            Check::ok(INTEGRATION, "analyzer extcap", detail)
        }
        (true, false) => {
            let detail = match &user {
                Some(u) => format!("installed for the current user in {u}"),
                None => "installed for the current user".to_string(),
            };
            Check::ok(INTEGRATION, "analyzer extcap", detail)
        }
        (false, true) => {
            let detail = match &system {
                Some(s) => format!("installed machine-wide in {s}"),
                None => "installed machine-wide".to_string(),
            };
            Check::ok(INTEGRATION, "analyzer extcap", detail)
        }
        (false, false) => {
            // Optional: a warning, never a block. Wireshark's extcap framework is
            // always present; what is not yet in place is fragcap's registration as
            // one of its sources, which `fragcap extcap install` (slice 041) will do.
            // doctor does no Wireshark-presence detection, so if Wireshark itself
            // is absent it cannot tell; the download link is named unconditionally,
            // matching the npcap detect-and-link posture, and its installer also
            // provides npcap.
            let detail = match &user {
                Some(dir) => format!(
                    "not registered as a Wireshark extcap source; run `fragcap extcap install` to \
                     register it in {dir} (optional). Get Wireshark from {WIRESHARK_DOWNLOAD_URL}; \
                     its installer also provides npcap"
                ),
                None => format!(
                    "not registered as a Wireshark extcap source; run `fragcap extcap install` to \
                     register it (optional). Get Wireshark from {WIRESHARK_DOWNLOAD_URL}; its \
                     installer also provides npcap"
                ),
            };
            // Scope the offered registration by elevation: machine-wide
            // registration writes a system directory that needs an elevated
            // session, so an elevated doctor offers machine-wide (the scope only it
            // can perform) and an unelevated one offers the per-user scope. Both are
            // reachable across runs, and the action label names the scope before the
            // operator confirms it.
            let scope = match inputs.privilege {
                Privilege::Elevated => ExtcapScope::Machine,
                Privilege::NotElevated => ExtcapScope::User,
            };
            Check::warn_action(
                INTEGRATION,
                "analyzer extcap",
                detail,
                "run `fragcap extcap install` to register the analyzer integration",
                Action::new(ActionKind::InstallExtcap(scope)),
            )
        }
    }
}

/// The catalog store, surfaced only when it is absent (slice S056). A present
/// catalog needs no row here (its path already appears in the identity section),
/// so a ready machine is unchanged. Absence is a warning, not a block: detection
/// is degraded without the catalog but capture still works, and the `--fix`
/// layer can create it.
///
/// The remediation is offline, and always was available. This check fires on
/// absence, never on emptiness, and an absent store is exactly what the
/// first-run bootstrap creates and what the compiled-in signature document
/// fills. It used to name `catalog update`, a network fetch that no shipped
/// binary could run and that degraded to telling the user to rebuild fragcap
/// from source (issue #175).
fn catalog_store(inputs: &Inputs) -> Option<Check> {
    if inputs.catalog_db_present {
        return None;
    }
    Some(Check::warn_action(
        PREPARATION,
        "catalog store",
        "the catalog store is not present; technology detection is degraded until it exists",
        "run `fragcap catalog seed` to create it and load the detection signatures",
        Action::new(ActionKind::InitializeCatalog),
    ))
}

/// Registered target entries, surfaced only when the store holds none (slice
/// S056). `Some(0)` is a real empty store and carries the discovery action; a
/// store with entries needs no row, so a ready machine is unchanged; `None`
/// (undetermined) surfaces nothing rather than a fabricated empty state (P-9).
/// Absence of entries is a warning, not a block: a capture can still name a target
/// by other means, and the `--fix` layer can run discovery.
fn target_entries(inputs: &Inputs) -> Option<Check> {
    if inputs.target_entry_count != Some(0) {
        return None;
    }
    Some(Check::warn_action(
        PREPARATION,
        "target entries",
        "no target entries are registered yet; run discovery to find installed titles",
        "run `fragcap targets` (or `fragcap targets discover`) to register installed titles",
        Action::new(ActionKind::RunDiscovery),
    ))
}

pub(crate) fn deep_capture(inputs: &Inputs) -> Vec<Check> {
    let dc = &inputs.deep_capture;
    let mut checks = Vec::new();
    checks.push(match &dc.proxy_backend {
        Some(backend) => {
            let detail = match &backend.version {
                Some(version) => format!("{} {version}", backend.name),
                None => format!("{} present, version undetermined", backend.name),
            };
            Check::ok(DEEP_CAPTURE, "proxy backend", detail)
        }
        None => {
            let detail = dc.proxy_backend_error.as_deref().unwrap_or(
                "no supported proxy backend found; Deep Capture proxy inspection is unavailable",
            );
            Check::fail(
                DEEP_CAPTURE,
                "proxy backend",
                detail,
                "use a Windows build containing the native Deep Capture runtime",
            )
        }
    });
    checks.push(match (
        dc.proxy_backend.is_some(),
        inputs.socket_table_available,
        inputs.etw_available,
    ) {
        (true, Some(_), Some(true)) => Check::ok(
            DEEP_CAPTURE,
            "inspection scope",
            "exact-game inspection is the ordinary scope; explicit launch-chain inspection is available when selected, and current target behavior is measured during capture",
        ),
        (true, _, _) => Check::warn(
            DEEP_CAPTURE,
            "inspection scope",
            "exact-game owner evidence is incomplete; restore socket-table and tracing readiness before Deep Capture",
        ),
        (false, _, _) => Check::skip(
            DEEP_CAPTURE,
            "inspection scope",
            "native proxy backend is unavailable",
        ),
    });
    checks.push(loopback_check(
        "IPv4 loopback listener",
        "127.0.0.1",
        &dc.ipv4_loopback,
    ));
    checks.push(loopback_check(
        "IPv6 loopback listener",
        "::1",
        &dc.ipv6_loopback,
    ));
    checks.push(match &dc.ca {
        DeepCaptureCa::Absent => Check::ok(
            DEEP_CAPTURE,
            "pre-S185 session CA residue",
            "no old per-session CA trust found",
        ),
        DeepCaptureCa::CurrentUser { thumbprint } => Check::ok(
            DEEP_CAPTURE,
            "local CA trust",
            format!("trusted in current-user store ({thumbprint})"),
        ),
        DeepCaptureCa::WrongStore { store, thumbprint } => Check::fail(
            DEEP_CAPTURE,
            "local CA trust",
            format!("fragcap CA is trusted in unexpected store {store} ({thumbprint})"),
            "remove only the exact unexpected trust entry using that store's administration tools",
        ),
        DeepCaptureCa::Mismatched {
            expected,
            actual,
            store,
        } => match store {
            Some(store) => Check::fail(
                DEEP_CAPTURE,
                "local CA trust",
                format!("manifest expects {expected}, but {store} contains {actual}"),
                "inspect the manifest and remove only the exact mismatched trust entry",
            ),
            None => Check::warn(
                DEEP_CAPTURE,
                "local CA trust",
                format!("manifest expects {expected}, but bundled CA material is {actual}"),
            ),
        },
        DeepCaptureCa::Unknown(reason) => Check::fail(
            DEEP_CAPTURE,
            "local CA trust",
            format!("CA trust state could not be determined: {reason}"),
            "resolve the reported bundle or trust-store error before Deep Capture",
        ),
    });
    checks.push(if dc.analyzer_keylog_configured {
        Check::ok(
            DEEP_CAPTURE,
            "analyzer key log",
            "TLS key-log path is visible to this session",
        )
    } else {
        Check::warn(
            DEEP_CAPTURE,
            "analyzer key log",
            "TLS key-log path is not configured; analyzer decryption may need manual setup",
        )
    });
    checks.extend(native_residue_checks(&dc.native_residue));
    checks.push(match &dc.session_dir {
        Some(path) if dc.session_dir_present => Check::ok(
            DEEP_CAPTURE,
            "session storage",
            format!("{} (present)", path.display()),
        ),
        Some(path) => Check::ok(
            DEEP_CAPTURE,
            "session storage",
            format!("{} (absent)", path.display()),
        ),
        None => Check::fail(
            DEEP_CAPTURE,
            "session storage",
            "Deep Capture session storage path is undetermined",
            "configure a writable current-user data directory before Deep Capture",
        ),
    });
    if !matches!(dc.ipv4_loopback, crate::doctor::LoopbackReadiness::Ready)
        && !matches!(dc.ipv6_loopback, crate::doctor::LoopbackReadiness::Ready)
    {
        checks.push(Check::fail(
            DEEP_CAPTURE,
            "loopback availability",
            "neither exact IPv4 nor exact IPv6 loopback can host the native proxy",
            "restore at least one exact loopback family before Deep Capture",
        ));
    }
    checks
}

fn native_residue_checks(inventory: &super::residue::NativeResidueInventory) -> Vec<Check> {
    let mut checks = Vec::new();
    let (history_limits, readiness_limits): (Vec<&str>, Vec<&str>) = inventory
        .limitations
        .iter()
        .map(String::as_str)
        .partition(|limit| limit.starts_with("history-finding-limit"));
    if !readiness_limits.is_empty() {
        checks.push(Check::fail(
            DEEP_CAPTURE,
            "native inventory",
            format!("inventory is incomplete: {}", readiness_limits.join("; ")),
            "resolve the reported inventory limitations before Deep Capture",
        ));
    }
    if !history_limits.is_empty() {
        checks.push(Check::warn(
            DEEP_CAPTURE,
            "native inventory history",
            format!(
                "retained historical resource detail is truncated: {}",
                history_limits.join("; ")
            ),
        ));
    }
    if inventory.findings.is_empty() {
        if checks.is_empty() {
            checks.push(Check::ok(
                DEEP_CAPTURE,
                "native inventory",
                "no native Deep Capture session residue found",
            ));
        }
        return checks;
    }
    checks.extend(inventory
        .findings
        .iter()
        .map(|finding| {
            let session_identity = if finding.session_id.is_empty() {
                format!("bundle-{:016x}", stable_path_hash(&finding.bundle))
            } else {
                finding.session_id.clone()
            };
            let name = format!(
                "native resource {}/{}",
                session_identity, finding.resource_id
            );
            let detail = format!(
                "session={} resource={} kind={} state={} health={} authority={}: {}",
                finding.session_id,
                finding.resource_id,
                finding.kind,
                finding.state,
                finding.health.as_str(),
                finding.ownership_authority,
                finding.detail
            );
            let check = match finding.health {
                super::residue::ResidueHealth::Healthy
                | super::residue::ResidueHealth::HistoricalFailure
                | super::residue::ResidueHealth::Active => {
                    Check::ok(DEEP_CAPTURE, name, detail)
                }
                super::residue::ResidueHealth::Stale
                | super::residue::ResidueHealth::CleanupFailed
                | super::residue::ResidueHealth::Unknown
                    if finding.recoverable =>
                {
                    Check::fail_action(
                        DEEP_CAPTURE,
                        name,
                        detail,
                        "run `fragcap doctor --fix` to replay this exact recovery authority",
                        Action::new(ActionKind::CleanupDeepCapture),
                    )
                }
                _ => Check::fail(
                    DEEP_CAPTURE,
                    name,
                    detail,
                    "inspect the reported journal refusal before starting Deep Capture",
                ),
            };
            let human_remediation = check.action.as_ref().map_or_else(
                || {
                    check.remediation.as_ref().map(|_| {
                        "Inspect the retained record before starting Deep Capture; no exact cleanup action is available."
                            .to_string()
                    })
                },
                |_| {
                    Some(
                        "Run `fragcap doctor --fix` to review and confirm cleanup of all eligible inactive Deep Capture records."
                            .to_string(),
                    )
                },
            );
            let recovery_eligible = check.action.is_some();
            check.with_native_presentation(
                HumanPresentation {
                    name: "native residue".to_string(),
                    detail: native_residue_diagnosis(finding, &session_identity),
                    remediation: human_remediation,
                },
                NativeResourceContext {
                    session_id: session_identity,
                    resource_id: finding.resource_id.clone(),
                    kind: finding.kind.clone(),
                    state: finding.state.clone(),
                    health: finding.health.as_str().to_string(),
                    ownership_authority: finding.ownership_authority.clone(),
                    recovery_eligible,
                },
            )
        })
        );
    checks
}

fn native_residue_diagnosis(
    finding: &super::residue::ResourceFinding,
    session_identity: &str,
) -> String {
    let condition = match finding.health {
        super::residue::ResidueHealth::Healthy => format!(
            "Completed Deep Capture history is retained for the {} record. This terminal resource state does not determine whether the session still has an active owner. No cleanup is needed, and this record does not block Deep Capture.",
            finding.kind
        ),
        super::residue::ResidueHealth::HistoricalFailure => format!(
            "A prior Deep Capture session ended with failed cleanup for the {} record: {}. The historical failure remains recorded. No exact cleanup action is available from this record, and it does not by itself block a new session.",
            finding.kind, finding.detail
        ),
        super::residue::ResidueHealth::Active => format!(
            "An active Deep Capture session is proven to own the {} record. Cleanup is not available, and this record does not block Deep Capture.",
            finding.kind
        ),
        super::residue::ResidueHealth::Stale
            if finding.resource_id == "session-owner" && finding.state == "abandoned" =>
        {
            "An earlier Deep Capture session ended without retiring its owner record. No active owner was proven, so Deep Capture is blocked until all eligible inactive Deep Capture records are reviewed and confirmed for cleanup."
                .to_string()
        }
        super::residue::ResidueHealth::Stale => format!(
            "An earlier Deep Capture session left cleanup incomplete for the {} record. No active owner was proven, so Deep Capture is blocked. {}",
            finding.kind,
            recovery_availability(finding.recoverable)
        ),
        super::residue::ResidueHealth::CleanupFailed => format!(
            "An earlier cleanup attempt failed for the {} record. No active owner was proven, so Deep Capture is blocked. {}",
            finding.kind,
            recovery_availability(finding.recoverable)
        ),
        super::residue::ResidueHealth::Unknown => format!(
            "Ownership or lifecycle state could not be proven for the {} record. Deep Capture is blocked, and cleanup safety is not inferred. {}",
            finding.kind,
            recovery_availability(finding.recoverable)
        ),
        super::residue::ResidueHealth::Unsupported => format!(
            "This fragcap build cannot classify the {} record. Active ownership and cleanup safety were not proven, so Deep Capture is blocked.",
            finding.kind
        ),
    };
    format!(
        "{condition} Session {}; resource {}.",
        human_identity(session_identity),
        human_identity(&finding.resource_id)
    )
}

fn human_identity(value: &str) -> String {
    let mut rendered = String::from("`");
    for c in value.chars() {
        match c {
            '\\' => rendered.push_str("\\\\"),
            '`' => rendered.push_str("\\`"),
            c if c.is_whitespace() => rendered.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => rendered.push(c),
        }
    }
    rendered.push('`');
    rendered
}

fn recovery_availability(recoverable: bool) -> &'static str {
    if recoverable {
        "An exact recorded cleanup action is available only after review and confirmation."
    } else {
        "No exact cleanup action is available."
    }
}

fn stable_path_hash(path: &std::path::Path) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    path.as_os_str()
        .to_string_lossy()
        .as_bytes()
        .iter()
        .fold(FNV_OFFSET, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(FNV_PRIME)
        })
}

fn loopback_check(
    name: &'static str,
    address: &'static str,
    readiness: &crate::doctor::LoopbackReadiness,
) -> Check {
    match readiness {
        crate::doctor::LoopbackReadiness::Ready => Check::ok(
            DEEP_CAPTURE,
            name,
            format!("exact ephemeral bind to {address} succeeded"),
        ),
        crate::doctor::LoopbackReadiness::Unavailable(reason) => Check::warn(
            DEEP_CAPTURE,
            name,
            format!("exact ephemeral bind to {address} failed: {reason}"),
        ),
        crate::doctor::LoopbackReadiness::Undetermined => Check::warn(
            DEEP_CAPTURE,
            name,
            format!("exact loopback bind readiness for {address} is undetermined"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doctor::{
        DeepCaptureInputs, IfaceInfo, LoopbackReadiness, NpcapInfo, PacketApiReadiness,
        ProxyBackendInfo, Status,
    };
    use crate::exit::Exit;

    fn ready_inputs() -> Inputs {
        Inputs {
            fragcap_version: "0.0.0-test".to_string(),
            binary_path: Some(std::path::PathBuf::from(
                "C:\\Program Files\\fragcap\\fragcap.exe",
            )),
            catalog_db_path: Some(std::path::PathBuf::from(
                "C:\\Users\\gamer\\AppData\\Roaming\\fragcap\\catalog.db",
            )),
            catalog_db_present: true,
            local_db_path: Some(std::path::PathBuf::from(
                "C:\\Users\\gamer\\AppData\\Roaming\\fragcap\\local.db",
            )),
            local_db_present: true,
            storage_observations: Vec::new(),
            os: "Windows 11".to_string(),
            subsystem: Subsystem::Native,
            privilege: Privilege::Elevated,
            npcap: Some(NpcapInfo {
                version: "1.79".to_string(),
                loopback_supported: Some(true),
                winpcap_api_mode: true,
            }),
            packet_api: PacketApiReadiness::Loadable {
                module: Some(std::path::PathBuf::from("C:\\Windows\\System32\\wpcap.dll")),
            },
            etw_available: Some(true),
            live_available: Some(true),
            socket_table_available: Some(true),
            interfaces: vec![IfaceInfo {
                name: "Ethernet".to_string(),
                addr: Some("192.0.2.10".to_string()),
                up: true,
                is_virtual: false,
            }],
            interface_error: None,
            extcap_installed: true,
            extcap_dir: Some(std::path::PathBuf::from(
                "C:\\Users\\gamer\\AppData\\Roaming\\Wireshark\\extcap",
            )),
            extcap_system_installed: false,
            extcap_system_dir: Some(std::path::PathBuf::from(
                "C:\\Program Files\\Wireshark\\extcap",
            )),
            target_entry_count: Some(3),
            deep_capture: DeepCaptureInputs {
                session_dir: Some(std::path::PathBuf::from(
                    "C:\\Users\\gamer\\AppData\\Roaming\\fragcap\\sessions",
                )),
                session_dir_present: false,
                proxy_backend: Some(ProxyBackendInfo {
                    name: "fragcap-native".to_string(),
                    version: Some("0.8.0".to_string()),
                }),
                proxy_backend_error: None,
                ipv4_loopback: LoopbackReadiness::Ready,
                ipv6_loopback: LoopbackReadiness::Ready,
                analyzer_keylog_configured: true,
                ca: DeepCaptureCa::Absent,
                native_residue: Default::default(),
            },
        }
    }

    #[test]
    fn a_ready_machine_passes_and_exits_zero() {
        let report = run(&ready_inputs());
        assert!(report.ready());
        assert_eq!(report.exit(), Exit::SUCCESS);
        assert!(report.checks.iter().all(|c| c.status != Status::Fail));
    }

    #[test]
    fn absent_npcap_fails_and_skips_its_options() {
        let mut inputs = ready_inputs();
        inputs.npcap = None;
        inputs.packet_api = PacketApiReadiness::Missing;
        let report = run(&inputs);
        assert_eq!(report.exit(), Exit::FAILURE);
        assert_eq!(npcap(&inputs).status, Status::Fail);
        assert_eq!(loopback(&inputs).status, Status::Skip);
        assert_eq!(winpcap_api(&inputs).status, Status::Skip);
    }

    #[test]
    fn the_two_npcap_options_are_independent_with_their_own_severities() {
        // Loopback is only needed with --loopback, so its absence warns and does
        // not block; the WinPcap API option is unaffected and the machine stays
        // ready.
        let mut inputs = ready_inputs();
        if let Some(info) = inputs.npcap.as_mut() {
            info.loopback_supported = Some(false);
        }
        let report = run(&inputs);
        assert_eq!(loopback(&inputs).status, Status::Warn);
        assert_eq!(
            winpcap_api(&inputs).status,
            Status::Ok,
            "the WinPcap API check is unaffected by the loopback option"
        );
        assert!(
            report.ready(),
            "a missing loopback adapter alone does not block readiness"
        );

        // The WinPcap API option, by contrast, is a blocking fail when absent.
        let mut inputs = ready_inputs();
        if let Some(info) = inputs.npcap.as_mut() {
            info.winpcap_api_mode = false;
        }
        inputs.packet_api = PacketApiReadiness::Missing;
        assert_eq!(winpcap_api(&inputs).status, Status::Fail);
        assert_eq!(loopback(&inputs).status, Status::Ok);
        assert_eq!(run(&inputs).exit(), Exit::FAILURE);
    }

    #[test]
    fn doctor_classifies_the_same_effective_packet_api_states_as_capture() {
        let mut inputs = ready_inputs();
        inputs.packet_api = PacketApiReadiness::Unloadable("missing packet dependency".into());
        let broken = winpcap_api(&inputs);
        assert_eq!(broken.status, Status::Fail);
        assert!(broken.detail.contains("missing packet dependency"));
        assert!(!run(&inputs).capture_ready());

        inputs.packet_api = PacketApiReadiness::Missing;
        let absent = winpcap_api(&inputs);
        assert_eq!(absent.status, Status::Fail);
        assert!(absent.detail.contains("missing"));

        // An explicit child DLL search path can make the API loadable even
        // when the System32 installation marker is absent. The effective
        // load result governs this process's readiness; the marker remains
        // separate installation metadata.
        inputs.npcap.as_mut().unwrap().winpcap_api_mode = false;
        inputs.packet_api = PacketApiReadiness::Loadable {
            module: Some(std::path::PathBuf::from(
                "C:\\Windows\\System32\\Npcap\\wpcap.dll",
            )),
        };
        let loadable = winpcap_api(&inputs);
        assert_eq!(loadable.status, Status::Ok);
        assert!(loadable.detail.contains("Npcap"));
        assert!(run(&inputs).capture_ready());
    }

    #[test]
    fn an_absent_live_backend_blocks_and_names_the_cause() {
        let mut inputs = ready_inputs();
        inputs.live_available = None;
        let report = run(&inputs);
        assert_eq!(live_backend(&inputs).status, Status::Fail);
        assert_eq!(report.exit(), Exit::FAILURE);
        // The empty-interface message points at the missing backend, not npcap.
        inputs.interfaces.clear();
        let ifaces = interfaces(&inputs);
        assert!(
            ifaces
                .iter()
                .any(|c| c.detail.contains("live capture backend")),
            "the empty-interface message names the missing backend: {ifaces:?}"
        );
    }

    #[test]
    fn an_absent_socket_table_backend_only_warns() {
        let mut inputs = ready_inputs();
        inputs.socket_table_available = None;
        let report = run(&inputs);
        assert_eq!(socket_table_backend(&inputs).status, Status::Warn);
        assert!(
            report.ready(),
            "a missing socket-table backend degrades attribution but does not block"
        );
    }

    #[test]
    fn a_real_npcap_version_is_shown_and_the_fallback_is_not_dressed_up() {
        // A real version renders as "version X".
        let inputs = ready_inputs();
        assert!(npcap(&inputs).detail.contains("version 1.79"));

        // The "installed" fallback renders plainly, never "version installed".
        let mut inputs = ready_inputs();
        if let Some(info) = inputs.npcap.as_mut() {
            info.version = "installed".to_string();
        }
        let detail = npcap(&inputs).detail;
        assert_eq!(detail, "installed");
        assert!(!detail.contains("version"));
    }

    #[test]
    fn every_failing_check_carries_a_remediation() {
        let mut inputs = ready_inputs();
        inputs.npcap = Some(NpcapInfo {
            version: "1.79".to_string(),
            loopback_supported: Some(false),
            winpcap_api_mode: false,
        });
        inputs.packet_api = PacketApiReadiness::Missing;
        inputs.privilege = Privilege::Elevated;
        inputs.etw_available = Some(false);
        let report = run(&inputs);
        for check in report.checks.iter().filter(|c| c.status == Status::Fail) {
            assert!(
                check.remediation.as_ref().is_some_and(|r| !r.is_empty()),
                "{} has no remediation",
                check.name
            );
        }
    }

    #[test]
    fn tracing_is_a_skip_when_not_built_and_blocks_only_when_elevated() {
        let mut inputs = ready_inputs();
        inputs.etw_available = None;
        assert_eq!(tracing(&inputs).status, Status::Skip);

        inputs.etw_available = Some(false);
        inputs.privilege = Privilege::Elevated;
        assert_eq!(tracing(&inputs).status, Status::Fail);

        inputs.privilege = Privilege::NotElevated;
        assert_eq!(
            tracing(&inputs).status,
            Status::Warn,
            "unavailable without elevation is not a blocking problem"
        );
    }

    #[test]
    fn missing_optional_integration_only_warns() {
        let mut inputs = ready_inputs();
        inputs.extcap_installed = false;
        let report = run(&inputs);
        assert_eq!(integration(&inputs).status, Status::Warn);
        assert!(report.ready(), "an optional warning does not block");
    }

    #[test]
    fn the_integration_check_names_the_extcap_directory() {
        // Installed: the detail names the directory (FR-009, SC-004).
        let inputs = ready_inputs();
        let dir = inputs.extcap_dir.as_ref().unwrap().display().to_string();
        let check = integration(&inputs);
        assert_eq!(check.status, Status::Ok);
        assert!(
            check.detail.contains(&dir),
            "installed names the dir: {}",
            check.detail
        );

        // Not installed: still names the directory, and only warns.
        let mut absent = ready_inputs();
        absent.extcap_installed = false;
        let check = integration(&absent);
        assert_eq!(check.status, Status::Warn);
        assert!(
            check.detail.contains(&dir),
            "not-installed names the dir: {}",
            check.detail
        );

        // Location undetermined: the report says so rather than naming a wrong path.
        let mut unknown = ready_inputs();
        unknown.extcap_dir = None;
        assert!(integration(&unknown).detail.contains("installed"));
        unknown.extcap_installed = false;
        assert!(integration(&unknown).detail.contains("optional"));
    }

    #[test]
    fn integration_recognizes_both_extcap_scopes() {
        // Per-user only: ok, names the current-user scope (SC-002).
        let mut user_only = ready_inputs();
        user_only.extcap_installed = true;
        user_only.extcap_system_installed = false;
        let check = integration(&user_only);
        assert_eq!(check.status, Status::Ok);
        assert!(check.detail.contains("current user"), "{}", check.detail);

        // Machine-wide only: ok, names the machine-wide scope (SC-001). This is
        // the case a second user hit before this slice; it must not warn.
        let mut system_only = ready_inputs();
        system_only.extcap_installed = false;
        system_only.extcap_system_installed = true;
        let check = integration(&system_only);
        assert_eq!(
            check.status,
            Status::Ok,
            "machine-wide must be ok: {}",
            check.detail
        );
        assert!(check.detail.contains("machine-wide"), "{}", check.detail);
        let system_dir = system_only
            .extcap_system_dir
            .as_ref()
            .unwrap()
            .display()
            .to_string();
        assert!(
            check.detail.contains(&system_dir),
            "names system dir: {}",
            check.detail
        );

        // Both scopes: ok, names both.
        let mut both = ready_inputs();
        both.extcap_installed = true;
        both.extcap_system_installed = true;
        let check = integration(&both);
        assert_eq!(check.status, Status::Ok);
        assert!(check.detail.contains("current user"), "{}", check.detail);
        assert!(check.detail.contains("machine-wide"), "{}", check.detail);

        // Neither: the optional warning, unchanged.
        let mut neither = ready_inputs();
        neither.extcap_installed = false;
        neither.extcap_system_installed = false;
        let check = integration(&neither);
        assert_eq!(check.status, Status::Warn);
        assert!(check.detail.contains("optional"), "{}", check.detail);
    }

    #[test]
    fn doctor_points_at_wireshark_from_the_integration_and_npcap_guidance() {
        // The not-registered integration guidance names the Wireshark download
        // URL and stays an optional warning (#107). The URL is single-sourced, so
        // the assertion is against the constant, not a repeated literal.
        let url = fragcap::core::WIRESHARK_DOWNLOAD_URL;

        let mut not_registered = ready_inputs();
        not_registered.extcap_installed = false;
        not_registered.extcap_system_installed = false;
        let check = integration(&not_registered);
        assert_eq!(check.status, Status::Warn);
        assert!(
            check.detail.contains(url),
            "not-registered names the Wireshark URL: {}",
            check.detail
        );
        assert!(check.detail.contains("extcap install"), "{}", check.detail);

        // Still named when the extcap directory cannot be resolved.
        let mut no_dir = ready_inputs();
        no_dir.extcap_installed = false;
        no_dir.extcap_system_installed = false;
        no_dir.extcap_dir = None;
        assert!(integration(&no_dir).detail.contains(url));

        // The npcap-absent remediation single-sources the same Wireshark URL.
        let mut no_npcap = ready_inputs();
        no_npcap.npcap = None;
        let remediation = npcap(&no_npcap).remediation.expect("npcap fail remediates");
        assert!(
            remediation.contains(url),
            "npcap remediation single-sources the Wireshark URL: {remediation}"
        );
    }

    #[test]
    fn no_interfaces_warns_without_blocking() {
        let mut inputs = ready_inputs();
        inputs.interfaces.clear();
        let report = run(&inputs);
        assert!(report
            .checks
            .iter()
            .any(|c| c.section == INTERFACES && c.status == Status::Warn));
        assert!(report.ready());
    }

    #[test]
    fn a_failed_enumeration_is_reported_distinctly_not_as_empty() {
        // A probe that could not run must not be presented as an observed-empty
        // machine: it names the failure and never says "no interfaces were found".
        let mut inputs = ready_inputs();
        inputs.interfaces.clear();
        inputs.interface_error = Some("backend: enumeration failed".to_string());
        let ifaces = interfaces(&inputs);
        assert_eq!(ifaces.len(), 1);
        assert_eq!(ifaces[0].status, Status::Warn);
        assert!(
            ifaces[0].detail.contains("enumeration failed"),
            "{}",
            ifaces[0].detail
        );
        assert!(!ifaces[0].detail.contains("no interfaces were found"));
    }

    #[test]
    fn each_interface_row_names_its_adapter() {
        // The adapter name is in the detail so two interfaces are distinguishable
        // and each address is tied to its interface.
        let mut inputs = ready_inputs();
        inputs.interfaces = vec![
            IfaceInfo {
                name: "Ethernet".to_string(),
                addr: Some("192.0.2.10".to_string()),
                up: true,
                is_virtual: false,
            },
            IfaceInfo {
                name: "Wi-Fi".to_string(),
                addr: Some("192.0.2.20".to_string()),
                up: false,
                is_virtual: false,
            },
        ];
        let ifaces = interfaces(&inputs);
        assert_eq!(ifaces.len(), 2);
        assert!(ifaces[0].detail.contains("Ethernet") && ifaces[0].detail.contains("192.0.2.10"));
        assert_eq!(ifaces[1].status, Status::Warn, "a down interface warns");
        assert!(ifaces[1].detail.contains("Wi-Fi") && ifaces[1].detail.contains("down"));
    }

    #[test]
    fn loopback_is_three_valued_and_never_blocks() {
        // Determined present, determined absent, and undetermined are ok, warn,
        // warn respectively, and none of them blocks readiness (loopback is only
        // needed with --loopback).
        for (state, want) in [
            (Some(true), Status::Ok),
            (Some(false), Status::Warn),
            (None, Status::Warn),
        ] {
            let mut inputs = ready_inputs();
            if let Some(info) = inputs.npcap.as_mut() {
                info.loopback_supported = state;
            }
            assert_eq!(loopback(&inputs).status, want, "state {state:?}");
            assert!(
                run(&inputs).ready(),
                "loopback never blocks: state {state:?}"
            );
        }
        // Undetermined says so and never claims loopback is not installed.
        let mut inputs = ready_inputs();
        if let Some(info) = inputs.npcap.as_mut() {
            info.loopback_supported = None;
        }
        let detail = loopback(&inputs).detail;
        assert!(detail.contains("could not be determined"), "{detail}");
        assert!(!detail.contains("not installed"), "{detail}");
    }

    #[test]
    fn the_identity_section_leads_and_is_informational() {
        let report = run(&ready_inputs());
        // The identity section is the four leading rows, all ok. The retired profile
        // directory row and the Profiles section were removed with the profile-file
        // surface (slice S057); the section is version, binary, catalog db, local db.
        let identity: Vec<_> = report
            .checks
            .iter()
            .filter(|c| c.section == IDENTITY)
            .collect();
        assert_eq!(identity.len(), 4, "version, binary, catalog db, local db");
        assert!(identity.iter().all(|c| c.status == Status::Ok));
        assert_eq!(report.checks[0].section, IDENTITY, "identity leads");
        assert!(
            report.checks[0].detail.contains("0.0.0-test"),
            "version row"
        );
        // The retired profile surface is gone: no identity row names a profile
        // directory, and no section is named Profiles.
        assert!(
            !report.checks.iter().any(|c| c.name == "profile dir"),
            "no profile dir row"
        );
        assert!(
            !report.checks.iter().any(|c| c.section == "Profiles"),
            "no Profiles section"
        );
        // Identity is informational: an unresolvable path is an ok note, and the
        // machine stays ready.
        let mut inputs = ready_inputs();
        inputs.binary_path = None;
        inputs.catalog_db_path = None;
        inputs.local_db_path = None;
        let report = run(&inputs);
        assert!(report.ready(), "unresolvable paths do not block");
        let binary = report.checks.iter().find(|c| c.name == "binary").unwrap();
        assert_eq!(binary.status, Status::Ok);
        assert_eq!(binary.detail, "undetermined");
    }

    #[test]
    fn deep_capture_ready_inputs_are_non_blocking_and_name_storage() {
        let checks = deep_capture(&ready_inputs());
        assert!(checks.iter().all(|check| check.status == Status::Ok));
        assert!(checks
            .iter()
            .any(|check| check.name == "session storage" && check.detail.contains("sessions")));
    }

    #[test]
    fn deep_capture_residue_warns_and_offers_cleanup() {
        let mut inputs = ready_inputs();
        inputs
            .deep_capture
            .native_residue
            .findings
            .push(crate::doctor::residue::ResourceFinding {
                session_id: "old".to_string(),
                bundle: std::path::PathBuf::from("C:\\fragcap\\sessions\\old"),
                resource_id: "proxy".to_string(),
                kind: "proxy".to_string(),
                state: "applied".to_string(),
                health: crate::doctor::residue::ResidueHealth::Stale,
                recoverable: true,
                ownership_authority: "resource-journal".to_string(),
                detail: "exact journal recovery action is available".to_string(),
            });
        let checks = deep_capture(&inputs);
        let check = checks
            .iter()
            .find(|check| check.name == "native resource old/proxy")
            .unwrap();
        assert_eq!(check.status, Status::Fail);
        assert_eq!(
            check.action.as_ref().map(|action| action.kind),
            Some(ActionKind::CleanupDeepCapture)
        );
        let human = check.human.as_ref().expect("human residue presentation");
        assert_eq!(human.name, "native residue");
        assert!(human.detail.contains("cleanup incomplete"));
        assert!(human.detail.contains("No active owner was proven"));
        assert!(human.detail.contains("Deep Capture is blocked"));
        assert!(human
            .remediation
            .as_deref()
            .unwrap()
            .contains("review and confirm cleanup"));
        assert!(check.native_resource.as_ref().unwrap().recovery_eligible);
    }

    #[test]
    fn historical_display_cap_does_not_block_readiness_or_hide_actionable_limits() {
        use crate::doctor::residue::{NativeResidueInventory, ResidueHealth, ResourceFinding};

        let history = (0..200)
            .map(|index| ResourceFinding {
                session_id: format!("completed-{index}"),
                bundle: std::path::PathBuf::from("completed"),
                resource_id: "terminal".into(),
                kind: "proxy".into(),
                state: "released".into(),
                health: ResidueHealth::Healthy,
                recoverable: false,
                ownership_authority: "resource-journal".into(),
                detail: "terminal".into(),
            })
            .collect::<Vec<_>>();
        let at_limit = NativeResidueInventory {
            findings: history.clone(),
            limitations: Vec::new(),
        };
        let at_limit_report = crate::doctor::Report {
            checks: native_residue_checks(&at_limit),
        };
        assert!(at_limit_report.deep_capture_ready());
        assert!(!at_limit_report
            .checks
            .iter()
            .any(|check| check.name == "native inventory history"));

        let truncated = NativeResidueInventory {
            findings: history,
            limitations: vec![
                "history-finding-limit: additional historical resource findings omitted".into(),
            ],
        };
        let report = crate::doctor::Report {
            checks: native_residue_checks(&truncated),
        };
        assert!(report.deep_capture_ready());
        assert!(report.ready());
        assert_eq!(report.exit(), crate::exit::Exit::SUCCESS);
        let history_check = report
            .checks
            .iter()
            .find(|check| check.name == "native inventory history")
            .unwrap();
        assert_eq!(history_check.status, Status::Warn);
        assert!(history_check.action.is_none());
        assert!(report
            .render_human()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .contains("historical resource detail is truncated"));
        assert!(report
            .render_json()
            .contains("\"name\":\"native inventory history\""));
        assert!(report
            .render_json()
            .contains("\"mode\":\"deep_capture\",\"ready\":true"));

        for actionable_limit in [
            "finding-limit: additional actionable resource findings omitted",
            "scan-entry-limit: additional entries omitted",
        ] {
            let mut mixed = truncated.clone();
            mixed.limitations.push(actionable_limit.into());
            let mixed_report = crate::doctor::Report {
                checks: native_residue_checks(&mixed),
            };
            assert!(!mixed_report.deep_capture_ready());
            assert!(mixed_report
                .checks
                .iter()
                .any(|check| check.name == "native inventory" && check.status == Status::Fail));
            assert!(mixed_report
                .render_json()
                .contains("\"mode\":\"deep_capture\",\"ready\":false"));
        }
    }

    #[test]
    fn native_residue_health_classes_have_truthful_guidance_and_action_parity() {
        use crate::doctor::residue::{NativeResidueInventory, ResidueHealth, ResourceFinding};

        let cases = [
            (
                ResidueHealth::Healthy,
                "terminal",
                false,
                "Completed",
                false,
            ),
            (ResidueHealth::Active, "held", true, "active", false),
            (
                ResidueHealth::Stale,
                "applied",
                true,
                "cleanup incomplete",
                true,
            ),
            (
                ResidueHealth::CleanupFailed,
                "cleanup-failed",
                true,
                "cleanup attempt failed",
                true,
            ),
            (
                ResidueHealth::Unknown,
                "unknown",
                false,
                "could not be proven",
                false,
            ),
            (
                ResidueHealth::Unsupported,
                "unsupported",
                false,
                "cannot classify",
                false,
            ),
        ];
        for (health, state, recoverable, phrase, expects_action) in cases {
            let inventory = NativeResidueInventory {
                findings: vec![ResourceFinding {
                    session_id: "session".to_string(),
                    bundle: std::path::PathBuf::from("C:\\sessions\\session"),
                    resource_id: "resource".to_string(),
                    kind: "route".to_string(),
                    state: state.to_string(),
                    health,
                    recoverable,
                    ownership_authority: "authority".to_string(),
                    detail: "typed evidence".to_string(),
                }],
                limitations: Vec::new(),
            };
            let check = native_residue_checks(&inventory).pop().unwrap();
            let human = check.human.as_ref().unwrap();
            assert!(
                human.detail.contains(phrase),
                "{health:?}: {}",
                human.detail
            );
            assert_eq!(check.action.is_some(), expects_action, "{health:?}");
            assert_eq!(
                check.native_resource.as_ref().unwrap().recovery_eligible,
                expects_action
            );
            if health == ResidueHealth::Healthy {
                assert!(human
                    .detail
                    .contains("does not determine whether the session still has an active owner"));
                assert!(!human.detail.contains("No active owner is proven"));
            }
            let json = crate::doctor::Report {
                checks: vec![check],
            }
            .render_json();
            let record: serde_json::Value =
                serde_json::from_str(json.lines().next().unwrap()).unwrap();
            assert_eq!(record["native_resource"]["health"], health.as_str());
            assert_eq!(
                record["native_resource"]["recovery_eligible"],
                expects_action
            );
        }
    }

    #[test]
    fn abandoned_session_owner_names_the_exact_safety_boundary() {
        let inventory = crate::doctor::residue::NativeResidueInventory {
            findings: vec![crate::doctor::residue::ResourceFinding {
                session_id: "old-session".to_string(),
                bundle: std::path::PathBuf::from("C:\\sessions\\old-session"),
                resource_id: "session-owner".to_string(),
                kind: "owner".to_string(),
                state: "abandoned".to_string(),
                health: crate::doctor::residue::ResidueHealth::Stale,
                recoverable: true,
                ownership_authority: "session-owner-record".to_string(),
                detail: "abandoned owner registration can be retired exactly".to_string(),
            }],
            limitations: Vec::new(),
        };
        let check = native_residue_checks(&inventory).pop().unwrap();
        let human = check.human.unwrap();
        assert!(human.detail.contains("earlier Deep Capture session ended"));
        assert!(human.detail.contains("without retiring its owner record"));
        assert!(human.detail.contains("No active owner was proven"));
        assert!(human.detail.contains("Deep Capture is blocked"));
        assert!(human
            .remediation
            .unwrap()
            .contains("review and confirm cleanup"));
        assert!(!check.detail.contains("native residue"));
    }

    #[cfg(windows)]
    #[test]
    fn undetermined_registered_owner_is_inspection_only_without_cleanup_offer() {
        use crate::doctor::action::{offered_actions, Capabilities};
        use crate::doctor::residue::{inventory, ResidueHealth};

        let root = tempfile::tempdir().unwrap();
        let bundle = root.path().join("uncertain-owner");
        let registry = root
            .path()
            .join(crate::doctor::residue::SESSION_OWNER_REGISTRY);
        std::fs::create_dir(&bundle).unwrap();
        std::fs::create_dir(&registry).unwrap();
        let record = registry.join("legacy-local.json");
        // An absent old Local mutex cannot prove inactivity for a still-live PID:
        // its producer may belong to another Windows session or the PID may be reused.
        let record_bytes = serde_json::to_vec(&serde_json::json!({
            "version": 2,
            "bundle": bundle.canonicalize().unwrap(),
            "owner_pid": std::process::id(),
            "lease_id": format!("legacy-doctor-{}-{}", std::process::id(),
                root.path().file_name().unwrap().to_string_lossy().chars()
                    .filter(char::is_ascii_alphanumeric).collect::<String>()),
        }))
        .unwrap();
        std::fs::write(&record, &record_bytes).unwrap();

        let observed = inventory(Some(root.path()));
        let owner = observed
            .findings
            .iter()
            .find(|finding| {
                finding.resource_id == "session-owner" && finding.state == "generation-unproven"
            })
            .expect("unproven exact owner is retained in the inventory");
        assert_eq!(owner.health, ResidueHealth::Unknown);
        let report = crate::doctor::Report {
            checks: native_residue_checks(&observed),
        };
        assert!(
            offered_actions(
                &report,
                Capabilities {
                    net: false,
                    elevation: true
                }
            )
            .is_empty(),
            "Doctor must not offer an action that exact recovery cannot perform"
        );
        let check = report
            .checks
            .iter()
            .find(|check| {
                check
                    .native_resource
                    .as_ref()
                    .is_some_and(|context| context.resource_id == "session-owner")
            })
            .unwrap();
        assert!(!check.native_resource.as_ref().unwrap().recovery_eligible);
        assert!(check
            .human
            .as_ref()
            .unwrap()
            .remediation
            .as_ref()
            .unwrap()
            .contains("no exact cleanup action is available"));
        assert_eq!(std::fs::read(record).unwrap(), record_bytes);
        assert!(bundle.is_dir());

        // Repeat the same operator-facing contract after an outstanding journal
        // resource exists. Journal authority alone cannot establish owner inactivity.
        use fragcap::deep_capture::{
            read_resource_journal, ResourceJournal, ResourceKind, ResourceState, ResourceTransition,
        };
        let mut journal = ResourceJournal::create(&bundle, "uncertain-session", "plan").unwrap();
        journal
            .append(ResourceTransition::new(
                "proxy",
                ResourceKind::Proxy,
                "127.0.0.1:1234",
                "session:uncertain-session",
                "release",
                ResourceState::Applied,
                "outstanding",
            ))
            .unwrap();
        drop(journal);
        let journal_path = bundle.join(fragcap::deep_capture::RESOURCE_JOURNAL);
        let journal_bytes = std::fs::read(&journal_path).unwrap();
        assert!(read_resource_journal(&journal_path)
            .unwrap()
            .recovery_plan()
            .actions
            .iter()
            .any(|action| action.resource_id == "proxy"));

        let observed = inventory(Some(root.path()));
        let resource = observed
            .findings
            .iter()
            .find(|finding| finding.resource_id == "proxy")
            .expect("outstanding journal resource remains visible");
        assert_eq!(resource.health, ResidueHealth::Unknown);
        let report = crate::doctor::Report {
            checks: native_residue_checks(&observed),
        };
        assert!(
            offered_actions(
                &report,
                Capabilities {
                    net: false,
                    elevation: true
                }
            )
            .is_empty(),
            "an outstanding journal does not authorize cleanup of an undetermined owner"
        );
        assert!(report
            .checks
            .iter()
            .filter_map(|check| check.native_resource.as_ref())
            .all(|context| !context.recovery_eligible));
        let failures =
            crate::doctor::fix::recover_deep_capture_journals(root.path(), &mut Vec::new())
                .expect_err("exact recovery must refuse the undetermined generation");
        assert!(failures
            .iter()
            .any(|failure| failure.contains("could not determine session owner")));
        assert_eq!(std::fs::read(&journal_path).unwrap(), journal_bytes);
        assert_eq!(
            std::fs::read(registry.join("legacy-local.json")).unwrap(),
            record_bytes
        );
        assert!(bundle.is_dir());
    }

    #[test]
    fn human_identity_escapes_whitespace_without_losing_unicode() {
        assert_eq!(human_identity("session name"), "`session\\u{20}name`");
        assert_eq!(human_identity("resource\t界"), "`resource\\u{9}界`");
        assert_eq!(human_identity("a`b\\c"), "`a\\`b\\\\c`");
    }

    #[test]
    fn native_resource_check_identity_does_not_depend_on_list_position() {
        let finding =
            |session_id: &str, resource_id: &str| crate::doctor::residue::ResourceFinding {
                session_id: session_id.to_string(),
                bundle: std::path::PathBuf::from(format!("C:\\sessions\\{session_id}")),
                resource_id: resource_id.to_string(),
                kind: "proxy".to_string(),
                state: "applied".to_string(),
                health: crate::doctor::residue::ResidueHealth::Stale,
                recoverable: true,
                ownership_authority: "resource-journal".to_string(),
                detail: "exact journal recovery action is available".to_string(),
            };
        let mut inventory = crate::doctor::residue::NativeResidueInventory::default();
        inventory.findings.push(finding("stable", "proxy"));
        let before = native_residue_checks(&inventory)
            .into_iter()
            .next()
            .expect("check")
            .name;
        inventory.findings.insert(0, finding("earlier", "route"));
        let after = native_residue_checks(&inventory)
            .into_iter()
            .find(|check| check.name.contains("stable/proxy"))
            .expect("stable check")
            .name;

        assert_eq!(before, "native resource stable/proxy");
        assert_eq!(after, before);
    }

    #[test]
    fn healthy_history_is_constant_size_without_hiding_mixed_actionable_or_scan_limit_records() {
        use crate::doctor::residue::{NativeResidueInventory, ResidueHealth, ResourceFinding};
        let finding = |session: &str, resource: &str, health| ResourceFinding {
            session_id: session.into(),
            bundle: std::path::PathBuf::from(session),
            resource_id: resource.into(),
            kind: "route".into(),
            state: if health == ResidueHealth::Healthy {
                "terminal"
            } else {
                "applied"
            }
            .into(),
            health,
            recoverable: health == ResidueHealth::Stale,
            ownership_authority: "resource-journal".into(),
            detail: "controlled evidence".into(),
        };
        let report = |healthy_count| {
            let mut inventory = NativeResidueInventory {
                findings: (0..healthy_count)
                    .map(|index| {
                        finding(
                            &format!("history-{}", index / 3),
                            &format!("resource-{index}"),
                            ResidueHealth::Healthy,
                        )
                    })
                    .collect(),
                limitations: vec!["scan-entry-limit: additional entries omitted".into()],
            };
            inventory.findings.extend([
                finding("mixed", "done", ResidueHealth::Healthy),
                finding("mixed", "failed", ResidueHealth::Stale),
                finding("live", "owner", ResidueHealth::Active),
                finding("unknown", "journal", ResidueHealth::Unknown),
                finding("unsupported", "journal", ResidueHealth::Unsupported),
                finding("cleanup", "failed", ResidueHealth::CleanupFailed),
            ]);
            crate::doctor::Report {
                checks: native_residue_checks(&inventory),
            }
        };
        let small = report(1);
        let large = report(150);
        let human = large.render_human();
        assert_eq!(small.render_human().lines().count(), human.lines().count());
        assert!(human
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .contains("150 healthy terminal resource record(s)"));
        assert!(human
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .contains("50 observed session(s)"));
        assert!(human.contains("Incomplete bounded inventory"));
        for identity in [
            "mixed",
            "failed",
            "live",
            "unknown",
            "unsupported",
            "cleanup",
        ] {
            assert!(human.contains(identity), "missing {identity}: {human}");
        }
        assert!(!human.contains("resource-149"));
        assert!(large
            .render_human_with_history(false, 80, true)
            .contains("resource-149"));
        assert!(large.render_json().contains("resource-149"));
        assert_eq!(
            large
                .checks
                .iter()
                .filter(|check| check.native_resource.is_some())
                .count(),
            156
        );
        assert_eq!(
            large
                .checks
                .iter()
                .filter(|check| check.action.is_some())
                .count(),
            1
        );
        assert!(!large.deep_capture_ready());
        assert_eq!(large.exit().code(), 1);
    }

    #[test]
    fn unknown_version_check_identity_uses_the_bundle() {
        let finding = |bundle: &str| crate::doctor::residue::ResourceFinding {
            session_id: String::new(),
            bundle: std::path::PathBuf::from(bundle),
            resource_id: "journal".to_string(),
            kind: "journal".to_string(),
            state: "unknown-version".to_string(),
            health: crate::doctor::residue::ResidueHealth::Unknown,
            recoverable: false,
            ownership_authority: "resource-journal".to_string(),
            detail: "resource journal version is unsupported".to_string(),
        };
        let inventory = crate::doctor::residue::NativeResidueInventory {
            findings: vec![finding("C:\\sessions\\one"), finding("C:\\sessions\\two")],
            limitations: Vec::new(),
        };

        let names = native_residue_checks(&inventory)
            .into_iter()
            .map(|check| check.name)
            .collect::<Vec<_>>();

        assert_ne!(names[0], names[1]);
        assert!(names
            .iter()
            .all(|name| name.starts_with("native resource bundle-")));
    }

    #[test]
    fn deep_capture_ca_wrong_store_blocks_without_unsafe_cleanup() {
        let mut inputs = ready_inputs();
        inputs.deep_capture.ca = DeepCaptureCa::WrongStore {
            store: "local-machine".to_string(),
            thumbprint: "sha256:example".to_string(),
        };
        let checks = deep_capture(&inputs);
        let ca = checks
            .iter()
            .find(|check| check.name == "local CA trust")
            .unwrap();
        assert_eq!(ca.status, Status::Fail);
        assert!(ca.detail.contains("local-machine"));
        assert!(ca.action.is_none());
    }

    #[test]
    fn unobserved_ca_mismatch_warns_without_cleanup() {
        let mut inputs = ready_inputs();
        inputs.deep_capture.ca = DeepCaptureCa::Mismatched {
            expected: "00112233445566778899AABBCCDDEEFF00112233".to_string(),
            actual: "112233445566778899AABBCCDDEEFF0011223344".to_string(),
            store: None,
        };
        let checks = deep_capture(&inputs);
        let ca = checks
            .iter()
            .find(|check| check.name == "local CA trust")
            .unwrap();
        assert_eq!(ca.status, Status::Warn);
        assert_eq!(ca.action, None);
        assert!(ca
            .detail
            .contains("112233445566778899AABBCCDDEEFF0011223344"));
    }
}
