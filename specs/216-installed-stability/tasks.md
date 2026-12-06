# Tasks: Installed capture stability and evidence

**Input**: [spec.md](spec.md), [plan.md](plan.md), [research.md](research.md), [data-model.md](data-model.md), [contracts](contracts/).

**Tests**: Explicitly required by SC-001 through SC-009. Write change-detecting negative fixtures before each implementation lane where practical.

## Phase 1: Setup

**Purpose**: Establish one exact source and candidate evidence ledger before parallel lanes change the graph or native behavior.

- [x] T001 Record the exact baseline, candidate branch, lock graph, Rust minimum, current nine exceptions, and test commands in `specs/216-installed-stability/evidence.md`; bind the immutable final candidate revision through the PR head and hosted CI readback after publication.
- [x] T002 Map FR-001 through FR-016 and SC-001 through SC-009 to planned tests and issue IDs in `specs/216-installed-stability/evidence.md`.

## Phase 2: Foundational

**Purpose**: Keep rights, storage, and evidence labels explicit across stories.

- [x] T003 Add an exact negative process-rights lint fixture for query-only passive candidate access versus memory, synchronization, debug, or terminate rights in `xtask/src/lint.rs`.
- [x] T004 Define shared source/package/native/installed evidence fields and default-storage proof in `specs/216-installed-stability/contracts/installed-field-test.md` and `docs/maintainers/package-certification.md`.

## Phase 3: User Story 1 - Patched dependency and direct-route parity (P1)

**Goal**: Remove the nine expiring exceptions without regressing scoped direct routing.

**Independent Test**: Locked shipped/all-feature graphs and a controlled TCP, UDP, IPv6, unrelated-sentinel, conservation, and cleanup matrix all pass.

- [x] T005 [P] [US1] Add graph-policy regressions proving all nine exceptions are absent and a different unsound advisory still fails in `xtask/src/supply_chain.rs`.
- [x] T006 [P] [US1] Verify the existing direct-route TCP, UDP, IPv6, sentinel, conservation, and shutdown fixtures against the replacement graph in `crates/fragcap/src/deep_capture/` and `integration/direct-route-matrix-v1.json`; add cases only where the matrix lacks coverage.
- [x] T007 [US1] Select a patched `smoltcp`/`heapless` graph and update `Cargo.toml` and `Cargo.lock`, recording exact resolved versions, parent edges, features, Rust floor, and source review in `specs/216-installed-stability/evidence.md`.
- [x] T008 [US1] Check direct-stack, bridge, and UDP API compatibility with selected `smoltcp`; port code only if the locked compiler or controlled fixtures require it.
- [x] T009 [US1] Check direct-runtime API compatibility and run packet conservation in `crates/fragcap/src/deep_capture/direct_runtime.rs` and `crates/fragcap/src/deep_capture/native.rs`.
- [x] T010 [US1] Remove all nine scoped advisory ignores in `deny.toml` and `supply-chain/policy-v1.json`; update graph digests and exception expectations in `xtask/src/supply_chain.rs`.
- [x] T011 [US1] Synchronize the selected Rust floor and pinned build consumers in `rust-toolchain.toml`, `Cargo.toml`, `.github/workflows/ci.yml`, `.github/workflows/audit.yml`, `.github/workflows/windows-integration.yml`, and `xtask/src/package_certification.rs`.
- [x] T012 [US1] Run locked audit and controlled direct-route matrix on the exact graph and record results in `specs/216-installed-stability/evidence.md`.

## Phase 4: User Story 2 - Truthful startup and Doctor readiness (P1)

**Goal**: Block unavailable packet APIs before effects and keep healthy history presentational.

**Independent Test**: Absent, unloadable, loadable API and healthy-history 200/201, mixed, actionable-overflow cases agree across Capture, Doctor, and prelaunch recovery.

- [x] T013 [P] [US2] Add absent, private-directory-only, present-but-unloadable, and loadable API fixtures with zero-effect assertions in `crates/fragcap-cli/src/doctor/probe.rs`, `crates/fragcap-cli/src/assemble.rs`, and `crates/fragcap-cli/tests/cli_doctor.rs`.
- [x] T014 [P] [US2] Add 200/201 healthy, mixed, actionable-overflow, and scan-limited verdict fixtures in `crates/fragcap-cli/src/doctor/checks.rs` and `crates/fragcap-cli/src/doctor/residue.rs`.
- [x] T015 [US2] Share an effective packet-API loadability probe in `crates/fragcap-cli/src/doctor/probe.rs` and call it before startup effects in `crates/fragcap-cli/src/assemble.rs` and `crates/fragcap-cli/src/commands/capture.rs`.
- [x] T016 [US2] Correct Doctor's inventory-versus-history display classification and structured output in `crates/fragcap-cli/src/doctor/checks.rs` and `crates/fragcap-cli/src/doctor/mod.rs`.
- [x] T017 [US2] Verify matching Doctor/Capture and prelaunch recovery decisions for all fixtures; record event and effect counts in `specs/216-installed-stability/evidence.md`.

## Phase 5: User Story 3 - Stored-chain acquisition and ETW lifetime (P1)

**Goal**: Acquire only a verified ordered process chain and close every opened ETW trace.

**Independent Test**: Basename-only valid chain acquires and retains; wrong path, ambiguity, escaped ancestry, stale PID, and unavailable path fail closed; spawn failure closes once.

- [x] T018 [P] [US3] Add basename-only ordered-chain and wrong-path, duplicate-image, escaped-ancestry, stale-PID-generation, unavailable-path countercases in `crates/fragcap/tests/session.rs`, plus a controlled Windows `apply_live_event` chain and wrong-path countercase in `crates/fragcap-cli/src/orchestrator.rs`.
- [x] T019 [P] [US3] Add injected ETW consumer-thread spawn failure plus successful stop/drop single-close fixtures in `crates/fragcap-attr/src/etw/consumer.rs`.
- [x] T020 [US3] Implement candidate-only full-path and creation-time query with literal query-limited rights and prompt close in `crates/fragcap-attr/src/etw/path.rs`.
- [x] T021 [US3] Integrate candidate identity proof, generation checks, ordered ancestry, fidelity, and named refusal into `crates/fragcap-cli/src/orchestrator.rs` and `crates/fragcap/src/session.rs`; retain exact stored predicates.
- [x] T022 [US3] Update the exact process-open lint allowlist and reject broader rights or source locations in `xtask/src/lint.rs`.
- [x] T023 [US3] Give the `OpenTraceW` handle one owner through spawn, stop, and drop in `crates/fragcap-attr/src/etw/consumer.rs` and `crates/fragcap-attr/src/etw/watcher.rs`.
- [ ] T024 [US3] Complete acquisition-timeout qualification: source-level exact-chain packet conservation and CLI no-header-only-success regressions are in `crates/fragcap/tests/session.rs` and `crates/fragcap-cli/tests/cli_capture.rs`. The ignored, arm-synchronized no-game native fixture `native_acquisition_timeout_discards_observed_loopback_packets` is prepared there. Record its passing exact-candidate Npcap/ETW result with packet-discard and zero-retained-block readback in `specs/216-installed-stability/evidence.md` before checking this task; a hosted skip or unelevated refusal does not qualify it.

## Phase 6: User Story 4 - Maintained installed field-test runner (P1)

**Goal**: Prepare one hidden bounded worker, announce READY from actual installed arming, read back artifacts, and reconcile exact ownership.

**Independent Test**: Full no-game fixture matrix passes on a relocated installed candidate with no storage override or real game.

- [x] T025 [P] [US4] Add no-game runner fixtures for stderr arm, early exit, swapped TCP/UDP event ports, orphan/unrelated trace, trace cap, delayed log/exit, header-only capture, and cleanup failure in `scripts/tests/Test-InstalledFieldTest.ps1` and `scripts/tests/Test-InstalledFieldOrphan.ps1`.
- [x] T026 [US4] Implement finite hidden PowerShell 7 worker startup, exact PID/time/path/nonce ownership, and noninteractive control in `scripts/InstalledFieldTest.psm1` and `scripts/Invoke-InstalledFieldTest.ps1`.
- [x] T027 [US4] Implement installed executable version/hash, default target storage, optional exact operator-approved `-Out` and `-ReportPath`, and `fragcap capture --id <stored ID> --wait ... --duration ... --json` invocation without launch or storage overrides in `scripts/InstalledFieldTest.psm1`. No-output Capture has zero packet sinks.
- [x] T028 [US4] Implement stderr `session.armed` plus live-child READY, source/receipt phase timestamps, exact native bundle readback, packet/loss classification, and controlled prelaunch retry in `scripts/InstalledFieldTest.psm1`.
- [x] T029 [US4] Integrate independent field TCP/UDP trace ownership and exact owned cleanup in `scripts/InstalledFieldTest.psm1`, `scripts/InstalledFieldOrphan.psm1`, and the no-game hosted gate in `.github/workflows/windows-integration.yml`, without claiming production ETW network-event coverage.
- [x] T030 [US4] Document operator invocation, default target-path evidence, exact output/report-path approval, zero-sink limitation, grades, and cleanup in `docs/maintainers/package-certification.md` and `specs/216-installed-stability/quickstart.md`.
- [ ] T031 [US4] Run the full no-game installed runner matrix and installed-candidate identity gate, and read back an exact fixture output only where supplied; record fixtures and residual ownership in `specs/216-installed-stability/evidence.md`.

## Phase 7: User Story 5 - Accurate candidate wait plan (P2)

**Goal**: The pre-effect plan and direct runtime use one nominal decision deadline.

**Independent Test**: A change to the shared deadline changes both plan and runtime, while retirement grace remains distinct.

- [x] T032 [US5] Add a change-detecting plan/runtime value regression in `crates/fragcap-cli/src/commands/deep_capture.rs` and `crates/fragcap/src/deep_capture/direct_runtime.rs`.
- [x] T033 [US5] Export one effective nominal candidate deadline from `crates/fragcap/src/deep_capture/mod.rs` and use it in `crates/fragcap/src/deep_capture/direct_runtime.rs` and `crates/fragcap-cli/src/commands/deep_capture.rs`.
- [x] T034 [US5] Distinguish nominal decision wait from selected retirement grace and measured physical hold in `docs/fragcap-specification.md` and plan presentation tests in `crates/fragcap-cli/src/commands/deep_capture.rs`.

## Phase 8: Polish and integrated exact-candidate gate

- [x] T035 Update public architecture, Doctor, passive acquisition, native cleanup, and testing documentation in `AGENTS.md`, `docs/fragcap-specification.md`, `docs/maintainers/package-certification.md`, `docs/maintainers/installed-field-test.md`, and new S216 fragments in `changelog.d/` without private target details.
- [ ] T036 Run format, clippy all targets/all features, locked full tests, `cargo xtask ci`, package certification, native matrix, and generic installed plugin-host smoke on the final source; record source/package/native/installed grades in `specs/216-installed-stability/evidence.md`.
- [ ] T037 Reconcile FR/SC and seven issue outcomes, verify no private identifiers or artifacts and no unexplained owned residue, then rerun the blocking Spec-Kit analyze pass against `specs/216-installed-stability/`.

## Dependencies and execution order

- T001-T004 establish the evidence and rights boundary. US1-US5 are separately testable; US1's changed toolchain and graph must settle before the final integrated gate.
- US2 Npcap probe and Doctor history work can proceed independently. US3 path identity and ETW handle work can proceed independently until acquisition integration. US4 no-game fixtures and runner work can proceed after the field contract is fixed. US5 can proceed independently.
- Tasks marked `[P]` touch different initial files or independent fixture sections; serialize overlapping source edits and all final integration.
- The final source, package, native, and installed results are one exact-candidate claim. Any source or lock change after T036 invalidates affected evidence and requires rerun.

## Parallel example

- While T005 and T006 establish distinct US1 graph and route regressions, T013 and T014 establish independent US2 readiness and Doctor-history regressions.
- While T018 covers acquisition negatives, T019 covers ETW handle failure in a separate crate, and T025 prepares the field-runner fixture matrix.

## Implementation strategy

Implement each P1 lane against its independent test before combining them. The minimum viable stability increment is US1 plus its locked graph and direct-route parity, but S216 completion requires every story and the exact-candidate gate. Do not substitute a private game run, a release, or a PR review for a missing controlled test.
