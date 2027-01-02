# S222 tasks

## Setup and foundation

- [x] T001 Verify target, receipt, authorization and reporting order in `crates/fragcap-cli/src/commands/deep_capture.rs` against [the contract](contracts/launch-and-flow.md).

## US1 Reliable launches

- [x] T002 [P] [US1] Reproduce association and path errors, then verify independently stored methods before consent in `crates/fragcap-cli/src/commands/capture.rs` and `target_resolve.rs` (FR-001).
- [x] T003 [P] [US1] Test namesakes, generations, successors and alternate eligibility, then recheck dispatch in `crates/fragcap-cli/src/orchestrator.rs` (FR-002).
- [x] T004 [US1] Test actual method, then bind the reviewed plan, authority checks, compatibility and history in `crates/fragcap-cli/src/commands/deep_capture.rs` (FR-001 through FR-003).

## US2 Connection ownership

- [x] T005 [P] [US2] Reproduce delayed TLS and ownership failures in `crates/fragcap/src/deep_capture/direct_runtime.rs` and test isolated negative cases (FR-004, FR-005).
- [x] T006 [US2] Bind active receipt and scope in `crates/fragcap/src/deep_capture` and use the same production decision in `crates/fragcap-cli/src/commands/deep_capture.rs` (FR-004).
- [x] T007 [US2] Exercise delayed, refused and absent application evidence and register packet and process checks in `integration/direct-route-matrix-v1.json` (FR-005).

## US3 Integration and polish

- [x] T008 [US3] Reconcile `docs/audits/game-first-s221.md`, current CLI, site and public guidance with controlled first and repeat results, schemas, drift, failure and cleanup examples (FR-006).
- [x] T009 [US3] Record decisions in `changelog.d/` and run local gates per `quickstart.md`. Track hosted checks on the PR commit before handoff (FR-006).

T001 precedes both streams. T002 and T003 precede T004. T005 precedes T006 and T007. Both stories converge at T008. T009 follows T008. Each story uses its independent scenarios in [the spec](spec.md).


## Verification record

- Analysis covered FR-001 through FR-006, three stories and nine tasks. Both checklists passed. Resolve missing Steam before consent and reserve a post-failure alternate for proven non-dispatch. No constitutional conflict.
- Reproduced conflicting path acceptance, repeated warm identity, a Steam label on direct success, a failed launch reported as unattempted and a delayed game connection assigned to the launcher. Verified the regression cases after correction.
- The 75 ms harness exercises automatic, game and launch-chain selections against success, an empty connection and both trust refusals. The final focused receipt and ownership checks passed. Production CLI tests compare failed and recovered attempts on the same stored target.
- The initial local `cargo xtask ci` passed with 3,792 test passes and 24 ignored. The production docs build, four site unit tests and fourteen browser tests passed. GitHub Actions records driver, package and other hosted evidence for the final commit separately. No installed-title or publication claim.
- PR review identified unnecessary wait rights on candidate processes. Reproduced the granted wait on Windows, then verified access denial on the query-only handle. Existing launchers refuse both close paths. The focused orchestration and shutdown run passed 61 tests including an event-observed helper revalidated at authorized cleanup.
