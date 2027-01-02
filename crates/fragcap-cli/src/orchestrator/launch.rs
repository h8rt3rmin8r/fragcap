// SPDX-License-Identifier: Apache-2.0

//! Snapshot only the reviewed launch paths. An image name narrows the query,
//! but cannot prove that an instance is the one the operator reviewed.

use crate::exit::CliError;
use std::path::Path;

#[cfg(all(windows, any(test, feature = "etw")))]
use fragcap::managed_launch::{LaunchError, LaunchReceipt};
use fragcap::managed_launch::{ManagedLaunch, PlatformClientLaunch, PlatformRootMode};
#[cfg(windows)]
use fragcap::managed_shutdown::ProcessIdentity;

type Generation = (u32, i128);

/// A single enumeration for all roles prevents combining contradictory snapshots.
#[cfg(windows)]
fn instances(paths: &[&Path], reviewed: bool) -> Result<Vec<Vec<Generation>>, CliError> {
    let expected = paths
        .iter()
        .map(|path| {
            let canonical = path.canonicalize().map_err(|error| {
                CliError::usage(format!(
                    "cannot resolve launch executable {}: {error}",
                    path.display()
                ))
            })?;
            // Plans already contain canonical paths. A newly redirected
            // directory must not silently replace a reviewed executable.
            if reviewed && !path.as_os_str().eq_ignore_ascii_case(canonical.as_os_str()) {
                return Err(CliError::failure(
                    "reviewed launch executable now resolves to a different path",
                ));
            }
            let name = canonical
                .file_name()
                .ok_or_else(|| CliError::usage("launch executable has no file name"))?
                .to_string_lossy()
                .into_owned();
            Ok((canonical, name))
        })
        .collect::<Result<Vec<_>, CliError>>()?;
    let mut matches = vec![Vec::new(); paths.len()];
    let current = ProcessIdentity::current().map_err(|error| {
        CliError::failure(format!("cannot verify current process account: {error}"))
    })?;
    for (pid, image) in crate::commands::deep_capture::process_entries_snapshot()? {
        if !expected
            .iter()
            .any(|(_, name)| image.eq_ignore_ascii_case(name))
        {
            continue;
        }
        let unavailable = |error| {
            CliError::failure(format!(
                "cannot verify running {image} candidate {pid} by exact path and generation: {error}"
            ))
        };
        let identity = ProcessIdentity::observe(pid).map_err(unavailable)?;
        if !identity.same_user_session(&current) || identity.exited().map_err(unavailable)? {
            continue;
        }
        for ((path, _), found) in expected.iter().zip(&mut matches) {
            if path
                .as_os_str()
                .eq_ignore_ascii_case(identity.path.as_os_str())
            {
                found.push((pid, identity.created_unix_nanos()));
            }
        }
    }
    Ok(matches)
}

#[cfg(not(windows))]
fn instances(_paths: &[&Path], _reviewed: bool) -> Result<Vec<Vec<Generation>>, CliError> {
    Err(CliError::usage(
        "managed launch verification requires Windows",
    ))
}

pub(crate) fn exact_launch_instances(path: &Path) -> Result<Vec<Generation>, CliError> {
    Ok(instances(&[path], false)?.pop().expect("one path queried"))
}

pub(crate) fn running_launch_paths(paths: &[&Path]) -> Result<Vec<bool>, CliError> {
    Ok(instances(paths, false)?
        .iter()
        .map(|found| !found.is_empty())
        .collect())
}

fn verify_launch_absence(paths: &[&Path]) -> Result<(), CliError> {
    for (path, found) in paths.iter().zip(instances(paths, true)?) {
        if !found.is_empty() {
            return Err(CliError::failure(format!(
                "reviewed game or launcher is already running: {}",
                path.display()
            )));
        }
    }
    Ok(())
}

/// The cold root must still be absent before creation or fallback. After
/// creation (or for a warm association), require exactly its pinned generation.
/// In all three cases an existing game or publisher blocks another launch.
fn verify_platform(
    platform: &PlatformClientLaunch,
    root: Option<Generation>,
) -> Result<(), CliError> {
    if !platform.stages().iter().any(|stage| stage.is_terminal()) {
        return Err(CliError::failure(
            "cannot verify final game identity before platform launch",
        ));
    }
    let paths: Vec<_> = std::iter::once(platform.root().executable())
        .chain(platform.stages().iter().map(|stage| stage.executable()))
        .collect();
    let current = instances(&paths, true)?;
    if current[0] != root.as_slice() {
        return Err(CliError::failure(
            "platform process appeared, changed, exited or became ambiguous",
        ));
    }
    for (stage, found) in platform.stages().iter().zip(&current[1..]) {
        if !found.is_empty() {
            let role = if stage.is_terminal() {
                "final game"
            } else {
                "publisher"
            };
            return Err(CliError::failure(format!(
                "{role} is already running before title dispatch"
            )));
        }
    }
    Ok(())
}

pub(crate) fn before_start(request: &ManagedLaunch) -> Result<(), CliError> {
    match request {
        ManagedLaunch::Direct(game) => verify_launch_absence(&[game.executable()]),
        ManagedLaunch::Publisher(publisher) => {
            let paths: Vec<_> = publisher
                .stages()
                .iter()
                .map(|stage| stage.executable())
                .collect();
            verify_launch_absence(&paths)
        }
        ManagedLaunch::Platform(platform) => {
            let root = match platform.root_mode() {
                PlatformRootMode::Created => None,
                PlatformRootMode::Existing { pid, created_ns } => Some((pid, created_ns)),
            };
            verify_platform(platform, root)
        }
        ManagedLaunch::Steam(_) => Err(CliError::failure(
            "managed game launch requires a reviewed platform root",
        )),
    }
}

/// Only CreateProcess failing on the reviewed cold platform executable proves
/// that a root was never created. No title-dispatch failure enters this path.
#[cfg(all(windows, any(test, feature = "etw")))]
fn after_failure(
    platform: &PlatformClientLaunch,
    failure: LaunchError,
    retain: bool,
) -> Result<LaunchReceipt, (&'static str, CliError)> {
    if !matches!(platform.root_mode(), PlatformRootMode::Created)
        || platform.direct_alternate().is_none()
        || !matches!(&failure, LaunchError::Direct { executable, .. } if executable == platform.root().executable())
    {
        let code = if matches!(platform.root_mode(), PlatformRootMode::Existing { .. }) {
            "launch-identity-changed"
        } else {
            "associated-root-create-failed"
        };
        return Err((code, CliError::failure(failure.to_string())));
    }
    verify_platform(platform, None).map_err(|reason| {
        (
            "direct-alternate-withheld",
            CliError::failure(format!("{failure}. Direct alternate withheld: {reason}")),
        )
    })?;
    platform
        .execute_direct_alternate(retain, &failure.to_string())
        .map_err(|error| {
            (
                "direct-alternate-create-failed",
                CliError::failure(format!("{failure}. Direct alternate failed: {error}")),
            )
        })
}

#[cfg(all(windows, any(test, feature = "etw")))]
pub(super) fn execute(
    request: &ManagedLaunch,
    retain: bool,
    on_attempt: impl FnOnce(),
) -> Result<LaunchReceipt, (&'static str, CliError)> {
    // Passive Capture may deliberately attach to a running game. Only Deep
    // Capture prepares a platform root or retains a managed shutdown identity.
    if retain || matches!(request, ManagedLaunch::Platform(_)) {
        before_start(request).map_err(|error| ("launch-identity-changed", error))?;
    }
    on_attempt();
    match request.execute_with_shutdown_receipt(retain) {
        Ok(receipt) => Ok(receipt),
        Err(failure) => match request {
            ManagedLaunch::Platform(platform) => after_failure(platform, failure, retain),
            _ => {
                let code = match request {
                    ManagedLaunch::Direct(_) => "direct-client-create-failed",
                    ManagedLaunch::Publisher(_) => "publisher-create-failed",
                    _ => "launch-failed",
                };
                Err((code, CliError::failure(failure.to_string())))
            }
        },
    }
}

#[cfg(all(windows, any(test, feature = "etw")))]
pub(super) fn dispatch(
    platform: &PlatformClientLaunch,
    identity: Option<&ProcessIdentity>,
    send: impl FnOnce(&PlatformClientLaunch) -> Result<(), LaunchError>,
) -> Result<(), (fragcap::deep_capture::DispatchOutcome, CliError)> {
    use fragcap::deep_capture::DispatchOutcome;
    let withheld = |reason| (DispatchOutcome::Withheld, reason);
    let root = identity.ok_or_else(|| {
        withheld(CliError::failure(
            "platform process generation is unavailable",
        ))
    })?;
    let generation = (root.pid, root.created_unix_nanos());
    if let PlatformRootMode::Existing { pid, created_ns } = platform.root_mode() {
        if generation != (pid, created_ns) {
            return Err(withheld(CliError::failure(
                "platform receipt no longer matches the reviewed identity",
            )));
        }
    }
    verify_platform(platform, Some(generation)).map_err(withheld)?;
    if root.exited().unwrap_or(true) {
        return Err(withheld(CliError::failure(
            "platform process exited or is unavailable",
        )));
    }
    send(platform).map_err(|error| {
        (
            DispatchOutcome::Failed,
            CliError::failure(error.to_string()),
        )
    })
}

#[cfg(all(test, windows))]
mod tests;
