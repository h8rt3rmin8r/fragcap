// SPDX-License-Identifier: Apache-2.0

//! Managed launch values shared by Capture and Deep Capture.
//!
//! Preparation resolves a stored target before any capture, proxy, trust, or
//! process effect. Execution consumes only the retained program, working
//! directory, argument vector, and child-scoped environment. Managed launch never
//! invokes a command shell and retains no process controller after creation.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::targets::{entry_windows_launch_entries, TargetEntry};

/// One immutable managed launch prepared before capture effects begin.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ManagedLaunch {
    /// Existing Steam protocol managed launch.
    Steam(crate::steam::LaunchRequest),
    /// Exact platform root followed by a separately authorized title dispatch.
    Platform(PlatformClientLaunch),
    /// Exact direct child-process creation.
    Direct(DirectExecutableLaunch),
    /// Exact publisher launcher root plus its declared descendant chain.
    Publisher(PublisherChainLaunch),
}

impl ManagedLaunch {
    /// Return a copy with child-scoped environment additions.
    ///
    /// Steam protocol dispatch cannot guarantee environment inheritance through
    /// an already-running client, so only exact child-process launches accept
    /// this operation. Publisher values apply it only to their root.
    pub fn with_environment<I, K, V>(self, entries: I) -> Result<Self, LaunchConfigError>
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<OsString>,
        V: Into<OsString>,
    {
        match self {
            Self::Steam(_) => Err(LaunchConfigError::EnvironmentUnsupported),
            Self::Platform(platform) => platform.with_environment(entries).map(Self::Platform),
            Self::Direct(mut direct) => {
                for (key, value) in entries {
                    let key = key.into();
                    validate_environment_key(&key)?;
                    direct.environment_removals.remove(&key);
                    direct.environment.insert(key, value.into());
                }
                Ok(Self::Direct(direct))
            }
            Self::Publisher(mut publisher) => {
                for (key, value) in entries {
                    let key = key.into();
                    validate_environment_key(&key)?;
                    publisher.root.environment_removals.remove(&key);
                    publisher.root.environment.insert(key, value.into());
                }
                Ok(Self::Publisher(publisher))
            }
        }
    }

    /// Remove selected inherited variables from the exact managed root.
    pub fn without_environment<I, K>(self, keys: I) -> Result<Self, LaunchConfigError>
    where
        I: IntoIterator<Item = K>,
        K: Into<OsString>,
    {
        match self {
            Self::Steam(_) => Err(LaunchConfigError::EnvironmentUnsupported),
            Self::Platform(platform) => platform.without_environment(keys).map(Self::Platform),
            Self::Direct(mut direct) => {
                direct.remove_environment(keys)?;
                Ok(Self::Direct(direct))
            }
            Self::Publisher(mut publisher) => {
                publisher.root.remove_environment(keys)?;
                Ok(Self::Publisher(publisher))
            }
        }
    }

    /// Issue the exact prepared launch.
    pub fn execute(&self) -> Result<LaunchReceipt, LaunchError> {
        self.execute_with_shutdown_receipt(false)
    }

    /// Retain a narrow root process-object receipt only for an authorized
    /// Deep Capture shutdown scope. Ordinary Capture uses `execute`.
    pub fn execute_with_shutdown_receipt(
        &self,
        retain_shutdown_identity: bool,
    ) -> Result<LaunchReceipt, LaunchError> {
        match self {
            Self::Steam(request) => {
                crate::steam::launch(request)
                    .map_err(|error| LaunchError::Steam(error.to_string()))?;
                Ok(LaunchReceipt {
                    process_id: None,
                    identity: None,
                    fallback_used: false,
                    first_failure: None,
                })
            }
            Self::Direct(direct) => direct.execute(retain_shutdown_identity),
            Self::Publisher(publisher) => publisher.root.execute(retain_shutdown_identity),
            Self::Platform(platform) => {
                match platform.root_mode {
                    PlatformRootMode::Created => platform.root.execute(retain_shutdown_identity),
                    PlatformRootMode::Existing { pid, created_ns } => {
                        let identity = crate::managed_shutdown::ProcessIdentity::query(pid)
                            .map_err(|source| LaunchError::Direct {
                                executable: platform.root.executable.clone(),
                                source,
                            })?;
                        if identity.created_unix_nanos() != created_ns
                            || !identity
                                .path
                                .to_string_lossy()
                                .eq_ignore_ascii_case(&platform.root.executable.to_string_lossy())
                            || identity.exited().unwrap_or(true)
                        {
                            return Err(LaunchError::PlatformChanged);
                        }
                        Ok(LaunchReceipt {
                            process_id: Some(pid),
                            identity: Some(identity),
                            fallback_used: false,
                            first_failure: None,
                        })
                    }
                }
            }
        }
    }
}

/// Canonical executable paths that one exact cold Deep Capture plan may own.
/// The platform client's selected title path is derived from the stored target,
/// not guessed from a process name observed after launch.
pub fn shutdown_paths(
    target: &TargetEntry,
    launch: &ManagedLaunch,
) -> Result<Vec<PathBuf>, LaunchConfigError> {
    match launch {
        ManagedLaunch::Direct(direct) => Ok(vec![direct.executable().to_path_buf()]),
        ManagedLaunch::Publisher(publisher) => Ok(publisher
            .stages()
            .iter()
            .map(|stage| stage.executable().to_path_buf())
            .collect()),
        ManagedLaunch::Platform(platform) => {
            if !platform.stages().is_empty() {
                return Ok(std::iter::once(platform.root().executable().to_path_buf())
                    .chain(
                        platform
                            .stages()
                            .iter()
                            .map(|stage| stage.executable().to_path_buf()),
                    )
                    .collect());
            }
            let clients: Vec<_> = entry_windows_launch_entries(target)
                .into_iter()
                .filter(|entry| entry.role().is_none_or(|role| role == "client"))
                .collect();
            let [client] = clients.as_slice() else {
                return Err(LaunchConfigError::MissingClient);
            };
            let root = install_root(target, client.executable())?;
            let client = resolve_executable(&root, client.executable())?;
            Ok(vec![platform.root().executable().to_path_buf(), client])
        }
        ManagedLaunch::Steam(_) => Err(LaunchConfigError::EnvironmentUnsupported),
    }
}

/// Side-effect-free producer of one exact platform launch plan.
pub trait PlatformLaunchAdapter {
    /// Prepare the platform root and retained title dispatch from local facts.
    fn prepare(
        &self,
        profile: &crate::profile::Profile,
    ) -> Result<PlatformClientLaunch, LaunchConfigError>;
}

/// Steam implementation of the reusable platform launch boundary.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SteamPlatformAdapter {
    root: PathBuf,
}

impl SteamPlatformAdapter {
    /// Construct an adapter from an already-resolved root, primarily for tests.
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// Resolve the current local Steam root through the existing registry reader.
    pub fn discover() -> Result<Self, LaunchConfigError> {
        crate::steam::installation_root()
            .map(Self::new)
            .map_err(|error| LaunchConfigError::Platform(error.to_string()))
    }
}

impl PlatformLaunchAdapter for SteamPlatformAdapter {
    fn prepare(
        &self,
        profile: &crate::profile::Profile,
    ) -> Result<PlatformClientLaunch, LaunchConfigError> {
        let request = crate::steam::launch_request(profile)
            .map_err(|error| LaunchConfigError::Platform(error.to_string()))?;
        let root = self
            .root
            .canonicalize()
            .map_err(|source| LaunchConfigError::Path {
                path: self.root.clone(),
                source,
            })?;
        let executable_path = root.join("steam.exe");
        let executable =
            executable_path
                .canonicalize()
                .map_err(|source| LaunchConfigError::Path {
                    path: executable_path,
                    source,
                })?;
        validate_direct_paths(&executable, &root)?;
        PlatformClientLaunch::new(
            "steam",
            DirectExecutableLaunch::new(executable, root, vec![OsString::from("-silent")])?,
            PlatformDispatch::SteamApp {
                application_id: request.app_id,
            },
        )
    }
}

/// Exact retained title dispatch for a prepared platform client.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlatformDispatch {
    /// Dispatch one Steam application through the exact retained client.
    SteamApp { application_id: String },
}

impl PlatformDispatch {
    pub fn application_id(&self) -> &str {
        match self {
            Self::SteamApp { application_id } => application_id,
        }
    }
}

/// Immutable cold platform root and a separate application dispatch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlatformClientLaunch {
    platform: String,
    root: DirectExecutableLaunch,
    root_mode: PlatformRootMode,
    direct_alternate: Option<Box<DirectExecutableLaunch>>,
    dispatch: PlatformDispatch,
    stages: Vec<PublisherStage>,
}

/// How the exact associated platform root enters this attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlatformRootMode {
    Created,
    Existing { pid: u32, created_ns: i128 },
}

impl PlatformClientLaunch {
    pub fn new(
        platform: impl Into<String>,
        root: DirectExecutableLaunch,
        dispatch: PlatformDispatch,
    ) -> Result<Self, LaunchConfigError> {
        let platform = platform.into();
        if platform.is_empty() || dispatch.application_id().is_empty() {
            return Err(LaunchConfigError::InvalidPlatformLaunch(
                "platform and application identifiers must be non-empty".into(),
            ));
        }
        Ok(Self {
            platform,
            root,
            root_mode: PlatformRootMode::Created,
            direct_alternate: None,
            dispatch,
            stages: Vec::new(),
        })
    }

    /// Retain a query-only identity for an already-running platform process.
    pub fn with_existing_root(
        mut self,
        pid: u32,
        created_ns: i128,
    ) -> Result<Self, LaunchConfigError> {
        if pid == 0 || created_ns < 0 {
            return Err(LaunchConfigError::InvalidPlatformLaunch(
                "existing platform identity is invalid".into(),
            ));
        }
        self.root_mode = PlatformRootMode::Existing { pid, created_ns };
        self.direct_alternate = None;
        Ok(self)
    }

    pub fn root_mode(&self) -> PlatformRootMode {
        self.root_mode
    }

    /// Authorize one direct client alternate only if the cold platform root
    /// cannot be created. A successful root creation never selects this path.
    pub fn with_direct_alternate(
        mut self,
        target: &TargetEntry,
    ) -> Result<Self, LaunchConfigError> {
        let terminal = self
            .stages
            .iter()
            .filter(|stage| stage.is_terminal())
            .collect::<Vec<_>>();
        let [client] = terminal.as_slice() else {
            return Err(LaunchConfigError::MissingClient);
        };
        let declared = entry_windows_launch_entries(target);
        let candidates = declared
            .iter()
            .filter(|entry| entry.role().is_none_or(|role| role == "client"))
            .filter(|entry| {
                resolve_publisher_executable(target, entry.executable())
                    .is_ok_and(|path| path == client.executable)
            })
            .collect::<Vec<_>>();
        let [stored_client] = candidates.as_slice() else {
            return Err(LaunchConfigError::MissingClient);
        };
        let arguments = parse_stored_arguments(stored_client.arguments.as_deref())?;
        let executable = client.executable.clone();
        let directory = executable
            .parent()
            .ok_or(LaunchConfigError::MissingClient)?
            .to_path_buf();
        self.direct_alternate = Some(Box::new(DirectExecutableLaunch::new(
            executable, directory, arguments,
        )?));
        Ok(self)
    }

    pub fn direct_alternate(&self) -> Option<&DirectExecutableLaunch> {
        self.direct_alternate.as_deref()
    }

    /// Issue the one declared alternate after the caller proves that the
    /// platform root creation failed before a game dispatch.
    pub fn execute_direct_alternate(
        &self,
        retain_shutdown_identity: bool,
        first_failure: &str,
    ) -> Result<LaunchReceipt, LaunchError> {
        let alternate = self
            .direct_alternate
            .as_ref()
            .ok_or(LaunchError::PlatformChanged)?;
        let mut receipt = alternate.execute(retain_shutdown_identity)?;
        receipt.fallback_used = true;
        receipt.first_failure = Some(first_failure.to_string());
        Ok(receipt)
    }

    /// Freeze exact declared target stages before any platform launch effect.
    pub fn with_target_stages(mut self, target: &TargetEntry) -> Result<Self, LaunchConfigError> {
        let launches = entry_windows_launch_entries(target);
        self.stages = match launches.as_slice() {
            [client] if client.role().is_none_or(|role| role == "client") => {
                let root = install_root(target, client.executable())?;
                vec![PublisherStage {
                    role: "client".into(),
                    executable: resolve_executable(&root, client.executable())?,
                    parent_role: Some("platform".into()),
                    terminal: true,
                }]
            }
            [_, ..] => {
                let mut stages = prepare_publisher_launch(target, &launches)?.stages;
                stages[0].parent_role = Some("platform".into());
                stages
            }
            [] => return Err(LaunchConfigError::MissingClient),
        };
        Ok(self)
    }

    pub fn stages(&self) -> &[PublisherStage] {
        &self.stages
    }

    pub fn platform(&self) -> &str {
        &self.platform
    }

    pub fn root(&self) -> &DirectExecutableLaunch {
        &self.root
    }

    pub fn dispatch(&self) -> &PlatformDispatch {
        &self.dispatch
    }

    pub fn application_id(&self) -> &str {
        self.dispatch.application_id()
    }

    pub fn with_environment<I, K, V>(mut self, entries: I) -> Result<Self, LaunchConfigError>
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<OsString>,
        V: Into<OsString>,
    {
        for (key, value) in entries {
            if matches!(self.root_mode, PlatformRootMode::Existing { .. }) {
                return Err(LaunchConfigError::EnvironmentUnsupported);
            }
            let key = key.into();
            validate_environment_key(&key)?;
            self.root.environment_removals.remove(&key);
            self.root.environment.insert(key, value.into());
        }
        Ok(self)
    }

    pub fn without_environment<I, K>(mut self, keys: I) -> Result<Self, LaunchConfigError>
    where
        I: IntoIterator<Item = K>,
        K: Into<OsString>,
    {
        for key in keys {
            if matches!(self.root_mode, PlatformRootMode::Existing { .. }) {
                return Err(LaunchConfigError::EnvironmentUnsupported);
            }
            self.root.remove_environment([key])?;
        }
        Ok(self)
    }

    /// Issue the retained application dispatch through the exact prepared client.
    pub fn dispatch_title(&self) -> Result<LaunchReceipt, LaunchError> {
        let arguments = match &self.dispatch {
            PlatformDispatch::SteamApp { application_id } => {
                vec![OsString::from("-applaunch"), OsString::from(application_id)]
            }
        };
        let dispatch = DirectExecutableLaunch {
            executable: self.root.executable.clone(),
            working_directory: self.root.working_directory.clone(),
            arguments,
            environment: BTreeMap::new(),
            environment_removals: BTreeSet::new(),
        };
        dispatch.execute(false).map_err(|error| match error {
            LaunchError::Direct { executable, source } => {
                LaunchError::Dispatch { executable, source }
            }
            other => other,
        })
    }
}

/// One declared stage in an exact publisher-owned launch chain.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublisherStage {
    role: String,
    executable: PathBuf,
    parent_role: Option<String>,
    terminal: bool,
}

impl PublisherStage {
    pub fn role(&self) -> &str {
        &self.role
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub fn image_name(&self) -> &OsStr {
        self.executable
            .file_name()
            .expect("a canonical executable has a file name")
    }

    pub fn parent_role(&self) -> Option<&str> {
        self.parent_role.as_deref()
    }

    pub fn is_terminal(&self) -> bool {
        self.terminal
    }
}

/// Immutable publisher chain. fragcap executes only `root`; the publisher
/// software creates every declared descendant.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublisherChainLaunch {
    root: DirectExecutableLaunch,
    stages: Vec<PublisherStage>,
}

impl PublisherChainLaunch {
    pub fn root(&self) -> &DirectExecutableLaunch {
        &self.root
    }

    pub fn stages(&self) -> &[PublisherStage] {
        &self.stages
    }
}

/// Exact direct child-process configuration.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DirectExecutableLaunch {
    executable: PathBuf,
    working_directory: PathBuf,
    arguments: Vec<OsString>,
    environment: BTreeMap<OsString, OsString>,
    environment_removals: BTreeSet<OsString>,
}

impl DirectExecutableLaunch {
    /// Construct a direct launch from already-validated exact paths and argv.
    pub fn new(
        executable: PathBuf,
        working_directory: PathBuf,
        arguments: Vec<OsString>,
    ) -> Result<Self, LaunchConfigError> {
        if !executable.is_absolute() || !working_directory.is_absolute() {
            return Err(LaunchConfigError::PathsMustBeAbsolute);
        }
        let working_directory =
            working_directory
                .canonicalize()
                .map_err(|source| LaunchConfigError::Path {
                    path: working_directory,
                    source,
                })?;
        let executable = executable
            .canonicalize()
            .map_err(|source| LaunchConfigError::Path {
                path: executable,
                source,
            })?;
        validate_direct_paths(&executable, &working_directory)?;
        Ok(Self {
            executable,
            working_directory,
            arguments,
            environment: BTreeMap::new(),
            environment_removals: BTreeSet::new(),
        })
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub fn working_directory(&self) -> &Path {
        &self.working_directory
    }

    pub fn arguments(&self) -> &[OsString] {
        &self.arguments
    }

    pub fn environment(&self) -> &BTreeMap<OsString, OsString> {
        &self.environment
    }

    pub fn environment_removals(&self) -> &BTreeSet<OsString> {
        &self.environment_removals
    }

    fn remove_environment<I, K>(&mut self, keys: I) -> Result<(), LaunchConfigError>
    where
        I: IntoIterator<Item = K>,
        K: Into<OsString>,
    {
        for key in keys {
            let key = key.into();
            validate_environment_key(&key)?;
            self.environment.remove(&key);
            self.environment_removals.insert(key);
        }
        Ok(())
    }

    fn execute(&self, retain_shutdown_identity: bool) -> Result<LaunchReceipt, LaunchError> {
        let mut command = Command::new(&self.executable);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        command
            .current_dir(&self.working_directory)
            .args(&self.arguments)
            .envs(&self.environment);
        for key in &self.environment_removals {
            command.env_remove(key);
        }
        let child = command.spawn().map_err(|source| LaunchError::Direct {
            executable: self.executable.clone(),
            source,
        })?;
        let process_id = child.id();
        let identity = retain_shutdown_identity
            .then(|| crate::managed_shutdown::ProcessIdentity::observe(process_id).ok())
            .flatten();
        drop(child);
        Ok(LaunchReceipt {
            process_id: Some(process_id),
            identity,
            fallback_used: false,
            first_failure: None,
        })
    }
}

/// Prepare one direct launch from the existing stored target facts.
pub fn prepare_managed_launch(target: &TargetEntry) -> Result<ManagedLaunch, LaunchConfigError> {
    let launches = entry_windows_launch_entries(target);
    let launch = match launches.as_slice() {
        [] => return Err(LaunchConfigError::MissingClient),
        [launch] if launch.role().is_none_or(|role| role == "client") => launch,
        [..] if launches.iter().any(|launch| launch.role().is_some()) => {
            return prepare_publisher_launch(target, &launches).map(ManagedLaunch::Publisher);
        }
        _ => {
            return Err(LaunchConfigError::AmbiguousClient(
                launches
                    .iter()
                    .map(|launch| launch.executable().to_string())
                    .collect(),
            ));
        }
    };
    prepare_direct_entry(target, launch).map(ManagedLaunch::Direct)
}

/// Backward-compatible direct-only entry point retained for existing consumers.
pub fn prepare_direct_launch(target: &TargetEntry) -> Result<ManagedLaunch, LaunchConfigError> {
    match prepare_managed_launch(target)? {
        launch @ ManagedLaunch::Direct(_) => Ok(launch),
        ManagedLaunch::Publisher(publisher) => Err(LaunchConfigError::AmbiguousClient(
            publisher
                .stages
                .iter()
                .map(|stage| stage.executable.display().to_string())
                .collect(),
        )),
        ManagedLaunch::Platform(_) => {
            unreachable!("stored target preparation never creates a platform plan")
        }
        ManagedLaunch::Steam(_) => unreachable!("stored target preparation never creates Steam"),
    }
}

fn install_root(target: &TargetEntry, executable: &str) -> Result<PathBuf, LaunchConfigError> {
    let stored = Path::new(executable);
    let root = match target.install_root.as_deref() {
        Some(root) => PathBuf::from(root),
        None if stored.is_absolute() => stored
            .parent()
            .map(Path::to_path_buf)
            .ok_or(LaunchConfigError::MissingInstallRoot)?,
        None => return Err(LaunchConfigError::MissingInstallRoot),
    };
    root.canonicalize()
        .map_err(|source| LaunchConfigError::Path { path: root, source })
}

fn resolve_executable(root: &Path, stored: &str) -> Result<PathBuf, LaunchConfigError> {
    let stored = Path::new(stored);
    let candidate = if stored.is_absolute() {
        stored.to_path_buf()
    } else {
        root.join(stored)
    };
    let executable = candidate
        .canonicalize()
        .map_err(|source| LaunchConfigError::Path {
            path: candidate,
            source,
        })?;
    if !executable.starts_with(root) {
        return Err(LaunchConfigError::OutsideInstallRoot(executable));
    }
    Ok(executable)
}

fn resolve_publisher_executable(
    target: &TargetEntry,
    stored: &str,
) -> Result<PathBuf, LaunchConfigError> {
    let stored_path = Path::new(stored);
    if stored_path.is_absolute() {
        return stored_path
            .canonicalize()
            .map_err(|source| LaunchConfigError::Path {
                path: stored_path.to_path_buf(),
                source,
            });
    }
    let canonical_root = install_root(target, stored)?;
    resolve_executable(&canonical_root, stored)
}

fn prepare_direct_entry(
    target: &TargetEntry,
    launch: &crate::targets::LaunchEntry,
) -> Result<DirectExecutableLaunch, LaunchConfigError> {
    let canonical_root = install_root(target, launch.executable())?;
    let executable = resolve_executable(&canonical_root, launch.executable())?;
    let arguments = parse_stored_arguments(launch.arguments.as_deref())?;
    DirectExecutableLaunch::new(executable, canonical_root, arguments)
}

fn prepare_publisher_launch(
    target: &TargetEntry,
    launches: &[crate::targets::LaunchEntry],
) -> Result<PublisherChainLaunch, LaunchConfigError> {
    let mut diagnostics = Vec::new();
    let roles: Vec<Option<&str>> = launches.iter().map(|launch| launch.role()).collect();
    for (index, role) in roles.iter().enumerate() {
        if role.is_none_or(str::is_empty) {
            diagnostics.push(format!("stage {} has no non-empty role", index + 1));
        }
    }
    if roles.first().copied().flatten() != Some("launcher") {
        diagnostics.push("the first publisher stage must have role launcher".to_string());
    }
    if roles.last().copied().flatten() != Some("client") {
        diagnostics.push("the last publisher stage must have role client".to_string());
    }
    let mut seen = Vec::new();
    for role in roles.iter().flatten() {
        if seen.iter().any(|seen_role| seen_role == role) {
            diagnostics.push(format!("publisher stage role {role} is duplicated"));
        } else {
            seen.push(*role);
        }
    }
    if launches.len() < 2 {
        diagnostics.push("a publisher chain requires launcher and client stages".to_string());
    }
    if !diagnostics.is_empty() {
        return Err(LaunchConfigError::InvalidPublisherChain(diagnostics));
    }

    let mut stages = Vec::with_capacity(launches.len());
    for (index, launch) in launches.iter().enumerate() {
        let executable = resolve_publisher_executable(target, launch.executable())?;
        if !executable.is_file() {
            return Err(LaunchConfigError::Executable(executable));
        }
        stages.push(PublisherStage {
            role: launch.role().expect("roles were validated").to_string(),
            executable,
            parent_role: index.checked_sub(1).map(|parent| {
                launches[parent]
                    .role()
                    .expect("roles were validated")
                    .to_string()
            }),
            terminal: index + 1 == launches.len(),
        });
    }
    let root_working_directory = if Path::new(launches[0].executable()).is_absolute() {
        stages[0]
            .executable
            .parent()
            .map(Path::to_path_buf)
            .ok_or(LaunchConfigError::MissingInstallRoot)?
    } else {
        install_root(target, launches[0].executable())?
    };
    let root = DirectExecutableLaunch::new(
        stages[0].executable.clone(),
        root_working_directory,
        parse_stored_arguments(launches[0].arguments.as_deref())?,
    )?;
    Ok(PublisherChainLaunch { root, stages })
}

#[cfg(windows)]
fn parse_stored_arguments(raw: Option<&str>) -> Result<Vec<OsString>, LaunchConfigError> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Memory::LocalFree;
    use windows_sys::Win32::UI::Shell::CommandLineToArgvW;

    let Some(raw) = raw.filter(|raw| !raw.is_empty()) else {
        return Ok(Vec::new());
    };
    if raw.contains('\0') {
        return Err(LaunchConfigError::InvalidArguments(
            "stored arguments contain a NUL character".into(),
        ));
    }

    // CommandLineToArgvW treats argv[0] specially. Prefix a fixed synthetic
    // program token, parse the stored argument fragment, then discard that token.
    let command_line: Vec<u16> = format!("fragcap-managed-launch {raw}\0")
        .encode_utf16()
        .collect();
    let mut count = 0;
    // SAFETY: command_line is NUL terminated and count is a valid out pointer.
    let argv = unsafe { CommandLineToArgvW(command_line.as_ptr(), &mut count) };
    if argv.is_null() {
        return Err(LaunchConfigError::InvalidArguments(
            std::io::Error::last_os_error().to_string(),
        ));
    }

    let mut arguments = Vec::with_capacity(count.saturating_sub(1) as usize);
    for index in 1..count {
        // SAFETY: CommandLineToArgvW returned count valid NUL-terminated pointers.
        let value = unsafe { *argv.add(index as usize) };
        let mut len = 0;
        // SAFETY: value points to a NUL-terminated UTF-16 string in argv's block.
        while unsafe { *value.add(len) } != 0 {
            len += 1;
        }
        // SAFETY: len was found within the NUL-terminated allocation.
        let units = unsafe { std::slice::from_raw_parts(value, len) };
        arguments.push(OsString::from_wide(units));
    }
    // SAFETY: argv is the allocation returned by CommandLineToArgvW and is freed once.
    unsafe { LocalFree(argv as isize) };
    Ok(arguments)
}

#[cfg(not(windows))]
fn parse_stored_arguments(raw: Option<&str>) -> Result<Vec<OsString>, LaunchConfigError> {
    match raw.filter(|raw| !raw.is_empty()) {
        None => Ok(Vec::new()),
        Some(_) => Err(LaunchConfigError::InvalidArguments(
            "stored Windows arguments can be parsed only on Windows".into(),
        )),
    }
}

fn validate_direct_paths(
    executable: &Path,
    working_directory: &Path,
) -> Result<(), LaunchConfigError> {
    if !executable.is_absolute() || !working_directory.is_absolute() {
        return Err(LaunchConfigError::PathsMustBeAbsolute);
    }
    if !working_directory.is_dir() {
        return Err(LaunchConfigError::WorkingDirectory(
            working_directory.to_path_buf(),
        ));
    }
    if !executable.is_file() {
        return Err(LaunchConfigError::Executable(executable.to_path_buf()));
    }
    if !executable.starts_with(working_directory) {
        return Err(LaunchConfigError::OutsideInstallRoot(
            executable.to_path_buf(),
        ));
    }
    Ok(())
}

fn validate_environment_key(key: &OsStr) -> Result<(), LaunchConfigError> {
    let text = key.to_string_lossy();
    if text.is_empty() || text.contains('=') || text.contains('\0') {
        Err(LaunchConfigError::InvalidEnvironmentKey(key.to_os_string()))
    } else {
        Ok(())
    }
}

/// Side-effect-free managed-launch preparation failure.
#[derive(Debug)]
pub enum LaunchConfigError {
    MissingInstallRoot,
    MissingClient,
    AmbiguousClient(Vec<String>),
    Path {
        path: PathBuf,
        source: std::io::Error,
    },
    PathsMustBeAbsolute,
    WorkingDirectory(PathBuf),
    Executable(PathBuf),
    OutsideInstallRoot(PathBuf),
    EnvironmentUnsupported,
    InvalidEnvironmentKey(OsString),
    InvalidArguments(String),
    InvalidPublisherChain(Vec<String>),
    Platform(String),
    InvalidPlatformLaunch(String),
}

impl fmt::Display for LaunchConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingInstallRoot => {
                f.write_str("managed launch requires a stored install root for relative paths")
            }
            Self::MissingClient => {
                f.write_str("managed launch requires a resolved Windows client executable")
            }
            Self::AmbiguousClient(clients) => write!(
                f,
                "direct managed launch found multiple Windows client executables: {}",
                clients.join(", ")
            ),
            Self::Path { path, source } => write!(
                f,
                "cannot resolve managed-launch path {}: {source}",
                path.display()
            ),
            Self::PathsMustBeAbsolute => {
                f.write_str("prepared managed-launch paths must be absolute")
            }
            Self::WorkingDirectory(path) => write!(
                f,
                "managed-launch working directory is not a directory: {}",
                path.display()
            ),
            Self::Executable(path) => write!(
                f,
                "managed-launch executable is not a file: {}",
                path.display()
            ),
            Self::OutsideInstallRoot(path) => write!(
                f,
                "managed-launch executable resolves outside the stored install root: {}",
                path.display()
            ),
            Self::EnvironmentUnsupported => f.write_str(
                "target-scoped environment requires an exact direct or publisher-root launch",
            ),
            Self::InvalidEnvironmentKey(key) => {
                write!(f, "managed-launch environment key is invalid: {:?}", key)
            }
            Self::InvalidArguments(message) => {
                write!(f, "stored managed-launch arguments are invalid: {message}")
            }
            Self::InvalidPublisherChain(diagnostics) => write!(
                f,
                "stored publisher chain is invalid: {}",
                diagnostics.join("; ")
            ),
            Self::Platform(message) => write!(f, "platform launch is unavailable: {message}"),
            Self::InvalidPlatformLaunch(message) => {
                write!(f, "platform launch is invalid: {message}")
            }
        }
    }
}

impl std::error::Error for LaunchConfigError {}

/// Runtime managed-launch failure.
#[derive(Debug)]
pub enum LaunchError {
    Steam(String),
    PlatformChanged,
    Direct {
        executable: PathBuf,
        source: std::io::Error,
    },
    Dispatch {
        executable: PathBuf,
        source: std::io::Error,
    },
}

impl fmt::Display for LaunchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Steam(message) => message.fmt(f),
            Self::PlatformChanged => {
                f.write_str("existing platform process changed before dispatch")
            }
            Self::Direct { executable, source } => {
                write!(f, "cannot launch {}: {source}", executable.display())
            }
            Self::Dispatch { executable, source } => write!(
                f,
                "cannot dispatch the selected title through {}: {source}",
                executable.display()
            ),
        }
    }
}

impl std::error::Error for LaunchError {}

/// Observable result of issuing a managed launch.
#[derive(Clone, Debug)]
pub struct LaunchReceipt {
    process_id: Option<u32>,
    identity: Option<crate::managed_shutdown::ProcessIdentity>,
    fallback_used: bool,
    first_failure: Option<String>,
}

impl LaunchReceipt {
    pub fn process_id(&self) -> Option<u32> {
        self.process_id
    }

    pub fn identity(&self) -> Option<&crate::managed_shutdown::ProcessIdentity> {
        self.identity.as_ref()
    }

    pub fn fallback_used(&self) -> bool {
        self.fallback_used
    }

    pub fn first_failure(&self) -> Option<&str> {
        self.first_failure.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::FidelityTier;
    use crate::targets::{ClassificationSource, TargetClassification};
    use serde_json::json;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

    #[cfg(windows)]
    #[test]
    #[ignore = "spawned only by managed launch receipt test"]
    fn receipt_child_waits() {
        std::thread::sleep(Duration::from_secs(30));
    }

    #[cfg(windows)]
    #[test]
    fn ordinary_launch_does_not_retain_shutdown_rights() {
        let executable = std::env::current_exe().unwrap();
        let directory = executable.parent().unwrap().to_path_buf();
        let launch = ManagedLaunch::Direct(
            DirectExecutableLaunch::new(
                executable,
                directory,
                vec!["--ignored".into(), "receipt_child_waits".into()],
            )
            .unwrap(),
        );
        let ordinary = launch.execute().unwrap();
        assert!(ordinary.identity().is_none());
        let ordinary_pid = ordinary.process_id().unwrap();
        let ordinary_process =
            crate::managed_shutdown::ProcessIdentity::observe(ordinary_pid).unwrap();
        ordinary_process.force_close().unwrap();
        let managed = launch.execute_with_shutdown_receipt(true).unwrap();
        let identity = managed.identity().expect("Deep Capture root receipt");
        assert_eq!(managed.process_id(), Some(identity.pid));
        identity.force_close().unwrap();
    }

    fn target(root: &Path, launch_entries: serde_json::Value) -> TargetEntry {
        TargetEntry {
            id: Some(1),
            stable_id: 1,
            handle: "direct".into(),
            name: "Direct".into(),
            classification: TargetClassification::Game,
            classification_source: ClassificationSource::User,
            fidelity: FidelityTier::Authored,
            provenance: None,
            anchor: None,
            launch_entries: Some(launch_entries),
            install_root: Some(root.to_string_lossy().into_owned()),
            evidence: None,
            detection_scan: None,
            folder_name: None,
            executable_hint: None,
        }
    }

    fn unique_dir(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "fragcap-managed-launch-{label}-{}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[cfg(windows)]
    #[test]
    fn stored_target_resolves_one_client_beneath_install_root() {
        let root = unique_dir("prepare");
        let bin = root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("game.exe"), b"fixture").unwrap();
        let entry = target(
            &root,
            json!([{ "executable": "bin/game.exe", "role": "client" }]),
        );
        let mut entries = entry.launch_entries.unwrap();
        entries[0]["arguments"] = json!("one \"two words\" \"\" snowman-☃");
        let entry = target(&root, entries);
        let launch = prepare_direct_launch(&entry).unwrap();
        let ManagedLaunch::Direct(direct) = launch else {
            panic!("expected direct launch");
        };
        assert_eq!(direct.working_directory(), root.canonicalize().unwrap());
        assert_eq!(
            direct.executable(),
            bin.join("game.exe").canonicalize().unwrap()
        );
        assert_eq!(
            direct.arguments(),
            [
                OsString::from("one"),
                OsString::from("two words"),
                OsString::from(""),
                OsString::from("snowman-☃")
            ]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn authored_absolute_client_supplies_its_legacy_install_root() {
        let root = unique_dir("authored-absolute");
        fs::create_dir_all(&root).unwrap();
        let executable = root.join("game.exe");
        fs::write(&executable, b"fixture").unwrap();
        let mut entry = target(
            &root,
            json!([{ "executable": executable, "role": "client" }]),
        );
        entry.install_root = None;

        let launch = prepare_direct_launch(&entry).unwrap();
        let ManagedLaunch::Direct(direct) = launch else {
            panic!("expected direct launch");
        };
        assert_eq!(direct.working_directory(), root.canonicalize().unwrap());
        assert_eq!(direct.executable(), executable.canonicalize().unwrap());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn preparation_refuses_escape_and_ambiguity() {
        let root = unique_dir("refuse");
        fs::create_dir_all(&root).unwrap();
        let outside = root.parent().unwrap().join(format!(
            "outside-{}.exe",
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        fs::write(&outside, b"fixture").unwrap();
        let escaping_path = format!("../{}", outside.file_name().unwrap().to_string_lossy());
        let escaping = target(
            &root,
            json!([{ "executable": escaping_path, "role": "client" }]),
        );
        assert!(matches!(
            prepare_direct_launch(&escaping),
            Err(LaunchConfigError::OutsideInstallRoot(_))
        ));
        let ambiguous = target(
            &root,
            json!([
                { "executable": "one.exe" },
                { "executable": "two.exe" }
            ]),
        );
        assert!(matches!(
            prepare_direct_launch(&ambiguous),
            Err(LaunchConfigError::AmbiguousClient(_))
        ));
        fs::remove_file(outside).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn publisher_chain_preserves_exact_external_paths_roles_and_ancestry() {
        let game_root = unique_dir("publisher-game");
        let publisher_root = unique_dir("publisher-external");
        fs::create_dir_all(game_root.join("bin")).unwrap();
        fs::create_dir_all(&publisher_root).unwrap();
        let launcher = publisher_root.join("Publisher.exe");
        let bootstrap = publisher_root.join("Bootstrap.exe");
        let client = game_root.join("bin").join("Game.exe");
        fs::write(&launcher, b"fixture").unwrap();
        fs::write(&bootstrap, b"fixture").unwrap();
        fs::write(&client, b"fixture").unwrap();
        let entry = target(
            &game_root,
            json!([
                { "executable": launcher, "role": "launcher" },
                { "executable": bootstrap, "role": "bootstrap" },
                { "executable": "bin/Game.exe", "role": "client" }
            ]),
        );

        let launch = prepare_managed_launch(&entry)
            .unwrap()
            .with_environment([("HTTP_PROXY", "http://127.0.0.1:43125")])
            .unwrap();
        let ManagedLaunch::Publisher(publisher) = launch else {
            panic!("expected publisher launch");
        };
        assert_eq!(
            publisher.root().working_directory(),
            publisher_root.canonicalize().unwrap()
        );
        assert_eq!(
            publisher.root().environment().get(OsStr::new("HTTP_PROXY")),
            Some(&OsString::from("http://127.0.0.1:43125"))
        );
        assert_eq!(
            publisher
                .stages()
                .iter()
                .map(PublisherStage::role)
                .collect::<Vec<_>>(),
            ["launcher", "bootstrap", "client"]
        );
        assert_eq!(publisher.stages()[0].parent_role(), None);
        assert_eq!(publisher.stages()[1].parent_role(), Some("launcher"));
        assert_eq!(publisher.stages()[2].parent_role(), Some("bootstrap"));
        assert!(!publisher.stages()[1].is_terminal());
        assert!(publisher.stages()[2].is_terminal());
        assert_eq!(
            publisher.stages()[2].executable(),
            client.canonicalize().unwrap()
        );
        fs::remove_dir_all(game_root).unwrap();
        fs::remove_dir_all(publisher_root).unwrap();
    }

    #[test]
    fn steam_adapter_prepares_exact_root_and_separate_dispatch() {
        let root = unique_dir("steam-platform");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("steam.exe"), b"fixture").unwrap();
        let profile = crate::profile::Profile::parse(
            r#"{"schema":1,"kind":"profile","fidelity":"verified","game":{"id":"g","name":"G","platform":"steam","app_id":"900883"},"stage":[{"role":"target","lifecycle":"session","terminal":true,"match":{"exe":"Game.exe"}}]}"#,
        )
        .unwrap();

        let launch = SteamPlatformAdapter::new(root.clone())
            .prepare(&profile)
            .unwrap()
            .with_environment([("HTTP_PROXY", "http://127.0.0.1:43126")])
            .unwrap();

        assert_eq!(launch.platform(), "steam");
        assert_eq!(launch.application_id(), "900883");
        assert_eq!(
            launch.root().working_directory(),
            root.canonicalize().unwrap()
        );
        assert_eq!(
            launch.root().executable(),
            root.join("steam.exe").canonicalize().unwrap()
        );
        assert_eq!(
            launch.root().environment().get(OsStr::new("HTTP_PROXY")),
            Some(&OsString::from("http://127.0.0.1:43126"))
        );
        assert_eq!(
            launch.dispatch(),
            &PlatformDispatch::SteamApp {
                application_id: "900883".into()
            }
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn steam_adapter_refuses_a_missing_or_escaping_executable() {
        let root = unique_dir("steam-platform-invalid");
        fs::create_dir_all(&root).unwrap();
        let profile = crate::profile::Profile::parse(
            r#"{"schema":1,"kind":"profile","fidelity":"verified","game":{"id":"g","name":"G","platform":"steam","app_id":"1"},"stage":[{"role":"target","lifecycle":"session","terminal":true,"match":{"exe":"Game.exe"}}]}"#,
        )
        .unwrap();

        assert!(matches!(
            SteamPlatformAdapter::new(root.clone()).prepare(&profile),
            Err(LaunchConfigError::Path { .. })
        ));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn platform_launch_environment_is_applied_only_to_the_owned_root() {
        let executable = std::env::current_exe().unwrap();
        let working_directory = executable.parent().unwrap().to_path_buf();
        let platform = PlatformClientLaunch::new(
            "steam",
            DirectExecutableLaunch::new(executable, working_directory, Vec::new()).unwrap(),
            PlatformDispatch::SteamApp {
                application_id: "42".into(),
            },
        )
        .unwrap();

        let launch = ManagedLaunch::Platform(platform)
            .with_environment([("HTTPS_PROXY", "http://127.0.0.1:43127")])
            .unwrap();
        let ManagedLaunch::Platform(platform) = launch else {
            panic!("expected platform launch");
        };
        assert_eq!(
            platform.root().environment().get(OsStr::new("HTTPS_PROXY")),
            Some(&OsString::from("http://127.0.0.1:43127"))
        );
        assert_eq!(platform.application_id(), "42");
    }

    #[test]
    fn publisher_preparation_reports_all_structural_diagnostics() {
        let root = unique_dir("publisher-invalid");
        let entry = target(
            &root,
            json!([
                { "executable": "one.exe", "role": "client" },
                { "executable": "two.exe", "role": "client" }
            ]),
        );
        let Err(LaunchConfigError::InvalidPublisherChain(diagnostics)) =
            prepare_managed_launch(&entry)
        else {
            panic!("expected publisher structure diagnostics");
        };
        assert!(diagnostics.iter().any(|item| item.contains("first")));
        assert!(diagnostics.iter().any(|item| item.contains("duplicated")));
    }

    #[test]
    fn steam_platform_prepares_all_declared_publisher_shutdown_paths() {
        let root = unique_dir("steam-publisher-stages");
        fs::create_dir_all(&root).unwrap();
        for name in ["Steam.exe", "Publisher.exe", "Helper.exe", "Game.exe"] {
            fs::write(root.join(name), b"fixture").unwrap();
        }
        let entry = target(
            &root,
            json!([
                { "executable": "Publisher.exe", "role": "launcher" },
                { "executable": "Helper.exe", "role": "bootstrap" },
                { "executable": "Game.exe", "role": "client" }
            ]),
        );
        let platform = PlatformClientLaunch::new(
            "steam",
            DirectExecutableLaunch::new(root.join("Steam.exe"), root.clone(), Vec::new()).unwrap(),
            PlatformDispatch::SteamApp {
                application_id: "42".into(),
            },
        )
        .unwrap()
        .with_target_stages(&entry)
        .unwrap();
        assert_eq!(
            platform
                .stages()
                .iter()
                .map(PublisherStage::role)
                .collect::<Vec<_>>(),
            ["launcher", "bootstrap", "client"]
        );
        assert_eq!(platform.stages()[0].parent_role(), Some("platform"));
        let paths = shutdown_paths(&entry, &ManagedLaunch::Platform(platform)).unwrap();
        assert_eq!(paths.len(), 4);
        assert_eq!(paths[2], root.join("Helper.exe").canonicalize().unwrap());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn platform_plan_names_one_exact_direct_alternate_and_warm_root_has_no_environment() {
        let root = unique_dir("platform-alternate");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("Game.exe"), b"fixture").unwrap();
        // The stored command line is Windows syntax and is intentionally
        // refused by the portable parser on other hosts.
        let arguments = if cfg!(windows) {
            "one \"two words\""
        } else {
            ""
        };
        let entry = target(
            &root,
            json!([{ "executable": "Game.exe", "role": "client", "arguments": arguments }]),
        );
        let executable = std::env::current_exe().unwrap();
        let directory = executable.parent().unwrap().to_path_buf();
        let platform = PlatformClientLaunch::new(
            "steam",
            DirectExecutableLaunch::new(executable, directory, Vec::new()).unwrap(),
            PlatformDispatch::SteamApp {
                application_id: "42".into(),
            },
        )
        .unwrap()
        .with_target_stages(&entry)
        .unwrap()
        .with_direct_alternate(&entry)
        .unwrap();
        assert_eq!(
            platform.direct_alternate().unwrap().executable(),
            root.join("Game.exe").canonicalize().unwrap()
        );
        assert_eq!(platform.stages().last().unwrap().role(), "client");
        #[cfg(windows)]
        assert_eq!(
            platform.direct_alternate().unwrap().arguments(),
            [OsString::from("one"), OsString::from("two words")]
        );
        #[cfg(not(windows))]
        assert!(platform.direct_alternate().unwrap().arguments().is_empty());
        let warm = platform.with_existing_root(42, 1).unwrap();
        assert!(warm.direct_alternate().is_none());
        assert!(warm
            .with_environment([("HTTP_PROXY", "http://127.0.0.1:1")])
            .is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn publisher_relative_stage_cannot_escape_the_game_install_root() {
        let root = unique_dir("publisher-contained");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("Publisher.exe"), b"fixture").unwrap();
        let outside = root.parent().unwrap().join(format!(
            "publisher-client-outside-{}.exe",
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        fs::write(&outside, b"fixture").unwrap();
        let entry = target(
            &root,
            json!([
                { "executable": "Publisher.exe", "role": "launcher" },
                {
                    "executable": format!("../{}", outside.file_name().unwrap().to_string_lossy()),
                    "role": "client"
                }
            ]),
        );

        assert!(matches!(
            prepare_managed_launch(&entry),
            Err(LaunchConfigError::OutsideInstallRoot(_))
        ));
        fs::remove_file(outside).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn environment_overlay_preserves_program_working_directory_and_argv() {
        let executable = std::env::current_exe().unwrap();
        let working_directory = executable.parent().unwrap().to_path_buf();
        let arguments = vec![
            OsString::from(""),
            OsString::from("two words"),
            OsString::from("snowman-☃"),
            OsString::from("\"quoted\" & | < >"),
        ];
        let before = DirectExecutableLaunch::new(
            executable.clone(),
            working_directory.clone(),
            arguments.clone(),
        )
        .unwrap();
        let launch = ManagedLaunch::Direct(before)
            .with_environment([("HTTP_PROXY", "http://127.0.0.1:43123")])
            .unwrap();
        let ManagedLaunch::Direct(after) = launch else {
            panic!("expected direct launch");
        };
        assert_eq!(after.executable(), executable.canonicalize().unwrap());
        assert_eq!(
            after.working_directory(),
            working_directory.canonicalize().unwrap()
        );
        assert_eq!(after.arguments(), arguments);
        assert_eq!(
            after.environment().get(OsStr::new("HTTP_PROXY")),
            Some(&OsString::from("http://127.0.0.1:43123"))
        );
    }

    #[test]
    fn environment_removal_is_scoped_to_the_managed_root_and_can_be_overridden() {
        let executable = std::env::current_exe().unwrap();
        let working_directory = executable.parent().unwrap().to_path_buf();
        let root = DirectExecutableLaunch::new(executable, working_directory, Vec::new()).unwrap();
        let removed = ManagedLaunch::Direct(root)
            .with_environment([("HTTP_PROXY", "http://127.0.0.1:43123")])
            .unwrap()
            .without_environment(["HTTP_PROXY", "HTTPS_PROXY"])
            .unwrap();
        let ManagedLaunch::Direct(root) = &removed else {
            panic!("expected direct launch");
        };
        assert!(root.environment().get(OsStr::new("HTTP_PROXY")).is_none());
        assert!(root
            .environment_removals()
            .contains(OsStr::new("HTTP_PROXY")));
        assert!(root
            .environment_removals()
            .contains(OsStr::new("HTTPS_PROXY")));
        let restored = removed
            .with_environment([("HTTP_PROXY", "http://127.0.0.1:43124")])
            .unwrap();
        let ManagedLaunch::Direct(root) = restored else {
            panic!("expected direct launch");
        };
        assert!(!root
            .environment_removals()
            .contains(OsStr::new("HTTP_PROXY")));
        assert_eq!(
            root.environment().get(OsStr::new("HTTP_PROXY")),
            Some(&OsString::from("http://127.0.0.1:43124"))
        );
    }

    #[test]
    fn publisher_root_inherits_scoped_environment() {
        let executable = std::env::current_exe().unwrap();
        let working_directory = executable.parent().unwrap().to_path_buf();
        let output = unique_dir("child-env.txt");
        let root = DirectExecutableLaunch::new(
            executable,
            working_directory,
            vec![
                "--exact".into(),
                "managed_launch::tests::publisher_root_environment_probe".into(),
                "--ignored".into(),
            ],
        )
        .unwrap();
        let root_executable = root.executable().to_path_buf();
        let launch = ManagedLaunch::Publisher(PublisherChainLaunch {
            root,
            stages: vec![
                PublisherStage {
                    role: "launcher".into(),
                    executable: root_executable.clone(),
                    parent_role: None,
                    terminal: false,
                },
                PublisherStage {
                    role: "client".into(),
                    executable: root_executable,
                    parent_role: Some("launcher".into()),
                    terminal: true,
                },
            ],
        })
        .with_environment([
            (
                "FRAGCAP_LAUNCH_TEST_OUTPUT",
                output.to_string_lossy().as_ref(),
            ),
            ("HTTP_PROXY", "http://127.0.0.1:43124"),
        ])
        .unwrap();
        launch.execute().unwrap();
        let started = Instant::now();
        let mut observed = String::new();
        while started.elapsed() < Duration::from_secs(5) {
            if let Ok(value) = fs::read_to_string(&output) {
                observed = value;
                if observed == "http://127.0.0.1:43124" {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(observed, "http://127.0.0.1:43124");
        fs::remove_file(output).unwrap();
    }

    #[test]
    #[ignore = "launched by publisher_root_inherits_scoped_environment"]
    fn publisher_root_environment_probe() {
        let output = std::env::var_os("FRAGCAP_LAUNCH_TEST_OUTPUT").unwrap();
        let proxy = std::env::var("HTTP_PROXY").unwrap();
        fs::write(output, proxy).unwrap();
    }
}
