// SPDX-License-Identifier: Apache-2.0

//! `doctor` over constructed environment states.
//!
//! The command is a pure classifier over injected `Inputs`, so the whole
//! section 26.3 matrix is exercised here with hand-built inputs and goldens, on
//! any target, without the environment it describes.

mod common;

use fragcap_cli::doctor::action::{offered_actions, ActionKind, Capabilities, ExtcapScope};
use fragcap_cli::doctor::{
    checks, DeepCaptureCa, DeepCaptureInputs, IfaceInfo, Inputs, LoopbackReadiness, NpcapInfo,
    PacketApiReadiness, Privilege, ProxyBackendInfo, Status, StorageObservation, Subsystem,
};

fn ready() -> Inputs {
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
fn a_ready_machine_is_ok_ends_ready_and_exits_zero() {
    let report = checks::run(&ready());
    assert_eq!(report.exit().code(), 0);
    let human = report.render_human();
    assert!(human.contains("Capture:         ready"), "{human}");
    assert!(human.contains("Deep Capture:    ready"), "{human}");
    assert!(
        human.contains("Next command:    fragcap targets discover")
            && human.contains("fragcap deep-capture \"<game>\" --launch"),
        "environment readiness must bridge to target setup and capture: {human}"
    );
    common::assert_golden("doctor-ready.txt", human.as_bytes());
    common::assert_golden("doctor-ready.ndjson", report.render_json().as_bytes());
}

#[test]
fn storage_location_reports_selected_effective_and_unavailable_distinctly() {
    let mut inputs = ready();
    inputs.storage_observations = vec![StorageObservation {
        name: "local storage".to_string(),
        selected: std::path::PathBuf::from("C:\\Users\\gamer\\.fragcap\\roaming\\local.db"),
        source: "current-user default".to_string(),
        existence: "present".to_string(),
        effective: Some(std::path::PathBuf::from(
            "C:\\Users\\gamer\\.fragcap\\roaming\\local.db",
        )),
        redirected: Some(false),
        reason: None,
    }];
    let report = checks::run(&inputs);
    let human = report.render_human();
    assert!(human.contains("selected=C:\\Users\\gamer\\.fragcap\\roaming\\local.db"));
    let json = report.render_json();
    assert!(json.contains("\"redirected\":false"), "{json}");
    assert!(json.contains("\"effective\":\"C:"), "{json}");

    inputs.storage_observations[0].existence = "unavailable".to_string();
    inputs.storage_observations[0].effective = None;
    inputs.storage_observations[0].redirected = None;
    inputs.storage_observations[0].reason = Some("access denied".to_string());
    let unavailable = checks::run(&inputs);
    assert_eq!(unavailable.exit().code(), 1);
    assert!(unavailable
        .render_json()
        .contains("\"reason\":\"access denied\""));
}

#[test]
fn loopback_families_are_classified_independently() {
    let mut inputs = ready();
    inputs.deep_capture.ipv6_loopback =
        LoopbackReadiness::Unavailable("address family unavailable".to_string());
    let report = checks::run(&inputs);
    let ipv4 = report
        .checks
        .iter()
        .find(|check| check.name == "IPv4 loopback listener")
        .unwrap();
    let ipv6 = report
        .checks
        .iter()
        .find(|check| check.name == "IPv6 loopback listener")
        .unwrap();
    assert_eq!(ipv4.status, fragcap_cli::doctor::Status::Ok);
    assert_eq!(ipv6.status, fragcap_cli::doctor::Status::Warn);
    assert!(ipv6.detail.contains("address family unavailable"));
}

#[test]
fn absent_npcap_blocks_with_a_remediation_and_exits_one() {
    let mut inputs = ready();
    inputs.npcap = None;
    let report = checks::run(&inputs);
    assert_eq!(report.exit().code(), 1);
    let npcap = report.checks.iter().find(|c| c.name == "npcap").unwrap();
    assert_eq!(npcap.status, Status::Fail);
    assert!(
        npcap.remediation.as_ref().unwrap().contains("npcap.com"),
        "the remediation must say where to get npcap"
    );
}

#[test]
fn the_two_npcap_options_have_their_own_severities() {
    // Loopback is only needed with --loopback, so its absence warns and does not
    // block; the WinPcap option is unaffected and the machine stays ready.
    let mut loop_absent = ready();
    if let Some(info) = loop_absent.npcap.as_mut() {
        info.loopback_supported = Some(false);
    }
    let report = checks::run(&loop_absent);
    let loopback = report
        .checks
        .iter()
        .find(|c| c.name == "loopback adapter")
        .unwrap();
    let winpcap = report
        .checks
        .iter()
        .find(|c| c.name == "winpcap api mode")
        .unwrap();
    assert_eq!(loopback.status, Status::Warn);
    assert_eq!(
        winpcap.status,
        Status::Ok,
        "the WinPcap option is unaffected"
    );
    assert_eq!(
        report.exit().code(),
        0,
        "a missing loopback adapter does not block"
    );

    // The WinPcap API option, by contrast, blocks when absent.
    let mut api_absent = ready();
    if let Some(info) = api_absent.npcap.as_mut() {
        info.winpcap_api_mode = false;
    }
    api_absent.packet_api = PacketApiReadiness::Missing;
    let report = checks::run(&api_absent);
    let loopback = report
        .checks
        .iter()
        .find(|c| c.name == "loopback adapter")
        .unwrap();
    let winpcap = report
        .checks
        .iter()
        .find(|c| c.name == "winpcap api mode")
        .unwrap();
    assert_eq!(winpcap.status, Status::Fail);
    assert_eq!(
        loopback.status,
        Status::Ok,
        "the loopback option is unaffected"
    );
    assert_eq!(report.exit().code(), 1);
}

#[test]
fn an_absent_live_backend_blocks_and_an_absent_socket_table_only_warns() {
    let mut no_live = ready();
    no_live.live_available = None;
    let report = checks::run(&no_live);
    let live = report
        .checks
        .iter()
        .find(|c| c.name == "live backend")
        .unwrap();
    assert_eq!(live.status, Status::Fail);
    assert!(
        live.remediation.is_some(),
        "the live backend fail names a fix"
    );
    assert_eq!(report.exit().code(), 1, "no live backend blocks readiness");

    let mut no_attr = ready();
    no_attr.socket_table_available = None;
    let report = checks::run(&no_attr);
    let attr = report
        .checks
        .iter()
        .find(|c| c.name == "socket-table backend")
        .unwrap();
    assert_eq!(attr.status, Status::Warn);
    assert_eq!(
        report.exit().code(),
        0,
        "degraded attribution does not block"
    );
}

#[test]
fn not_elevated_blocks_current_live_capture_even_when_machine_checks_pass() {
    let mut inputs = ready();
    inputs.privilege = Privilege::NotElevated;
    inputs.interfaces.clear();
    let report = checks::run(&inputs);
    assert_eq!(
        report.exit().code(),
        1,
        "this token cannot start live capture"
    );
    assert!(!report.capture_ready());
    assert!(!report.deep_capture_ready());
    let privilege = report
        .checks
        .iter()
        .find(|check| check.name == "privilege")
        .unwrap();
    assert_eq!(privilege.status, Status::Fail);
    assert_eq!(
        privilege.action.as_ref().map(|action| action.kind),
        Some(ActionKind::RelaunchElevated)
    );
    let human = report.render_human();
    assert!(
        human.contains("Capture:") && human.contains("not ready"),
        "{human}"
    );
    assert!(human.contains("Administrator"), "{human}");
    let json = report.render_json();
    let verdicts = json
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|record| record["type"] == "readiness")
        .collect::<Vec<_>>();
    assert_eq!(verdicts.len(), 2);
    for verdict in verdicts {
        assert_eq!(verdict["ready"], false);
        assert!(verdict["blocking_checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|check| check == "Platform/privilege"));
    }
    assert!(report.checks.iter().any(|c| c.status == Status::Warn));

    inputs.privilege = Privilege::Elevated;
    inputs.interfaces = ready().interfaces;
    let rechecked = checks::run(&inputs);
    assert_eq!(rechecked.exit().code(), 0);
    assert!(rechecked.capture_ready() && rechecked.deep_capture_ready());
}

#[test]
fn tracing_unavailable_while_elevated_blocks() {
    let mut inputs = ready();
    inputs.etw_available = Some(false);
    inputs.privilege = Privilege::Elevated;
    let report = checks::run(&inputs);
    assert_eq!(report.exit().code(), 1);
    let tracing = report
        .checks
        .iter()
        .find(|c| c.name == "process events")
        .unwrap();
    assert_eq!(tracing.status, Status::Fail);
    assert!(tracing.remediation.is_some());
}

#[test]
fn every_failing_check_names_a_remediation() {
    let mut inputs = ready();
    inputs.npcap = Some(NpcapInfo {
        version: "1.79".to_string(),
        loopback_supported: Some(false),
        winpcap_api_mode: false,
    });
    inputs.packet_api = PacketApiReadiness::Missing;
    inputs.etw_available = Some(false);
    let report = checks::run(&inputs);
    let fails: Vec<_> = report
        .checks
        .iter()
        .filter(|c| c.status == Status::Fail)
        .collect();
    assert!(fails.len() >= 2, "several checks should fail here");
    for check in fails {
        assert!(
            check.remediation.as_ref().is_some_and(|r| !r.is_empty()),
            "{} has no remediation",
            check.name
        );
    }
}

#[test]
fn the_json_form_is_one_record_per_check() {
    let report = checks::run(&ready());
    let json = report.render_json();
    let lines: Vec<&str> = json.lines().collect();
    assert_eq!(
        lines.len(),
        report.checks.len() + 2,
        "one record per check plus two mode verdicts"
    );
    for line in &lines[..report.checks.len()] {
        assert!(line.starts_with("{\"section\":"), "record shape: {line}");
        assert!(line.contains("\"status\":"));
    }
    assert!(lines[report.checks.len()].contains("\"mode\":\"capture\""));
    assert!(lines[report.checks.len() + 1].contains("\"mode\":\"deep_capture\""));
}

#[test]
fn the_plain_human_report_has_no_color_and_preserves_exact_path_tokens() {
    let facts = ready();
    let report = checks::run(&facts);
    let human = report.render_human();
    assert!(
        !human.contains('\u{1b}'),
        "render_human must be plain: no ANSI escapes"
    );
    for path in [facts.catalog_db_path, facts.local_db_path, facts.extcap_dir]
        .into_iter()
        .flatten()
    {
        assert!(
            human.contains(&path.display().to_string()),
            "exact path was truncated: {human}"
        );
    }
}

#[test]
fn the_colored_form_wraps_the_status_words_and_leaves_json_plain() {
    let report = checks::run(&ready());
    // The colored human form carries ANSI; the plain form does not; the JSON
    // form is never colorized.
    assert!(report.render_human_with(true).contains('\u{1b}'));
    assert!(!report.render_human_with(false).contains('\u{1b}'));
    assert!(!report.render_json().contains('\u{1b}'));
}

#[test]
fn the_identity_section_appears_first_in_both_forms() {
    let report = checks::run(&ready());
    let human = report.render_human();
    assert!(human.starts_with("Identity\n"), "identity leads:\n{human}");
    for want in ["version", "binary", "catalog db", "local db"] {
        assert!(
            human.contains(want),
            "identity row {want} missing:\n{human}"
        );
    }
    // The retired profile directory row and the Profiles section were removed with
    // the profile-file surface (slice S057).
    assert!(
        !human.contains("profile dir"),
        "no profile dir row:\n{human}"
    );
    assert!(
        !human.contains("\nProfiles\n"),
        "no Profiles section:\n{human}"
    );
    let json = report.render_json();
    assert_eq!(json.lines().count(), report.checks.len() + 2);
    assert!(json
        .lines()
        .next()
        .unwrap()
        .contains("\"section\":\"Identity\""));
}

#[test]
fn mode_verdicts_keep_deep_only_failures_out_of_capture() {
    let mut inputs = ready();
    inputs
        .deep_capture
        .native_residue
        .limitations
        .push("journal-invalid: controlled".to_string());
    let report = checks::run(&inputs);
    assert!(report.capture_ready());
    assert!(!report.deep_capture_ready());
    assert!(
        !report.render_human().contains("Deep Capture setup"),
        "blocked Deep Capture must retain remediation-first guidance"
    );

    inputs.npcap = None;
    let report = checks::run(&inputs);
    assert!(!report.capture_ready());
    assert!(!report.deep_capture_ready());
}

#[test]
fn the_command_runs_end_to_end_and_returns_a_valid_exit() {
    // The real probe is machine-dependent, so only the shape and exit class are
    // asserted here; classification is covered above over injected inputs.
    let (code, out, _err) = common::run(&["doctor"]);
    assert!(code == 0 || code == 1, "doctor exits 0 or 1, got {code}");
    assert!(!out.is_empty(), "the report is written to stdout");

    let (code, out, _err) = common::run(&["doctor", "--json"]);
    assert!(code == 0 || code == 1);
    assert!(
        out.contains("\"section\":"),
        "json records on stdout: {out}"
    );
}

// --- The --fix action layer (slice S056) ---

#[test]
fn fix_is_refused_with_json() {
    // --fix is interactive; combined with --json it is a usage error (exit 2) and
    // performs no action (FR-007, SC-004).
    let (code, out, _err) = common::run(&["doctor", "--fix", "--json"]);
    assert_eq!(code, 2, "--fix --json is a usage error");
    assert!(
        !out.contains("Proposed actions"),
        "no action phase runs: {out}"
    );
}

#[test]
fn fix_is_refused_without_an_interactive_terminal() {
    // In the test process stdout is not a terminal, so --fix is refused (exit 2),
    // even with --yes, and no action runs (FR-008, SC-004).
    let (code, out, _err) = common::run(&["doctor", "--fix"]);
    assert_eq!(code, 2, "--fix needs a terminal");
    assert!(!out.contains("Proposed actions"), "no action phase: {out}");

    let (code, _out, _err) = common::run(&["doctor", "--fix", "--yes"]);
    assert_eq!(code, 2, "--fix --yes still needs a terminal stdout");
}

#[test]
fn yes_without_fix_is_a_usage_error() {
    let (code, _out, _err) = common::run(&["doctor", "--yes"]);
    assert_eq!(code, 2, "--yes has no effect without --fix");
}

#[test]
fn a_blocked_machine_surfaces_actions_bound_to_its_findings() {
    // Each finding the report names carries the action --fix would offer, and the
    // selection is a subset of those (FR-003), with elevation first (FR-014) and
    // the network actions degraded when the capability is absent (FR-012, FR-016).
    let mut inputs = ready();
    inputs.npcap = None; // -> ObtainNpcap
    inputs.privilege = Privilege::NotElevated; // -> RelaunchElevated
    inputs.extcap_installed = false;
    inputs.extcap_system_installed = false; // -> InstallExtcap(User)
    inputs.catalog_db_present = false; // -> FetchCatalog
    inputs.target_entry_count = Some(0); // -> RunDiscovery
    let report = checks::run(&inputs);

    let net = offered_actions(
        &report,
        Capabilities {
            net: true,
            elevation: true,
        },
    );
    let kinds: Vec<ActionKind> = net.iter().map(|a| a.kind).collect();
    assert_eq!(
        kinds[0],
        ActionKind::RelaunchElevated,
        "elevation offered first"
    );
    assert!(kinds.contains(&ActionKind::ObtainNpcap));
    assert!(kinds.contains(&ActionKind::InstallExtcap(ExtcapScope::User)));
    assert!(kinds.contains(&ActionKind::InitializeCatalog));
    assert!(kinds.contains(&ActionKind::RunDiscovery));
    assert!(
        net.iter().all(|a| !a.degraded),
        "net-capable: no degradation"
    );

    let off = offered_actions(
        &report,
        Capabilities {
            net: false,
            elevation: true,
        },
    );
    let npcap = off
        .iter()
        .find(|a| a.kind == ActionKind::ObtainNpcap)
        .unwrap();
    assert!(npcap.degraded, "npcap fetch degrades without net");
    // The catalog action does not degrade at all since slice S063. It creates
    // the store and loads the compiled-in detection signatures, which needs no
    // network, so there is nothing to degrade from. It was net-gated until then,
    // which meant that in every released build it degraded to guidance telling
    // the user to rebuild fragcap from source (issue #175).
    let catalog = off
        .iter()
        .find(|a| a.kind == ActionKind::InitializeCatalog)
        .unwrap();
    assert!(!catalog.degraded, "the catalog action is offline");
    assert!(
        !catalog.guidance_only(),
        "an offline action is performable, not guidance"
    );
    // A non-network action is unaffected by the capability.
    let discovery = off
        .iter()
        .find(|a| a.kind == ActionKind::RunDiscovery)
        .unwrap();
    assert!(!discovery.degraded);
}

#[test]
fn a_ready_machine_offers_no_actions() {
    // The ready fixture has a catalog and target entries, so the preparation checks
    // stay silent and there is nothing to fix.
    let report = checks::run(&ready());
    assert!(offered_actions(
        &report,
        Capabilities {
            net: true,
            elevation: true
        }
    )
    .is_empty());
}

#[test]
fn deep_capture_residue_is_machine_readable_and_offers_cleanup() {
    let mut inputs = ready();
    inputs.deep_capture.native_residue.findings.push(
        fragcap_cli::doctor::residue::ResourceFinding {
            session_id: "s1".to_string(),
            bundle: std::path::PathBuf::from(
                "C:\\Users\\gamer\\AppData\\Roaming\\fragcap\\sessions\\s1",
            ),
            resource_id: "trust".to_string(),
            kind: "trust".to_string(),
            state: "applied".to_string(),
            health: fragcap_cli::doctor::residue::ResidueHealth::Stale,
            recoverable: true,
            ownership_authority: "resource-journal".to_string(),
            detail: "exact journal recovery action is available".to_string(),
        },
    );
    let report = checks::run(&inputs);
    let keylog = report
        .checks
        .iter()
        .find(|check| check.section == "Deep Capture" && check.name == "native resource s1/trust")
        .unwrap();
    assert_eq!(keylog.status, Status::Fail);
    assert_eq!(
        keylog.action.as_ref().map(|action| action.kind),
        Some(ActionKind::CleanupDeepCapture)
    );
    let json = report.render_json();
    let record: serde_json::Value = json
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .find(|record: &serde_json::Value| record["name"] == "native resource s1/trust")
        .expect("Deep Capture residue is present in machine output");
    assert_eq!(record["section"], "Deep Capture");
    assert_eq!(record["status"], "fail");
    assert_eq!(record["native_resource"]["session_id"], "s1");
    assert_eq!(record["native_resource"]["resource_id"], "trust");
    assert_eq!(record["native_resource"]["kind"], "trust");
    assert_eq!(record["native_resource"]["state"], "applied");
    assert_eq!(record["native_resource"]["health"], "stale");
    assert_eq!(
        record["native_resource"]["ownership_authority"],
        "resource-journal"
    );
    assert!(record["native_resource"]["recovery_eligible"]
        .as_bool()
        .unwrap());

    let human = report.render_human();
    let human_words = human.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(human.contains("native residue"));
    assert!(human_words.contains("No active owner was proven"));
    assert!(human_words.contains("Deep Capture is blocked"));
    assert!(human_words.contains("review and confirm cleanup"));
    assert!(human_words.contains("all eligible inactive Deep Capture records"));
    assert!(!human.contains("session=s1"));
    assert!(!human.contains("recovery authority"));
}

#[test]
fn failed_history_remains_visible_without_inventing_a_current_blocker() {
    let mut inputs = ready();
    inputs.deep_capture.native_residue.findings.push(
        fragcap_cli::doctor::residue::ResourceFinding {
            session_id: "partial-session".to_string(),
            bundle: std::path::PathBuf::from("C:\\sessions\\partial-session"),
            resource_id: "artifact:manifest.json".to_string(),
            kind: "artifact".to_string(),
            state: "partial".to_string(),
            health: fragcap_cli::doctor::residue::ResidueHealth::HistoricalFailure,
            recoverable: false,
            ownership_authority: "manifest+cleanup+resource-journal".to_string(),
            detail: "historical session partial; cleanup failed; resource route-owner failed: Steam still running".to_string(),
        },
    );
    let report = checks::run(&inputs);
    assert!(report.deep_capture_ready());
    let json = report.render_json();
    let record: serde_json::Value = json
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .find(|record: &serde_json::Value| {
            record["name"] == "native resource partial-session/artifact:manifest.json"
        })
        .expect("historical finding");
    assert_eq!(record["status"], "ok");
    assert_eq!(record["native_resource"]["state"], "partial");
    assert_eq!(
        record["native_resource"]["health"],
        "historical-cleanup-failed"
    );
    assert_eq!(record["native_resource"]["recovery_eligible"], false);
    assert!(record["detail"].as_str().unwrap().contains("route-owner"));
    let human = report.render_human();
    let human_words = human.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(human_words.contains("prior Deep Capture session ended with failed cleanup"));
    assert!(human_words.contains("route-owner"));
    assert!(
        !human_words.contains("Completed Deep Capture history is retained for the artifact record")
    );
}
