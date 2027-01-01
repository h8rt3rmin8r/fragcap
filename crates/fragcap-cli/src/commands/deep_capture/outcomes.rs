// SPDX-License-Identifier: Apache-2.0

//! Bind session-local launch, loss and operator evidence to the facade summary.

use super::{
    complete_authorization_line, deep_capture_api, DeepCaptureAuthorizationInput, Emitter,
    LibraryRuntime,
};
use fragcap::deep_capture::{
    AcquisitionOutcome, CaptureProcessEvidence, CleanupOutcome, DispatchOutcome, InspectionOutcome,
    OutcomeInput, OutcomeSummary,
};

fn answer(line: &[u8]) -> Option<bool> {
    match complete_authorization_line(line)?.trim_end_matches('\r') {
        "observed" => Some(true),
        "not-observed" => Some(false),
        _ => None,
    }
}

/// Invoked only by an opted-in interactive run, after resource cleanup. A
/// missing response must never prevent publication of the collected evidence.
pub(super) fn ask(
    input: &mut dyn DeepCaptureAuthorizationInput,
    emitter: &mut Emitter,
    session_id: &str,
) -> Option<bool> {
    if !input.is_terminal() || session_id.is_empty() {
        return None;
    }
    emitter
        .required_human_checked(&format!(
        "Gameplay for {session_id}? Type observed or not-observed, or press Enter for unknown. "
    ))
        .ok()?;
    emitter.flush().ok()?;
    answer(&input.read_response(session_id, false).ok()?)
}

pub(super) fn cleanup<'a>(states: impl IntoIterator<Item = &'a str>) -> CleanupOutcome {
    let mut outcome = CleanupOutcome::Unknown;
    for state in states {
        outcome = match (state, outcome) {
            ("failed", _) => return CleanupOutcome::Failed,
            ("not-needed" | "retained", CleanupOutcome::Unknown) => CleanupOutcome::NotNeeded,
            ("not-needed" | "retained", current) => current,
            ("succeeded", current) if current != CleanupOutcome::Partial => {
                CleanupOutcome::Succeeded
            }
            _ => CleanupOutcome::Partial,
        };
    }
    outcome
}

fn acquisition(evidence: Option<&CaptureProcessEvidence>) -> AcquisitionOutcome {
    let Some(process) = evidence else {
        return AcquisitionOutcome::Unknown;
    };
    process.final_client_acquisition()
}

pub(super) fn input<'a>(
    runtime: &'a LibraryRuntime,
    report: &'a deep_capture_api::TerminalSnapshot,
    route_identity: &'static str,
) -> OutcomeInput<'a> {
    use deep_capture_api::CleanupStatus;
    let acquisition = if runtime.controlled_child_started {
        AcquisitionOutcome::Acquired
    } else {
        acquisition(runtime.process_evidence.as_ref())
    };
    OutcomeInput {
        session_id: &report.session_id,
        observation_ended_at: runtime
            .diagnostics
            .as_ref()
            .and_then(|d| d.evidence_windows.observation_ended_at),
        controlled: report.controlled,
        dispatch: runtime.dispatch.unwrap_or(DispatchOutcome::NotApplicable),
        acquisition,
        route_identity,
        route: None,
        application: None,
        observations: &report.observations,
        windows: runtime
            .diagnostics
            .as_ref()
            .map_or(&[], |d| d.observation_windows.as_slice()),
        process_trace: None,
        packet_loss: runtime
            .packet_loss
            .as_ref()
            .map(|loss| !loss.complete() || loss.scope_unresolved_admitted > 0),
        cleanup: cleanup(report.cleanup.iter().map(|result| match result.status {
            CleanupStatus::Released => "succeeded",
            CleanupStatus::NotNeeded => "not-needed",
            CleanupStatus::Failed => "failed",
            _ => "timed-out",
        })),
        gameplay: runtime.gameplay,
    }
}

pub(super) fn history_inspection(inspection: InspectionOutcome, lost: u64) -> &'static str {
    if lost != 0 {
        return "incomplete";
    }
    match inspection {
        InspectionOutcome::Inspected => "full",
        InspectionOutcome::Mixed => "partial",
        InspectionOutcome::DecryptedUnknown => "decrypted-unknown",
        InspectionOutcome::Opaque => "opaque",
        InspectionOutcome::Refused => "failed",
        InspectionOutcome::Unknown => "unknown",
    }
}

pub(super) fn human(result: &OutcomeSummary) -> String {
    let mut text = String::from("Capture outcomes\n");
    for (label, value) in [
        ("Platform dispatch", result.dispatch.as_str()),
        ("Game acquisition", result.acquisition.as_str()),
        ("Selected route", result.route_identity),
        ("Route result", result.route.as_str()),
        ("Route evidence", result.route_evidence.as_str()),
        ("Client transfer", result.transfer.as_str()),
        ("Client TLS", result.client_tls.as_str()),
        ("Upstream TLS", result.upstream_tls.as_str()),
        ("CA acceptance", result.ca_acceptance.as_str()),
        ("Application inspection", result.inspection.as_str()),
        ("Application evidence", result.application_evidence.as_str()),
        ("Packet/process correlation", result.correlation.as_str()),
        ("Gameplay", result.gameplay.as_str()),
        ("Cleanup", result.cleanup.as_str()),
    ] {
        text.push_str(&format!("  {label}: {value}\n"));
    }
    let connections = result.connections;
    text.push_str(&format!(
        "  Eligible connections: {}\n  Inspected: {}, decrypted unknown: {}, opaque: {}, refused: {}\n",
        connections.eligible, connections.inspected, connections.decrypted_unknown,
        connections.opaque, connections.refused,
    ));
    text
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_or_incomplete_cleanup_never_succeeds() {
        assert_eq!(cleanup([]), CleanupOutcome::Unknown);
        assert_eq!(cleanup(["not-needed"]), CleanupOutcome::NotNeeded);
        assert_eq!(
            cleanup(["succeeded", "not-needed"]),
            CleanupOutcome::Succeeded
        );
        assert_eq!(cleanup(["retained", "timed-out"]), CleanupOutcome::Partial);
        assert_eq!(cleanup(["succeeded", "failed"]), CleanupOutcome::Failed);
        assert_eq!(cleanup(["unexpected"]), CleanupOutcome::Partial);
    }

    #[test]
    fn only_an_explicit_answer_counts_as_gameplay() {
        assert_eq!(answer(b"observed\r\n"), Some(true));
        assert_eq!(answer(b"not-observed\n"), Some(false));
        for line in [
            b"\n".as_slice(),
            b"",
            b"yes\n",
            b"observed",
            b"observed\n\0",
        ] {
            assert_eq!(answer(line), None);
        }
    }

    #[test]
    fn acquisition_requires_a_matching_client_not_a_platform_or_exit() {
        let mut evidence = super::super::controlled_process_evidence(42);
        evidence.shutdown_scope.push("game.exe".into());
        assert_eq!(acquisition(Some(&evidence)), AcquisitionOutcome::Acquired);
        evidence.stage_transitions[0].role = "target".into();
        assert_eq!(acquisition(Some(&evidence)), AcquisitionOutcome::Acquired);
        evidence.shutdown_scope.push("launcher.exe".into());
        assert_eq!(
            acquisition(Some(&evidence)),
            AcquisitionOutcome::NotAcquired
        );
        evidence.stage_transitions[0].role = "platform".into();
        assert_eq!(
            acquisition(Some(&evidence)),
            AcquisitionOutcome::NotAcquired
        );
        evidence.stage_transitions_unretained = 1;
        assert_eq!(acquisition(Some(&evidence)), AcquisitionOutcome::Unknown);
        assert_eq!(acquisition(None), AcquisitionOutcome::Unknown);
    }
}
