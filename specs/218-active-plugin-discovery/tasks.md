# S218 tasks

## Setup and foundation

- [x] T001 Trace #653 FR-001 through FR-005 to the S214 lifecycle and record the shape in `contracts/discovery.md`.
- [x] T002 Add lifecycle and invalid-record tests in `crates/fragcap-cli/src/commands/plugin_runtime/discovery.rs` (SC-001, SC-002).

## US1 - Attach in either order

- [x] T003 [P] [US1] Exercise initial scan, waiting, discarded startup output and reconciliation in `crates/fragcap-cli/tests/cli_plugins_installed.py` (FR-002).
- [x] T004 [US1] Publish the FR-001 versioned descriptor and integrate with readiness in `crates/fragcap-cli/src/commands/plugin_runtime.rs` and its discovery module.
- [x] T005 [P] [US1] Demonstrate bounded validation, notifications, reconciliation and identity checks in `examples/plugin_discovery.py` (FR-002, SC-001).

## US2 - Independent clients

- [x] T006 [US2] Extend `crates/fragcap-cli/tests/cli_plugins_installed.py` for two observers, credential isolation and separate principal denial (FR-003, FR-005, SC-003).
- [x] T007 [US2] Enforce separation and protected directory ownership in `crates/fragcap-cli/src/commands/plugin_runtime/discovery.rs` (FR-003).

## US3 - Recovery

- [x] T008 [US3] Exercise crash, incomplete publication and replacement at the same address in `crates/fragcap-cli/tests/cli_plugins_installed.py` (FR-004, SC-002).
- [x] T009 [US3] Recover expired generations and report exact cleanup failures in `crates/fragcap-cli/src/commands/plugin_runtime/discovery.rs` and `plugin_runtime.rs` (FR-004).

## Cross-cutting checks

- [x] T010 Update `docs/fragcap-specification.md`, glossary, `docs/plans/README.md` and `changelog.d/` for FR-001 through FR-005.
- [x] T011 Run focused, installed and repository checks, record SC-001 through SC-003 outcomes in `quickstart.md` and review local diff before commit.
- [x] T012 Resolve the two expired direct reviews blocking T011. Check the original locked graphs, selected paths, advisories and minimum compiler. Document findings in `review-evidence.md` and retain all existing gates.

## Dependencies and strategy

T001 precedes all work. T002 precedes production changes. T003, T005 and then T006 and T008 can proceed as a fixture track while T004, T007 and T009 implement publication, isolation and recovery. T010 and T011 reconcile both tracks. Each story has a separate assertion set. No change to existing clients is required.
