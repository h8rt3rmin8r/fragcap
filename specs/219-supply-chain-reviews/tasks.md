# S219 tasks

Use [the plan](plan.md) and [gate contract](contracts/review.md). Paths below are relative to the repository unless they name a document in this slice.

## Phase 1 - Setup

- [x] T001 Verify base, issue #655, `Cargo.lock` and the three `supply-chain/policy-v1.json` graph identities (SC-001).

## Phase 2 - Baseline

- [x] T002 Establish the January 5 and 6 behavior for the five entries with the validators in `xtask/src/supply_chain.rs` (FR-004, SC-002).

## Phase 3 - Critical dependencies (US1)

- [x] T003 [US1] Test the 30-day boundary and future-date rejection in `xtask/src/supply_chain.rs` (FR-004).
- [x] T004 [US1] Check three published packages and their features, compiler, source and advisories in `review-evidence.md`. Update their exact entries in `supply-chain/policy-v1.json` (FR-001, SC-001).

## Phase 4 - Windows graph (US2)

- [x] T005 [US2] Reproduce a valid but wrong graph substitution in `xtask/src/supply_chain.rs` and cover digest and expiry controls (FR-002, SC-002).
- [x] T006 [US2] Require the measured Windows all-feature view in `xtask/src/supply_chain.rs` and rerun the focused checks (FR-002).
- [x] T007 [US2] Assess the source delta and selected graph in `review-evidence.md` and bind the decision in `supply-chain/policy-v1.json` (FR-002, SC-001).

## Phase 5 - Generator (US3)

- [x] T008 [US3] Exercise exact, expired and mismatched generator fixtures in `xtask/src/supply_chain.rs` (FR-003, SC-002).
- [x] T009 [US3] Compare packaged locks, review the selected command in `.github/workflows/package-certification.yml`, record findings in `review-evidence.md` and resolve the exception in `supply-chain/policy-v1.json` (FR-003, SC-001).

## Phase 6 - Integration

- [x] T010 Update `docs/maintainers/supply-chain.md`, `docs/plans/README.md` and `changelog.d`. Check the exact record delta and the January 6 result (FR-004, SC-002).
- [x] T011 Verify the local gates in `quickstart.md` and review the final diff for commit (FR-005).

## Dependencies and verification

Setup and baseline precede the three reviews. Source research can proceed in parallel. Serialize edits to the common policy and test module. Check each story independently using its acceptance scenarios in [spec.md](spec.md). All three feed integration.

## Hosted acceptance (SC-003)

The submitted commit must pass all applicable checks including `.github/workflows/audit.yml` and `.github/workflows/package-certification.yml` before owner merge review. Record the outcomes on the PR so reporting them preserves the tested commit.
