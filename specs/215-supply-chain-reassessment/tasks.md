# Tasks: Supply-Chain Reassessment

**Input**: [spec.md](spec.md), [plan.md](plan.md), [research.md](research.md), [data-model.md](data-model.md), [gate contract](contracts/review-and-release-gate.md), and [quickstart.md](quickstart.md).

**Organization**: Three independently testable user stories, with evidence gathering and blocking analysis before policy edits. A checked box means the named evidence was read back, not that a later gate is assumed green.

## Phase 1: Setup

- [x] T001 Confirm [issue #645](https://github.com/h8rt3rmin8r/fragcap/issues/645), [issue #640](https://github.com/h8rt3rmin8r/fragcap/issues/640), the 21 expired policy records, and the current Windows unsafe-review expiry against `supply-chain/policy-v1.json`.
- [x] T002 Complete `specs/215-supply-chain-reassessment/spec.md`, `checklists/requirements.md`, and `checklists/supply-chain.md`; resolve clarification without widening the agreed slice.

## Phase 2: Foundation

- [x] T003 Complete `specs/215-supply-chain-reassessment/plan.md`, `research.md`, `data-model.md`, `contracts/review-and-release-gate.md`, and `quickstart.md`, then run the blocking pre-implementation Spec-Kit analysis.
- [x] T004 Generate the three governed graph snapshots with `cargo xtask supply-chain snapshot` and record graph identities, package versions and selected features, source-checksum concordance, compatibility boundaries, and unsafe inventory in `specs/215-supply-chain-reassessment/review-evidence.md` before changing policy dates.

## Phase 3: User Story 1 - Trust a current release gate (P1)

**Goal**: Make the 12 critical package and two generator reviews current on demonstrated evidence while leaving every release blocker intact.

**Independent Test**: Each current review matches the exact locked graph and selected features; stale or mismatched review fixtures fail; the normal offline gate passes.

- [x] T005 [US1] Review the 12 locked critical dependencies and both exact generator tool closures against current source, checksum, advisories, selected features, compatibility boundary, and Rust 1.89; compare cargo-about 0.9.2 and 0.9.3 advisory findings and write each final disposition in `review-evidence.md`.
- [x] T006 [US1] Add or exercise focused stale-date and exact-identity negative fixtures in `xtask/src/supply_chain.rs`; observe failure before any checker modification and preserve negative behavior after policy edits.
- [x] T007 [US1] Update only supported critical and generator review records in `supply-chain/policy-v1.json`, choose the final cargo-about pin only after the comparative tool-graph audit, keep its policy and `.github/workflows/package-certification.yml` pins aligned, and correct stale Rust-floor rationale.
- [x] T008 [US1] Run `cargo xtask supply-chain` on the final selected policy and reconcile its records with the per-record ledger without weakening the gate.

## Phase 4: User Story 2 - Keep exceptions narrow and truthful (P1)

**Goal**: Resolve six expired duplicate-line records and one exact yanked-tool record from the governed graph, preserving only necessary finite exceptions.

**Independent Test**: A retained record matches the exact line pair or exact tool closure; an expired, unused, widened, or wrong-version fixture fails.

- [x] T009 [US2] Review each duplicate line pair in all governed views and the `xml-rs@0.8.19` exact generator closure; document parent edges, source and advisory status, expiry, and removal conditions in `review-evidence.md`.
- [x] T010 [US2] Add or exercise focused exception-scope negative tests in `xtask/src/supply_chain.rs`; preserve refusal of wrong tool version, wrong package, widened scope, expired record, and unused duplicate pair.
- [x] T011 [US2] Correct retained duplicate and tool rationales in `supply-chain/policy-v1.json`, keep owner and finite expiry, and remove an exception only if its observable removal condition is met.
- [x] T012 [US2] Verify `deny.toml` and all nine #640 advisory policy entries remain unchanged, then re-run the offline supply-chain gate.

## Phase 5: User Story 3 - Produce dependable release evidence (P2)

**Goal**: Keep the unsafe review current and prove exact Windows release evidence still matches the reviewed generator output.

**Independent Test**: A current exact-digest unsafe review passes and stale/wrong-digest fixtures fail; both generated evidence files pass independent Windows release-graph validation.

- [x] T013 [US3] Compare current Windows-all graph digest and unsafe source inventory with the prior review, classify all 37 newly found first-party `unsafe` markers by actual call site and selected features, record exact scope in `review-evidence.md`, and update the bounded `unsafe_review` in `supply-chain/policy-v1.json` only after a supported assessment.
- [x] T014 [US3] Exercise unsafe-review expiry and wrong-digest tests in `xtask/src/supply_chain.rs`, retaining blocking failure on both conditions.
- [x] T015 [US3] Build the exact Windows release feature closure and generate, stamp, inspect, and independently validate its CycloneDX 1.5 and third-party notices pair using reviewed pinned tools; record tool versions and output digests in `review-evidence.md`.
- [x] T016 [US3] Update `docs/maintainers/supply-chain.md`, `docs/plans/README.md`, and any affected current specification text with the factual review disposition and the separate #640 deadline; add `changelog.d/S215-supply-chain-reassessment.changed.md` and a dated decisions fragment if a pinned artifact changes.

## Phase 6: Polish and cross-cutting gates

- [x] T017 Run `cargo xtask msrv`, `cargo xtask ci`, and exact local release-evidence validation to terminal results; record hosted advisory and package-certification checks as pending until a published final head exists.
- [x] T018 Re-run Spec-Kit cross-artifact analysis, inspect every changed policy entry against `review-evidence.md`, verify no private identifier or unreviewed #640 change, and check UTF-8, LF, and test-output cleanup.
- [ ] T019 Commit the reviewed S215 change on its isolated branch; publish only with authorization, then resolve reviews and terminal hosted advisory, package-certification, and CI results on the final head before handing the public merge to the owner.

## Dependencies and execution order

T001-T004 establish scope and evidence authority. T005 and T009 can gather independent package and exception evidence after T004. T006 and T010 establish negative behavior before T007 and T011 change policy. T013 depends on the measured graph; T015 depends on the generator decision and exact release closure. T016 follows accepted dispositions. T017-T019 occur only after the three story gates are complete.

**Parallel opportunities**: T005 and T009 review disjoint policy records; T013 compares the unsafe inventory independently of T009. T015 can inspect generated output while T016 drafts documentation after the generator selection is settled. Shared `supply-chain/policy-v1.json` edits are serialized.

**Implementation strategy**: First restore exact current review authority, then correct finite exceptions, then qualify unsafe and release evidence. No product runtime work or #640 advisory replacement enters this slice.
