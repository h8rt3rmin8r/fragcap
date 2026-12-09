// SPDX-License-Identifier: Apache-2.0

//! Facade crate for fragcap.
//!
//! The library is the product; the command line tool is one consumer of it.
//! Anything reachable through the CLI is reachable through this crate.
//!
//! Depends on `fragcap-core` directly, in addition to the mid-level crates.
//! The dependency diagram in specification section 8.3 omits that edge, but a
//! facade that re-exports core types needs core as a direct dependency. The
//! edge violates neither stated rule: it is not a dependency on the binary
//! crate, and it is not a sibling-level dependency. Recorded as decision D-1.
//!
//! Re-exports arrive as the crates below gain surface. Slice S04 is the first
//! to add any: the tier 1 substrate that makes specification section 25.1's
//! claim true, namely that the whole pipeline runs with no capture driver, no
//! elevated privilege, and no game.
//!
//! Slice S05 added [`profile`], which is the first surface an operator writes
//! against rather than a contributor: a profile is a TOML file, and adding
//! support for a game never requires modifying Rust.

/// Types, traits, and the header parser.
pub mod core {
    /// The shared duration and size literal grammars, so the command line
    /// parses `30m` and `4mb` through the same code a profile does.
    pub use fragcap_core::{duration, size};

    pub use fragcap_core::attribution::{Attribution, Fidelity, StageId};
    pub use fragcap_core::duration::DurationError;
    pub use fragcap_core::error::{AttrError, SinkError, SourceError};
    pub use fragcap_core::filter::FilterAdmissionMode;
    pub use fragcap_core::flow::{
        AttributionKey, Direction, Endpoint, FlowId, FlowKey, FlowObservation, FlowOmission,
        FlowOmissionCause, FlowRegistry, FlowSummary, Proto,
    };
    pub use fragcap_core::interface::{
        is_loopback_adapter, select, virtual_verdict, InterfaceId, InterfaceInventory,
        InterfaceRecord, SelectedInterface, SelectionError, SelectionOutcome, SelectionReason,
        SelectionSettings, VirtualVerdict, DRIVER_DOWNLOAD_URL, WIRESHARK_DOWNLOAD_URL,
    };
    pub use fragcap_core::link::LinkType;
    pub use fragcap_core::packet::{
        AttributionState, CapturedPacket, Payload, RawPacket, Timestamp,
    };
    pub use fragcap_core::parse::{HeaderParser, InterfaceAddrs, ParseOutcome, ParseReject};
    pub use fragcap_core::pipeline::{
        ConfigError, EndReason, FilterObservation, LiveStats, PacketTraceRecord,
        PacketTraceSnapshot, Pipeline, PipelineConfig, PipelineError, PipelineReport,
        QueueSnapshot, SinkFailure, SourceBinding, SourceStatsFailure, StageTimingSnapshot,
        StopHandle, DEFAULT_CAPACITY, DEFAULT_READ_TIMEOUT,
    };
    pub use fragcap_core::process::tree::NodeId;
    pub use fragcap_core::process::{
        Ancestry, CommandLine, ProcessEvent, ProcessId, ProcessNode, ProcessRecord, ProcessTree,
    };
    pub use fragcap_core::size::SizeError;
    pub use fragcap_core::stats::{CaptureStats, ParseStats, SourceStats};
    pub use fragcap_core::traits::{
        Dissector, FlowAttributor, GateDecision, GateRejection, PacketSource, ProcessWatcher, Sink,
        WriteGate,
    };
}

/// Steam platform integration (specification section 16).
///
/// Library discovery, profile scaffolding, and managed launch. Carries no
/// capture and no attribution logic; the Windows-only internals are behind
/// `#[cfg(windows)]` in the crate, so the facade re-export builds everywhere.
pub mod steam {
    pub use fragcap_steam::{
        discover, discover_app_in, discover_in, install_root_for, install_root_in,
        installation_root, launch, launch_request, scaffold, InstallLookup, InstalledTitle,
        LaunchConfigError, LaunchRequest, SteamError, SteamInstallation, SteamLibrary,
        SteamWalkerProvider,
    };
}

/// The targets hint database (issue #78, slice S034), behind the `targets`
/// feature.
///
/// An embedded SQLite store of game launch hints and its schema-conformant
/// `kind: "export"` projection. Off by default so a build that does not want the
/// store compiles no SQLite engine; the `fragcap-cli` binary enables it so the
/// shipped tool carries the `targets` subcommand.
#[cfg(feature = "targets")]
pub mod targets {
    pub use fragcap_targets::latest_applicable_fact;
    pub use fragcap_targets::readiness::SCANNED_CLEAN_MARKER;
    pub use fragcap_targets::{
        calibration_candidate_id, calibration_candidate_value, capture_readiness, engine_summary,
        entry_windows_clients, entry_windows_launch_entries, entry_windows_launch_paths, export,
        export_targets, import, import_targets, install_presence, is_client_executable,
        is_row_index, launch_entries_for, launch_entry_value, launch_is_unresolved,
        name_divergence, observed_executable, plan_reconciliation, register_automatic_candidates,
        register_candidate, register_candidates, resolve_id, resolve_positional,
        resolved_client_launch, seed_catalog, seed_engine, sensitivities_summary,
        validate_calibration_candidate_id, AuthorTargetClientOutcome,
        AutomaticRegistrationDecision, AutomaticRegistrationOutcome, CalibrationPauseReason,
        CalibrationTargetAuthority, CalibrationWorkflow, CalibrationWorkflowCheckpoint,
        CalibrationWorkflowPhase, CalibrationWorkflowState, CalibrationWorkflowUpdateOutcome,
        CaptureHistory, CaptureReadiness, CatalogBatch, CatalogEntry, CatalogSource,
        Classification, ClassificationSource, CompatibilityAddressFamily,
        CompatibilityApplicability, CompatibilityCase, CompatibilityEvidenceSource,
        CompatibilityFact, CompatibilityFactKey, CompatibilityFreshness,
        CompatibilityInspectionScope, CompatibilityLaunchCase, CompatibilityMatrix,
        CompatibilityMatrixRow, CompatibilityMiddlewareHandling, CompatibilityProtocol,
        CompatibilityRequestedInspectionScope, CompatibilityRouteIdentity,
        CompatibilityRoutingStrategy, CorpusGate, DetectionScan, Engine, EngineBatch,
        EngineConfidence, EngineEntry, EngineFeed, EngineSource, FixtureCatalog, FixtureEngineFeed,
        Game, HintDatabaseProvider, HistoryComparison, ImportSummary, InstallPresence, LaunchEntry,
        NameDivergence, PlatformInventory, ReconciliationPlan, ReconciliationPreservationReason,
        ReconciliationRemovalReason, RegistrationOutcome, RelocateTargetOutcome, ResolvedEngine,
        SeedState, SeedSummary, SeedTier, Selection, SocketHolderAnswer, Store,
        TargetClassification, TargetEntry, TargetsError, TechCategory, Technology,
        CALIBRATION_CANDIDATE_PREFIX, DEFAULT_ENGINE_CONFIDENCE, DEFAULT_MIN_REVIEWS,
        INSTALL_MISSING_NOTE,
    };

    /// The machine-wide anti-cheat presence seam (slice S068). The one real
    /// (Windows) implementation is [`crate::WindowsMachineAntiCheatProbe`].
    pub use fragcap_targets::{
        FixtureMachineAntiCheatProbe, MachineAntiCheatFinding, MachineAntiCheatProbe,
    };

    /// The discovery seam and its model (slice S052): the `TargetSource` trait,
    /// the candidate and account types, the discovery tiers, the classifier seam,
    /// and the volume eligibility vocabulary.
    pub use fragcap_targets::{
        automatic_registration_decision, automatic_registration_plan, discover_all,
        CandidateIdentity, CandidateTarget, ClassifierVerdict, Confirm, DirListing,
        DirectoryClassifier, DirectorySource, Discovery, DiscoveryAccount, DiscoveryDiagnostic,
        DriveType, EligibilityReason, FixtureClassifier, FixtureInventory, FixtureSource,
        FixtureTree, FsDirectoryLister, InteractiveSource, KnownRootChildIsGame, KnownRootsSource,
        ScriptedConfirm, SignatureClassifier, TargetSource, Volume, VolumeEligibility,
        VolumeInventory, KNOWN_ROOTS,
    };

    /// The detection signature seed (slice S053): the bundled Appendix B document and
    /// the seed entry points that fill the catalog's `signature` table.
    pub use fragcap_targets::{parse_seed_document, seed_bundled, BUNDLED_SIGNATURES};

    /// The handle and identifier helpers for registering a target (slice S051).
    pub use fragcap_targets::{handle, identifier};

    /// The live catalog source, behind the `net` feature (slice S035). Compiled
    /// under `net` but run only by the operator, never in CI.
    #[cfg(feature = "net")]
    pub use fragcap_targets::HttpCatalog;

    /// The live engine source (PCGamingWiki), behind the `net` feature (slice S036).
    /// Compiled under `net` but run only by the operator, never in CI.
    #[cfg(feature = "net")]
    pub use fragcap_targets::HttpEngineFeed;
}

/// Local Steam launch-data accumulation (issue #78, slice S038), behind the
/// `targets` feature. Learns a user's own game launch executables from their local
/// Steam appinfo cache into their private local hint store; ships nothing.
#[cfg(feature = "targets")]
mod accumulate;
#[cfg(feature = "targets")]
pub use accumulate::{
    accumulate_from_local_steam, accumulate_launch_data, AccumulationError, AccumulationProgress,
    LaunchAccumulationSummary,
};

/// Platform discovery source adapters (slice S052), behind the `targets` feature.
/// The Steam adapter expresses the existing library walk as a `TargetSource`; the
/// pure discovery model and the other tiers live in `fragcap-targets`.
#[cfg(feature = "targets")]
pub mod discovery;
#[cfg(all(feature = "targets", windows))]
pub use discovery::WindowsVolumeInventory;
#[cfg(feature = "targets")]
pub use discovery::{steam_platform_inventory, SteamSource};

/// The real Windows machine-wide anti-cheat probe (slice S068). The seam it
/// implements lives in `fragcap-targets`; see [`targets::MachineAntiCheatProbe`].
#[cfg(all(feature = "targets", windows))]
pub mod machine_probe;
#[cfg(all(feature = "targets", windows))]
pub use machine_probe::WindowsMachineAntiCheatProbe;

/// Packet acquisition.
pub mod capture {
    pub use fragcap_capture::pcap::{PcapReader, ReplayStats};
    pub use fragcap_capture::replay::ReplaySource;

    /// The live capture backend and interface enumeration, behind the `live`
    /// feature on Windows. The replay source above is the offline stand-in that
    /// drives every tier-1 test.
    #[cfg(all(feature = "live", windows))]
    pub use fragcap_capture::live::{detect_driver, enumerate, LiveOptions, LiveSource};
}

/// Library-first Deep Capture session orchestration (issue #252).
///
/// This module owns lifecycle policy while external effects remain behind
/// narrow injectable adapters. It is independent of the live capture feature,
/// which lets controlled consumers verify the complete state machine offline.
#[cfg(feature = "deep-capture")]
pub mod deep_capture;

/// Managed launch preparation and execution shared by Capture and Deep Capture.
#[cfg(feature = "targets")]
pub mod managed_launch;
pub mod managed_shutdown;

/// Flow attribution.
pub mod attr {
    pub use fragcap_attr::etw::network_owner;
    pub use fragcap_attr::index::{
        AttributionIndex, MatchRank, OwnerResolutionCause, PublishedIndex, RetainedEntry,
        RetentionMap,
    };
    pub use fragcap_attr::owner_trace::{
        OwnerRefreshSnapshot, OwnerResolutionObservation, OwnerTcpStateObservation, OwnerTrace,
        OwnerTraceRead, OwnerTraceRow,
    };
    pub use fragcap_attr::proc_script::{ProcessScript, ScriptedWatcher};
    pub use fragcap_attr::resolver::PublishedResolver;
    pub use fragcap_attr::schedule::RefreshSchedule;
    pub use fragcap_attr::script::{AttributionScript, ScriptEntry, ScriptError, Window};
    pub use fragcap_attr::scripted::ScriptedAttributor;
    pub use fragcap_attr::seam::{
        Clock, DeclaredNames, DeclaredTable, ProcessNamer, SocketTableSource, SystemClock,
        TestClock,
    };
    pub use fragcap_attr::socket::{AttributorConfig, SocketTableAttributor};
    pub use fragcap_attr::table::{SocketTable, SocketTableEntry};

    /// The Windows socket table backends, behind the `socket-table` feature.
    #[cfg(all(feature = "socket-table", windows))]
    pub use fragcap_attr::platform::{IpHelperTable, ToolhelpNamer};

    #[cfg(all(feature = "etw", windows))]
    pub use fragcap_attr::etw::path::{verify_live_start, StartPathError};
    /// The ETW process watcher, behind the `etw` feature. The scripted watcher
    /// above is the offline stand-in that drives every tier-1 test.
    #[cfg(all(feature = "etw", windows))]
    pub use fragcap_attr::etw::{EtwWatcher, NetworkEventStatus, ProviderLossStatus};
}

/// Game profiles: schema, validation, resolution, and stage matching.
pub mod profile {
    pub use fragcap_profile::diagnostic::{Diagnostic, DiagnosticCode, Diagnostics, Position};
    pub use fragcap_profile::engine_rule::Engine;
    pub use fragcap_profile::glob::{ImagePattern, PatternError};
    /// The master JSON Schema and its structural validation surface (issue #75).
    pub use fragcap_profile::jsonschema::{
        schema_document, validate_json, SchemaCode, SchemaDiagnostic, SchemaDiagnostics, Validation,
    };
    pub use fragcap_profile::matching::{bind_stages, first_live_match, stage_for};
    pub use fragcap_profile::parse::{load, LoadError, MAX_PROFILE_BYTES};
    /// The data-driven detection signature matcher (slice S053): the `Signature`
    /// value type, the generic matcher, and the PE version-resource reader. The
    /// whole `signature` module is re-exported so callers reach `SignatureSet` and
    /// its `ScanOutcome`/`DetectError`. It replaced the vendored SteamDB ruleset that
    /// `fragcap-profile::technologies` carried before S053.
    /// The PE header readers the `pe-version-string` and `binary-marker` detection
    /// kinds use, and their fixture builders.
    pub use fragcap_profile::pe;
    /// The target resolution cascade: providers, precedence, and the resolver
    /// (issue #77, section 15.7).
    pub use fragcap_profile::providers::{
        EngineRuleProvider, ObservationProvider, ProfileProvider,
    };
    pub use fragcap_profile::resolve::{
        resolve, BundledSet, DuplicateGameId, ProfileSource, ResolveError, Resolved, SearchPath,
    };
    pub use fragcap_profile::resolver::{
        DuplicatePrecedence, EngineRuleAmbiguity, HintAmbiguity, Precedence, ProviderError,
        ResolutionError, ResolutionNotes, ResolutionRequest, TargetProvider, TargetResolver,
        Unresolved, WalkerAmbiguity,
    };
    pub use fragcap_profile::schema::{
        CaptureDefaults, CaptureMode, FidelityTier, Game, GameId, Kind, Lifecycle, MatchPredicates,
        PathRegex, Profile, Provenance, Stage, SCHEMA_VERSION,
    };
    pub use fragcap_profile::signature;
    pub use fragcap_profile::target::{
        EngineRuleTarget, HintTarget, ObservedTarget, Target, TargetOrigin, WalkerTarget,
    };
    pub use fragcap_profile::{
        DetectionFinding, Signature, SignatureCategory, SignatureConfidence, SignatureKind,
        SignatureSet,
    };
}

/// Output sinks.
pub mod sink {
    pub use fragcap_sink::annotation::{
        fidelity_str, AnnotatedDirection, Annotation, AnnotationError, Fidelity, SENTINEL,
    };
    pub use fragcap_sink::error::WriteError;
    pub use fragcap_sink::json::{
        write_json_string, JsonLinesWriter, PayloadMode, VERSION as JSONL_VERSION,
    };
    pub use fragcap_sink::pcapng::interface::InterfaceDeclaration;
    pub use fragcap_sink::pcapng::{PcapngWriter, PROFILE_COMMENT, USER_APPL};
    pub use fragcap_sink::transport::fifo::open_fifo;
    pub use fragcap_sink::transport::file::{RotatingFileSink, RotationPolicy};
    #[cfg(windows)]
    pub use fragcap_sink::transport::pipe::NamedPipeAcceptor;
    pub use fragcap_sink::transport::ring::{RingSink, RingWindow};
    pub use fragcap_sink::transport::stream::{ConsumerReport, DisconnectReason, StreamSink};
    pub use fragcap_sink::transport::tcp::TcpAcceptor;
    #[cfg(unix)]
    pub use fragcap_sink::transport::unix::UnixAcceptor;
    pub use fragcap_sink::transport::{
        Acceptor, ConnShutdown, Connection, Format, InterfaceSpec, SinkFactory,
    };
}

/// The capture session lifecycle: stage matching drives the five-state machine
/// of specification sections 10.5 and 10.6.
pub mod session;

pub use crate::core::*;
pub use crate::core::{EndReason, Pipeline, PipelineConfig, PipelineReport, StopHandle};
pub use crate::session::{
    BindingPublisher, CaptureScope, CaptureSession, GateHandle, PacketDisposition,
    RoleBindingInterval, RoleStampingAttributor, SessionConfig, SessionGate, SessionState,
    SessionStats, StopReason,
};
#[cfg(all(feature = "etw", windows))]
pub use attr::EtwWatcher;
pub use attr::{
    AttributionScript, AttributorConfig, Clock, DeclaredNames, DeclaredTable, ProcessScript,
    ScriptedAttributor, ScriptedWatcher, SocketTable, SocketTableAttributor, SocketTableEntry,
    SystemClock, TestClock,
};
#[cfg(all(feature = "socket-table", windows))]
pub use attr::{IpHelperTable, ToolhelpNamer};
#[cfg(all(feature = "live", windows))]
pub use capture::{detect_driver, enumerate, LiveOptions, LiveSource};
pub use capture::{PcapReader, ReplaySource, ReplayStats};
pub use profile::{
    resolve, BundledSet, Diagnostic, DiagnosticCode, Diagnostics, Profile, ProfileSource,
    ResolveError, SearchPath,
};
#[cfg(windows)]
pub use sink::NamedPipeAcceptor;
#[cfg(unix)]
pub use sink::UnixAcceptor;
pub use sink::{
    open_fifo, write_json_string, Acceptor, AnnotatedDirection, Annotation, AnnotationError,
    ConnShutdown, Connection, ConsumerReport, DisconnectReason, Fidelity, Format,
    InterfaceDeclaration, InterfaceSpec, JsonLinesWriter, PayloadMode, PcapngWriter, RingSink,
    RingWindow, RotatingFileSink, RotationPolicy, SinkFactory, StreamSink, TcpAcceptor, WriteError,
};
