// SPDX-License-Identifier: Apache-2.0

use super::*;
use fragcap::targets::{resolved_client_launch, ClassificationSource, TargetClassification};
use std::fs;

fn resolve_with(
    target: &TargetEntry,
    steam_root: impl FnOnce() -> Result<PathBuf, SteamError>,
) -> Result<Association, CliError> {
    super::resolve_with(target, steam_root, |_| {})
}

fn fixture(root: &Path) -> TargetEntry {
    let install = root.join("steamapps/common/fixture");
    fs::create_dir_all(&install).unwrap();
    fs::write(install.join("client.exe"), b"fixture").unwrap();
    TargetEntry {
        id: Some(1),
        stable_id: fragcap::targets::identifier::anchored_id("steam:42"),
        handle: "fixture".into(),
        name: "Fixture".into(),
        classification: TargetClassification::Game,
        classification_source: ClassificationSource::User,
        fidelity: fragcap::profile::FidelityTier::Authored,
        provenance: None,
        anchor: Some("steam:42".into()),
        launch_entries: Some(resolved_client_launch("client.exe")),
        install_root: Some(install.display().to_string()),
        evidence: None,
        detection_scan: None,
        folder_name: None,
        executable_hint: None,
    }
}

fn manifest(root: &Path, id: u32, folder: &str) {
    fs::write(
        root.join("steamapps/appmanifest_42.acf"),
        format!(r#""AppState" {{ "appid" "{id}" "installdir" "{folder}" }}"#),
    )
    .unwrap();
}

#[test]
fn missing_steam_requires_an_independent_command_and_preserves_the_publisher() {
    let temp = tempfile::tempdir().unwrap();
    let mut target = fixture(temp.path());
    let unavailable = || Err(SteamError::NotInstalled);
    let choice = resolve_with(&target, unavailable).unwrap();
    assert_eq!(choice.reason(), Some("steam-unavailable"));
    assert!(matches!(
        choice,
        Association::Stored {
            launch: ManagedLaunch::Direct(_),
            ..
        }
    ));
    fs::write(temp.path().join("publisher.exe"), b"fixture").unwrap();
    target.launch_entries = Some(json!([
        {"role":"launcher","executable":temp.path().join("publisher.exe")},
        {"role":"client","executable":"client.exe"}
    ]));
    let choice = resolve_with(&target, unavailable).unwrap();
    assert!(matches!(
        choice,
        Association::Stored {
            launch: ManagedLaunch::Publisher(_),
            ..
        }
    ));
    assert_eq!(choice.authority()["state"], "unavailable");
    assert_eq!(choice.authority()["reason"], "steam-unavailable");
    target.launch_entries = None;
    target.executable_hint = Some("client.exe".into());
    assert!(resolve_with(&target, unavailable).is_err());
}

#[test]
fn ordinary_target_ignores_steam_and_invalid_associations_do_not_become_direct() {
    let temp = tempfile::tempdir().unwrap();
    let mut target = fixture(temp.path());
    target.anchor = None;
    let choice = resolve_with(&target, || panic!("ordinary targets need no Steam lookup")).unwrap();
    assert_eq!(choice.authority(), json!({"state":"unassociated"}));
    for anchor in [
        "",
        "steam:",
        "steam:0",
        "steam:42a",
        "epic:42",
        "gog:42",
        "steam:43",
    ] {
        target.anchor = Some(anchor.into());
        assert!(resolve_with(&target, || panic!("invalid association {anchor}")).is_err());
    }
}

#[test]
fn exact_manifest_and_game_installation_must_agree_before_dispatch() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let target = fixture(root);
    let inspect = || resolve_with(&target, || Ok(root.to_owned()));
    fs::write(root.join("steam.exe"), b"fixture").unwrap();
    assert_eq!(inspect().unwrap().reason(), Some("steam-title-missing"));
    manifest(root, 42, "fixture");
    let plan = inspect().unwrap();
    assert_eq!(plan.authority()["state"], "verified");
    assert!(matches!(plan, Association::Steam { .. }));
    let other = root.join("steamapps/common/other");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("client.exe"), b"fixture").unwrap();
    manifest(root, 42, "other");
    assert!(
        inspect().is_err(),
        "a namesake in another install is not a match"
    );
    manifest(root, 43, "fixture");
    assert!(
        inspect().is_err(),
        "the manifest names a different application"
    );
    fs::remove_file(root.join("steam.exe")).unwrap();
    assert!(
        inspect().is_err(),
        "missing Steam cannot resolve a known contradiction"
    );
    manifest(root, 42, "fixture");
    assert_eq!(inspect().unwrap().reason(), Some("steam-client-missing"));
}

#[test]
fn duplicate_manifest_is_ambiguous_and_unreadable_manifest_preserves_the_warning() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let target = fixture(root);
    let second = root.join("second");
    fs::create_dir_all(second.join("steamapps")).unwrap();
    fs::write(
        root.join("steamapps/libraryfolders.vdf"),
        format!(
            r#""libraryfolders" {{ "1" {{ "path" "{}" }} }}"#,
            second.display().to_string().replace('\\', "/")
        ),
    )
    .unwrap();
    manifest(root, 42, "fixture");
    manifest(&second, 42, "fixture");
    assert!(resolve_with(&target, || Ok(root.to_owned())).is_err());
    fs::write(second.join("steamapps/appmanifest_42.acf"), b"invalid").unwrap();
    let mut warnings = Vec::new();
    assert!(super::resolve_with(
        &target,
        || Ok(root.to_owned()),
        |message| warnings.push(message.to_owned())
    )
    .is_err());
    assert!(warnings
        .iter()
        .any(|message| message.contains("appmanifest_42.acf")));
}

#[test]
fn verified_steam_uses_absolute_declarations_without_guessing_a_missing_root() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut target = fixture(root);
    fs::write(root.join("steam.exe"), b"fixture").unwrap();
    manifest(root, 42, "fixture");
    let inspect = |target: &TargetEntry| resolve_with(target, || Ok(root.to_owned()));
    let install = Path::new(target.install_root.as_ref().unwrap()).to_owned();
    target.install_root = None;
    assert!(
        inspect(&target).is_err(),
        "relative client requires a stored root"
    );
    target.launch_entries =
        Some(json!([{"executable":install.join("client.exe"),"role":"client"}]));
    assert!(matches!(inspect(&target), Ok(Association::Steam { .. })));
    target.launch_entries = None;
    target.install_root = Some(install.display().to_string());
    target.executable_hint = Some("client.exe".into());
    assert!(
        inspect(&target).is_err(),
        "a Steam hint is not an exact stored command"
    );
}

#[test]
fn incomplete_or_ambiguous_declarations_never_choose_a_command() {
    let temp = tempfile::tempdir().unwrap();
    let mut target = fixture(temp.path());
    for entries in [
        json!([{"executable":"client.exe","role":"launcher"}]),
        json!([{"executable":"client.exe"},{"executable":"other.exe"}]),
        json!([{"role":"launcher"},{"executable":"client.exe","role":"client"}]),
        json!({"observed_exe":"client.exe","socket_holder":"unresolved"}),
        json!([{"executable":"client.exe","arguments":false}]),
    ] {
        target.launch_entries = Some(entries);
        assert!(resolve_with(&target, || Err(SteamError::NotInstalled)).is_err());
    }
}

#[cfg(windows)]
#[test]
fn reviewed_windows_plans_bind_only_the_chosen_method_and_its_exact_paths() {
    use super::super::prepare_choice;
    use crate::cli::{Cli, Command};
    use clap::Parser;
    use fragcap::targets::CompatibilityLaunchCase as Case;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut target = fixture(root);
    let Some(Command::Capture(mut args)) = Cli::try_parse_from([
        "fragcap",
        "capture",
        "--target",
        "fixture",
        "--launch",
        "--out",
        "capture.fcapng",
    ])
    .unwrap()
    .command
    else {
        panic!("expected capture")
    };
    args.local_db = Some(root.join("local.db"));
    args.catalog_db = Some(root.join("catalog.db"));
    let plan = |target: &TargetEntry, case| {
        let choice = resolve_with(target, || Ok(root.to_owned()))?;
        let mut prepared = prepare_choice(&args, target, choice, case, true)?;
        prepared.prepare_shutdown_scope(target)?;
        Ok::<_, CliError>(prepared.authorization_authority())
    };
    manifest(root, 42, "fixture");
    let direct = plan(&target, Case::DirectExeCold).unwrap();
    assert_eq!(direct["association"]["reason"], "steam-client-missing");
    assert_eq!(direct["managed_launch"]["kind"], "direct");
    assert_eq!(direct["shutdown_scope"].as_array().unwrap().len(), 1);
    fs::write(root.join("steam.exe"), b"fixture").unwrap();
    assert!(plan(&target, Case::DirectExeCold).is_err());
    let steam = plan(&target, Case::SteamProtocolCold).unwrap();
    assert_eq!(steam["managed_launch"]["kind"], "platform");
    assert_eq!(steam["managed_launch"]["application_id"], "42");
    assert_eq!(
        steam["managed_launch"]["direct_alternate"]["root"]["executable"],
        direct["managed_launch"]["root"]["executable"]
    );
    assert_eq!(steam["shutdown_scope"].as_array().unwrap().len(), 2);

    fs::remove_file(root.join("steam.exe")).unwrap();
    fs::write(root.join("launcher.exe"), b"fixture").unwrap();
    target.launch_entries = Some(json!([
        {"role":"launcher","executable":root.join("launcher.exe")},
        {"role":"client","executable":"client.exe"}
    ]));
    let publisher = plan(&target, Case::PublisherLauncherCold).unwrap();
    assert_eq!(publisher["managed_launch"]["kind"], "publisher");
    assert_eq!(publisher["shutdown_scope"].as_array().unwrap().len(), 2);
    assert_eq!(publisher["shutdown_scope"][1], direct["shutdown_scope"][0]);
    assert!(!args.local_db.unwrap().exists());
    assert!(!args.catalog_db.unwrap().exists());
}
