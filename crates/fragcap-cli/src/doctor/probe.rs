// SPDX-License-Identifier: Apache-2.0

//! Gathering the real environment facts `doctor` classifies.
//!
//! Classifiers remain pure over injected [`Inputs`] (see [`super::checks`]).
//! Observation ownership and delayed progress are tested with injected work,
//! without probing the host. This module only reads the machine, and it
//! never installs, downloads, or modifies the capture driver, which is the
//! Licensing section's rule made mechanical here rather than remembered.
//!
//! A non-Windows build returns a minimal [`Inputs`] so the command still runs
//! and classifies, which is what keeps `doctor` exercised on any target.

use std::path::PathBuf;
use std::time::{Duration, Instant};

#[cfg(any(test, all(feature = "live", windows)))]
use fragcap::core::{is_loopback_adapter, InterfaceInventory, SourceError};

use super::progress::{PendingPhases, ProbeName};
use super::{
    DeepCaptureCa, DeepCaptureInputs, Inputs, PacketApiReadiness, Privilege, ProxyBackendInfo,
    Subsystem,
};

/// Probe the DLL as this process would use it, before any delayed pcap import.
/// A marker file in System32 is insufficient when the DLL or one of its own
/// dependencies cannot load. The probe opens no capture device or trace.
#[cfg(all(feature = "live", windows))]
pub(crate) fn effective_packet_api() -> PacketApiReadiness {
    // These are the delayed imports reached by interface enumeration and the
    // ordinary live source. Checking them now keeps an incompatible DLL from
    // crashing after session effects begin.
    const REQUIRED: &[&[u8]] = &[
        b"pcap_findalldevs\0",
        b"pcap_freealldevs\0",
        b"pcap_create\0",
        b"pcap_set_snaplen\0",
        b"pcap_set_promisc\0",
        b"pcap_set_timeout\0",
        b"pcap_activate\0",
        b"pcap_datalink\0",
        b"pcap_compile\0",
        b"pcap_setfilter\0",
        b"pcap_freecode\0",
        b"pcap_next_ex\0",
        b"pcap_stats\0",
        b"pcap_geterr\0",
        b"pcap_close\0",
    ];
    probe_packet_api_module(std::ffi::OsStr::new("wpcap.dll"), REQUIRED)
}

/// Run the exact production loader and export checks against a selected DLL.
/// The parameter permits native tests to exercise load failure and missing
/// exports without altering the installed packet driver or DLL search path.
#[cfg(all(feature = "live", windows))]
fn probe_packet_api_module(name: &std::ffi::OsStr, required: &[&[u8]]) -> PacketApiReadiness {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::System::LibraryLoader::{
        FreeLibrary, GetModuleFileNameW, GetProcAddress, LoadLibraryExW, LoadLibraryW,
        LOAD_LIBRARY_AS_DATAFILE_EXCLUSIVE,
    };

    let wide_name = name
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    // SAFETY: `wide_name` is NUL-terminated and remains alive through the call.
    let module = unsafe { LoadLibraryW(wide_name.as_ptr()) };
    if module == 0 {
        let error = std::io::Error::last_os_error();
        // ERROR_MOD_NOT_FOUND (126) can name either the selected DLL or one
        // of its imports. Map the same name as inert data, with the same DLL
        // search path, so a present top-level DLL with a missing dependency
        // remains "unloadable". This mapping runs no DLL code and is freed
        // immediately. Other loader errors are never inferred to be absence.
        if error.raw_os_error() == Some(126) {
            // SAFETY: the filename is NUL-terminated and remains alive through
            // the call; the returned data mapping is freed below if successful.
            let data = unsafe {
                LoadLibraryExW(wide_name.as_ptr(), 0, LOAD_LIBRARY_AS_DATAFILE_EXCLUSIVE)
            };
            if data != 0 {
                // SAFETY: this releases only the inert data-file mapping.
                unsafe { FreeLibrary(data) };
            } else if matches!(
                std::io::Error::last_os_error().raw_os_error(),
                Some(2 | 3 | 126)
            ) {
                return PacketApiReadiness::Missing;
            }
        }
        return PacketApiReadiness::Unloadable(format!(
            "{} or a required dependency could not load: {error}",
            name.to_string_lossy()
        ));
    }

    let missing = required.iter().find(|symbol| {
        // SAFETY: the module is live and each symbol is NUL-terminated.
        unsafe { GetProcAddress(module, symbol.as_ptr()) }.is_none()
    });
    let mut path = vec![0u16; 32_768];
    // SAFETY: the module is live and `path` is a writable UTF-16 buffer.
    let length = unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) };
    let module_path = if length == 0 || length as usize >= path.len() {
        None
    } else {
        Some(std::path::PathBuf::from(std::ffi::OsString::from_wide(
            &path[..length as usize],
        )))
    };
    // SAFETY: this balances the successful LoadLibraryW above, exactly once.
    unsafe { FreeLibrary(module) };
    if let Some(symbol) = missing {
        let symbol = std::str::from_utf8(&symbol[..symbol.len() - 1]).unwrap_or("unknown");
        PacketApiReadiness::Unloadable(format!(
            "{} lacks required {symbol} entry point",
            name.to_string_lossy()
        ))
    } else {
        PacketApiReadiness::Loadable {
            module: module_path,
        }
    }
}

#[cfg(all(windows, not(feature = "live")))]
pub(crate) fn effective_packet_api() -> PacketApiReadiness {
    PacketApiReadiness::NotBuilt
}

/// Receives progress events around doctor probe groups.
pub trait ProbeObserver {
    /// A probe has started.
    fn begin(&mut self, probe: ProbeName);

    /// A probe has completed after `elapsed`.
    fn complete(&mut self, probe: ProbeName, elapsed: Duration);

    /// Work is still pending, without any inferred readiness verdict.
    fn waiting(&mut self, _probe: ProbeName, _elapsed: Duration) {}
}

/// An observer that keeps the existing silent behavior.
pub struct NoopObserver;

impl ProbeObserver for NoopObserver {
    fn begin(&mut self, _probe: ProbeName) {}

    fn complete(&mut self, _probe: ProbeName, _elapsed: Duration) {}
}

pub(crate) fn observe<T>(
    observer: &mut dyn ProbeObserver,
    probe: ProbeName,
    work: impl FnOnce() -> T,
) -> T {
    observe_with(observer, probe, |_| work())
}

fn observe_with<T>(
    observer: &mut dyn ProbeObserver,
    probe: ProbeName,
    work: impl FnOnce(&mut dyn ProbeObserver) -> T,
) -> T {
    observer.begin(probe);
    let started = Instant::now();
    let value = work(observer);
    observer.complete(probe, started.elapsed());
    value
}

enum ProbeEvent {
    Begin(ProbeName, Instant),
    Complete(ProbeName, Duration),
}

struct ChannelObserver(std::sync::mpsc::SyncSender<ProbeEvent>);

impl ProbeObserver for ChannelObserver {
    fn begin(&mut self, probe: ProbeName) {
        let _ = self.0.send(ProbeEvent::Begin(probe, Instant::now()));
    }

    fn complete(&mut self, probe: ProbeName, elapsed: Duration) {
        let _ = self.0.send(ProbeEvent::Complete(probe, elapsed));
    }
}

/// Run serial probe work with caller-thread progress during blocking calls.
///
/// The sole worker is scoped and explicitly joined. Elapsed waiting is never a
/// timeout or a reason to abandon work. Borrowed output writers stay on the
/// caller thread; the finite channel carries only fixed phase/timing facts.
pub(crate) fn run_observed<T: Send>(
    observer: &mut dyn ProbeObserver,
    work: impl FnOnce(&mut dyn ProbeObserver) -> T + Send,
) -> T {
    std::thread::scope(|scope| {
        // Inside the closure so coordinator unwind drops/disconnects the
        // receiver before scope joins. Otherwise a full channel could deadlock
        // the worker during unwinding. Disconnected sends are best effort.
        let (sender, receiver) = std::sync::mpsc::sync_channel(16);
        let worker = scope.spawn(move || work(&mut ChannelObserver(sender)));
        let mut pending = PendingPhases::default();
        let apply =
            |event, pending: &mut PendingPhases, observer: &mut dyn ProbeObserver| match event {
                ProbeEvent::Begin(name, started) => {
                    pending.begin(name, started);
                    observer.begin(name);
                }
                ProbeEvent::Complete(name, elapsed) => {
                    pending.complete(name);
                    observer.complete(name, elapsed);
                }
            };
        'events: loop {
            match receiver.recv_timeout(pending.delay(Instant::now())) {
                Ok(event) => apply(event, &mut pending, observer),
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    // Settle any completions already queued at the timer edge
                    // before describing work as pending.
                    loop {
                        match receiver.try_recv() {
                            Ok(event) => apply(event, &mut pending, observer),
                            Err(std::sync::mpsc::TryRecvError::Empty) => break,
                            Err(std::sync::mpsc::TryRecvError::Disconnected) => break 'events,
                        }
                    }
                    if let Some((name, elapsed)) = pending.waiting(Instant::now()) {
                        observer.waiting(name, elapsed);
                    }
                }
            }
        }
        match worker.join() {
            Ok(value) => value,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}

/// The analyzer extcap directories (per-user and machine-wide) and whether a
/// fragcap binary is installed in each, read-only.
///
/// Detection only: this reads the directories to see whether the binary has been
/// copied there and installs, downloads, and copies nothing, which is the
/// Licensing rule and constitution P-1 made mechanical (specification 14.5).
/// Returns `(user_dir, user_installed, system_dir, system_installed)`.
fn extcap_status() -> (Option<PathBuf>, bool, Option<PathBuf>, bool) {
    let present = |dir: &Option<PathBuf>| {
        dir.as_ref()
            .map(|d| d.join(crate::paths::EXTCAP_BINARY).exists())
            .unwrap_or(false)
    };
    let user_dir = crate::paths::extcap_dir();
    let system_dir = crate::paths::system_extcap_dir();
    let user_installed = present(&user_dir);
    let system_installed = present(&system_dir);
    (user_dir, user_installed, system_dir, system_installed)
}

/// Whether the process-event tracing capability is built into this binary, and
/// whether its session can open.
///
/// `None` when the `etw` feature is not compiled in, a non-blocking skip. When
/// it is, this reports whether a session could be opened, which is what the
/// tracing check turns a blocking verdict on while elevated.
fn tracing_availability() -> Option<bool> {
    #[cfg(all(windows, feature = "etw"))]
    {
        tracing_availability_with(|| {
            fragcap::EtwWatcher::probe_session("fragcap-doctor-probe").is_ok()
        })
    }
    #[cfg(not(all(windows, feature = "etw")))]
    {
        None
    }
}

#[cfg(any(test, all(windows, feature = "etw")))]
fn tracing_availability_with(probe: impl FnOnce() -> bool) -> Option<bool> {
    Some(probe())
}

/// Whether the live capture backend is compiled into this binary.
///
/// Presence is a compile-time fact, so this is `Some(true)` when the `live`
/// feature is on and `None` when it is not, mirroring [`tracing_availability`].
/// A binary built without it cannot capture, which the check turns into a
/// blocking verdict rather than a downstream "no interfaces" symptom.
fn live_availability() -> Option<bool> {
    #[cfg(feature = "live")]
    {
        Some(true)
    }
    #[cfg(not(feature = "live"))]
    {
        None
    }
}

/// Whether the socket-table attribution backend is compiled into this binary.
///
/// `Some(true)` when the `socket-table` feature is on, `None` when it is not.
/// Absence degrades attribution (ETW may still cover it), so the check treats it
/// as a non-blocking concern.
fn socket_table_availability() -> Option<bool> {
    #[cfg(feature = "socket-table")]
    {
        Some(true)
    }
    #[cfg(not(feature = "socket-table"))]
    {
        None
    }
}

/// The enumerated interfaces and the three-valued loopback state, read from the
/// live capture backend.
///
/// The backend is linked only under the `live` feature on Windows, so the
/// `#[cfg(not(...))]` fallback returns an empty interface set and an undetermined
/// loopback. That fallback is load-bearing: it keeps the default `cargo test
/// --workspace` (no features) and the platform-neutral `fragcap-core` build
/// compiling (constitution P-2). This mirrors [`live_availability`]. The old
/// probe hardcoded the empty set and guessed loopback from an unrelated file;
/// both are gone.
fn live_probe(wpcap_loadable: bool) -> (Vec<super::IfaceInfo>, Option<bool>, Option<String>) {
    #[cfg(all(feature = "live", windows))]
    {
        // wpcap.dll is a delay-load import (crates/fragcap-cli/build.rs), so the
        // first call that reaches it forces the load. Both fragcap::enumerate and
        // fragcap::detect_driver call pcap::Device::list, and when the DLL cannot
        // be resolved that load raises a delay-load exception (0xC06D007E,
        // MOD_NOT_FOUND) that aborts the process before the Result-based guards
        // inside those functions can run. So the live backend is touched only when
        // wpcap.dll is loadable (see the gate in gather_windows). When it is not,
        // nothing was attempted, so this is not a probe failure: the interface set
        // is empty with no error, and the npcap / winpcap-api checks (not the
        // interface check) carry the remediation. Without this gate `doctor` could
        // not run on the very machine that most needs it to run and say what to
        // install.
        live_probe_with(wpcap_loadable, fragcap::enumerate)
    }
    #[cfg(not(all(feature = "live", windows)))]
    {
        // Enumeration was not attempted (the backend is not linked); that is not
        // a failure, so the error is None and the classifier attributes the empty
        // set to the missing backend.
        let _ = wpcap_loadable;
        (Vec::new(), None, None)
    }
}

#[cfg(any(test, all(feature = "live", windows)))]
fn live_probe_with(
    wpcap_loadable: bool,
    enumerate: impl FnOnce() -> Result<InterfaceInventory, SourceError>,
) -> (Vec<super::IfaceInfo>, Option<bool>, Option<String>) {
    if !wpcap_loadable {
        return (Vec::new(), None, None);
    }

    // A failed enumeration is preserved as an error string rather than
    // flattened to an empty set, so the classifier does not report a probe that
    // could not run as an observed-empty machine (P-9). Loopback stays unknown
    // because no absence was observed.
    let inventory = match enumerate() {
        Ok(inventory) => inventory,
        Err(err) => return (Vec::new(), None, Some(err.to_string())),
    };

    let loopback = Some(
        inventory
            .interfaces
            .iter()
            .any(|record| is_loopback_adapter(record.is_loopback, record.description.as_deref())),
    );
    let interfaces = inventory
        .interfaces
        .iter()
        .map(|record| super::IfaceInfo {
            name: record.name.to_string(),
            addr: record.addresses.first().map(|addr| addr.to_string()),
            up: record.is_up,
            is_virtual: fragcap::core::virtual_verdict(record).is_virtual(),
        })
        .collect();

    (interfaces, loopback, None)
}

/// The identity facts: which fragcap produced this report and where it keeps its
/// per-user data. All read-only and computed regardless of whether the paths
/// exist yet.
fn identity_fields() -> (String, Option<PathBuf>, Option<PathBuf>, Option<PathBuf>) {
    (
        env!("CARGO_PKG_VERSION").to_string(),
        std::env::current_exe().ok(),
        crate::paths::default_catalog_db_path(),
        crate::paths::default_local_db_path(),
    )
}

fn storage_observations() -> Vec<super::StorageObservation> {
    let mut observations = Vec::new();
    if let Err(error) = crate::paths::storage_root() {
        observations.push(super::StorageObservation {
            name: "current-user storage root".to_string(),
            selected: PathBuf::new(),
            source: "current-user default".to_string(),
            existence: "unavailable".to_string(),
            effective: None,
            redirected: None,
            reason: Some(error.to_string()),
        });
    }
    let selection = if std::env::var_os(crate::paths::STORAGE_ROOT_ENV).is_some() {
        "storage-root override"
    } else {
        "current-user default"
    };
    let catalog = crate::paths::catalog_db_path(None)
        .map(|path| (path, "FRAGCAP_CATALOG_DB"))
        .or_else(|| crate::paths::default_catalog_db_path().map(|path| (path, selection)));
    let local = crate::paths::local_db_path(None)
        .map(|path| (path, "FRAGCAP_LOCAL_DB"))
        .or_else(|| crate::paths::default_local_db_path().map(|path| (path, selection)));
    let session = crate::paths::deep_capture_session_dir().map(|path| {
        let source = if std::env::var_os(crate::paths::SESSION_DIR_ENV).is_some() {
            "FRAGCAP_SESSION_DIR"
        } else {
            selection
        };
        (path, source)
    });
    for (name, selected) in [
        ("catalog storage", catalog),
        ("local storage", local),
        ("session storage location", session.clone()),
    ] {
        if let Some((path, source)) = selected {
            observations.push(crate::paths::observe_storage(name, path, source));
        }
    }
    if let Some((session, source)) = session {
        observations.push(crate::paths::observe_storage(
            "session owner registry",
            session.join(super::residue::SESSION_OWNER_REGISTRY),
            source,
        ));
    }
    if std::env::var_os(crate::paths::STORAGE_ROOT_ENV).is_none() {
        match crate::storage_transition::legacy_roots() {
            Ok(roots) => {
                for root in roots {
                    for (name, relative) in [
                        ("legacy catalog storage", "catalog.db"),
                        ("legacy local storage", "local.db"),
                        ("legacy session storage", "sessions"),
                    ] {
                        let path = root.join(relative);
                        match std::fs::symlink_metadata(&path) {
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                            _ => observations.push(crate::paths::observe_storage(
                                name,
                                path,
                                "legacy retained",
                            )),
                        }
                    }
                }
            }
            Err(error) => observations.push(super::StorageObservation {
                name: "legacy storage inventory".to_string(),
                selected: PathBuf::new(),
                source: "legacy retained".to_string(),
                existence: "unavailable".to_string(),
                effective: None,
                redirected: None,
                reason: Some(error.to_string()),
            }),
        }
    }
    observations
}

/// The npcap version, read from the `wpcap.dll` FileVersion resource, or the
/// literal "installed" when it cannot be read.
///
/// This is a read-only version-resource query on a file path: it opens no
/// process handle, loads no library, and needs no elevation, so constitution
/// P-1 is not engaged. Any failure falls back to "installed" so the report never
/// claims a version it did not actually read (P-9).
#[cfg(windows)]
fn npcap_version(wpcap: &std::path::Path) -> String {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
    };

    const FALLBACK: &str = "installed";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let path: Vec<u16> = wpcap
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: `path` is a live, null-terminated UTF-16 string; `handle` is a
    // live out-param the API writes and the size query otherwise ignores.
    let size = unsafe {
        let mut handle: u32 = 0;
        GetFileVersionInfoSizeW(path.as_ptr(), &mut handle)
    };
    if size == 0 {
        return FALLBACK.to_string();
    }

    let mut buf: Vec<u8> = vec![0u8; size as usize];
    // SAFETY: `buf` is exactly `size` bytes, matching the value just returned;
    // `path` is the same live null-terminated string.
    let ok = unsafe { GetFileVersionInfoW(path.as_ptr(), 0, size, buf.as_mut_ptr() as *mut _) };
    if ok == 0 {
        return FALLBACK.to_string();
    }

    // The translation table: the first (language, codepage) pair names the
    // StringFileInfo sub-block that carries the human FileVersion string.
    let mut val_ptr: *mut core::ffi::c_void = core::ptr::null_mut();
    let mut val_len: u32 = 0;
    let translation = wide("\\VarFileInfo\\Translation");
    // SAFETY: `buf` holds a valid version-info block of `size` bytes;
    // `translation` is a live null-terminated string; the out params are live.
    let ok = unsafe {
        VerQueryValueW(
            buf.as_ptr() as *const _,
            translation.as_ptr(),
            &mut val_ptr,
            &mut val_len,
        )
    };
    if ok == 0 || val_ptr.is_null() || val_len < 4 {
        return FALLBACK.to_string();
    }
    // SAFETY: the len check guarantees at least two u16 at `val_ptr`.
    let (lang, codepage) = unsafe {
        let p = val_ptr as *const u16;
        (*p, *p.add(1))
    };

    let subblock = format!("\\StringFileInfo\\{lang:04x}{codepage:04x}\\FileVersion");
    let subblock = wide(&subblock);
    let mut str_ptr: *mut core::ffi::c_void = core::ptr::null_mut();
    let mut str_len: u32 = 0;
    // SAFETY: as the translation query above; `subblock` is live and null
    // terminated.
    let ok = unsafe {
        VerQueryValueW(
            buf.as_ptr() as *const _,
            subblock.as_ptr(),
            &mut str_ptr,
            &mut str_len,
        )
    };
    if ok == 0 || str_ptr.is_null() || str_len == 0 {
        return FALLBACK.to_string();
    }
    // `str_len` is the length in characters, including the trailing null.
    // SAFETY: `str_ptr` points to `str_len` u16 code units per the API contract.
    let value = unsafe {
        let slice = std::slice::from_raw_parts(str_ptr as *const u16, str_len as usize);
        String::from_utf16_lossy(slice)
    };
    let value = value.trim_end_matches('\0').trim();
    if value.is_empty() {
        FALLBACK.to_string()
    } else {
        value.to_string()
    }
}

/// Count the registered target entries in the local store, for the no-targets
/// check. Resolves the store path the same way the discovery action does, honoring
/// the `FRAGCAP_LOCAL_DB` override, so the count and the action it drives read the
/// same store (the identity section shows the default path, which may differ). A
/// store path that does not exist yet is a real empty store (zero entries),
/// reported without opening anything so the read-only probe creates no file. An
/// existing store that cannot be opened or read returns `None` (undetermined),
/// never a fabricated zero (P-9).
fn read_target_entry_count() -> Option<usize> {
    let path = crate::paths::local_db_path(None).or_else(crate::paths::default_local_db_path)?;
    if !path.exists() {
        return Some(0);
    }
    let store = fragcap::targets::Store::open(&path).ok()?;
    store.targets().ok().map(|targets| targets.len())
}

fn deep_capture_probe(observer: &mut dyn ProbeObserver) -> DeepCaptureInputs {
    let session_dir = crate::paths::deep_capture_session_dir();
    let session_dir_present = session_dir.as_ref().is_some_and(|p| p.is_dir());
    #[cfg(windows)]
    let native_residue = observe(observer, ProbeName::NativeResidueInventory, || {
        let mut inventory = super::residue::inventory(session_dir.as_deref());
        match crate::storage_transition::legacy_session_roots() {
            Ok(roots) => {
                for root in roots {
                    let previous = super::residue::inventory(Some(&root));
                    inventory.findings.extend(previous.findings);
                    inventory.limitations.extend(previous.limitations);
                }
            }
            Err(error) => inventory
                .limitations
                .push(format!("legacy-session-inventory: {error}")),
        }
        inventory
    });
    #[cfg(not(windows))]
    let mut native_residue = observe(observer, ProbeName::NativeResidueInventory, || {
        super::residue::inventory(session_dir.as_deref())
    });
    #[cfg(not(windows))]
    native_residue
        .findings
        .push(super::residue::ResourceFinding {
            session_id: "platform".to_string(),
            bundle: std::path::PathBuf::new(),
            resource_id: "native-runtime".to_string(),
            kind: "runtime".to_string(),
            state: "unsupported".to_string(),
            health: super::residue::ResidueHealth::Unsupported,
            recoverable: false,
            ownership_authority: "platform".to_string(),
            detail: "native Deep Capture is available only on Windows".to_string(),
        });
    let scan = observe(observer, ProbeName::ManifestArtifactScan, || {
        let mut scan = scan_deep_capture_root(session_dir.as_deref());
        match crate::storage_transition::legacy_session_roots() {
            Ok(roots) => {
                for root in roots {
                    let previous = scan_deep_capture_root(Some(&root));
                    scan.stale_manifests.extend(previous.stale_manifests);
                    scan.stale_tls_key_logs.extend(previous.stale_tls_key_logs);
                    scan.sensitive_artifacts
                        .extend(previous.sensitive_artifacts);
                    scan.manifests.extend(previous.manifests);
                    scan.errors.extend(previous.errors);
                }
            }
            Err(error) => scan
                .errors
                .push(format!("legacy-session-inventory: {error}")),
        }
        scan
    });
    let (proxy_backend, proxy_backend_error) = proxy_backend_status();
    let ca = if scan.errors.is_empty() {
        probe_ca(&scan.manifests, observer)
    } else {
        DeepCaptureCa::Unknown(scan.errors.join("; "))
    };
    DeepCaptureInputs {
        session_dir,
        session_dir_present,
        proxy_backend,
        proxy_backend_error,
        ipv4_loopback: observe(observer, ProbeName::Ipv4Loopback, || {
            loopback_readiness("127.0.0.1:0")
        }),
        ipv6_loopback: observe(observer, ProbeName::Ipv6Loopback, || {
            loopback_readiness("[::1]:0")
        }),
        analyzer_keylog_configured: std::env::var_os("SSLKEYLOGFILE").is_some(),
        ca,
        native_residue,
    }
}

fn loopback_readiness(address: &str) -> super::LoopbackReadiness {
    match std::net::TcpListener::bind(address) {
        Ok(listener) => {
            drop(listener);
            super::LoopbackReadiness::Ready
        }
        Err(error) => super::LoopbackReadiness::Unavailable(error.to_string()),
    }
}

fn scan_deep_capture_root(root: Option<&std::path::Path>) -> DeepCaptureScan {
    root.filter(|path| path.is_dir())
        .map(scan_deep_capture_residue)
        .unwrap_or_default()
}

#[derive(Default)]
struct DeepCaptureScan {
    stale_manifests: Vec<PathBuf>,
    stale_tls_key_logs: Vec<PathBuf>,
    sensitive_artifacts: Vec<PathBuf>,
    manifests: Vec<PathBuf>,
    errors: Vec<String>,
}

fn scan_deep_capture_residue(root: &std::path::Path) -> DeepCaptureScan {
    struct ScanState<'a> {
        stale_manifests: &'a mut Vec<PathBuf>,
        stale_tls_key_logs: &'a mut Vec<PathBuf>,
        sensitive_artifacts: &'a mut Vec<PathBuf>,
        manifests: &'a mut Vec<PathBuf>,
        errors: &'a mut Vec<String>,
        deadline: std::time::Instant,
        seen_directories: std::collections::BTreeSet<PathBuf>,
    }

    fn walk(dir: &std::path::Path, depth: usize, visited: &mut usize, state: &mut ScanState<'_>) {
        if !state.seen_directories.insert(dir.to_path_buf()) {
            return;
        }
        if depth > 8 {
            push_scan_error(
                state.errors,
                format!("session scan reached the depth limit at {}", dir.display()),
            );
            return;
        }
        if std::time::Instant::now() >= state.deadline {
            push_scan_error(
                state.errors,
                "session scan reached its five-second deadline; additional sessions are unresolved"
                    .to_string(),
            );
            return;
        }
        if let Err(error) = super::residue::reject_reparse_ancestors(dir) {
            push_scan_error(
                state.errors,
                format!("session scan refused {}: {error}", dir.display()),
            );
            return;
        }
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(err) => {
                state
                    .errors
                    .push(format!("could not read {}: {err}", dir.display()));
                return;
            }
        };
        let mut local_files = 0usize;
        for entry in entries {
            if std::time::Instant::now() >= state.deadline {
                push_scan_error(
                    state.errors,
                    "session scan reached its five-second deadline; additional sessions are unresolved".to_string(),
                );
                break;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(err) => {
                    state.errors.push(format!(
                        "could not read an entry in {}: {err}",
                        dir.display()
                    ));
                    continue;
                }
            };
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(err) => {
                    push_scan_error(
                        state.errors,
                        format!("could not inspect {}: {err}", entry.path().display()),
                    );
                    continue;
                }
            };
            let path = entry.path();
            if path.file_name().is_some_and(|name| {
                name == super::residue::SESSION_OWNER_REGISTRY
                    || name == crate::session_gc::RETIREMENTS
            }) {
                continue;
            }
            match path.symlink_metadata() {
                Ok(metadata) if super::residue::is_reparse(&metadata) => {
                    push_scan_error(
                        state.errors,
                        format!("session scan refused reparse entry {}", path.display()),
                    );
                    continue;
                }
                Err(error) => {
                    push_scan_error(
                        state.errors,
                        format!("could not inspect {}: {error}", path.display()),
                    );
                    continue;
                }
                _ => {}
            }
            if file_type.is_dir() {
                walk(&path, depth + 1, visited, state);
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            local_files += 1;
            if local_files > 200 {
                if local_files == 201 {
                    push_scan_error(
                        state.errors,
                        format!(
                            "session scan reached the 200-entry limit for regular files in {}",
                            dir.display()
                        ),
                    );
                }
                continue;
            }
            *visited += 1;
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name == "manifest.json" {
                push_unique(state.manifests, path.clone());
                manifest_declared_artifacts(
                    &path,
                    state.stale_tls_key_logs,
                    state.sensitive_artifacts,
                );
                if manifest_cleanup_unfinished(&path) {
                    push_unique(state.stale_manifests, path.clone());
                }
            }
            if name == fragcap::deep_capture::MANIFEST_PREFIX {
                push_unique(state.stale_manifests, path.clone());
            }
            if name == fragcap::deep_capture::RESOURCE_JOURNAL {
                push_unique(state.sensitive_artifacts, path.clone());
                match fragcap::deep_capture::read_resource_journal(&path) {
                    Ok(prefix)
                        if prefix.status == fragcap::deep_capture::JournalStatus::CrashPrefix
                            && (!prefix.recovery_plan().actions.is_empty()
                                || !prefix.recovery_plan().refusals.is_empty()) =>
                    {
                        push_unique(state.stale_manifests, path.clone());
                    }
                    Ok(_) => {}
                    Err(error) => push_scan_error(
                        state.errors,
                        format!("could not read {}: {error}", path.display()),
                    ),
                }
            }
            if name.eq_ignore_ascii_case("tls-keylog.log")
                || name.eq_ignore_ascii_case("sslkeylog.log")
            {
                push_unique(state.stale_tls_key_logs, path.clone());
            }
            if matches!(
                name,
                "application.jsonl"
                    | "http.har"
                    | "proxy.jsonl"
                    | "route.jsonl"
                    | "cleanup.jsonl"
                    | "process-trace.jsonl"
            ) {
                push_unique(state.sensitive_artifacts, path);
            }
        }
    }

    fn push_scan_error(errors: &mut Vec<String>, error: String) {
        if !errors.contains(&error) {
            errors.push(error);
        }
    }

    let mut scan = DeepCaptureScan::default();
    let mut state = ScanState {
        stale_manifests: &mut scan.stale_manifests,
        stale_tls_key_logs: &mut scan.stale_tls_key_logs,
        sensitive_artifacts: &mut scan.sensitive_artifacts,
        manifests: &mut scan.manifests,
        errors: &mut scan.errors,
        deadline: std::time::Instant::now() + std::time::Duration::from_secs(5),
        seen_directories: std::collections::BTreeSet::new(),
    };
    let mut visited = 0;
    let (owners, owner_errors) = super::residue::session_owner_inventory(root);
    for error in owner_errors {
        push_scan_error(state.errors, format!("owner registry: {error}"));
    }
    for owner in owners {
        if owner.bundle.exists() {
            walk(&owner.bundle, 0, &mut visited, &mut state);
        }
    }
    walk(root, 0, &mut visited, &mut state);
    scan
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct OwnedCaIdentity {
    recorded: String,
    material: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg(any(test, windows))]
struct CaInventory {
    current_user_root: Vec<String>,
    local_machine_root: Vec<String>,
}

fn normalize_thumbprint(value: &str) -> Option<String> {
    let normalized: String = value
        .chars()
        .filter(|ch| !matches!(ch, ':' | '-' | ' ' | '\t' | '\r' | '\n'))
        .map(|ch| ch.to_ascii_uppercase())
        .collect();
    (normalized.len() == 40 && normalized.chars().all(|ch| ch.is_ascii_hexdigit()))
        .then_some(normalized)
}

fn manifest_ca_identities(manifests: &[PathBuf]) -> Result<Vec<OwnedCaIdentity>, String> {
    let mut identities = Vec::new();
    for manifest in manifests {
        let bytes = bounded_manifest_read(manifest)
            .map_err(|err| format!("could not read {}: {err}", manifest.display()))?;
        let value: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|err| format!("could not parse {}: {err}", manifest.display()))?;
        if value
            .get("trust")
            .and_then(|trust| trust.get("installation_ca_sha256"))
            .is_some_and(|value| value.is_string())
        {
            continue;
        }
        let Some(raw) = value
            .get("trust")
            .and_then(|trust| trust.get("thumbprint"))
            .and_then(|thumbprint| thumbprint.as_str())
        else {
            continue;
        };
        let recorded = normalize_thumbprint(raw)
            .ok_or_else(|| format!("{} contains an invalid CA thumbprint", manifest.display()))?;
        let material = None;
        let identity = OwnedCaIdentity { recorded, material };
        if let Some(existing) = identities
            .iter_mut()
            .find(|existing: &&mut OwnedCaIdentity| existing.recorded == identity.recorded)
        {
            match (&existing.material, &identity.material) {
                (Some(left), Some(right)) if left != right => {
                    return Err(format!(
                        "multiple bundles for {} contain conflicting CA material",
                        identity.recorded
                    ));
                }
                (None, Some(_)) => existing.material = identity.material,
                _ => {}
            }
        } else {
            identities.push(identity);
        }
    }
    Ok(identities)
}

#[cfg(any(test, windows))]
fn classify_ca(identities: &[OwnedCaIdentity], inventory: &CaInventory) -> DeepCaptureCa {
    let mut findings = Vec::new();
    for identity in identities {
        if let Some(material) = &identity.material {
            if material != &identity.recorded {
                return DeepCaptureCa::Mismatched {
                    expected: identity.recorded.clone(),
                    actual: material.clone(),
                    store: observed_store(material, inventory)
                        .or_else(|| observed_store(&identity.recorded, inventory)),
                };
            }
        }
        if inventory.current_user_root.contains(&identity.recorded) {
            findings.push(DeepCaptureCa::CurrentUser {
                thumbprint: identity.recorded.clone(),
            });
        }
        if inventory.local_machine_root.contains(&identity.recorded) {
            findings.push(DeepCaptureCa::WrongStore {
                store: "LocalMachine/Root".to_string(),
                thumbprint: identity.recorded.clone(),
            });
        }
    }
    match findings.len() {
        0 => DeepCaptureCa::Absent,
        1 => findings.pop().expect("one finding"),
        count => DeepCaptureCa::Unknown(format!(
            "multiple ({count}) fragcap-owned CA trust entries were observed"
        )),
    }
}

#[cfg(any(test, windows))]
fn observed_store(thumbprint: &str, inventory: &CaInventory) -> Option<String> {
    let current = inventory
        .current_user_root
        .iter()
        .any(|item| item == thumbprint);
    let machine = inventory
        .local_machine_root
        .iter()
        .any(|item| item == thumbprint);
    match (current, machine) {
        (true, false) => Some("CurrentUser/Root".to_string()),
        (false, true) => Some("LocalMachine/Root".to_string()),
        _ => None,
    }
}

#[cfg(test)]
fn cleanup_targets(
    identities: &[OwnedCaIdentity],
    inventory: &CaInventory,
) -> Vec<(String, String)> {
    let mut targets = Vec::new();
    for identity in identities {
        let mut thumbprints = vec![identity.recorded.as_str()];
        if let Some(material) = identity.material.as_deref() {
            if material != identity.recorded {
                thumbprints.push(material);
            }
        }
        for thumbprint in thumbprints {
            if inventory
                .current_user_root
                .iter()
                .any(|item| item == thumbprint)
            {
                let target = ("CurrentUser/Root".to_string(), thumbprint.to_string());
                if !targets.contains(&target) {
                    targets.push(target);
                }
            }
            if inventory
                .local_machine_root
                .iter()
                .any(|item| item == thumbprint)
            {
                let target = ("LocalMachine/Root".to_string(), thumbprint.to_string());
                if !targets.contains(&target) {
                    targets.push(target);
                }
            }
        }
    }
    targets
}

#[cfg(windows)]
fn read_ca_inventory(observer: &mut dyn ProbeObserver) -> Result<CaInventory, String> {
    Ok(CaInventory {
        current_user_root: observe(observer, ProbeName::CurrentUserCaStore, || {
            crate::windows_cert::store_thumbprints(crate::windows_cert::CURRENT_USER_ROOT)
        })?,
        local_machine_root: observe(observer, ProbeName::MachineCaStore, || {
            crate::windows_cert::store_thumbprints(crate::windows_cert::LOCAL_MACHINE_ROOT)
        })?,
    })
}

#[cfg(windows)]
fn probe_ca(manifests: &[PathBuf], observer: &mut dyn ProbeObserver) -> DeepCaptureCa {
    let identities = match observe(observer, ProbeName::ManifestCaIdentities, || {
        manifest_ca_identities(manifests)
    }) {
        Ok(identities) => identities,
        Err(reason) => return DeepCaptureCa::Unknown(reason),
    };
    if identities.is_empty() {
        return DeepCaptureCa::Absent;
    }
    match read_ca_inventory(observer) {
        Ok(inventory) => classify_ca(&identities, &inventory),
        Err(reason) => DeepCaptureCa::Unknown(reason),
    }
}

#[cfg(not(windows))]
fn probe_ca(manifests: &[PathBuf], observer: &mut dyn ProbeObserver) -> DeepCaptureCa {
    match observe(observer, ProbeName::ManifestCaIdentities, || {
        manifest_ca_identities(manifests)
    }) {
        Err(reason) => DeepCaptureCa::Unknown(reason),
        Ok(identities) if identities.is_empty() => DeepCaptureCa::Absent,
        Ok(_) => DeepCaptureCa::Unknown(
            "Windows certificate stores are unavailable on this platform".to_string(),
        ),
    }
}

pub(crate) fn manifest_declared_artifacts(
    manifest: &std::path::Path,
    stale_tls_key_logs: &mut Vec<PathBuf>,
    sensitive_artifacts: &mut Vec<PathBuf>,
) {
    let Some(value) = compatible_manifest_value(manifest) else {
        return;
    };
    let Some(artifacts) = value
        .get("artifacts")
        .and_then(|artifacts| artifacts.as_array())
    else {
        return;
    };
    let bundle_root = manifest
        .parent()
        .unwrap_or_else(|| std::path::Path::new(""));
    for artifact in artifacts {
        let role = artifact.get("role").and_then(|role| role.as_str());
        let path = artifact.get("path").and_then(|path| path.as_str());
        let path = if value
            .get("manifest_version")
            .and_then(serde_json::Value::as_u64)
            == Some(2)
        {
            path.and_then(|path| fragcap::deep_capture::validate_relative_path(path).ok())
        } else {
            path.and_then(safe_manifest_relative_path)
        };
        let Some(path) = path else {
            continue;
        };
        let resolved = bundle_root.join(path);
        if !resolved.is_file() {
            continue;
        }
        match role {
            Some("tls-key-log") => push_unique(stale_tls_key_logs, resolved),
            Some(
                "application-jsonl" | "har" | "proxy-log" | "proxy-lifecycle" | "route-lifecycle"
                | "process-trace",
            ) => {
                push_unique(sensitive_artifacts, resolved);
            }
            _ => {}
        }
    }
}

fn safe_manifest_relative_path(path: &str) -> Option<PathBuf> {
    let path = std::path::Path::new(path);
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::Normal(part) => out.push(part),
            std::path::Component::CurDir => {}
            _ => return None,
        }
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

pub(crate) fn manifest_cleanup_unfinished(path: &std::path::Path) -> bool {
    let Some(value) = compatible_manifest_value(path) else {
        return true;
    };
    let status = value
        .get("cleanup")
        .and_then(|cleanup| cleanup.get("status"))
        .and_then(|status| status.as_str());
    !matches!(status, Some("succeeded" | "not-needed"))
}

#[derive(Debug)]
pub(crate) struct ManifestCleanupHistory {
    pub state: String,
    pub status: String,
    pub detail: String,
}

pub(crate) fn manifest_cleanup_history(path: &std::path::Path) -> Option<ManifestCleanupHistory> {
    let manifest = compatible_manifest_value(path)?;
    let status = manifest
        .get("cleanup")?
        .get("status")?
        .as_str()?
        .to_string();
    let state = manifest
        .get("state")
        .and_then(|value| value.as_str())
        .unwrap_or(if matches!(status.as_str(), "succeeded" | "not-needed") {
            "complete"
        } else {
            "partial"
        })
        .to_string();
    let mut detail = format!("historical session {state}; cleanup {status}");
    if !matches!(status.as_str(), "succeeded" | "not-needed") {
        let report = path.parent()?.join("cleanup.json");
        if let Ok(bytes) = bounded_manifest_read(&report) {
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                if let Some(resources) = value.get("resources").and_then(|v| v.as_array()) {
                    for resource in resources
                        .iter()
                        .filter(|resource| {
                            resource.get("status").and_then(|v| v.as_str()) == Some("failed")
                        })
                        .take(8)
                    {
                        let name = resource
                            .get("resource")
                            .and_then(|v| v.as_str())
                            .unwrap_or("unknown");
                        let reason = resource
                            .get("reason")
                            .and_then(|v| v.as_str())
                            .unwrap_or("reason unavailable");
                        let name = bounded_history_text(name);
                        let reason = bounded_history_text(reason);
                        detail.push_str(&format!("; resource {name} failed: {reason}"));
                    }
                }
            }
        }
    }
    Some(ManifestCleanupHistory {
        state,
        status,
        detail,
    })
}

fn bounded_history_text(value: &str) -> String {
    value
        .chars()
        .filter(|character| !character.is_control())
        .take(256)
        .collect()
}

fn compatible_manifest_value(path: &std::path::Path) -> Option<serde_json::Value> {
    let bytes = bounded_manifest_read(path).ok()?;
    let loose: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    if loose.get("manifest_version").is_some() {
        return fragcap::deep_capture::ManifestDocument::parse(&bytes)
            .ok()
            .map(|document| document.value().clone());
    }
    Some(loose)
}

fn bounded_manifest_read(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file() || super::residue::is_reparse(&metadata) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "manifest is not an exact regular file",
        ));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(4 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 4 * 1024 * 1024 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "manifest exceeds four-MiB provenance bound",
        ));
    }
    Ok(bytes)
}

pub(crate) fn push_unique(paths: &mut Vec<PathBuf>, path: PathBuf) {
    if !paths.iter().any(|existing| existing == &path) {
        paths.push(path);
    }
}

fn proxy_backend_status() -> (Option<ProxyBackendInfo>, Option<String>) {
    (
        Some(ProxyBackendInfo {
            name: "fragcap-native".to_string(),
            version: Some(env!("CARGO_PKG_VERSION").to_string()),
        }),
        None,
    )
}

/// Gather the environment facts for `doctor`.
pub fn gather() -> Inputs {
    let mut observer = NoopObserver;
    gather_with(&mut observer)
}

/// Gather the environment facts for `doctor`, reporting progress to `observer`.
pub fn gather_with(observer: &mut dyn ProbeObserver) -> Inputs {
    #[cfg(windows)]
    {
        gather_windows(observer)
    }
    #[cfg(not(windows))]
    {
        let (extcap_dir, extcap_installed, extcap_system_dir, extcap_system_installed) =
            observe(observer, ProbeName::AnalyzerIntegration, extcap_status);
        let (fragcap_version, binary_path, catalog_db_path, local_db_path) =
            observe(observer, ProbeName::Identity, identity_fields);
        // wpcap.dll is not loadable on a non-Windows build; the live backend is
        // not linked anyway.
        let (interfaces, _loopback, interface_error) =
            observe(observer, ProbeName::CaptureDriverInterfaces, || {
                live_probe(false)
            });
        let target_entry_count =
            observe(observer, ProbeName::TargetStores, read_target_entry_count);
        let deep_capture = observe_with(
            observer,
            ProbeName::DeepCaptureReadiness,
            deep_capture_probe,
        );
        let etw_available = observe(
            observer,
            ProbeName::ProcessEventTracing,
            tracing_availability,
        );
        let (os, subsystem, privilege) = observe(observer, ProbeName::Platform, || {
            (
                format!("{} (capture is Windows-only)", std::env::consts::OS),
                Subsystem::Native,
                Privilege::NotElevated,
            )
        });
        Inputs {
            fragcap_version,
            binary_path,
            catalog_db_present: catalog_db_path.as_ref().is_some_and(|p| p.exists()),
            catalog_db_path,
            local_db_present: local_db_path.as_ref().is_some_and(|p| p.exists()),
            local_db_path,
            storage_observations: storage_observations(),
            os,
            subsystem,
            privilege,
            npcap: None,
            packet_api: PacketApiReadiness::NotBuilt,
            etw_available,
            live_available: live_availability(),
            socket_table_available: socket_table_availability(),
            interfaces,
            interface_error,
            extcap_installed,
            extcap_dir,
            extcap_system_installed,
            extcap_system_dir,
            target_entry_count,
            deep_capture,
        }
    }
}

/// The Windows probe. Reads the filesystem for the npcap markers it can see
/// without a registry API, which is a best-effort detection the operator reads
/// as guidance; it installs nothing.
#[cfg(windows)]
fn gather_windows(observer: &mut dyn ProbeObserver) -> Inputs {
    use super::NpcapInfo;

    let (system32, npcap_wpcap, system_wpcap, npcap_present, privilege) =
        observe(observer, ProbeName::Platform, || {
            let system_root =
                std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
            let system32 = PathBuf::from(&system_root).join("System32");
            let npcap_dir = system32.join("Npcap");
            let npcap_wpcap = npcap_dir.join("wpcap.dll");
            let system_wpcap = system32.join("wpcap.dll");

            // npcap is present when its own wpcap.dll exists in the Npcap directory; this
            // drives the installation and version report below.
            let npcap_present = npcap_wpcap.exists();
            let privilege = if is_elevated() {
                Privilege::Elevated
            } else {
                Privilege::NotElevated
            };
            (
                system32,
                npcap_wpcap,
                system_wpcap,
                npcap_present,
                privilege,
            )
        });
    let _ = system32;

    // The live backend's delayed imports use the effective DLL search path.
    // A System32 marker alone does not prove that the module and its required
    // entry points can load. Probe that first, then enumerate only on success.
    let (packet_api, interfaces, loopback_supported, interface_error) =
        observe(observer, ProbeName::CaptureDriverInterfaces, || {
            let packet_api = effective_packet_api();
            let (interfaces, loopback_supported, interface_error) =
                live_probe(packet_api.is_loadable());
            (packet_api, interfaces, loopback_supported, interface_error)
        });

    let npcap = if npcap_present {
        Some(NpcapInfo {
            version: npcap_version(&npcap_wpcap),
            // From enumerating the loopback adapter, never a proxy file.
            loopback_supported,
            winpcap_api_mode: system_wpcap.exists(),
        })
    } else {
        None
    };

    let (extcap_dir, extcap_installed, extcap_system_dir, extcap_system_installed) =
        observe(observer, ProbeName::AnalyzerIntegration, extcap_status);
    let (fragcap_version, binary_path, catalog_db_path, local_db_path) =
        observe(observer, ProbeName::Identity, identity_fields);
    let target_entry_count = observe(observer, ProbeName::TargetStores, read_target_entry_count);
    let deep_capture = observe_with(
        observer,
        ProbeName::DeepCaptureReadiness,
        deep_capture_probe,
    );
    let etw_available = observe(
        observer,
        ProbeName::ProcessEventTracing,
        tracing_availability,
    );
    Inputs {
        fragcap_version,
        binary_path,
        catalog_db_present: catalog_db_path.as_ref().is_some_and(|p| p.exists()),
        catalog_db_path,
        local_db_present: local_db_path.as_ref().is_some_and(|p| p.exists()),
        local_db_path,
        storage_observations: storage_observations(),
        os: "Windows".to_string(),
        subsystem: Subsystem::Native,
        privilege,
        npcap,
        packet_api,
        etw_available,
        live_available: live_availability(),
        socket_table_available: socket_table_availability(),
        interfaces,
        interface_error,
        extcap_installed,
        extcap_dir,
        extcap_system_installed,
        extcap_system_dir,
        target_entry_count,
        deep_capture,
    }
}

/// Whether this process runs elevated, read from its own access token.
///
/// Reads the elevation flag of the current process's primary token through the
/// documented current-process token pseudo handle, so no handle is opened
/// against any process and nothing is closed: there is no handle to audit
/// against P-1, and the query carries no rights beyond read. A query that
/// genuinely fails defaults to not elevated, so the blocking doctor branch that
/// pairs elevation with an unavailable trace session is never entered on a false
/// positive.
#[cfg(windows)]
pub(crate) fn is_elevated() -> bool {
    use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION};

    // The current process's primary token, a documented pseudo handle whose
    // value is (HANDLE)-4. HANDLE is an isize in this binding.
    const CURRENT_PROCESS_TOKEN: isize = -4;

    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut returned: u32 = 0;
    let size = core::mem::size_of::<TOKEN_ELEVATION>() as u32;
    // SAFETY: the token is the well-known current-process pseudo handle, the
    // information class matches the out buffer type, the buffer is a live
    // `TOKEN_ELEVATION` whose exact size is passed, and `returned` is a live
    // `u32`. On failure the call returns 0 and leaves `TokenIsElevated` at its
    // initialized 0, which reads as not elevated.
    let ok = unsafe {
        GetTokenInformation(
            CURRENT_PROCESS_TOKEN,
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast(),
            size,
            &mut returned,
        )
    };
    ok != 0 && elevation.TokenIsElevated != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::net::IpAddr;
    use std::sync::Arc;

    use fragcap::core::{InterfaceRecord, LinkType};

    #[cfg(all(feature = "live", windows))]
    #[test]
    fn native_packet_api_loader_distinguishes_success_missing_export_and_load_failure() {
        let fixture = tempfile::tempdir().expect("private fixture directory");
        let absent = fixture.path().join("absent-packet-api.dll");
        let absent_result = probe_packet_api_module(absent.as_os_str(), &[b"GetProcAddress\0"]);
        assert_eq!(absent_result, PacketApiReadiness::Missing);

        let malformed = fixture.path().join("malformed-packet-api.dll");
        std::fs::write(&malformed, b"not a Windows DLL").expect("write malformed fixture");
        let malformed_result =
            probe_packet_api_module(malformed.as_os_str(), &[b"GetProcAddress\0"]);
        assert!(matches!(
            malformed_result,
            PacketApiReadiness::Unloadable(_)
        ));
        assert!(format!("{malformed_result:?}").contains("could not load"));

        // The known system module tests the same LoadLibraryW/GetProcAddress
        // path without requiring Npcap to be installed on CI runners.
        let system = std::ffi::OsStr::new("kernel32.dll");
        let loadable = probe_packet_api_module(system, &[b"GetProcAddress\0"]);
        assert!(matches!(loadable, PacketApiReadiness::Loadable { .. }));
        let missing_export = probe_packet_api_module(system, &[b"not_a_real_pcap_export\0"]);
        assert!(matches!(missing_export, PacketApiReadiness::Unloadable(_)));
        assert!(format!("{missing_export:?}").contains("lacks required"));
    }

    #[cfg(all(feature = "live", windows))]
    #[test]
    fn packet_api_in_a_private_npcap_directory_is_not_in_the_effective_search_path() {
        let fixture = tempfile::tempdir().expect("private fixture directory");
        let private_dir = fixture.path().join("Npcap");
        std::fs::create_dir(&private_dir).expect("private Npcap directory");
        let name = format!(
            "packet-api-{}.dll",
            fixture.path().file_name().unwrap().to_string_lossy()
        );
        let private_module = private_dir.join(&name);
        let system_module = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32")
            .join("kernel32.dll");
        std::fs::copy(system_module, &private_module).expect("copy loadable fixture DLL");

        // This represents an API installed only beneath Npcap's private
        // directory. The production process must not infer loadability from
        // file presence outside its effective DLL search path.
        let hidden = probe_packet_api_module(std::ffi::OsStr::new(&name), &[b"GetProcAddress\0"]);
        assert_eq!(hidden, PacketApiReadiness::Missing);
        assert!(private_module.is_file());
    }

    #[test]
    fn delayed_readiness_and_tracing_report_waiting_before_release_without_changing_facts() {
        use std::sync::atomic::{AtomicBool, Ordering};
        struct DelayedObserver {
            release: std::sync::mpsc::Sender<()>,
            finished: Arc<AtomicBool>,
            active: Vec<ProbeName>,
            waited: Vec<ProbeName>,
            completed: Vec<ProbeName>,
        }
        impl ProbeObserver for DelayedObserver {
            fn begin(&mut self, probe: ProbeName) {
                self.active.push(probe);
            }
            fn complete(&mut self, probe: ProbeName, _: Duration) {
                assert_eq!(self.active.pop(), Some(probe));
                self.completed.push(probe);
            }
            fn waiting(&mut self, probe: ProbeName, elapsed: Duration) {
                assert!(
                    !self.finished.load(Ordering::SeqCst),
                    "waiting must precede release"
                );
                assert!(elapsed >= super::super::progress::SLOW_PROBE);
                assert_eq!(self.active.last(), Some(&probe));
                self.waited.push(probe);
                self.release.send(()).unwrap();
            }
        }
        for (phase, leaf, supplied) in [
            (
                ProbeName::DeepCaptureReadiness,
                Some(ProbeName::NativeResidueInventory),
                None,
            ),
            (
                ProbeName::DeepCaptureReadiness,
                Some(ProbeName::MachineCaStore),
                Some(false),
            ),
            (ProbeName::ProcessEventTracing, None, Some(true)),
        ] {
            let (release, released) = std::sync::mpsc::channel();
            let finished = Arc::new(AtomicBool::new(false));
            let worker_finished = finished.clone();
            let mut observer = DelayedObserver {
                release,
                finished: finished.clone(),
                active: vec![],
                waited: vec![],
                completed: vec![],
            };
            let value = run_observed(&mut observer, move |events| {
                observe_with(events, phase, |events| {
                    let delayed = || {
                        // Finite fallback turns missing progress into a failed
                        // assertion rather than leaving a surviving test worker.
                        let _ = released.recv_timeout(Duration::from_secs(5));
                        worker_finished.store(true, Ordering::SeqCst);
                        supplied
                    };
                    if let Some(leaf) = leaf {
                        observe(events, leaf, delayed)
                    } else {
                        delayed()
                    }
                })
            });
            assert_eq!(
                value, supplied,
                "pending never becomes fabricated unavailable"
            );
            assert!(finished.load(Ordering::SeqCst));
            assert_eq!(observer.waited, vec![leaf.unwrap_or(phase)]);
            assert!(observer.active.is_empty());
            assert_eq!(observer.completed.last(), Some(&phase));
        }
    }

    #[test]
    fn worker_and_coordinator_panics_join_owned_work_even_with_a_full_event_channel() {
        use std::sync::atomic::{AtomicBool, Ordering};
        struct Finished(Arc<AtomicBool>);
        impl Drop for Finished {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        struct PanickingObserver;
        impl ProbeObserver for PanickingObserver {
            fn begin(&mut self, _: ProbeName) {
                panic!("controlled coordinator failure");
            }
            fn complete(&mut self, _: ProbeName, _: Duration) {}
        }
        for coordinator_fails in [false, true] {
            let finished = Arc::new(AtomicBool::new(false));
            let worker_finished = finished.clone();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut noop = NoopObserver;
                let mut panicking = PanickingObserver;
                let observer: &mut dyn ProbeObserver = if coordinator_fails {
                    &mut panicking
                } else {
                    &mut noop
                };
                run_observed(observer, move |events| {
                    let _finished = Finished(worker_finished);
                    if !coordinator_fails {
                        panic!("controlled worker failure");
                    }
                    // More than sixteen events would block a sender forever if
                    // coordinator unwind retained its receiver during joining.
                    for _ in 0..32 {
                        observe(events, ProbeName::Identity, || ());
                    }
                });
            }));
            assert!(result.is_err(), "failure must not be success");
            assert!(
                finished.load(Ordering::SeqCst),
                "worker destruction precedes return"
            );
        }
    }

    fn test_inventory(records: Vec<InterfaceRecord>) -> InterfaceInventory {
        InterfaceInventory {
            interfaces: records,
            default_route_source: None,
        }
    }

    fn test_record(name: &str) -> InterfaceRecord {
        InterfaceRecord {
            addresses: vec![IpAddr::from([192, 0, 2, 10])],
            is_up: true,
            is_running: true,
            ..InterfaceRecord::new(name, LinkType::ETHERNET)
        }
    }

    #[test]
    fn observe_reports_begin_before_work_completes() {
        struct RecordingObserver {
            started: Instant,
            events: Vec<(&'static str, Duration)>,
        }

        impl ProbeObserver for RecordingObserver {
            fn begin(&mut self, _probe: ProbeName) {
                self.events.push(("begin", self.started.elapsed()));
            }

            fn complete(&mut self, _probe: ProbeName, elapsed: Duration) {
                self.events.push(("complete", elapsed));
            }
        }

        let mut observer = RecordingObserver {
            started: Instant::now(),
            events: Vec::new(),
        };
        let value = observe(&mut observer, ProbeName::Identity, || {
            std::thread::sleep(Duration::from_millis(50));
            7
        });

        assert_eq!(value, 7);
        assert_eq!(observer.events.len(), 2);
        assert_eq!(observer.events[0].0, "begin");
        assert!(
            observer.events[0].1 < Duration::from_millis(20),
            "begin was delayed until {:?}",
            observer.events[0].1
        );
        assert_eq!(observer.events[1].0, "complete");
        assert!(
            observer.events[1].1 >= Duration::from_millis(50),
            "completion did not include slow work: {:?}",
            observer.events[1].1
        );
    }

    #[test]
    fn live_probe_uses_one_enumeration_for_interfaces_and_loopback() {
        let calls = Cell::new(0);
        let (interfaces, loopback, error) = live_probe_with(true, || {
            calls.set(calls.get() + 1);
            let mut record = test_record("NPF_Loopback");
            record.is_loopback = true;
            Ok(test_inventory(vec![record]))
        });

        assert_eq!(calls.get(), 1);
        assert_eq!(interfaces.len(), 1);
        assert_eq!(interfaces[0].name, "NPF_Loopback");
        assert_eq!(loopback, Some(true));
        assert_eq!(error, None);
    }

    #[test]
    fn generic_virtual_loopback_description_does_not_report_host_loopback_ready() {
        let mut record = test_record("NPF_{TEST}");
        record.description = Some(Arc::from("Microsoft KM-TEST Loopback Adapter"));
        let (_, loopback, error) = live_probe_with(true, || Ok(test_inventory(vec![record])));
        assert_eq!(loopback, Some(false));
        assert_eq!(error, None);
    }

    #[test]
    fn live_probe_accepts_loopback_description_marker() {
        let mut record = test_record("NPF_{1234}");
        record.description = Some(Arc::from("Npcap Loopback Adapter"));

        let (_, loopback, error) = live_probe_with(true, || Ok(test_inventory(vec![record])));

        assert_eq!(loopback, Some(true));
        assert_eq!(error, None);
    }

    #[test]
    fn live_probe_reports_observed_loopback_absence_only_after_success() {
        let record = test_record("NPF_{ETH}");

        let (interfaces, loopback, error) =
            live_probe_with(true, || Ok(test_inventory(vec![record])));

        assert_eq!(interfaces.len(), 1);
        assert_eq!(loopback, Some(false));
        assert_eq!(error, None);
    }

    #[test]
    fn live_probe_keeps_loopback_unknown_when_enumeration_fails() {
        let (interfaces, loopback, error) = live_probe_with(true, || {
            Err(SourceError::Backend {
                detail: "interface enumeration failed: boom".to_string(),
            })
        });

        assert_eq!(interfaces, Vec::<super::super::IfaceInfo>::new());
        assert_eq!(loopback, None);
        assert_eq!(
            error,
            Some("capture backend failure: interface enumeration failed: boom".to_string())
        );
    }

    #[test]
    fn live_probe_does_not_enumerate_when_wpcap_is_not_loadable() {
        let calls = Cell::new(0);
        let (interfaces, loopback, error) = live_probe_with(false, || {
            calls.set(calls.get() + 1);
            Ok(test_inventory(Vec::new()))
        });

        assert_eq!(calls.get(), 0);
        assert_eq!(interfaces, Vec::<super::super::IfaceInfo>::new());
        assert_eq!(loopback, None);
        assert_eq!(error, None);
    }

    #[test]
    fn tracing_availability_maps_probe_success_and_failure() {
        assert_eq!(tracing_availability_with(|| true), Some(true));
        assert_eq!(tracing_availability_with(|| false), Some(false));
    }

    #[test]
    fn tracing_availability_does_not_start_the_full_watcher() {
        let source = include_str!("probe.rs");
        let full_watcher_probe_call = concat!("EtwWatcher::", "start(\"fragcap-doctor-probe\")");

        assert!(
            !source.contains(full_watcher_probe_call),
            "doctor readiness must use the probe-only ETW entry point"
        );
        assert!(source.contains("EtwWatcher::probe_session(\"fragcap-doctor-probe\")"));
    }

    #[test]
    fn manifest_declared_artifacts_use_manifest_paths_and_reject_parent_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bundle = dir.path().join("bundle");
        std::fs::create_dir_all(bundle.join("logs")).expect("bundle dirs");
        let tls = bundle.join("logs").join("proxy.keys");
        let app = bundle.join("logs").join("app.events");
        let outside = dir.path().join("outside.har");
        std::fs::write(&tls, "keys").expect("tls");
        std::fs::write(&app, "{}").expect("app");
        std::fs::write(&outside, "{}").expect("outside");
        let manifest = bundle.join("manifest.json");
        std::fs::write(
            &manifest,
            r#"{"artifacts":[{"role":"tls-key-log","path":"logs/proxy.keys"},{"role":"application-jsonl","path":"logs/app.events"},{"role":"har","path":"../outside.har"}]}"#,
        )
        .expect("manifest");

        let mut tls_paths = Vec::new();
        let mut sensitive = Vec::new();
        manifest_declared_artifacts(&manifest, &mut tls_paths, &mut sensitive);

        assert_eq!(tls_paths, vec![tls]);
        assert_eq!(sensitive, vec![app]);
    }

    fn identity(recorded: &str, material: Option<&str>) -> OwnedCaIdentity {
        OwnedCaIdentity {
            recorded: recorded.to_string(),
            material: material.map(str::to_string),
        }
    }

    fn inventory(current_user: &[&str], local_machine: &[&str]) -> CaInventory {
        CaInventory {
            current_user_root: current_user
                .iter()
                .map(|value| (*value).to_string())
                .collect(),
            local_machine_root: local_machine
                .iter()
                .map(|value| (*value).to_string())
                .collect(),
        }
    }

    #[test]
    fn ca_classifier_covers_absent_supported_wrong_store_and_unrelated() {
        let owned = "00112233445566778899AABBCCDDEEFF00112233";
        let unrelated = "FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF";

        assert_eq!(
            classify_ca(
                &[identity(owned, Some(owned))],
                &inventory(&[unrelated], &[])
            ),
            DeepCaptureCa::Absent
        );
        assert_eq!(
            classify_ca(&[identity(owned, Some(owned))], &inventory(&[owned], &[])),
            DeepCaptureCa::CurrentUser {
                thumbprint: owned.to_string()
            }
        );
        assert_eq!(
            classify_ca(&[identity(owned, Some(owned))], &inventory(&[], &[owned])),
            DeepCaptureCa::WrongStore {
                store: "LocalMachine/Root".to_string(),
                thumbprint: owned.to_string()
            }
        );
    }

    #[test]
    fn ca_classifier_reports_material_mismatch_and_ambiguity() {
        let recorded = "00112233445566778899AABBCCDDEEFF00112233";
        let material = "112233445566778899AABBCCDDEEFF0011223344";
        assert_eq!(
            classify_ca(
                &[identity(recorded, Some(material))],
                &inventory(&[material], &[])
            ),
            DeepCaptureCa::Mismatched {
                expected: recorded.to_string(),
                actual: material.to_string(),
                store: Some("CurrentUser/Root".to_string())
            }
        );

        let second = "2233445566778899AABBCCDDEEFF001122334455";
        assert!(matches!(
            classify_ca(
                &[identity(recorded, None), identity(second, None)],
                &inventory(&[recorded, second], &[])
            ),
            DeepCaptureCa::Unknown(reason) if reason.contains("multiple")
        ));
    }

    #[test]
    fn thumbprint_normalization_is_strict_and_canonical() {
        assert_eq!(
            normalize_thumbprint("00:11 22-33 44 55 66 77 88 99 aa bb cc dd ee ff 00 11 22 33"),
            Some("00112233445566778899AABBCCDDEEFF00112233".to_string())
        );
        assert_eq!(normalize_thumbprint("controlled-thumbprint"), None);
        assert_eq!(normalize_thumbprint("0011"), None);
    }

    #[test]
    fn manifest_identities_are_exact_and_deduplicated() {
        let dir = tempfile::tempdir().expect("tempdir");
        let first = dir.path().join("one.json");
        let second = dir.path().join("two.json");
        std::fs::write(
            &first,
            r#"{"trust":{"thumbprint":"00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff:00:11:22:33"}}"#,
        )
        .expect("first manifest");
        std::fs::write(
            &second,
            r#"{"trust":{"thumbprint":"00112233445566778899AABBCCDDEEFF00112233"}}"#,
        )
        .expect("second manifest");

        assert_eq!(
            manifest_ca_identities(&[first, second]).expect("identities"),
            vec![identity("00112233445566778899AABBCCDDEEFF00112233", None)]
        );
    }

    #[test]
    fn an_absent_session_root_is_an_empty_scan() {
        let dir = tempfile::tempdir().expect("tempdir");
        let scan = scan_deep_capture_root(Some(&dir.path().join("never-created")));

        assert!(scan.manifests.is_empty());
        assert!(scan.errors.is_empty());
    }

    #[test]
    fn a_truncated_session_scan_is_incomplete() {
        let dir = tempfile::tempdir().expect("tempdir");
        for index in 0..201 {
            std::fs::write(dir.path().join(format!("artifact-{index:03}")), "x").expect("artifact");
        }

        let scan = scan_deep_capture_residue(dir.path());

        assert!(scan
            .errors
            .iter()
            .any(|error| error.contains("200-entry limit")));
    }

    #[test]
    fn completed_and_empty_history_cannot_hide_current_probe_recovery() {
        let root = tempfile::tempdir().unwrap();
        for index in 0..1_000 {
            let bundle = root.path().join(format!("old-{index:04}"));
            std::fs::create_dir(&bundle).unwrap();
            if index % 2 == 0 {
                std::fs::write(
                    bundle.join("manifest.json"),
                    r#"{"cleanup":{"status":"succeeded"}}"#,
                )
                .unwrap();
            }
        }
        let current = root.path().join("current");
        std::fs::create_dir(&current).unwrap();
        let mut journal =
            fragcap::deep_capture::ResourceJournal::create(&current, "current", "plan").unwrap();
        journal
            .append(fragcap::deep_capture::ResourceTransition::new(
                "proxy",
                fragcap::deep_capture::ResourceKind::Proxy,
                "127.0.0.1:1234",
                "session:current",
                "release",
                fragcap::deep_capture::ResourceState::Applied,
                "active",
            ))
            .unwrap();
        let scan = scan_deep_capture_residue(root.path());
        assert!(scan
            .stale_manifests
            .contains(&current.join(fragcap::deep_capture::RESOURCE_JOURNAL)));
        assert!(!scan
            .errors
            .iter()
            .any(|error| error.contains("200-entry limit")));
    }

    #[test]
    fn cleanup_targets_include_every_exact_observed_owned_entry() {
        let first = "00112233445566778899AABBCCDDEEFF00112233";
        let second = "112233445566778899AABBCCDDEEFF0011223344";
        let unrelated = "FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF";
        let targets = cleanup_targets(
            &[identity(first, None), identity(second, None)],
            &inventory(&[first, unrelated], &[second]),
        );

        assert_eq!(
            targets,
            vec![
                ("CurrentUser/Root".to_string(), first.to_string()),
                ("LocalMachine/Root".to_string(), second.to_string()),
            ]
        );
    }
}
