// SPDX-License-Identifier: Apache-2.0

//! Explicit, scoped, auditable Deep Capture sessions.
//!
//! The command line is one consumer of this API. A session is prepared without
//! effects, authorized against the exact prepared plan, and then driven through
//! checked lifecycle operations. Once effects begin, [`TerminalReport`] is the
//! authority: failures are accumulated, observations are retained, and every
//! owned resource receives one bounded cleanup attempt.
//!
//! Adapters must cooperatively honor the [`Budget`] passed to blocking calls.
//! Rust cannot safely preempt an arbitrary trait method. Coordinated lifecycle
//! stages retain finite budgets and structured completion evidence.

mod access;
mod adapters;
pub mod api;
mod application;
mod artifacts;
mod classification;
mod collection;
mod diagnostics;
#[cfg(all(windows, feature = "direct-route"))]
mod direct_bridge;
#[cfg(all(windows, feature = "direct-route"))]
mod direct_observer;
#[cfg(any(test, all(windows, feature = "direct-route")))]
mod direct_route;
#[cfg(all(windows, feature = "direct-route"))]
mod direct_runtime;
#[cfg(all(windows, feature = "direct-route"))]
mod direct_stack;
#[cfg(all(windows, feature = "direct-route"))]
mod direct_udp;
#[doc(hidden)]
pub mod fuzz_support;
mod har;
mod inspection;
mod journal;
mod lifecycle;
mod manifest;
mod model;
mod native;
mod outcomes;
mod policy;
mod process;
mod proposal;
mod restart;
mod route_events;
mod route_report;
mod routing;
mod session;
#[cfg(all(windows, feature = "direct-route"))]
mod windivert;
mod windivert_component;

/// Nominal deadline for deciding whether an unknown-owner packet is selected.
/// Queue scheduling and reinjection add physical hold time beyond this value.
pub const DIRECT_CANDIDATE_DECISION_WAIT_MS: u64 = 40;

/// Separate grace for a selected route after its socket close is observed.
pub const DIRECT_SELECTED_RETIRE_GRACE_MS: u64 = 100;

pub use access::*;
pub use adapters::*;
pub use application::*;
pub use artifacts::*;
pub use classification::*;
pub use collection::*;
pub use diagnostics::*;
pub use har::*;
pub use inspection::*;
pub use journal::*;
pub use lifecycle::*;
pub use manifest::*;
pub use model::*;
pub use native::{
    run_controlled_native_requests, CertificateStore, ClientIdentity, ExactGameDecider,
    NativeCertificateStore, NativeListenerReservation, NativeObservationContext,
    NativeProxyAdapter, NativeProxyLimits, PreparedNativeAuthority, TrustController, TrustError,
    TrustMutation, TrustState, CURRENT_USER_ROOT, LOCAL_MACHINE_ROOT,
};
pub use outcomes::*;
pub use policy::{
    calibration_outcome, calibration_outcome_reason, compatibility_fact_candidates,
    compatibility_fact_candidates_in_windows, compatibility_owner_role,
    observation_has_direct_client_transfer, observation_is_correlated_to_final_client,
    observation_proves_final_client_ca_acceptance, observed_protocol_candidates,
    observed_protocol_candidates_in_windows, terminal_calibration_outcome,
    terminal_calibration_outcome_in_windows, validate_compatibility_prerequisites,
};
pub use process::*;
pub use proposal::*;
pub use restart::*;
pub use route_events::*;
pub use route_report::*;
pub use routing::*;
pub use session::{DeepCapture, DeepCaptureSession, PreparedSession};
pub use windivert_component::verify_windivert_component;
