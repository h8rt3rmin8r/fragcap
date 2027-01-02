// SPDX-License-Identifier: Apache-2.0

//! Decide which configured command can be reviewed before Deep Capture starts.
//! A title identifier or a discovery hint alone supplies no executable.

use super::{json, CliError, TargetEntry, Value};
use fragcap::managed_launch::{prepare_managed_launch, ManagedLaunch};
use fragcap::steam::{self, SteamError};
use fragcap::targets::identifier;
use std::path::{Component, Path, PathBuf};

pub(crate) enum Association {
    Steam {
        executable: PathBuf,
        launch: ManagedLaunch,
        install_dir: PathBuf,
        app_id: String,
    },
    Stored {
        launch: ManagedLaunch,
        reason: Option<&'static str>,
    },
}

impl Association {
    pub(crate) fn terminal_path(&self) -> &Path {
        match self {
            Self::Steam { launch, .. } | Self::Stored { launch, .. } => terminal_path(launch),
        }
    }

    pub(crate) fn reason(&self) -> Option<&'static str> {
        match self {
            Self::Steam { .. } => None,
            Self::Stored { reason, .. } => *reason,
        }
    }

    pub(super) fn authority(&self) -> Value {
        match self {
            Self::Steam { install_dir, .. } => {
                json!({"state":"verified","install_dir":install_dir})
            }
            Self::Stored { reason: None, .. } => json!({"state":"unassociated"}),
            Self::Stored {
                reason: Some(reason),
                ..
            } => {
                let state = if *reason == "steam-title-missing" {
                    "stale"
                } else {
                    "unavailable"
                };
                json!({"state":state,"reason":reason})
            }
        }
    }
}

pub(crate) fn resolve_association(target: &TargetEntry) -> Result<Association, CliError> {
    resolve_with(target, steam::installation_root, |_| {})
}

pub(super) fn resolve_with(
    target: &TargetEntry,
    steam_root: impl FnOnce() -> Result<PathBuf, SteamError>,
    mut warn: impl FnMut(&str),
) -> Result<Association, CliError> {
    let Some(anchor) = target.anchor.as_deref() else {
        return stored(target, None);
    };
    let anchor = identifier::canonicalize_anchor(anchor);
    let app_id = anchor
        .strip_prefix("steam:")
        .ok_or_else(|| CliError::usage("unsupported platform association for this target"))?;
    let id = app_id
        .parse::<u32>()
        .ok()
        .filter(|id| *id > 0 && id.to_string() == app_id)
        .ok_or_else(|| CliError::usage("invalid Steam application identifier"))?;
    if identifier::anchored_id(&anchor) != target.stable_id {
        return Err(CliError::usage(
            "Steam association conflicts with the stored target identity",
        ));
    }
    let root = match steam_root() {
        Ok(root) => root,
        Err(SteamError::NotInstalled) => return stored(target, Some("steam-unavailable")),
        Err(error) => {
            return Err(CliError::usage(format!(
                "cannot verify Steam installation: {error}"
            )))
        }
    };
    if !root.is_absolute() {
        return Err(CliError::usage("Steam installation root is not absolute"));
    }
    let selected = steam::discover_app_in(&root, id)
        .map_err(|error| CliError::usage(format!("cannot verify Steam app {id}: {error}")))?;
    for warning in &selected.warnings {
        warn(warning);
    }
    if selected.malformed_manifests != 0 {
        return Err(CliError::usage(format!(
            "Steam app {id} has an unreadable or inconsistent manifest"
        )));
    }
    let client = root.join("steam.exe");
    let missing = !client
        .try_exists()
        .map_err(|error| CliError::usage(format!("cannot verify Steam executable: {error}")))?;
    let title = match selected.titles.as_slice() {
        [] if missing => return stored(target, Some("steam-client-missing")),
        [] => return stored(target, Some("steam-title-missing")),
        [title] => title,
        _ => {
            return Err(CliError::usage(format!(
                "multiple Steam installs claim app {id}"
            )))
        }
    };
    if title.installdir.is_empty()
        || Path::new(&title.installdir)
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(CliError::usage(format!(
            "Steam app {id} has an invalid install directory"
        )));
    }
    let install_dir = canonical_directory(&title.install_dir)?;
    let launch = verified_launch(target)?;
    if let Some(stored_dir) = &target.install_root {
        if canonical_directory(Path::new(stored_dir))? != install_dir {
            return Err(CliError::usage(format!(
                "Steam app {id} installation differs from the stored install root"
            )));
        }
    }
    if !terminal_path(&launch).starts_with(&install_dir) {
        return Err(CliError::usage(format!(
            "the configured game is outside Steam app {id}'s installation"
        )));
    }
    if missing {
        return Ok(Association::Stored {
            launch,
            reason: Some("steam-client-missing"),
        });
    }
    let executable = client
        .canonicalize()
        .map_err(|error| CliError::usage(format!("cannot verify Steam executable: {error}")))?;
    if !executable.is_file() || !executable.starts_with(canonical_directory(&root)?) {
        return Err(CliError::usage(
            "the Steam executable does not belong to its installation",
        ));
    }
    Ok(Association::Steam {
        executable,
        launch,
        install_dir,
        app_id: app_id.into(),
    })
}

fn canonical_directory(path: &Path) -> Result<PathBuf, CliError> {
    if !path.is_absolute() || !path.is_dir() {
        return Err(CliError::usage(format!(
            "missing or invalid installation directory {}",
            path.display()
        )));
    }
    path.canonicalize().map_err(|error| {
        CliError::usage(format!(
            "cannot verify installation directory {}: {error}",
            path.display()
        ))
    })
}

pub(super) fn terminal_path(launch: &ManagedLaunch) -> &Path {
    match launch {
        ManagedLaunch::Direct(client) => client.executable(),
        ManagedLaunch::Publisher(chain) => chain
            .stages()
            .last()
            .expect("validated publisher stages")
            .executable(),
        _ => unreachable!("a stored launch is a direct executable or publisher chain"),
    }
}

fn stored(target: &TargetEntry, reason: Option<&'static str>) -> Result<Association, CliError> {
    let launch = verified_launch(target).map_err(|error| match reason {
        Some(reason) => CliError::usage(format!(
            "{reason}: no independently verified launch is available: {}",
            error.message()
        )),
        None => error,
    })?;
    Ok(Association::Stored { launch, reason })
}

fn verified_launch(target: &TargetEntry) -> Result<ManagedLaunch, CliError> {
    // The discovery reader intentionally skips malformed entries. In a reviewed
    // launch, dropping a malformed stage could turn a chain into a direct start.
    let entries = target
        .launch_entries
        .as_ref()
        .and_then(Value::as_array)
        .ok_or_else(|| CliError::usage("no resolved Windows launch steps are stored"))?;
    for entry in entries {
        if entry["os"]
            .as_str()
            .is_some_and(|os| !os.eq_ignore_ascii_case("windows"))
        {
            continue;
        }
        if entry["executable"].as_str().is_none_or(str::is_empty)
            || ["role", "arguments", "os"].iter().any(|field| {
                entry
                    .get(*field)
                    .is_some_and(|value| !value.is_null() && !value.is_string())
            })
        {
            return Err(CliError::usage("malformed stored launch step"));
        }
    }
    let launch =
        prepare_managed_launch(target).map_err(|error| CliError::usage(error.to_string()))?;
    if let Some(root) = &target.install_root {
        let root = canonical_directory(Path::new(root))?;
        if !terminal_path(&launch).starts_with(&root) {
            return Err(CliError::usage(
                "the configured game is outside the stored install root",
            ));
        }
    }
    Ok(launch)
}

#[cfg(test)]
mod tests;
