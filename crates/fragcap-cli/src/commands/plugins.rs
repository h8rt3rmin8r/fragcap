// SPDX-License-Identifier: Apache-2.0

//! One separately installed local plugin package and its external host.
//!
//! The package and Python host remain separate from Fragcap's crate graph. This
//! command owns only a declared package copy, local configuration, and the
//! host's process lifetime; it does not interpret game traffic or target memory.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::cli::{PluginsArgs, PluginsCommand};
use crate::commands::plugin_runtime::{self, HostRunRequest};
use crate::commands::result::{write_json, ResultMode};
use crate::exit::{CliError, Exit};
use crate::paths;

const MAX_DESCRIPTOR: u64 = 65_536;
const MAX_PLUGIN_CONFIG: u64 = 4 * 1024 * 1024;
const MAX_HOST_OUTPUT: usize = 65_536;
const HOST_COMMAND_TIMEOUT: Duration = Duration::from_secs(35);
const HOST_PREPARE_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
struct Installed {
    id: String,
    package: PathBuf,
    host_python: PathBuf,
    host_config: PathBuf,
    lock: PathBuf,
    output_root: PathBuf,
    control_dir: PathBuf,
}

fn installation_root() -> Result<PathBuf, CliError> {
    paths::plugin_install_root().ok_or_else(|| {
        CliError::failure(
            "plugin_store_unavailable: current-user storage root could not be resolved",
        )
    })
}

fn local_root() -> Result<PathBuf, CliError> {
    paths::plugin_local_root().ok_or_else(|| {
        CliError::failure("plugin_store_unavailable: current-user local root could not be resolved")
    })
}

fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id != "."
        && id != ".."
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && safe_relative(id).is_ok()
}

fn safe_relative(raw: &str) -> Result<PathBuf, CliError> {
    if raw.is_empty() || raw.contains('\\') || raw.contains(':') || raw.starts_with('/') {
        return Err(CliError::usage("plugin_package_path_invalid"));
    }
    let path = Path::new(raw);
    if path
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
        || raw.split('/').any(|part| {
            let stem = part
                .split('.')
                .next()
                .unwrap_or_default()
                .to_ascii_uppercase();
            part.is_empty()
                || part == "."
                || part == ".."
                || part.ends_with(['.', ' '])
                || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                || (stem.len() == 4
                    && (stem.starts_with("COM") || stem.starts_with("LPT"))
                    && stem.as_bytes()[3].is_ascii_digit()
                    && stem.as_bytes()[3] != b'0')
        })
    {
        return Err(CliError::usage("plugin_package_path_invalid"));
    }
    Ok(path.to_path_buf())
}

fn checked_file(path: &Path, label: &str) -> Result<PathBuf, CliError> {
    if !path.is_absolute() {
        return Err(CliError::usage(format!("{label}_path_not_absolute")));
    }
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| CliError::usage(format!("{label}_unavailable: {error}")))?;
    if !metadata.is_file() || reparse_point(&metadata) {
        return Err(CliError::usage(format!("{label}_not_regular_file")));
    }
    path.canonicalize()
        .map_err(|error| CliError::usage(format!("{label}_unavailable: {error}")))
}

fn checked_dir(path: &Path, label: &str) -> Result<PathBuf, CliError> {
    if !path.is_absolute() {
        return Err(CliError::usage(format!("{label}_path_not_absolute")));
    }
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| CliError::usage(format!("{label}_unavailable: {error}")))?;
    if !metadata.is_dir() || reparse_point(&metadata) {
        return Err(CliError::usage(format!("{label}_not_directory")));
    }
    path.canonicalize()
        .map_err(|error| CliError::usage(format!("{label}_unavailable: {error}")))
}

fn reparse_point(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn create_store_root(path: &Path, kind: &str) -> Result<(), CliError> {
    let creation = fs::create_dir_all(path);
    // Two installers may create the same fresh ancestor concurrently.
    // Windows can report AccessDenied to the loser even after the winner has
    // finished. Validate the exact resulting directory on both paths: an
    // existing reparse point or inaccessible root must never receive a claim.
    let ready = fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.is_dir() && !reparse_point(&metadata))
        && fs::read_dir(path).is_ok();
    if ready {
        Ok(())
    } else if let Err(error) = creation {
        Err(CliError::failure(format!(
            "plugin_{kind}_store_create_failed: {error}"
        )))
    } else {
        Err(CliError::failure(format!("plugin_{kind}_store_invalid")))
    }
}

fn declared_files(root: &Path) -> Result<Vec<PathBuf>, CliError> {
    let descriptor = root.join("package.json");
    let mut raw = Vec::new();
    File::open(&descriptor)
        .map_err(|error| CliError::usage(format!("plugin_descriptor_unavailable: {error}")))?
        .take(MAX_DESCRIPTOR + 1)
        .read_to_end(&mut raw)
        .map_err(|error| CliError::usage(format!("plugin_descriptor_unavailable: {error}")))?;
    if raw.len() as u64 > MAX_DESCRIPTOR {
        return Err(CliError::usage("plugin_descriptor_oversized"));
    }
    let value: Value =
        serde_json::from_slice(&raw).map_err(|_| CliError::usage("plugin_descriptor_invalid"))?;
    let manifest = value
        .get("runtime_manifest")
        .and_then(Value::as_str)
        .ok_or_else(|| CliError::usage("plugin_descriptor_invalid"))?;
    let resources = value
        .get("resources")
        .and_then(Value::as_array)
        .ok_or_else(|| CliError::usage("plugin_descriptor_invalid"))?;
    if resources.is_empty() || resources.len() > 512 {
        return Err(CliError::usage("plugin_descriptor_invalid"));
    }
    let mut files = vec![PathBuf::from("package.json"), safe_relative(manifest)?];
    for resource in resources {
        files.push(safe_relative(
            resource
                .as_str()
                .ok_or_else(|| CliError::usage("plugin_descriptor_invalid"))?,
        )?);
    }
    files.sort();
    files.dedup();
    if files.len() != resources.len() + 2 {
        return Err(CliError::usage("plugin_descriptor_duplicate_file"));
    }
    Ok(files)
}

fn copy_declared_file(source_root: &Path, stage: &Path, relative: &Path) -> Result<(), CliError> {
    let source = source_root.join(relative);
    let canonical = checked_file(&source, "plugin_resource")?;
    if !canonical.starts_with(source_root) {
        return Err(CliError::usage("plugin_resource_escape"));
    }
    let dest = stage.join(relative);
    let parent = dest
        .parent()
        .ok_or_else(|| CliError::failure("plugin_install_path_invalid"))?;
    fs::create_dir_all(parent)
        .map_err(|error| CliError::failure(format!("plugin_install_create_failed: {error}")))?;
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&dest)
        .map_err(|error| CliError::failure(format!("plugin_install_copy_failed: {error}")))?;
    let mut input = File::open(&canonical)
        .map_err(|error| CliError::failure(format!("plugin_install_copy_failed: {error}")))?;
    std::io::copy(&mut input, &mut out)
        .map_err(|error| CliError::failure(format!("plugin_install_copy_failed: {error}")))?;
    out.sync_all()
        .map_err(|error| CliError::failure(format!("plugin_install_sync_failed: {error}")))
}

fn file_digest(path: &Path) -> Result<blake3::Hash, CliError> {
    let mut input = File::open(path)
        .map_err(|error| CliError::failure(format!("plugin_resource_unreadable: {error}")))?;
    let mut hasher = blake3::Hasher::new();
    let mut block = [0_u8; 65536];
    loop {
        let count = input
            .read(&mut block)
            .map_err(|error| CliError::failure(format!("plugin_resource_unreadable: {error}")))?;
        if count == 0 {
            break;
        }
        hasher.update(&block[..count]);
    }
    Ok(hasher.finalize())
}

fn stable_host_reason(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 64
        && code.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && code
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn host_command(python: &Path, args: &[&str], timeout: Duration) -> Result<Value, CliError> {
    let arguments: Vec<OsString> = ["-I", "-m", "fragcap_plugins.host"]
        .into_iter()
        .chain(args.iter().copied())
        .map(OsString::from)
        .collect();
    let mut host = plugin_runtime::spawn_gated_host(python, &arguments, false)
        .map_err(|error| CliError::failure(format!("plugin_host_unavailable: {}", error.code)))?;
    let stdout = host
        .child
        .stdout
        .take()
        .ok_or_else(|| CliError::failure("plugin_host_stdout_unavailable"))?;
    let stderr = host
        .child
        .stderr
        .take()
        .ok_or_else(|| CliError::failure("plugin_host_stderr_unavailable"))?;
    let (out_tx, out_rx) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = stdout
            .take((MAX_HOST_OUTPUT + 1) as u64)
            .read_to_end(&mut bytes);
        let _ = out_tx.send(result.map(|_| bytes));
    });
    let (err_tx, err_rx) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = stderr
            .take((MAX_HOST_OUTPUT + 1) as u64)
            .read_to_end(&mut bytes);
        let _ = err_tx.send(result.map(|_| bytes));
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = host
            .child
            .try_wait()
            .map_err(|error| CliError::failure(format!("plugin_host_wait_failed: {error}")))?
        {
            break status;
        }
        if Instant::now() >= deadline {
            return Err(CliError::failure("plugin_host_command_timeout"));
        }
        thread::sleep(Duration::from_millis(25));
    };
    host.close_job();
    // An exited host may have left a descendant holding a pipe handle. Even if
    // job cleanup fails, neither installation nor doctor may wait forever.
    let bytes = out_rx
        .recv_timeout(Duration::from_secs(2))
        .map_err(|_| CliError::failure("plugin_host_stdout_not_closed"))?
        .map_err(|_| CliError::failure("plugin_host_stdout_failed"))?;
    let error_bytes = err_rx
        .recv_timeout(Duration::from_secs(2))
        .map_err(|_| CliError::failure("plugin_host_stderr_not_closed"))?
        .map_err(|_| CliError::failure("plugin_host_stderr_failed"))?;
    if bytes.len() > MAX_HOST_OUTPUT || error_bytes.len() > MAX_HOST_OUTPUT {
        return Err(CliError::failure("plugin_host_output_oversized"));
    }
    let line =
        String::from_utf8(bytes).map_err(|_| CliError::failure("plugin_host_output_invalid"))?;
    if !status.success() && line.trim().is_empty() {
        return Err(CliError::failure("plugin_host_unavailable"));
    }
    if line.trim().is_empty() || line.lines().count() != 1 {
        return Err(CliError::failure("plugin_host_output_invalid"));
    }
    let value: Value = serde_json::from_str(line.trim_end())
        .map_err(|_| CliError::failure("plugin_host_output_invalid"))?;
    if !status.success() {
        // The shared preflight contract returns a structured `unready` result
        // with exit 1. Preserve it for doctor to report the preflight stage.
        // Other failed host commands must remain failures here.
        if args.first() == Some(&"preflight")
            && status.code() == Some(1)
            && value.as_object().is_some_and(|fields| fields.len() == 4)
            && value.get("version").and_then(Value::as_u64) == Some(1)
            && value.get("type").and_then(Value::as_str) == Some("preflight_result")
            && value.get("status").and_then(Value::as_str) == Some("unready")
            && value
                .get("reason")
                .and_then(Value::as_str)
                .is_some_and(stable_host_reason)
        {
            return Ok(value);
        }
        let code = value
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("plugin_host_command_failed");
        return Err(CliError::failure(if stable_host_reason(code) {
            code
        } else {
            "plugin_host_command_failed"
        }));
    }
    Ok(value)
}

fn inspect(python: &Path, package: &Path) -> Result<Value, CliError> {
    host_command(
        python,
        &[
            "inspect-package",
            "--package-root",
            &package.to_string_lossy(),
        ],
        HOST_COMMAND_TIMEOUT,
    )
}

fn installed_from_id(id: &str) -> Result<Installed, CliError> {
    if !safe_id(id) {
        return Err(CliError::usage("plugin_id_invalid"));
    }
    let root_base = installation_root()?;
    let root = root_base.join(id);
    let canonical = checked_dir(&root, "plugin_installation")?;
    let canonical_base = checked_dir(&root_base, "plugin_store")?;
    if canonical.parent() != Some(canonical_base.as_path()) {
        return Err(CliError::failure("plugin_installation_escape"));
    }
    let metadata = root.join("installation.json");
    let mut bytes = Vec::new();
    File::open(&metadata)
        .map_err(|error| CliError::usage(format!("plugin_not_installed: {error}")))?
        .take(MAX_DESCRIPTOR + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| CliError::failure(format!("plugin_installation_unreadable: {error}")))?;
    if bytes.len() as u64 > MAX_DESCRIPTOR {
        return Err(CliError::failure("plugin_installation_invalid"));
    }
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|_| CliError::failure("plugin_installation_invalid"))?;
    if value.get("version").and_then(Value::as_u64) != Some(1)
        || value.get("plugin_id").and_then(Value::as_str) != Some(id)
    {
        return Err(CliError::failure("plugin_installation_invalid"));
    }
    let host_python = value
        .get("host_python")
        .and_then(Value::as_str)
        .ok_or_else(|| CliError::failure("plugin_installation_invalid"))?;
    let local = local_root()?.join(id);
    Ok(Installed {
        id: id.to_owned(),
        package: root.join("package"),
        host_python: PathBuf::from(host_python),
        host_config: root.join("host-config.json"),
        lock: root.join("host-config.json.package-lock.json"),
        output_root: local.join("runs"),
        control_dir: local.join("control"),
    })
}

fn write_staged_installation_metadata(
    root: &Path,
    id: &str,
    python: &Path,
) -> Result<PathBuf, CliError> {
    let staged = root.join("installation.json.pending");
    let bytes = serde_json::to_vec(
        &json!({"version":1,"plugin_id":id,"host_python":python.to_string_lossy()}),
    )
    .map_err(|e| CliError::failure(format!("plugin_install_metadata_failed: {e}")))?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&staged)
        .map_err(|e| CliError::failure(format!("plugin_install_metadata_failed: {e}")))?;
    file.write_all(&bytes)
        .and_then(|()| file.write_all(b"\n"))
        .and_then(|()| file.sync_all())
        .map_err(|e| CliError::failure(format!("plugin_install_metadata_failed: {e}")))?;
    Ok(staged)
}

fn publish_installation_metadata(root: &Path, staged: &Path) -> Result<(), CliError> {
    fs::rename(staged, root.join("installation.json"))
        .map_err(|e| CliError::failure(format!("plugin_install_metadata_failed: {e}")))
}

fn installed_ids(base: &Path) -> Result<Vec<String>, CliError> {
    let mut ids = Vec::new();
    if base.exists() {
        for entry in fs::read_dir(base)
            .map_err(|e| CliError::failure(format!("plugin_store_unreadable: {e}")))?
        {
            let entry =
                entry.map_err(|e| CliError::failure(format!("plugin_store_unreadable: {e}")))?;
            if entry
                .file_type()
                .map_err(|e| CliError::failure(e.to_string()))?
                .is_dir()
            {
                let id = entry.file_name().to_string_lossy().to_string();
                if safe_id(&id) && entry.path().join("installation.json").is_file() {
                    ids.push(id);
                }
            }
        }
    }
    ids.sort();
    Ok(ids)
}

fn install(
    package_root: &Path,
    plugin_config: &Path,
    host_python: &Path,
) -> Result<Installed, CliError> {
    let python = checked_file(host_python, "plugin_host_python")?;
    let source = checked_dir(package_root, "plugin_package")?;
    let config = checked_file(plugin_config, "plugin_config")?;
    if fs::metadata(&config)
        .map_err(|e| CliError::usage(e.to_string()))?
        .len()
        > MAX_PLUGIN_CONFIG
    {
        return Err(CliError::usage("plugin_config_oversized"));
    }
    let inspected = inspect(&python, &source)?;
    let id = inspected
        .get("plugin_id")
        .and_then(Value::as_str)
        .ok_or_else(|| CliError::failure("plugin_host_inspection_invalid"))?;
    if !safe_id(id)
        || inspected
            .get("package_format_version")
            .and_then(Value::as_u64)
            != Some(1)
        || inspected.get("contract_version").and_then(Value::as_u64) != Some(2)
    {
        return Err(CliError::usage("plugin_package_contract_invalid"));
    }
    let id = id.to_owned();
    let root_base = installation_root()?;
    let local_base = local_root()?;
    create_store_root(&root_base, "roaming")?;
    create_store_root(&local_base, "local")?;
    let final_root = root_base.join(&id);
    let local = local_base.join(&id);
    // The per-ID directory is the atomic claim. Another installer cannot own
    // this ID concurrently, and an incomplete claim has no registry metadata.
    fs::create_dir(&final_root).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            CliError::usage("plugin_id_already_present")
        } else {
            CliError::failure(format!("plugin_install_claim_failed: {e}"))
        }
    })?;
    let mut local_owned = false;
    let attempt = (|| -> Result<Installed, CliError> {
        fs::create_dir(&local)
            .map_err(|e| CliError::failure(format!("plugin_output_claim_failed: {e}")))?;
        local_owned = true;
        let package = final_root.join("package");
        fs::create_dir(&package)
            .map_err(|e| CliError::failure(format!("plugin_install_create_failed: {e}")))?;
        let files = declared_files(&source)?;
        for relative in &files {
            copy_declared_file(&source, &package, relative)?;
        }
        let copied_config = final_root.join("plugin-config.json");
        fs::copy(&config, &copied_config)
            .map_err(|e| CliError::failure(format!("plugin_config_copy_failed: {e}")))?;
        if fs::metadata(&copied_config)
            .map_err(|e| CliError::failure(e.to_string()))?
            .len()
            > MAX_PLUGIN_CONFIG
        {
            return Err(CliError::usage("plugin_config_changed_during_copy"));
        }
        // Compare after every declared file is copied, so a same-ID source
        // mutation during installation cannot silently produce a hybrid copy.
        for relative in &files {
            if file_digest(&source.join(relative))? != file_digest(&package.join(relative))? {
                return Err(CliError::failure("plugin_package_changed_during_copy"));
            }
        }
        if file_digest(&config)? != file_digest(&copied_config)? {
            return Err(CliError::failure("plugin_config_changed_during_copy"));
        }
        let copied = inspect(&python, &package)?;
        if copied.get("plugin_id").and_then(Value::as_str) != Some(id.as_str()) {
            return Err(CliError::failure("plugin_package_changed_during_copy"));
        }
        let output_root = local.join("runs");
        fs::create_dir(&output_root)
            .map_err(|e| CliError::failure(format!("plugin_output_create_failed: {e}")))?;
        let config_path = final_root.join("host-config.json");
        let prepared = host_command(
            &python,
            &[
                "prepare",
                "--package-root",
                &package.to_string_lossy(),
                "--plugin-config",
                &final_root.join("plugin-config.json").to_string_lossy(),
                "--output-root",
                &output_root.to_string_lossy(),
                "--config-out",
                &config_path.to_string_lossy(),
            ],
            HOST_PREPARE_TIMEOUT,
        )?;
        if prepared.get("plugin_id").and_then(Value::as_str) != Some(id.as_str())
            || prepared.get("config_path").and_then(Value::as_str)
                != Some(config_path.to_string_lossy().as_ref())
            || prepared.get("package_lock_path").and_then(Value::as_str)
                != Some(format!("{}.package-lock.json", config_path.display()).as_str())
        {
            return Err(CliError::failure("plugin_host_prepare_invalid"));
        }
        checked_file(&config_path, "plugin_host_config")?;
        checked_file(
            &final_root.join("host-config.json.package-lock.json"),
            "plugin_package_lock",
        )?;
        // The registry filename appears only after complete metadata is synced.
        // A concurrent list must never observe an incomplete installation.
        let staged = write_staged_installation_metadata(&final_root, &id, &python)?;
        publish_installation_metadata(&final_root, &staged)?;
        Ok(Installed {
            id: id.clone(),
            package,
            host_python: python.clone(),
            host_config: config_path.clone(),
            lock: final_root.join("host-config.json.package-lock.json"),
            output_root,
            control_dir: local.join("control"),
        })
    })();
    if attempt.is_err() {
        let mut residues = Vec::new();
        // Only remove paths this call claimed. A concurrent caller's path must
        // never be removed after a failed claim or a failed preparation.
        let mut owned = vec![&final_root];
        if local_owned {
            owned.push(&local);
        }
        for path in owned {
            if path.exists() && fs::remove_dir_all(path).is_err() {
                residues.push(path.display().to_string());
            }
        }
        if !residues.is_empty() {
            return Err(CliError::failure(format!(
                "plugin_install_residual: {}",
                residues.join(", ")
            )));
        }
    }
    attempt
}

fn doctor(installed: &Installed) -> Result<String, CliError> {
    checked_file(&installed.host_python, "plugin_host_python")?;
    checked_dir(&installed.package, "plugin_package")?;
    let inspected = inspect(&installed.host_python, &installed.package)?;
    if inspected.get("plugin_id").and_then(Value::as_str) != Some(installed.id.as_str()) {
        return Err(CliError::failure("plugin_host_identity_changed"));
    }
    let preflight = host_command(
        &installed.host_python,
        &[
            "preflight",
            "--config",
            &installed.host_config.to_string_lossy(),
            "--package-lock",
            &installed.lock.to_string_lossy(),
        ],
        HOST_COMMAND_TIMEOUT,
    )?;
    if preflight.get("version").and_then(Value::as_u64) != Some(1)
        || preflight.get("type").and_then(Value::as_str) != Some("preflight_result")
    {
        return Err(CliError::failure("plugin_preflight_invalid"));
    }
    match preflight.get("status").and_then(Value::as_str) {
        Some("ready") => Ok("ready".to_owned()),
        Some("not_available") => Ok("not_available".to_owned()),
        Some("unready") => Err(CliError::failure(format!(
            "plugin_preflight_unready: {}",
            preflight
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
        ))),
        _ => Err(CliError::failure("plugin_preflight_invalid")),
    }
}

pub(crate) fn run_mode(
    args: &PluginsArgs,
    out: &mut dyn Write,
    mode: ResultMode,
) -> Result<Exit, CliError> {
    match &args.command {
        PluginsCommand::Install {
            package_root,
            plugin_config,
            host_python,
        } => {
            let installed = install(package_root, plugin_config, host_python)?;
            if mode.json {
                write_json(
                    out,
                    &json!({"event":"plugins.install","plugin_id":installed.id,"package_root":installed.package.display().to_string(),"host_config":installed.host_config.display().to_string()}),
                )?;
            } else if mode.human_result() {
                writeln!(
                    out,
                    "Installed plugin {} at {}",
                    installed.id,
                    installed.package.display()
                )
                .map_err(|e| CliError::failure(e.to_string()))?;
            }
            Ok(Exit::SUCCESS)
        }
        PluginsCommand::List => {
            let base = installation_root()?;
            let ids = installed_ids(&base)?;
            if mode.json {
                write_json(out, &json!({"event":"plugins.list","plugin_ids":ids}))?;
            } else if mode.human_result() {
                if ids.is_empty() {
                    writeln!(out, "No plugins installed")
                        .map_err(|e| CliError::failure(e.to_string()))?;
                } else {
                    for id in ids {
                        writeln!(out, "{id}").map_err(|e| CliError::failure(e.to_string()))?;
                    }
                }
            }
            Ok(Exit::SUCCESS)
        }
        PluginsCommand::Doctor { plugin_id } => {
            let installed = installed_from_id(plugin_id)?;
            let preflight = doctor(&installed)?;
            let status = if preflight == "not_available" {
                "package_valid"
            } else {
                "ready"
            };
            if mode.json {
                write_json(
                    out,
                    &json!({"event":"plugins.doctor","plugin_id":plugin_id,"status":status,"preflight":preflight}),
                )?;
            } else if mode.human_result() {
                writeln!(out, "Plugin {plugin_id}: {status} (preflight: {preflight})")
                    .map_err(|e| CliError::failure(e.to_string()))?;
            }
            Ok(Exit::SUCCESS)
        }
        PluginsCommand::Run { plugin_id } => {
            let installed = installed_from_id(plugin_id)?;
            doctor(&installed)?;
            let request = HostRunRequest {
                host_python: installed.host_python.clone(),
                host_config: installed.host_config.clone(),
                package_lock: installed.lock.clone(),
                control_dir: installed.control_dir.clone(),
                plugin_id: installed.id.clone(),
                delivery_grace_seconds: 300,
            };
            let outcome = plugin_runtime::run_host(&request, |ready| {
                let result = if mode.json {
                    write_json(out, &json!({"event":"plugins.ready","plugin_id":ready.plugin_id,"host_session_id":ready.host_session_id,"run_id":ready.run_id,"consumer_url":ready.url,"token_file":installed.output_root.join("access.token").display().to_string()}))
                } else if mode.human_result() {
                    writeln!(out, "Plugin {} ready: host {} run {} at {} (token file: {})", ready.plugin_id, ready.host_session_id, ready.run_id, ready.url, installed.output_root.join("access.token").display()).map_err(|e| CliError::failure(e.to_string()))
                } else { Ok(()) };
                result.and_then(|()| out.flush().map_err(|e| CliError::failure(e.to_string())))
                    .map_err(|e| plugin_runtime::RuntimeError { code: "plugin_cli_output_failed", detail: e.to_string() })
            }).map_err(|e| CliError::failure(e.to_string()))?;
            if mode.json {
                write_json(
                    out,
                    &json!({"event":"plugins.result","plugin_id":plugin_id,"host_session_id":outcome.ready.host_session_id,"run_id":outcome.ready.run_id,"status":outcome.status,"reason":outcome.reason,"cleanup_status":outcome.cleanup_status,"cleanup_reason":outcome.cleanup_reason,"next_seq":outcome.next_seq,"host_exit_code":outcome.exit_code}),
                )?;
            } else if mode.human_result() {
                writeln!(
                    out,
                    "Plugin {plugin_id}: {} (cleanup: {}, next event: {})",
                    outcome.status, outcome.cleanup_status, outcome.next_seq
                )
                .map_err(|e| CliError::failure(e.to_string()))?;
            }
            Ok(if outcome.complete() {
                Exit::SUCCESS
            } else {
                Exit::FAILURE
            })
        }
        PluginsCommand::Stop {
            plugin_id,
            host_session_id,
            run_id,
        } => {
            let installed = installed_from_id(plugin_id)?;
            plugin_runtime::request_stop(
                &installed.control_dir,
                plugin_id,
                host_session_id,
                run_id,
            )
            .map_err(|e| CliError::failure(e.to_string()))?;
            if mode.json {
                write_json(
                    out,
                    &json!({"event":"plugins.stop_requested","plugin_id":plugin_id,"host_session_id":host_session_id,"run_id":run_id}),
                )?;
            } else if mode.human_result() {
                writeln!(
                    out,
                    "Stop requested for plugin {plugin_id}, host {host_session_id}, run {run_id}"
                )
                .map_err(|e| CliError::failure(e.to_string()))?;
            }
            Ok(Exit::SUCCESS)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_ids_are_single_path_components() {
        for good in ["fixture", "foo.bar", "A_1"] {
            assert!(safe_id(good));
        }
        for bad in ["", ".", "..", "a/b", "a\\b", "a:b", "@bad"] {
            assert!(!safe_id(bad));
        }
    }

    #[test]
    fn declared_paths_refuse_traversal_and_windows_aliases() {
        for bad in [
            "", "/x", "../x", "x/../y", "a\\b", "C:x", "name.", "name ", "a//b", "CON.txt",
            "x/COM1",
        ] {
            assert!(safe_relative(bad).is_err(), "{bad}");
        }
        assert_eq!(
            safe_relative("nested/main.py").unwrap(),
            PathBuf::from("nested/main.py")
        );
    }

    #[test]
    fn store_root_requires_an_accessible_plain_directory() {
        let temp = tempfile::tempdir().unwrap();
        let plain = temp.path().join("plain").join("plugins");
        create_store_root(&plain, "roaming").unwrap();
        assert!(plain.is_dir());

        let file = temp.path().join("file");
        File::create(&file).unwrap();
        assert!(create_store_root(&file, "local").is_err());

        let alias = temp.path().join("alias");
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&plain, &alias);
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&plain, &alias);
        match linked {
            Ok(()) => assert!(create_store_root(&alias, "roaming").is_err()),
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                eprintln!("directory symlink unavailable in this test environment");
            }
            Err(error) => panic!("directory symlink fixture failed: {error}"),
        }
    }

    #[test]
    fn installation_is_listed_only_after_metadata_publication() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("plugins");
        let root = base.join("fixture");
        fs::create_dir_all(&root).unwrap();

        let staged =
            write_staged_installation_metadata(&root, "fixture", &temp.path().join("python.exe"))
                .unwrap();
        assert!(staged.is_file());
        assert_eq!(installed_ids(&base).unwrap(), Vec::<String>::new());

        publish_installation_metadata(&root, &staged).unwrap();
        assert!(!staged.exists());
        assert_eq!(installed_ids(&base).unwrap(), vec!["fixture"]);
    }
}
