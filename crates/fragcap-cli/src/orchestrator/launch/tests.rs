// SPDX-License-Identifier: Apache-2.0

use super::*;
use fragcap::managed_launch::{DirectExecutableLaunch, PlatformClientLaunch, PlatformDispatch};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

fn executable(directory: &Path, image: &str) -> PathBuf {
    std::fs::create_dir_all(directory).unwrap();
    let path = directory.join(image);
    let source = std::env::current_exe().unwrap();
    if std::fs::hard_link(&source, &path).is_err() {
        std::fs::copy(source, &path).unwrap();
    }
    path.canonicalize().unwrap()
}

struct Fixture(Child);

impl Fixture {
    fn start(path: &Path) -> Self {
        Self(
            Command::new(path)
                .args(["--ignored", "orchestrator_handoff_child_waits"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .unwrap(),
        )
    }

    fn identity(&self) -> ProcessIdentity {
        ProcessIdentity::observe(self.0.id()).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.0.kill();
        self.0.wait().expect("join controlled launch fixture");
    }
}

fn platform(path: &Path) -> PlatformClientLaunch {
    PlatformClientLaunch::new(
        "steam",
        DirectExecutableLaunch::new(path.into(), path.parent().unwrap().into(), Vec::new())
            .unwrap(),
        PlatformDispatch::SteamApp {
            application_id: "42".into(),
        },
    )
    .unwrap()
}

#[test]
fn warm_root_cannot_dispatch_if_a_second_generation_appears_after_review() {
    let dir = tempfile::tempdir().unwrap();
    let root = executable(dir.path(), "fixture-platform.exe");
    let warm = Fixture::start(&root);
    let id = warm.identity();
    let plan = platform(&root)
        .with_existing_root(id.pid, id.created_unix_nanos())
        .unwrap();
    super::super::verify_existing_platform_root(&plan).unwrap();
    let _second = Fixture::start(&root);
    assert!(super::super::verify_existing_platform_root(&plan).is_err());
    assert!(!id.exited().unwrap());
}

#[test]
fn exact_game_blocks_another_launch_but_unrelated_namesakes_do_not() {
    let dir = tempfile::tempdir().unwrap();
    let game = executable(&dir.path().join("game"), "fixture-game.exe");
    let other = executable(&dir.path().join("other"), "fixture-game.exe");
    let unrelated = Fixture::start(&other);
    verify_launch_absence(&[&game]).unwrap();
    let owned = Fixture::start(&game);
    assert!(verify_launch_absence(&[&game]).is_err());
    assert_eq!(
        running_launch_paths(&[&other, &game]).unwrap(),
        [true, true]
    );
    assert_eq!(
        exact_launch_instances(&game).unwrap(),
        [(owned.0.id(), owned.identity().created_unix_nanos())]
    );
    assert!(!unrelated.identity().exited().unwrap());
}

#[test]
fn existing_platform_is_rechecked_by_generation_before_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let root = executable(dir.path(), "fixture-generation.exe");
    let warm = Fixture::start(&root);
    let identity = warm.identity();
    let plan = platform(&root)
        .with_existing_root(identity.pid, identity.created_unix_nanos())
        .unwrap();
    super::super::verify_existing_platform_root(&plan).unwrap();
    let changed = plan
        .with_existing_root(identity.pid, identity.created_unix_nanos() + 1)
        .unwrap();
    assert!(super::super::verify_existing_platform_root(&changed).is_err());
}

fn target(game: &Path, publisher: Option<&Path>) -> fragcap::targets::TargetEntry {
    use fragcap::targets::{ClassificationSource, TargetClassification, TargetEntry};
    let mut entries = Vec::new();
    if let Some(path) = publisher {
        entries.push(serde_json::json!({"role":"launcher", "executable":path}));
    }
    entries.push(serde_json::json!({"role":"client", "executable":game,
        "arguments":"--ignored orchestrator_launch_client_fixture"}));
    TargetEntry {
        id: Some(1),
        stable_id: 1,
        handle: "fixture".into(),
        name: "Fixture".into(),
        classification: TargetClassification::Game,
        classification_source: ClassificationSource::User,
        fidelity: fragcap::profile::FidelityTier::Authored,
        provenance: None,
        anchor: Some("steam:42".into()),
        launch_entries: Some(entries.into()),
        install_root: Some(game.parent().unwrap().display().to_string()),
        evidence: None,
        detection_scan: None,
        folder_name: None,
        executable_hint: None,
    }
}

#[test]
fn reviewed_direct_and_publisher_launch_recheck_each_exact_path() {
    let dir = tempfile::tempdir().unwrap();
    let game = executable(dir.path(), "fixture-handoff-game.exe");
    let launcher = executable(dir.path(), "fixture-publisher.exe");
    let direct = fragcap::managed_launch::prepare_managed_launch(&target(&game, None)).unwrap();
    let publisher =
        fragcap::managed_launch::prepare_managed_launch(&target(&game, Some(&launcher))).unwrap();
    before_start(&direct).unwrap();
    before_start(&publisher).unwrap();
    let running = Fixture::start(&game);
    assert!(
        execute(&direct, true, || panic!("must not start"))
            .unwrap_err()
            .0
            == "launch-identity-changed"
    );
    assert!(
        execute(&publisher, true, || panic!("must not start"))
            .unwrap_err()
            .0
            == "launch-identity-changed"
    );
    drop(running);
    let _launcher = Fixture::start(&launcher);
    before_start(&direct).unwrap();
    assert!(
        execute(&publisher, true, || panic!("must not start"))
            .unwrap_err()
            .0
            == "launch-identity-changed"
    );
}

#[test]
fn warm_dispatch_rechecks_game_and_platform_and_never_retries_a_failed_send() {
    use fragcap::deep_capture::DispatchOutcome;
    let dir = tempfile::tempdir().unwrap();
    let root = executable(dir.path(), "fixture-warm.exe");
    let game = executable(dir.path(), "fixture-after-review.exe");
    let other = executable(&dir.path().join("other"), "fixture-after-review.exe");
    let warm = Fixture::start(&root);
    let identity = warm.identity();
    let _unrelated = Fixture::start(&other);
    let plan = platform(&root)
        .with_target_stages(&target(&game, None))
        .unwrap()
        .with_existing_root(identity.pid, identity.created_unix_nanos())
        .unwrap();
    let request = ManagedLaunch::Platform(plan.clone());
    let receipt = execute(&request, false, || {}).unwrap();
    let existing = receipt.identity().unwrap();
    assert_eq!(
        existing.request_graceful_close().unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert_eq!(
        existing.force_close().unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert!(!existing.exited().unwrap());
    let running = Fixture::start(&game);
    let refused = dispatch(&plan, receipt.identity(), |_| {
        panic!("game appeared before dispatch")
    });
    assert_eq!(refused.unwrap_err().0, DispatchOutcome::Withheld);
    drop(running);
    let mut gate = super::super::PlatformDispatchGate::default();
    gate.arm(receipt.process_id());
    let mut attempts = 0;
    for _ in 0..2 {
        if gate.observe(&[(identity.pid, Some("platform".into()), None)]) {
            let result = dispatch(&plan, receipt.identity(), |prepared| {
                attempts += 1;
                assert_eq!(prepared, &plan);
                Err(LaunchError::Dispatch {
                    executable: root.clone(),
                    source: std::io::ErrorKind::TimedOut.into(),
                })
            });
            assert_eq!(result.unwrap_err().0, DispatchOutcome::Failed);
        }
    }
    assert_eq!(attempts, 1);
    assert!(!identity.exited().unwrap());
    drop(warm);
    let _replacement = Fixture::start(&root);
    let result = dispatch(&plan, receipt.identity(), |_| {
        panic!("must not trust replacement")
    });
    assert_eq!(result.unwrap_err().0, DispatchOutcome::Withheld);
}

#[test]
#[ignore = "started by exact prelaunch tests in its private fixture directory"]
fn orchestrator_launch_client_fixture() {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !Path::new("release").exists() && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

struct Issued(LaunchReceipt);

impl Drop for Issued {
    fn drop(&mut self) {
        let id = self.0.identity().expect("exact created fixture");
        std::fs::write(id.path.with_file_name("release"), []).unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(12);
        while !id.exited().unwrap() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(id.exited().unwrap());
    }
}

fn cold_plan(path: &Path, game: &Path, fail_creation: bool) -> PlatformClientLaunch {
    // A NUL in the test argv provably fails process creation in std::process.
    // It cannot simulate uncertain delivery or leave a child behind.
    let arguments = if fail_creation {
        vec!["invalid\0argv".into()]
    } else {
        vec![
            "--ignored".into(),
            "orchestrator_launch_client_fixture".into(),
        ]
    };
    let target = target(game, None);
    PlatformClientLaunch::new(
        "steam",
        DirectExecutableLaunch::new(path.into(), path.parent().unwrap().into(), arguments).unwrap(),
        PlatformDispatch::SteamApp {
            application_id: "42".into(),
        },
    )
    .unwrap()
    .with_target_stages(&target)
    .unwrap()
    .with_direct_alternate(&target)
    .unwrap()
}

#[test]
fn cold_root_dispatch_requires_its_own_live_generation() {
    use fragcap::deep_capture::DispatchOutcome;
    let dir = tempfile::tempdir().unwrap();
    let platform = executable(dir.path(), "fixture-cold.exe");
    let game = executable(dir.path(), "fixture-cold-game.exe");
    let plan = cold_plan(&platform, &game, false);
    let root = Issued(execute(&ManagedLaunch::Platform(plan.clone()), true, || {}).unwrap());
    assert!(!root.0.fallback_used());
    let mut issued = false;
    dispatch(&plan, root.0.identity(), |prepared| {
        assert_eq!(prepared, &plan);
        issued = true;
        Ok(())
    })
    .unwrap();
    assert!(issued);
    let absent = dispatch(&plan, None, |_| panic!("missing proof"));
    assert_eq!(absent.unwrap_err().0, DispatchOutcome::Withheld);
    let _duplicate = Fixture::start(&platform);
    let changed = dispatch(&plan, root.0.identity(), |_| panic!("ambiguous proof"));
    assert_eq!(changed.unwrap_err().0, DispatchOutcome::Withheld);
}

#[test]
fn only_proven_creation_failure_can_use_the_single_reviewed_alternate() {
    let dir = tempfile::tempdir().unwrap();
    let platform = executable(dir.path(), "fixture-unavailable.exe");
    let game = executable(dir.path(), "fixture-alternate.exe");
    let plan = cold_plan(&platform, &game, true);
    let failed = || LaunchError::Direct {
        executable: platform.clone(),
        source: std::io::ErrorKind::PermissionDenied.into(),
    };
    assert!(after_failure(&plan, LaunchError::PlatformChanged, true).is_err());
    assert!(after_failure(
        &plan,
        LaunchError::Dispatch {
            executable: platform.clone(),
            source: std::io::ErrorKind::TimedOut.into(),
        },
        true
    )
    .is_err());
    let mut attempted = false;
    let alternate = Issued(
        execute(&ManagedLaunch::Platform(plan.clone()), true, || {
            attempted = true
        })
        .unwrap(),
    );
    assert!(attempted);
    assert!(alternate.0.fallback_used());
    assert!(alternate.0.first_failure().is_some());
    let identity = alternate.0.identity().unwrap();
    assert_eq!(identity.path, game);
    let (code, detail) = after_failure(&plan, failed(), true).unwrap_err();
    assert_eq!(code, "direct-alternate-withheld");
    let refusal = detail.to_string();
    assert!(refusal.contains("alternate withheld") && refusal.contains("final game"));
    assert_eq!(
        exact_launch_instances(&game).unwrap(),
        [(identity.pid, identity.created_unix_nanos())]
    );
}
