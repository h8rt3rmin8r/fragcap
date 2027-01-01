# S221 tasks

## Setup and baseline

- [x] T001 Verify base, issue dependencies, branch, spec and checklist in `specs/221-capture-outcomes` (FR-005).
- [x] T002 [P] [US1] Add facade outcome matrix tests in `crates/fragcap/src/deep_capture/outcomes.rs` (FR-001, SC-001).
- [x] T003 [P] [US2] Extend controlled and staged CLI tests in `crates/fragcap-cli/tests` for agreement and partial results (FR-002, SC-001).

## Independent answers

- [x] T004 [US1] Implement typed outcomes and attributable evidence reduction in the facade module (FR-001).
- [x] T005 [US2] Validate the optional summary in `manifest.rs`, embedded and published schema and legacy examples (FR-003, SC-002).
- [x] T006 [US2] Integrate launch evidence, cleanup and optional gameplay observation into `commands/deep_capture.rs` and CLI inputs (FR-001, FR-003, SC-002).
- [x] T007 [US2] Reconcile JSON and human output, compatibility, manifest and retained history in `events.rs`, terminal presentation and session finalization (FR-002, SC-001).

## Current guidance and verification

- [x] T008 [P] [US3] Extend `cli_reference.rs` and site gates and audit current surfaces in `docs/audits/game-first-s221.md` (FR-004, SC-003).
- [x] T009 [US3] Correct product reference, help, READMEs, guides, schemas, specification and outline. Record limits, roadmap and changelog (FR-004, SC-003).
- [x] T010 [US3] Exercise controlled defaults, drift, partial cases and package and site guidance. Identify specific remaining dependencies (FR-005, SC-003).
- [x] T011 Run local gates per `quickstart.md`, verify cleanup and diff (FR-005, SC-004).

## Dependencies

T001 precedes all work. T002, T003 and T008 can run independently. T004 precedes T005 and T007. T006 and T005 feed T007. Reconcile guidance after the contract is fixed and run T010 and T011 before PR submission. Verify hosted checks against the PR head and report issue coverage separately.
