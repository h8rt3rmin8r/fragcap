// SPDX-License-Identifier: Apache-2.0

//! One external v2 plugin host run and its local, identity-bound stop control.
//!
//! This module supervises a separately installed generic host. It never loads
//! a plugin into Fragcap or opens a target process. The host owns its plugin
//! child and generated session identity; Fragcap owns this host process.

use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{json, Value};

mod discovery;

const MAX_CONTROL_LINE: usize = 65_536;
const MAX_STOP_LINE: usize = 4_096;
const MAX_STDERR_PREFIX: usize = 8_192;
const START_TIMEOUT: Duration = Duration::from_secs(90);
const AFTER_EXIT_DRAIN: Duration = Duration::from_secs(2);
const AFTER_RESULT_EXIT: Duration = Duration::from_secs(15);
const AFTER_STOP_GRACE: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(50);
const ACTIVE_NAME: &str = "active.json";
const STOP_NAME: &str = "stop.request";
const LOCK_NAME: &str = "control.lock";

#[derive(Debug, Clone)]
pub struct RuntimeError {
    pub code: &'static str,
    pub detail: String,
}

impl RuntimeError {
    fn new(code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
        }
    }
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.detail)
    }
}

impl std::error::Error for RuntimeError {}

#[derive(Debug, Clone)]
pub struct HostRunRequest {
    pub host_python: PathBuf,
    pub host_config: PathBuf,
    pub package_lock: PathBuf,
    pub control_dir: PathBuf,
    pub plugin_id: String,
    pub delivery_grace_seconds: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostReady {
    pub host_session_id: String,
    pub run_id: String,
    pub plugin_id: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostOutcome {
    pub ready: HostReady,
    pub status: String,
    pub reason: Option<String>,
    pub cleanup_status: String,
    pub cleanup_reason: Option<String>,
    pub next_seq: u64,
    pub exit_code: Option<i32>,
}

impl HostOutcome {
    pub fn complete(&self) -> bool {
        self.status == "complete" && self.cleanup_status == "complete" && self.exit_code == Some(0)
    }
}

fn required_string<'a>(value: &'a Value, key: &str) -> Result<&'a str, RuntimeError> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| RuntimeError::new("host_control_invalid", format!("missing {key}")))
}

fn parse_ready(line: &[u8], expected_plugin: &str) -> Result<HostReady, RuntimeError> {
    let value: Value = serde_json::from_slice(line)
        .map_err(|_| RuntimeError::new("host_ready_invalid", "READY is not JSON"))?;
    if value.get("version").and_then(Value::as_u64) != Some(2)
        || value.get("state").and_then(Value::as_str) != Some("ready")
    {
        return Err(RuntimeError::new(
            "host_ready_invalid",
            "unexpected READY version or state",
        ));
    }
    let plugin_id = required_string(&value, "plugin_id")?;
    if plugin_id != expected_plugin {
        return Err(RuntimeError::new(
            "host_ready_identity",
            "plugin ID differs from installation",
        ));
    }
    let url = required_string(&value, "url")?;
    let port = url
        .strip_prefix("ws://127.0.0.1:")
        .filter(|port| !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|port| port.parse::<u16>().ok())
        .filter(|port| *port != 0);
    if port.is_none() {
        return Err(RuntimeError::new(
            "host_ready_invalid",
            "consumer URL must be an exact loopback WebSocket endpoint",
        ));
    }
    Ok(HostReady {
        host_session_id: required_string(&value, "host_session_id")?.to_owned(),
        run_id: required_string(&value, "run_id")?.to_owned(),
        plugin_id: plugin_id.to_owned(),
        url: url.to_owned(),
    })
}

fn stable_reason<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str).filter(|reason| {
        let bytes = reason.as_bytes();
        !bytes.is_empty()
            && bytes.len() <= 64
            && bytes[0].is_ascii_lowercase()
            && bytes[1..]
                .iter()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'_')
    })
}

fn parse_result(
    line: &[u8],
    ready: &HostReady,
    exit_code: Option<i32>,
) -> Result<HostOutcome, RuntimeError> {
    let value: Value = serde_json::from_slice(line)
        .map_err(|_| RuntimeError::new("host_result_invalid", "terminal result is not JSON"))?;
    if value.get("version").and_then(Value::as_u64) != Some(1)
        || value.get("type").and_then(Value::as_str) != Some("host_result")
    {
        return Err(RuntimeError::new(
            "host_result_invalid",
            "unexpected terminal result type",
        ));
    }
    if required_string(&value, "host_session_id")? != ready.host_session_id
        || required_string(&value, "run_id")? != ready.run_id
    {
        return Err(RuntimeError::new(
            "host_result_identity",
            "terminal identity differs from READY",
        ));
    }
    let status = required_string(&value, "status")?;
    let cleanup_status = required_string(&value, "cleanup_status")?;
    if !matches!(status, "complete" | "partial" | "failed")
        || !matches!(cleanup_status, "complete" | "partial")
    {
        return Err(RuntimeError::new(
            "host_result_invalid",
            "unknown terminal status",
        ));
    }
    let reason = value
        .get("reason")
        .map(|_| {
            stable_reason(&value, "reason")
                .ok_or_else(|| RuntimeError::new("host_result_invalid", "invalid terminal reason"))
        })
        .transpose()?;
    let cleanup_reason = value
        .get("cleanup_reason")
        .map(|_| {
            stable_reason(&value, "cleanup_reason")
                .ok_or_else(|| RuntimeError::new("host_result_invalid", "invalid cleanup reason"))
        })
        .transpose()?;
    if (status == "complete") != reason.is_none()
        || (cleanup_status == "complete") != cleanup_reason.is_none()
    {
        return Err(RuntimeError::new(
            "host_result_invalid",
            "terminal reason fields do not match statuses",
        ));
    }
    Ok(HostOutcome {
        ready: ready.clone(),
        status: status.to_owned(),
        reason: reason.map(str::to_owned),
        cleanup_status: cleanup_status.to_owned(),
        cleanup_reason: cleanup_reason.map(str::to_owned),
        next_seq: value
            .get("next_seq")
            .and_then(Value::as_u64)
            .ok_or_else(|| RuntimeError::new("host_result_invalid", "missing next_seq"))?,
        exit_code,
    })
}

fn read_line_bounded(reader: &mut impl Read) -> Result<Option<Vec<u8>>, RuntimeError> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match reader.read(&mut byte) {
            Ok(0) if line.is_empty() => return Ok(None),
            Ok(0) => {
                return Err(RuntimeError::new(
                    "host_control_truncated",
                    "stdout ended inside a record",
                ))
            }
            Ok(_) if byte[0] == b'\n' => return Ok(Some(line)),
            Ok(_) => {
                if line.len() == MAX_CONTROL_LINE {
                    return Err(RuntimeError::new(
                        "host_control_oversized",
                        "stdout record exceeds 64 KiB",
                    ));
                }
                line.push(byte[0]);
            }
            Err(error) => return Err(RuntimeError::new("host_stdout_io", error.to_string())),
        }
    }
}

fn stdout_reader(
    stdout: impl Read + Send + 'static,
) -> Receiver<Result<Option<Vec<u8>>, RuntimeError>> {
    let (send, receive) = mpsc::sync_channel(3);
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            let line = read_line_bounded(&mut reader);
            let terminal = !matches!(&line, Ok(Some(_)));
            if send.send(line).is_err() || terminal {
                break;
            }
        }
    });
    receive
}

fn stderr_reader(stderr: impl Read + Send + 'static) -> Arc<Mutex<Vec<u8>>> {
    let prefix = Arc::new(Mutex::new(Vec::new()));
    let copy = Arc::clone(&prefix);
    thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut chunk = [0u8; 1024];
        while let Ok(count) = reader.read(&mut chunk) {
            if count == 0 {
                break;
            }
            if let Ok(mut bytes) = copy.lock() {
                let room = MAX_STDERR_PREFIX.saturating_sub(bytes.len());
                bytes.extend_from_slice(&chunk[..count.min(room)]);
            }
        }
    });
    prefix
}

fn stderr_prefix(prefix: &Arc<Mutex<Vec<u8>>>) -> String {
    // A plugin can write arbitrary data to stderr. Keep draining it so the
    // child cannot block, but never copy its contents into public diagnostics.
    let had_output = prefix.lock().is_ok_and(|bytes| !bytes.is_empty());
    if had_output {
        "host stderr withheld from public diagnostics".to_owned()
    } else {
        "host supplied no terminal control record".to_owned()
    }
}

fn bounded_file(path: &Path, limit: usize) -> Result<Vec<u8>, RuntimeError> {
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(|e| RuntimeError::new("plugin_control_unavailable", e.to_string()))?
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| RuntimeError::new("plugin_control_unavailable", e.to_string()))?;
    if bytes.len() > limit {
        return Err(RuntimeError::new(
            "plugin_control_oversized",
            "control file exceeds bound",
        ));
    }
    Ok(bytes)
}

#[cfg(windows)]
fn expected_control_sddl() -> Result<String, RuntimeError> {
    let recipient = fragcap::deep_capture::OutputRecipient::current_account()
        .map_err(|e| RuntimeError::new("plugin_control_identity", e.to_string()))?;
    let sid = recipient.producer_sid();
    Ok(format!("O:{sid}D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)"))
}

#[cfg(windows)]
fn create_private_control_dir(path: &Path) -> Result<(), RuntimeError> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::CreateDirectoryW;
    use windows_sys::Win32::System::Memory::LocalFree;

    let sddl = expected_control_sddl()?;
    let text: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
    let mut descriptor = std::ptr::null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(RuntimeError::new(
            "plugin_control_acl",
            io::Error::last_os_error().to_string(),
        ));
    }
    if descriptor.is_null() {
        return Err(RuntimeError::new(
            "plugin_control_acl",
            "security descriptor was null",
        ));
    }
    let security = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let name: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let created = unsafe { CreateDirectoryW(name.as_ptr(), &security) };
    let failure = (created == 0).then(io::Error::last_os_error);
    unsafe {
        LocalFree(descriptor as isize);
    }
    if let Some(error) = failure {
        return Err(RuntimeError::new("plugin_control_acl", error.to_string()));
    }
    Ok(())
}

#[cfg(not(windows))]
fn create_private_control_dir(path: &Path) -> Result<(), RuntimeError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        builder
            .create(path)
            .map_err(|e| RuntimeError::new("plugin_control_acl", e.to_string()))
    }
    #[cfg(not(unix))]
    {
        fs::create_dir(path).map_err(|e| RuntimeError::new("plugin_control_acl", e.to_string()))
    }
}

#[cfg(windows)]
fn verify_private_control_dir(path: &Path) -> Result<(), RuntimeError> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
    use windows_sys::Win32::Security::{
        GetFileSecurityW, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
    };

    struct LocalMemory(isize);
    impl Drop for LocalMemory {
        fn drop(&mut self) {
            unsafe { windows_sys::Win32::System::Memory::LocalFree(self.0) };
        }
    }
    fn normalized(descriptor: *mut std::ffi::c_void) -> Result<String, RuntimeError> {
        use windows_sys::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
        use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION};
        let mut text = std::ptr::null_mut();
        let mut length = 0;
        if unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                1,
                DACL_SECURITY_INFORMATION | OWNER_SECURITY_INFORMATION,
                &mut text,
                &mut length,
            )
        } == 0
        {
            return Err(RuntimeError::new(
                "plugin_control_unproven",
                io::Error::last_os_error().to_string(),
            ));
        }
        let value =
            String::from_utf16(unsafe { std::slice::from_raw_parts(text, length as usize) })
                .map_err(|_| RuntimeError::new("plugin_control_unproven", "invalid ACL text"));
        unsafe { windows_sys::Win32::System::Memory::LocalFree(text as isize) };
        value
    }

    let expected_sddl: Vec<u16> = expected_control_sddl()?
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let mut expected_descriptor = std::ptr::null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            expected_sddl.as_ptr(),
            1,
            &mut expected_descriptor,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(RuntimeError::new(
            "plugin_control_unproven",
            io::Error::last_os_error().to_string(),
        ));
    }
    let _expected_guard = LocalMemory(expected_descriptor as isize);
    let expected = normalized(expected_descriptor)?;

    let name: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let flags = DACL_SECURITY_INFORMATION | OWNER_SECURITY_INFORMATION;
    let mut size = 0;
    unsafe { GetFileSecurityW(name.as_ptr(), flags, std::ptr::null_mut(), 0, &mut size) };
    if size == 0 {
        return Err(RuntimeError::new(
            "plugin_control_unproven",
            io::Error::last_os_error().to_string(),
        ));
    }
    let mut actual = vec![0u8; size as usize];
    if unsafe {
        GetFileSecurityW(
            name.as_ptr(),
            flags,
            actual.as_mut_ptr().cast(),
            size,
            &mut size,
        )
    } == 0
    {
        return Err(RuntimeError::new(
            "plugin_control_unproven",
            io::Error::last_os_error().to_string(),
        ));
    }
    if normalized(actual.as_mut_ptr().cast())? != expected {
        return Err(RuntimeError::new(
            "plugin_control_unproven",
            "control directory ACL differs from the current account policy",
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
fn verify_private_control_dir(_path: &Path) -> Result<(), RuntimeError> {
    Ok(())
}

fn open_control_lock(path: &Path, create_new: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    if create_new {
        options.create_new(true);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    let file = options.open(path)?;
    #[cfg(not(windows))]
    file.try_lock()?;
    Ok(file)
}

fn lock_is_busy(error: &io::Error) -> bool {
    #[cfg(windows)]
    {
        // ERROR_SHARING_VIOLATION: another run owns the zero-share handle.
        error.raw_os_error() == Some(32)
    }
    #[cfg(not(windows))]
    {
        error.kind() == io::ErrorKind::WouldBlock
    }
}

fn control_entry_is_plain(path: &Path, directory: bool) -> Result<(), RuntimeError> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|e| RuntimeError::new("plugin_control_unproven", e.to_string()))?;
    if (directory && !metadata.is_dir()) || (!directory && !metadata.is_file()) {
        return Err(RuntimeError::new(
            "plugin_control_unproven",
            "control path is not a plain file or directory",
        ));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(RuntimeError::new(
                "plugin_control_unproven",
                "control path is a reparse point",
            ));
        }
    }
    Ok(())
}

fn stale_stop_is_ours(value: &Value, plugin_id: &str) -> bool {
    value.as_object().is_some_and(|object| object.len() == 6)
        && value.get("version").and_then(Value::as_u64) == Some(1)
        && value.get("type").and_then(Value::as_str) == Some("stop")
        && value.get("plugin_id").and_then(Value::as_str) == Some(plugin_id)
        && ["host_session_id", "run_id", "nonce"].iter().all(|key| {
            value
                .get(*key)
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty())
        })
}

fn temporary_control_kind(name: &std::ffi::OsStr) -> Option<&'static str> {
    let name = name.to_str()?;
    let (kind, suffix) = if let Some(suffix) = name.strip_prefix(".active.json.") {
        (ACTIVE_NAME, suffix)
    } else {
        (STOP_NAME, name.strip_prefix(".stop.request.")?)
    };
    let (pid, nanos) = suffix.strip_suffix(".tmp")?.split_once('.')?;
    if pid.is_empty()
        || nanos.is_empty()
        || !pid.bytes().all(|byte| byte.is_ascii_digit())
        || !nanos.bytes().all(|byte| byte.is_ascii_digit())
        || pid.parse::<u32>().ok().filter(|value| *value > 0).is_none()
        || nanos
            .parse::<u128>()
            .ok()
            .filter(|value| *value > 0)
            .is_none()
    {
        return None;
    }
    Some(kind)
}

fn verify_temporary_control(path: &Path, kind: &str, plugin_id: &str) -> Result<(), RuntimeError> {
    let bytes = bounded_file(path, MAX_STOP_LINE).map_err(|_| {
        RuntimeError::new(
            "plugin_control_unproven",
            "temporary control is unreadable or oversized",
        )
    })?;
    if bytes.is_empty() {
        return Ok(());
    }
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(value) => {
            let ours = if kind == ACTIVE_NAME {
                active_identity(&bytes)
                    .is_ok_and(|(active_plugin, _, _, _)| active_plugin == plugin_id)
            } else {
                stale_stop_is_ours(&value, plugin_id)
            };
            if ours {
                Ok(())
            } else {
                Err(RuntimeError::new(
                    "plugin_control_unproven",
                    "temporary control belongs to an unproven run",
                ))
            }
        }
        // An interrupted write can leave a JSON prefix. Its exact generated
        // filename, protected parent directory, and released owner lock are
        // the available proof before the identity field has been written.
        Err(error) if error.is_eof() && bytes[0] == b'{' => Ok(()),
        Err(_) => Err(RuntimeError::new(
            "plugin_control_unproven",
            "temporary control is not a generated JSON prefix",
        )),
    }
}

fn recover_control_records(path: &Path, plugin_id: &str) -> Result<(), RuntimeError> {
    let mut temporary = Vec::new();
    for item in fs::read_dir(path)
        .map_err(|e| RuntimeError::new("plugin_control_unproven", e.to_string()))?
    {
        let item = item.map_err(|e| RuntimeError::new("plugin_control_unproven", e.to_string()))?;
        let name = item.file_name();
        let kind = temporary_control_kind(&name);
        if name != LOCK_NAME && name != ACTIVE_NAME && name != STOP_NAME && kind.is_none() {
            return Err(RuntimeError::new(
                "plugin_control_unproven",
                "control directory contains an unknown entry",
            ));
        }
        control_entry_is_plain(&item.path(), false)?;
        if let Some(kind) = kind {
            verify_temporary_control(&item.path(), kind, plugin_id)?;
            temporary.push(item.path());
        }
    }
    let active = path.join(ACTIVE_NAME);
    let stop = path.join(STOP_NAME);
    let active_record = if active.exists() {
        let record = active_identity(&bounded_file(&active, MAX_STOP_LINE)?)?;
        if record.0 != plugin_id {
            return Err(RuntimeError::new(
                "plugin_control_unproven",
                "stale active record belongs to another plugin",
            ));
        }
        Some(record)
    } else {
        None
    };
    if stop.exists() {
        let bytes = bounded_file(&stop, MAX_STOP_LINE)?;
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|_| RuntimeError::new("plugin_control_unproven", "stale stop is not JSON"))?;
        if !stale_stop_is_ours(&value, plugin_id) {
            return Err(RuntimeError::new(
                "plugin_control_unproven",
                "stale stop does not match this plugin",
            ));
        }
        if let Some((_, host_session_id, run_id, nonce)) = &active_record {
            let ready = HostReady {
                plugin_id: plugin_id.to_owned(),
                host_session_id: host_session_id.clone(),
                run_id: run_id.clone(),
                url: String::new(),
            };
            if !stop_matches(&value, &ready, nonce) {
                return Err(RuntimeError::new(
                    "plugin_control_unproven",
                    "stale stop differs from stale active run",
                ));
            }
        }
    }
    for item in temporary {
        fs::remove_file(item)
            .map_err(|e| RuntimeError::new("plugin_control_cleanup", e.to_string()))?;
    }
    cleanup_control_records(path)
}

fn claim_control_dir(path: &Path, plugin_id: &str) -> Result<ControlGuard, RuntimeError> {
    let fresh = match fs::symlink_metadata(path) {
        Ok(_) => false,
        Err(error) if error.kind() == io::ErrorKind::NotFound => true,
        Err(error) => {
            return Err(RuntimeError::new(
                "plugin_control_unproven",
                error.to_string(),
            ))
        }
    };
    if fresh {
        create_private_control_dir(path)?;
    }
    control_entry_is_plain(path, true)?;
    verify_private_control_dir(path)?;
    let lock_path = path.join(LOCK_NAME);
    let lock_absent = match fs::symlink_metadata(&lock_path) {
        Ok(_) => {
            control_entry_is_plain(&lock_path, false)?;
            false
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // A crash between directory creation and lock creation leaves an
            // exact empty protected directory. Claim it with create_new; any
            // existing record or competing creator still fails closed.
            if fs::read_dir(path)
                .map_err(|e| RuntimeError::new("plugin_control_unproven", e.to_string()))?
                .next()
                .is_some()
            {
                return Err(RuntimeError::new(
                    "plugin_control_unproven",
                    "control directory has records but no lock",
                ));
            }
            true
        }
        Err(error) => {
            return Err(RuntimeError::new(
                "plugin_control_unproven",
                error.to_string(),
            ))
        }
    };
    let lock = open_control_lock(&lock_path, lock_absent).map_err(|error| {
        if lock_is_busy(&error) || error.kind() == io::ErrorKind::AlreadyExists {
            RuntimeError::new("plugin_control_busy", "another run owns the control lock")
        } else {
            RuntimeError::new("plugin_control_unproven", error.to_string())
        }
    })?;
    recover_control_records(path, plugin_id)?;
    Ok(ControlGuard {
        path: path.to_path_buf(),
        _lock: lock,
        cleaned: false,
    })
}

fn cleanup_control_records(path: &Path) -> Result<(), RuntimeError> {
    for name in [ACTIVE_NAME, STOP_NAME] {
        let item = path.join(name);
        match fs::remove_file(&item) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(RuntimeError::new(
                    "plugin_control_cleanup",
                    error.to_string(),
                ))
            }
        }
    }
    Ok(())
}

struct ControlGuard {
    path: PathBuf,
    _lock: File,
    cleaned: bool,
}

impl ControlGuard {
    fn cleanup(&mut self) -> Result<(), RuntimeError> {
        cleanup_control_records(&self.path)?;
        self.cleaned = true;
        Ok(())
    }
}

impl Drop for ControlGuard {
    fn drop(&mut self) {
        if !self.cleaned {
            let _ = cleanup_control_records(&self.path);
        }
    }
}

fn publish_control(path: &Path, value: &Value) -> Result<(), RuntimeError> {
    let bytes = serde_json::to_vec(value)
        .map_err(|e| RuntimeError::new("plugin_control_invalid", e.to_string()))?;
    if bytes.len() > MAX_STOP_LINE {
        return Err(RuntimeError::new(
            "plugin_control_oversized",
            "control record exceeds 4096 bytes",
        ));
    }
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| RuntimeError::new("plugin_control_clock", e.to_string()))?
        .as_nanos();
    let temporary = path.with_file_name(format!(
        ".{}.{}.{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id(),
        nonce
    ));
    let write = || -> io::Result<()> {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        if path.exists() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "control record exists",
            ));
        }
        fs::rename(&temporary, path)
    };
    let result = write();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result.map_err(|e| RuntimeError::new("plugin_control_publish", e.to_string()))
}

fn active_identity(bytes: &[u8]) -> Result<(String, String, String, String), RuntimeError> {
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|_| RuntimeError::new("plugin_control_invalid", "active record is not JSON"))?;
    if value.as_object().is_none_or(|object| object.len() != 6)
        || value.get("version").and_then(Value::as_u64) != Some(1)
        || value.get("type").and_then(Value::as_str) != Some("active")
    {
        return Err(RuntimeError::new(
            "plugin_control_invalid",
            "active record version or type differs",
        ));
    }
    Ok((
        required_string(&value, "plugin_id")?.to_owned(),
        required_string(&value, "host_session_id")?.to_owned(),
        required_string(&value, "run_id")?.to_owned(),
        required_string(&value, "nonce")?.to_owned(),
    ))
}

fn control_nonce() -> Result<String, RuntimeError> {
    let mut bytes = [0u8; 16];
    SystemRandom::new().fill(&mut bytes).map_err(|_| {
        RuntimeError::new("plugin_control_nonce", "OS random generator unavailable")
    })?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Request an exact active run to stop. The running Fragcap CLI owns the host
/// stdin; this second CLI process writes only one bounded local request.
pub fn request_stop(
    control_dir: &Path,
    plugin_id: &str,
    expected_host_session_id: &str,
    expected_run_id: &str,
) -> Result<(), RuntimeError> {
    if plugin_id.is_empty() || expected_host_session_id.is_empty() || expected_run_id.is_empty() {
        return Err(RuntimeError::new(
            "plugin_stop_identity",
            "all expected IDs are required",
        ));
    }
    control_entry_is_plain(control_dir, true)?;
    verify_private_control_dir(control_dir)?;
    let lock_path = control_dir.join(LOCK_NAME);
    control_entry_is_plain(&lock_path, false)?;
    match open_control_lock(&lock_path, false) {
        Ok(_) => {
            return Err(RuntimeError::new(
                "plugin_not_running",
                "no running owner holds the control lock",
            ))
        }
        Err(error) if lock_is_busy(&error) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(RuntimeError::new(
                "plugin_control_unproven",
                "control lock is absent",
            ))
        }
        Err(error) => {
            return Err(RuntimeError::new(
                "plugin_control_unproven",
                error.to_string(),
            ))
        }
    }
    let (active_plugin, host_id, run_id, nonce) = active_identity(&bounded_file(
        &control_dir.join(ACTIVE_NAME),
        MAX_STOP_LINE,
    )?)?;
    if active_plugin != plugin_id
        || host_id != expected_host_session_id
        || run_id != expected_run_id
    {
        return Err(RuntimeError::new(
            "plugin_stop_identity",
            "expected IDs differ from the active run",
        ));
    }
    publish_control(
        &control_dir.join(STOP_NAME),
        &json!({"version":1,"type":"stop","plugin_id":plugin_id,"host_session_id":host_id,"run_id":run_id,"nonce":nonce}),
    )
}

fn relay_stop(
    child: &mut Child,
    control_dir: &Path,
    ready: &HostReady,
    nonce: &str,
) -> Result<bool, RuntimeError> {
    let path = control_dir.join(STOP_NAME);
    if !path.exists() {
        return Ok(false);
    }
    let bytes = bounded_file(&path, MAX_STOP_LINE)?;
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|_| RuntimeError::new("plugin_stop_invalid", "stop request is not JSON"))?;
    let valid = stop_matches(&value, ready, nonce);
    fs::remove_file(&path)
        .map_err(|e| RuntimeError::new("plugin_control_cleanup", e.to_string()))?;
    if !valid {
        return Err(RuntimeError::new(
            "plugin_stop_invalid",
            "stop request identity differs from active run",
        ));
    }
    let control = json!({"version":1,"type":"stop","host_session_id":ready.host_session_id,"run_id":ready.run_id});
    let stdin = child
        .stdin
        .as_mut()
        .ok_or_else(|| RuntimeError::new("host_stdin_closed", "host stdin unavailable"))?;
    stdin
        .write_all(
            serde_json::to_string(&control)
                .map_err(|e| RuntimeError::new("plugin_stop_invalid", e.to_string()))?
                .as_bytes(),
        )
        .and_then(|_| stdin.write_all(b"\n"))
        .and_then(|_| stdin.flush())
        .map_err(|e| RuntimeError::new("host_stdin_closed", e.to_string()))?;
    Ok(true)
}

fn stop_matches(value: &Value, ready: &HostReady, nonce: &str) -> bool {
    value.as_object().is_some_and(|object| object.len() == 6)
        && value.get("version").and_then(Value::as_u64) == Some(1)
        && value.get("type").and_then(Value::as_str) == Some("stop")
        && value.get("plugin_id").and_then(Value::as_str) == Some(ready.plugin_id.as_str())
        && value.get("host_session_id").and_then(Value::as_str)
            == Some(ready.host_session_id.as_str())
        && value.get("run_id").and_then(Value::as_str) == Some(ready.run_id.as_str())
        && value.get("nonce").and_then(Value::as_str) == Some(nonce)
}

#[cfg(windows)]
pub(crate) struct ChildJob(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl ChildJob {
    pub(crate) fn attach(child: &Child) -> Result<Self, RuntimeError> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle == 0 {
            return Err(RuntimeError::new(
                "host_job_unavailable",
                io::Error::last_os_error().to_string(),
            ));
        }
        let job = Self(handle);
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let configured = unsafe {
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                std::mem::size_of_val(&limits) as u32,
            )
        };
        if configured == 0 {
            return Err(RuntimeError::new(
                "host_job_unavailable",
                io::Error::last_os_error().to_string(),
            ));
        }
        let assigned = unsafe { AssignProcessToJobObject(handle, child.as_raw_handle() as isize) };
        if assigned == 0 {
            return Err(RuntimeError::new(
                "host_job_unavailable",
                io::Error::last_os_error().to_string(),
            ));
        }
        Ok(job)
    }
}

#[cfg(windows)]
impl Drop for ChildJob {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

pub(crate) struct OwnedHost {
    pub(crate) child: Child,
    #[cfg(windows)]
    job: Option<ChildJob>,
}

impl OwnedHost {
    pub(crate) fn close_job(&mut self) {
        #[cfg(windows)]
        self.job.take();
    }
}

impl Drop for OwnedHost {
    fn drop(&mut self) {
        let _ = self.child.kill();
        #[cfg(windows)]
        {
            self.job.take();
        }
        let _ = self.child.wait();
    }
}

#[cfg(windows)]
const HOST_GATE_GO: u8 = 0xA5;

/// The CLI binary handles this before public argument parsing or startup work.
/// It reads exactly one parent-controlled byte. Until that byte arrives, it
/// cannot start Python; a closed pipe or any other byte exits without a child.
#[cfg(windows)]
pub(crate) fn run_internal_host_gate(args: impl IntoIterator<Item = OsString>) -> i32 {
    gate_python_after_go(args.into_iter(), &mut io::stdin()).unwrap_or(2)
}

#[cfg(windows)]
fn gate_python_after_go(
    mut args: impl Iterator<Item = OsString>,
    input: &mut impl Read,
) -> io::Result<i32> {
    let python = args
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing host interpreter"))?;
    if !Path::new(&python).is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "host interpreter is not absolute",
        ));
    }
    let mut go = [0u8; 1];
    input.read_exact(&mut go)?;
    if go[0] != HOST_GATE_GO {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid host start signal",
        ));
    }
    let mut command = Command::new(python);
    command
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    use std::os::windows::process::CommandExt;
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    use windows_sys::Win32::Foundation::{
        CloseHandle, SetHandleInformation, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE};
    // Python receives only the handles Rust supplies as its standard streams.
    // Do not also inherit the relay's original pipe writers as spare handles.
    for selector in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        let handle = unsafe { GetStdHandle(selector) };
        if handle == 0 || handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "host gate output unavailable",
            ));
        }
        if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    let mut child = command.spawn()?;
    drop(command);
    // The relay no longer writes after spawning Python. Release its copies of
    // the output pipes so the supervisor can observe host EOF even if Python
    // closes stdout and stays alive. The Python child retains its own handles.
    for (stream, selector) in [("stdout", STD_OUTPUT_HANDLE), ("stderr", STD_ERROR_HANDLE)] {
        let handle = unsafe { GetStdHandle(selector) };
        if handle == 0 || handle == INVALID_HANDLE_VALUE {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                format!("host gate {stream} unavailable"),
            ));
        }
        if unsafe { CloseHandle(handle) } == 0 {
            let error = io::Error::last_os_error();
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    }
    Ok(child.wait()?.code().unwrap_or(1))
}

/// Start the interpreter only after a hidden relay is inside its kill-on-close
/// Job. Its child inherits that Job at process creation. The same pipe carries
/// the GO byte first and later the host's ordinary stop protocol.
pub(crate) fn spawn_gated_host(
    python: &Path,
    args: &[OsString],
    retain_stdin: bool,
) -> Result<OwnedHost, RuntimeError> {
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;
        let executable = std::env::current_exe()
            .map_err(|e| RuntimeError::new("host_gate_unavailable", e.to_string()))?;
        let mut command = Command::new(executable);
        command
            .arg(crate::INTERNAL_HOST_GATE_ARG)
            .arg(python)
            .args(args)
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        command
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut command = Command::new(python);
        command.args(args);
        command
    };
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = command
        .spawn()
        .map_err(|e| RuntimeError::new("host_launch_failed", e.to_string()))?;
    let mut host = OwnedHost {
        child,
        #[cfg(windows)]
        job: None,
    };
    #[cfg(windows)]
    {
        host.job = Some(ChildJob::attach(&host.child)?);
        let stdin = host.child.stdin.as_mut().ok_or_else(|| {
            RuntimeError::new("host_gate_unavailable", "host gate stdin unavailable")
        })?;
        stdin
            .write_all(&[HOST_GATE_GO])
            .and_then(|_| stdin.flush())
            .map_err(|e| RuntimeError::new("host_gate_unavailable", e.to_string()))?;
    }
    if !retain_stdin {
        host.child.stdin.take();
    }
    Ok(host)
}

fn take_stdout(
    receive: &Receiver<Result<Option<Vec<u8>>, RuntimeError>>,
    timeout: Duration,
) -> Result<Option<Vec<u8>>, RuntimeError> {
    receive.recv_timeout(timeout).map_err(|error| match error {
        RecvTimeoutError::Timeout => RuntimeError::new(
            "host_ready_timeout",
            "host did not produce READY within 90 seconds",
        ),
        RecvTimeoutError::Disconnected => {
            RuntimeError::new("host_stdout_closed", "host stdout reader ended")
        }
    })?
}

fn stop_wait_expired(
    stopped_at: Option<Instant>,
    terminal_seen: bool,
    exited: bool,
    delivery_grace: Duration,
    now: Instant,
) -> bool {
    !terminal_seen
        && !exited
        && stopped_at.is_some_and(|when| {
            now.saturating_duration_since(when) >= delivery_grace + AFTER_STOP_GRACE
        })
}

/// Run one already prepared installation and announce READY as soon as the
/// authoritative host reports it. A partial host result remains an outcome for
/// the caller to display, not a fabricated success.
pub fn run_host(
    request: &HostRunRequest,
    mut on_ready: impl FnMut(&HostReady) -> Result<(), RuntimeError>,
) -> Result<HostOutcome, RuntimeError> {
    if !request.host_python.is_absolute()
        || !request.host_config.is_absolute()
        || !request.package_lock.is_absolute()
        || !request.control_dir.is_absolute()
    {
        return Err(RuntimeError::new(
            "host_path_invalid",
            "runtime paths must be absolute",
        ));
    }
    if !(3..=86_400).contains(&request.delivery_grace_seconds) {
        return Err(RuntimeError::new(
            "host_grace_invalid",
            "delivery grace must be 3 to 86400 seconds",
        ));
    }
    let mut control = claim_control_dir(&request.control_dir, &request.plugin_id)?;
    let result = (|| {
        let local = request.control_dir.parent().ok_or_else(|| {
            RuntimeError::new("plugin_host_path_invalid", "missing plugin directory")
        })?;
        let mut listing = discovery::Listing::prepare(local, &request.plugin_id)?;
        let result = run_host_inner(request, &mut |ready| {
            listing.publish(ready)?;
            on_ready(ready)
        });
        with_cleanup(result, listing.retire())
    })();
    with_cleanup(result, control.cleanup())
}

fn with_cleanup(
    result: Result<HostOutcome, RuntimeError>,
    cleanup: Result<(), RuntimeError>,
) -> Result<HostOutcome, RuntimeError> {
    match (result, cleanup) {
        (Ok(outcome), Ok(())) => Ok(outcome),
        (Ok(_), Err(error)) => Err(error),
        (Err(error), Ok(())) => Err(error),
        (Err(error), Err(cleanup_error)) => Err(RuntimeError::new(
            error.code,
            format!("{}; cleanup: {}", error.detail, cleanup_error),
        )),
    }
}

fn run_host_inner(
    request: &HostRunRequest,
    on_ready: &mut impl FnMut(&HostReady) -> Result<(), RuntimeError>,
) -> Result<HostOutcome, RuntimeError> {
    let args = vec![
        "-I".into(),
        "-m".into(),
        "fragcap_plugins.host".into(),
        "serve".into(),
        "--config".into(),
        request.host_config.as_os_str().to_owned(),
        "--package-lock".into(),
        request.package_lock.as_os_str().to_owned(),
        "--delivery-grace-seconds".into(),
        request.delivery_grace_seconds.to_string().into(),
    ];
    let mut host = spawn_gated_host(&request.host_python, &args, true)?;
    let stdout = host
        .child
        .stdout
        .take()
        .ok_or_else(|| RuntimeError::new("host_stdout_closed", "host stdout unavailable"))?;
    let stderr = host
        .child
        .stderr
        .take()
        .ok_or_else(|| RuntimeError::new("host_stderr_closed", "host stderr unavailable"))?;
    let lines = stdout_reader(stdout);
    let error_prefix = stderr_reader(stderr);
    let first = take_stdout(&lines, START_TIMEOUT)?;
    let ready = match first {
        Some(line) => parse_ready(&line, &request.plugin_id)?,
        None => {
            return Err(RuntimeError::new(
                "host_exited_before_ready",
                stderr_prefix(&error_prefix),
            ))
        }
    };
    let active = request.control_dir.join(ACTIVE_NAME);
    let nonce = control_nonce()?;
    publish_control(
        &active,
        &json!({"version":1,"type":"active","plugin_id":ready.plugin_id,"host_session_id":ready.host_session_id,"run_id":ready.run_id,"nonce":nonce}),
    )?;
    on_ready(&ready)?;
    let mut stopped = false;
    let mut stopped_at: Option<Instant> = None;
    let mut terminal: Option<Vec<u8>> = None;
    let mut stdout_eof = false;
    let mut terminal_at: Option<Instant> = None;
    let mut exit: Option<std::process::ExitStatus> = None;
    let mut exited_at: Option<Instant> = None;
    (|| -> Result<HostOutcome, RuntimeError> {
        loop {
            match lines.try_recv() {
                Ok(Ok(Some(line))) if terminal.is_none() => {
                    terminal = Some(line);
                    terminal_at = Some(Instant::now());
                    // The host's daemon control reader may still be blocked
                    // on stdin after it writes its final result. Release the
                    // pipe before waiting for Python interpreter shutdown.
                    host.child.stdin.take();
                }
                Ok(Ok(Some(_))) => {
                    return Err(RuntimeError::new(
                        "host_stdout_extra",
                        "host printed more than READY and one result",
                    ))
                }
                Ok(Err(error)) => return Err(error),
                Ok(Ok(None)) if terminal.is_none() => {
                    return Err(RuntimeError::new(
                        "host_result_missing",
                        "host stdout ended before its terminal result",
                    ))
                }
                Ok(Ok(None)) => stdout_eof = true,
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) if stdout_eof => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    return Err(RuntimeError::new(
                        "host_stdout_closed",
                        "host stdout reader ended without EOF",
                    ))
                }
            }
            if exit.is_none() {
                exit = host
                    .child
                    .try_wait()
                    .map_err(|e| RuntimeError::new("host_wait_failed", e.to_string()))?;
                if exit.is_some() {
                    exited_at = Some(Instant::now());
                }
            }
            if !stopped
                && terminal.is_none()
                && exit.is_none()
                && request.control_dir.join(STOP_NAME).exists()
            {
                match relay_stop(&mut host.child, &request.control_dir, &ready, &nonce) {
                    Ok(sent) => {
                        stopped = sent;
                        if sent {
                            stopped_at = Some(Instant::now());
                        }
                    }
                    Err(error) if error.code == "plugin_stop_invalid" => { /* A rejected request cannot stop this run. */
                    }
                    Err(error) => return Err(error),
                }
            }
            if exit.is_some() && terminal.is_some() {
                if !stdout_eof {
                    match lines.recv_timeout(AFTER_EXIT_DRAIN) {
                        Ok(Ok(None)) => stdout_eof = true,
                        Ok(Ok(Some(_))) => {
                            return Err(RuntimeError::new(
                                "host_stdout_extra",
                                "host printed more than READY and one result",
                            ))
                        }
                        Ok(Err(error)) => return Err(error),
                        Err(RecvTimeoutError::Timeout) => {
                            return Err(RuntimeError::new(
                                "host_stdout_not_closed",
                                "host stdout remained open after exit",
                            ))
                        }
                        Err(RecvTimeoutError::Disconnected) => {
                            return Err(RuntimeError::new(
                                "host_stdout_closed",
                                "host stdout reader ended without EOF",
                            ))
                        }
                    }
                }
                break;
            }
            if exited_at.is_some_and(|when| when.elapsed() >= AFTER_EXIT_DRAIN) {
                break;
            }
            if stop_wait_expired(
                stopped_at,
                terminal.is_some(),
                exit.is_some(),
                Duration::from_secs(u64::from(request.delivery_grace_seconds)),
                Instant::now(),
            ) {
                return Err(RuntimeError::new(
                    "host_stop_timeout",
                    "host did not terminate after the requested stop",
                ));
            }
            if exit.is_none() && terminal_at.is_some_and(|when| when.elapsed() >= AFTER_RESULT_EXIT)
            {
                return Err(RuntimeError::new(
                    "host_exit_timeout",
                    "host stayed alive after its terminal result",
                ));
            }
            thread::sleep(POLL);
        }
        let status = exit
            .ok_or_else(|| RuntimeError::new("host_wait_failed", "host exit was not observed"))?;
        let line = terminal.ok_or_else(|| {
            RuntimeError::new("host_result_missing", stderr_prefix(&error_prefix))
        })?;
        parse_result(&line, &ready, status.code())
    })()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_stderr_never_enters_public_diagnostics() {
        let prefix = Arc::new(Mutex::new(b"secret-token-value\n".to_vec()));
        assert!(!stderr_prefix(&prefix).contains("secret-token-value"));
    }

    #[test]
    fn ready_and_result_require_matching_authoritative_ids() {
        let ready = parse_ready(br#"{"version":2,"state":"ready","plugin_id":"sample","host_session_id":"host-1","run_id":"run-1","url":"ws://127.0.0.1:1234"}"#, "sample").unwrap();
        let complete = parse_result(br#"{"version":1,"type":"host_result","host_session_id":"host-1","run_id":"run-1","status":"complete","next_seq":3,"cleanup_status":"complete"}"#, &ready, Some(0)).unwrap();
        assert!(complete.complete());
        let partial = parse_result(br#"{"version":1,"type":"host_result","host_session_id":"host-1","run_id":"run-1","status":"complete","next_seq":3,"cleanup_status":"partial","cleanup_reason":"stop_timeout"}"#, &ready, Some(1)).unwrap();
        assert!(!partial.complete());
        assert_eq!(parse_result(br#"{"version":1,"type":"host_result","host_session_id":"host-2","run_id":"run-1","status":"complete","next_seq":3,"cleanup_status":"complete"}"#, &ready, Some(0)).unwrap_err().code, "host_result_identity");
        for malformed in [
            br#"{"version":1,"type":"host_result","host_session_id":"host-1","run_id":"run-1","status":"complete","reason":"hidden_failure","next_seq":3,"cleanup_status":"complete"}"#.as_slice(),
            br#"{"version":1,"type":"host_result","host_session_id":"host-1","run_id":"run-1","status":"partial","next_seq":3,"cleanup_status":"complete"}"#.as_slice(),
            br#"{"version":1,"type":"host_result","host_session_id":"host-1","run_id":"run-1","status":"partial","reason":"plugin_failed","next_seq":3,"cleanup_status":"partial"}"#.as_slice(),
            br#"{"version":1,"type":"host_result","host_session_id":"host-1","run_id":"run-1","status":"complete","next_seq":3,"cleanup_status":"complete","cleanup_reason":"unexpected"}"#.as_slice(),
        ] {
            assert_eq!(parse_result(malformed, &ready, Some(0)).unwrap_err().code, "host_result_invalid");
        }
    }

    #[test]
    fn ready_url_is_only_an_exact_loopback_endpoint_without_a_token() {
        for url in ["ws://127.0.0.1:1", "ws://127.0.0.1:65535"] {
            let line = serde_json::to_vec(&json!({"version":2,"state":"ready","plugin_id":"sample","host_session_id":"host-1","run_id":"run-1","url":url})).unwrap();
            assert_eq!(parse_ready(&line, "sample").unwrap().url, url);
        }
        for url in [
            "ws://127.0.0.1:0",
            "ws://127.0.0.1:",
            "ws://127.0.0.1:65536",
            "ws://127.0.0.1:abc",
            "ws://127.0.0.1:1234/path",
            "ws://127.0.0.1:1234/?token=secret-token-value",
            "ws://127.0.0.1:1234#secret-token-value",
            "ws://127.0.0.1:1234@elsewhere",
            "ws://127.0.0.1:1234\nplugins.complete",
            "ws://127.0.0.2:1234",
            "wss://127.0.0.1:1234",
        ] {
            let line = serde_json::to_vec(&json!({"version":2,"state":"ready","plugin_id":"sample","host_session_id":"host-1","run_id":"run-1","url":url})).unwrap();
            let error = parse_ready(&line, "sample").unwrap_err();
            assert_eq!(error.code, "host_ready_invalid", "{url:?}");
            assert!(!error.detail.contains("secret-token-value"));
        }
    }

    #[test]
    fn stop_deadline_only_applies_while_host_ignores_stop_without_terminal() {
        let stopped_at = Instant::now();
        let grace = Duration::from_secs(3);
        let deadline = grace + AFTER_STOP_GRACE;
        assert!(!stop_wait_expired(
            None,
            false,
            false,
            grace,
            stopped_at + deadline
        ));
        assert!(!stop_wait_expired(
            Some(stopped_at),
            false,
            false,
            grace,
            stopped_at + deadline - Duration::from_nanos(1)
        ));
        assert!(stop_wait_expired(
            Some(stopped_at),
            false,
            false,
            grace,
            stopped_at + deadline
        ));
        assert!(!stop_wait_expired(
            Some(stopped_at),
            true,
            false,
            grace,
            stopped_at + deadline
        ));
        assert!(!stop_wait_expired(
            Some(stopped_at),
            false,
            true,
            grace,
            stopped_at + deadline
        ));
    }

    #[cfg(windows)]
    #[test]
    fn internal_gate_does_not_launch_an_interpreter_without_go() {
        let nonexistent = std::env::temp_dir().join(format!(
            "fragcap-s214-no-interpreter-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let args = || [nonexistent.as_os_str().to_owned()].into_iter();
        assert_eq!(
            gate_python_after_go(args(), &mut io::empty())
                .unwrap_err()
                .kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert_eq!(
            gate_python_after_go(args(), &mut [0u8].as_slice())
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            gate_python_after_go(args(), &mut [HOST_GATE_GO].as_slice())
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn stop_request_refuses_stale_identity_and_publishes_exact_one() {
        let root = std::env::temp_dir().join(format!(
            "fragcap-s214-stop-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        create_private_control_dir(&root).unwrap();
        let lock = open_control_lock(&root.join(LOCK_NAME), true).unwrap();
        publish_control(&root.join(ACTIVE_NAME), &json!({"version":1,"type":"active","plugin_id":"sample","host_session_id":"host-1","run_id":"run-1","nonce":"test-nonce"})).unwrap();
        assert_eq!(
            request_stop(&root, "sample", "host-old", "run-1")
                .unwrap_err()
                .code,
            "plugin_stop_identity"
        );
        assert!(!root.join(STOP_NAME).exists());
        request_stop(&root, "sample", "host-1", "run-1").unwrap();
        let request: Value =
            serde_json::from_slice(&bounded_file(&root.join(STOP_NAME), MAX_STOP_LINE).unwrap())
                .unwrap();
        assert_eq!(request["host_session_id"], "host-1");
        assert_eq!(request["nonce"], "test-nonce");
        assert_eq!(
            request_stop(&root, "sample", "host-1", "run-1")
                .unwrap_err()
                .code,
            "plugin_control_publish"
        );
        fs::remove_file(root.join(STOP_NAME)).unwrap();
        fs::remove_file(root.join(ACTIVE_NAME)).unwrap();
        drop(lock);
        fs::remove_file(root.join(LOCK_NAME)).unwrap();
        fs::remove_dir(&root).unwrap();
    }

    #[test]
    fn control_lock_blocks_competing_run_and_recovers_abandoned_records() {
        let root = std::env::temp_dir().join(format!(
            "fragcap-s214-recovery-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut first = claim_control_dir(&root, "sample").unwrap();
        assert_eq!(
            claim_control_dir(&root, "sample").err().unwrap().code,
            "plugin_control_busy"
        );
        first.cleanup().unwrap();
        drop(first);

        // Reuse the same process ID deliberately: the OS-held lock, not PID,
        // decides whether an old READY record still has a running owner.
        publish_control(&root.join(ACTIVE_NAME), &json!({"version":1,"type":"active","plugin_id":"sample","host_session_id":"old-host","run_id":"old-run","nonce":"old-nonce"})).unwrap();
        publish_control(&root.join(STOP_NAME), &json!({"version":1,"type":"stop","plugin_id":"sample","host_session_id":"old-host","run_id":"old-run","nonce":"old-nonce"})).unwrap();
        assert_eq!(
            request_stop(&root, "sample", "old-host", "old-run")
                .unwrap_err()
                .code,
            "plugin_not_running"
        );
        let mut second = claim_control_dir(&root, "sample").unwrap();
        assert!(!root.join(ACTIVE_NAME).exists());
        assert!(!root.join(STOP_NAME).exists());
        second.cleanup().unwrap();
        drop(second);

        fs::write(root.join("unknown.txt"), b"leave me").unwrap();
        assert_eq!(
            claim_control_dir(&root, "sample").err().unwrap().code,
            "plugin_control_unproven"
        );
        assert!(root.join("unknown.txt").exists());
        fs::remove_file(root.join("unknown.txt")).unwrap();
        fs::remove_file(root.join(LOCK_NAME)).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn interrupted_control_publish_recovers_only_proven_temporary_files() {
        let root = std::env::temp_dir().join(format!(
            "fragcap-s214-interrupted-publish-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut first = claim_control_dir(&root, "sample").unwrap();
        first.cleanup().unwrap();
        drop(first);

        let pid = std::process::id();
        let partial = root.join(format!(".active.json.{pid}.1.tmp"));
        let complete = root.join(format!(".stop.request.{pid}.2.tmp"));
        fs::write(&partial, b"{\"host_session_id\":").unwrap();
        fs::write(&complete, serde_json::to_vec(&json!({"version":1,"type":"stop","plugin_id":"sample","host_session_id":"old-host","run_id":"old-run","nonce":"old-nonce"})).unwrap()).unwrap();
        let mut recovered = claim_control_dir(&root, "sample").unwrap();
        assert!(!partial.exists());
        assert!(!complete.exists());
        recovered.cleanup().unwrap();
        drop(recovered);

        let foreign = root.join(format!(".active.json.{pid}.3.tmp"));
        fs::write(&foreign, serde_json::to_vec(&json!({"version":1,"type":"active","plugin_id":"other","host_session_id":"old-host","run_id":"old-run","nonce":"old-nonce"})).unwrap()).unwrap();
        assert_eq!(
            claim_control_dir(&root, "sample").err().unwrap().code,
            "plugin_control_unproven"
        );
        assert!(foreign.exists());
        fs::remove_file(foreign).unwrap();

        let unknown = root.join(format!(".active.json.{pid}.4.tmp.extra"));
        fs::write(&unknown, b"{}").unwrap();
        assert_eq!(
            claim_control_dir(&root, "sample").err().unwrap().code,
            "plugin_control_unproven"
        );
        assert!(unknown.exists());
        fs::remove_file(unknown).unwrap();
        fs::remove_file(root.join(LOCK_NAME)).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn stdout_lines_have_a_finite_bound() {
        assert_eq!(
            read_line_bounded(&mut b"ok\n".as_slice()).unwrap(),
            Some(b"ok".to_vec())
        );
        assert_eq!(
            read_line_bounded(&mut b"partial".as_slice())
                .unwrap_err()
                .code,
            "host_control_truncated"
        );
        let oversize = vec![b'a'; MAX_CONTROL_LINE + 1];
        assert_eq!(
            read_line_bounded(&mut oversize.as_slice())
                .unwrap_err()
                .code,
            "host_control_oversized"
        );
    }

    #[test]
    fn stop_control_rejects_wrong_nonce_and_extra_fields() {
        let ready = HostReady {
            plugin_id: "sample".into(),
            host_session_id: "host-1".into(),
            run_id: "run-1".into(),
            url: "ws://127.0.0.1:1234".into(),
        };
        let nonce = control_nonce().unwrap();
        let mut wrong_nonce = nonce.clone();
        wrong_nonce.replace_range(0..1, if nonce.starts_with('0') { "1" } else { "0" });
        let valid = json!({"version":1,"type":"stop","plugin_id":"sample","host_session_id":"host-1","run_id":"run-1","nonce":nonce});
        assert!(stop_matches(&valid, &ready, &nonce));
        assert!(!stop_matches(&valid, &ready, &wrong_nonce));
        let mut extra = valid;
        extra["unexpected"] = json!(true);
        assert!(!stop_matches(&extra, &ready, &nonce));
    }

    #[cfg(windows)]
    #[test]
    fn control_directory_has_protected_dacl_and_refuses_reuse() {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Security::{
            GetFileSecurityW, GetSecurityDescriptorControl, DACL_SECURITY_INFORMATION,
            OWNER_SECURITY_INFORMATION,
        };
        use windows_sys::Win32::System::SystemServices::SE_DACL_PROTECTED;

        let root = std::env::temp_dir().join(format!(
            "fragcap-s214-acl-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        create_private_control_dir(&root).unwrap();
        assert_eq!(
            create_private_control_dir(&root).unwrap_err().code,
            "plugin_control_acl"
        );
        let name: Vec<u16> = root.as_os_str().encode_wide().chain(Some(0)).collect();
        let flags = DACL_SECURITY_INFORMATION | OWNER_SECURITY_INFORMATION;
        let mut size = 0;
        unsafe { GetFileSecurityW(name.as_ptr(), flags, std::ptr::null_mut(), 0, &mut size) };
        assert!(size > 0);
        let mut descriptor = vec![0u8; size as usize];
        assert_ne!(
            unsafe {
                GetFileSecurityW(
                    name.as_ptr(),
                    flags,
                    descriptor.as_mut_ptr().cast(),
                    size,
                    &mut size,
                )
            },
            0
        );
        let mut control = 0;
        let mut revision = 0;
        assert_ne!(
            unsafe {
                GetSecurityDescriptorControl(
                    descriptor.as_mut_ptr().cast(),
                    &mut control,
                    &mut revision,
                )
            },
            0
        );
        assert_ne!(u32::from(control) & SE_DACL_PROTECTED, 0);
        // A crash after directory creation but before lock creation leaves
        // only this protected empty directory. It can claim a new lock.
        fs::write(root.join("unknown.txt"), b"unrelated").unwrap();
        assert_eq!(
            claim_control_dir(&root, "sample").err().unwrap().code,
            "plugin_control_unproven"
        );
        fs::remove_file(root.join("unknown.txt")).unwrap();
        let mut recovered = claim_control_dir(&root, "sample").unwrap();
        assert!(root.join(LOCK_NAME).is_file());
        recovered.cleanup().unwrap();
        drop(recovered);
        fs::remove_file(root.join(LOCK_NAME)).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
