# S220 tasks

## Phase 1 - Setup

- [x] T001 Verify #634, branch, environment and `specs/220-direct-destination-exclusions/spec.md` (FR-005).

## Phase 2 - Policy baseline

- [x] T002 Add negative and positive rule and plan cases in `crates/fragcap/tests/deep_capture_routing.rs` (FR-001, SC-001).

## Phase 3 - Enforceable plan (US1)

- [x] T003 [US1] Implement numeric matching and unsupported name refusal in `routing.rs` and session preparation (FR-001).
- [x] T004 [US1] Verify authorization and update preflight, help and plan events in `crates/fragcap-cli/src/commands/deep_capture.rs`, `cli.rs` and `events.rs` (FR-001, SC-001).

## Phase 4 - Original route (US2)

- [x] T005 [P] [US2] Add controlled peers, control and sentinel expectations in `direct_runtime/tests/exclusions.rs`, `integration/direct-route-matrix-v1.json` and `cli_direct_route_hosted.rs` (FR-005, SC-002).
- [x] T006 [US2] Carry authorized rules from `routing.rs` through `direct_runtime.rs`. Exclude only proven matches and preserve real packet outcomes (FR-002, FR-003, SC-002, SC-003).

## Phase 5 - Evidence (US3)

- [x] T007 [P] [US3] Test and implement bounded journal validation and independent counts in `route_events.rs` and `route_report.rs` (FR-003, FR-004, SC-003).
- [x] T008 [US3] Project the same evidence into CLI and artifacts in `deep_capture.rs` and test missing and partial inputs (FR-004, SC-003).

## Phase 6 - Integration

- [x] T009 Reconcile `docs/fragcap-specification.md`, outline, glossary, roadmap, user guidance and `changelog.d` (FR-005).
- [x] T010 Run local gates in `quickstart.md`, check test cleanup and inspect diff (FR-005, SC-004).

## Dependencies and acceptance

The policy baseline precedes implementation. Journal and controlled fixture work can proceed independently against the shared contract. Integrate all stories before final verification. Record the Windows peer proof and required hosted checks against the proposed commit on the PR (SC-002 through SC-004).
