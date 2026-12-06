// SPDX-License-Identifier: Apache-2.0

//! Join a live ETW start to its executable path without changing the event.
//!
//! The process provider may supply only an image basename. A full-path stage
//! cannot match that basename honestly. Only a caller that already has a
//! matching declared image should request this bounded, query-only join.

use std::sync::Arc;

use fragcap_core::process::ProcessEvent;

/// Why a live start cannot carry a separately verified full path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartPathError {
    Unavailable,
    CreationMismatch,
    ImageMismatch,
    AccountSessionMismatch,
}

impl StartPathError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unavailable => "stage-path-unavailable",
            Self::CreationMismatch => "stage-creation-mismatch",
            Self::ImageMismatch => "stage-image-mismatch",
            Self::AccountSessionMismatch => "stage-account-session-mismatch",
        }
    }
}

const MAX_EVENT_LAG_NANOS: i128 = 1_000_000_000;

fn image_name(value: &str) -> &str {
    value.rsplit(['\\', '/']).next().unwrap_or(value)
}

fn ordinary_path(value: &str) -> String {
    let ordinary = if let Some(rest) = value.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else {
        value.strip_prefix(r"\\?\").unwrap_or(value).to_string()
    };
    ordinary.replace('/', "\\")
}

/// Verify the OS observation against the original ETW start event.
///
/// The creation-time comparison prevents a recycled PID from lending a later
/// process's path to an earlier start. Path predicates are evaluated later by
/// the unchanged profile matcher; this function does not promote a basename.
fn verify_start_values(
    event: &ProcessEvent,
    observed_pid: u32,
    created_unix_nanos: i128,
    path: Option<&str>,
    same_user_session: bool,
) -> Result<Arc<str>, StartPathError> {
    let ProcessEvent::Started { pid, image, at, .. } = event else {
        return Err(StartPathError::CreationMismatch);
    };
    let lag = i128::from(at.as_nanos()) - created_unix_nanos;
    if *pid != observed_pid || !(0..=MAX_EVENT_LAG_NANOS).contains(&lag) {
        return Err(StartPathError::CreationMismatch);
    }
    if !same_user_session {
        return Err(StartPathError::AccountSessionMismatch);
    }
    let path = path.ok_or(StartPathError::Unavailable)?;
    let path = ordinary_path(path);
    if !image_name(&path).eq_ignore_ascii_case(image_name(image)) {
        return Err(StartPathError::ImageMismatch);
    }
    Ok(Arc::from(path))
}

#[cfg(all(windows, feature = "etw"))]
mod windows {
    use super::*;
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
    use windows_sys::Win32::Security::{
        EqualSid, GetTokenInformation, TokenSessionId, TokenUser, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetProcessTimes, OpenProcess, OpenProcessToken,
        QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    struct Handle(HANDLE);

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: the handle is owned here and no caller retains it.
            unsafe { CloseHandle(self.0) };
        }
    }

    fn token_info(token: HANDLE, class: i32, minimum: usize) -> Option<Vec<usize>> {
        let mut needed = 0_u32;
        // SAFETY: the first call obtains the required size.
        unsafe { GetTokenInformation(token, class, std::ptr::null_mut(), 0, &mut needed) };
        if (needed as usize) < minimum || needed > 65_536 {
            return None;
        }
        let mut words = vec![0_usize; (needed as usize).div_ceil(std::mem::size_of::<usize>())];
        // SAFETY: the aligned buffer has at least the requested number of
        // bytes and remains live through every read of the returned SID.
        if unsafe {
            GetTokenInformation(token, class, words.as_mut_ptr().cast(), needed, &mut needed)
        } == 0
        {
            return None;
        }
        if (needed as usize) < minimum {
            return None;
        }
        Some(words)
    }

    fn same_user_session(process: HANDLE) -> Option<bool> {
        let mut target = 0;
        let mut current = 0;
        // SAFETY: both token requests are read-only. The current process
        // pseudo-handle grants no authority over another process.
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut target) } == 0 {
            return None;
        }
        let target = Handle(target);
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut current) } == 0 {
            return None;
        }
        let current = Handle(current);
        let target_user = token_info(target.0, TokenUser, std::mem::size_of::<TOKEN_USER>())?;
        let current_user = token_info(current.0, TokenUser, std::mem::size_of::<TOKEN_USER>())?;
        let target_session = token_info(target.0, TokenSessionId, std::mem::size_of::<u32>())?;
        let current_session = token_info(current.0, TokenSessionId, std::mem::size_of::<u32>())?;
        let target_sid = unsafe { (*target_user.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        let current_sid = unsafe { (*current_user.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        if target_sid.is_null() || current_sid.is_null() {
            return None;
        }
        let same_sid = unsafe { EqualSid(target_sid, current_sid) } != 0;
        let target_session = unsafe { *target_session.as_ptr().cast::<u32>() };
        let current_session = unsafe { *current_session.as_ptr().cast::<u32>() };
        Some(same_sid && target_session == current_session)
    }

    /// Observe one candidate and close the query-only handle before returning.
    pub fn verify_live_start(event: &ProcessEvent) -> Result<Arc<str>, StartPathError> {
        let ProcessEvent::Started { pid, .. } = event else {
            return Err(StartPathError::CreationMismatch);
        };
        // P-1: exact query-only rights, no synchronize, termination, token
        // duplication, or process-memory rights.
        let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, *pid) };
        if raw == 0 {
            return Err(StartPathError::Unavailable);
        }
        let process = Handle(raw);
        let mut created = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let mut exited = created;
        let mut kernel = created;
        let mut user = created;
        if unsafe { GetProcessTimes(process.0, &mut created, &mut exited, &mut kernel, &mut user) }
            == 0
        {
            return Err(StartPathError::Unavailable);
        }
        let created_100ns =
            (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
        let created_unix_nanos =
            i128::from(created_100ns).saturating_sub(116_444_736_000_000_000) * 100;
        let mut buffer = vec![0_u16; 32_768];
        let mut length = buffer.len() as u32;
        if unsafe { QueryFullProcessImageNameW(process.0, 0, buffer.as_mut_ptr(), &mut length) }
            == 0
        {
            return Err(StartPathError::Unavailable);
        }
        let path = String::from_utf16_lossy(&buffer[..length as usize]);
        let canonical = std::path::Path::new(&path)
            .canonicalize()
            .map_err(|_| StartPathError::Unavailable)?;
        let same = same_user_session(process.0).ok_or(StartPathError::Unavailable)?;
        verify_start_values(
            event,
            *pid,
            created_unix_nanos,
            Some(&canonical.to_string_lossy()),
            same,
        )
        // The process and token handles are dropped before returning.
    }
}

#[cfg(all(windows, feature = "etw"))]
pub use windows::verify_live_start;

#[cfg(test)]
mod tests {
    use super::*;
    use fragcap_core::packet::Timestamp;
    use fragcap_core::process::CommandLine;

    fn event(image: &str) -> ProcessEvent {
        ProcessEvent::Started {
            pid: 41,
            parent: 7,
            image: Arc::from(image),
            command_line: CommandLine::Unavailable,
            at: Timestamp::from_nanos(10_000_000_000),
        }
    }

    #[test]
    fn basename_receives_only_the_observed_exact_generation_path() {
        let event = event("Publisher.exe");
        assert_eq!(
            verify_start_values(
                &event,
                41,
                9_999_000_000,
                Some(r"\\?\C:\Games\Publisher.exe"),
                true
            )
            .unwrap()
            .as_ref(),
            r"C:\Games\Publisher.exe"
        );
        assert_eq!(
            verify_start_values(
                &event,
                42,
                9_999_000_000,
                Some(r"C:\Games\Publisher.exe"),
                true
            ),
            Err(StartPathError::CreationMismatch)
        );
        assert_eq!(
            verify_start_values(
                &event,
                41,
                8_000_000_000,
                Some(r"C:\Games\Publisher.exe"),
                true
            ),
            Err(StartPathError::CreationMismatch)
        );
        assert_eq!(
            verify_start_values(
                &event,
                41,
                10_000_000_001,
                Some(r"C:\Games\Publisher.exe"),
                true
            ),
            Err(StartPathError::CreationMismatch)
        );
    }

    #[test]
    fn missing_path_wrong_image_and_other_account_fail_closed() {
        let event = event("Publisher.exe");
        assert_eq!(
            verify_start_values(&event, 41, 9_999_000_000, None, true),
            Err(StartPathError::Unavailable)
        );
        assert_eq!(
            verify_start_values(
                &event,
                41,
                9_999_000_000,
                Some(r"C:\Other\Another.exe"),
                true
            ),
            Err(StartPathError::ImageMismatch)
        );
        assert_eq!(
            verify_start_values(
                &event,
                41,
                9_999_000_000,
                Some(r"C:\Games\Publisher.exe"),
                false
            ),
            Err(StartPathError::AccountSessionMismatch)
        );
    }

    #[cfg(all(windows, feature = "etw"))]
    #[test]
    fn query_only_join_reads_the_current_process() {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{
            GetCurrentProcess, GetCurrentProcessId, GetProcessTimes,
        };

        let mut created = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let mut exited = created;
        let mut kernel = created;
        let mut user = created;
        assert_ne!(
            unsafe {
                GetProcessTimes(
                    GetCurrentProcess(),
                    &mut created,
                    &mut exited,
                    &mut kernel,
                    &mut user,
                )
            },
            0
        );
        let created_100ns =
            (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
        let created_nanos = i128::from(created_100ns).saturating_sub(116_444_736_000_000_000) * 100;
        let executable = std::env::current_exe().unwrap().canonicalize().unwrap();
        let image = executable.file_name().unwrap().to_string_lossy();
        let observed = ProcessEvent::started(
            unsafe { GetCurrentProcessId() },
            0,
            image.as_ref(),
            "",
            Timestamp::from_nanos(i64::try_from(created_nanos + 1_000_000).unwrap()),
        );
        let path = verify_live_start(&observed).expect("query-only current-process join");
        assert_eq!(path.as_ref(), ordinary_path(&executable.to_string_lossy()));
    }
}
