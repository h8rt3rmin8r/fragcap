# Tasks: Supply-Chain Reassessment

**Input**: [spec.md](spec.md), [plan.md](plan.md), [research.md](research.md), [data-model.md](data-model.md), [gate contract](contracts/review-and-release-gate.md), and [quickstart.md](quickstart.md).

**Organization**: The initial three user stories establish reviewed policy authority; a fourth records the bounded hosted findings on PR #647 and their exact remediation. A checked box means the named evidence was read back for its stated source revision, not that a later changed head is assumed green.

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
- [x] T008 [US1] Re-run `cargo xtask supply-chain` after the seven Rust lock replacements and remeasured policy digests; reconcile the corrected final graph with the per-record ledger without weakening the gate. The initial candidate passed before the new hosted finding.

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

- [x] T013 [US3] Compare the corrected Windows-all graph digest and unsafe source inventory with the prior review, retain the classified 37 first-party `unsafe` markers, and rebind `unsafe_review` in `supply-chain/policy-v1.json` only after the `pin-project-lite` source and feature comparison. The initial candidate's scoped renewal passed before the root-lock change.
- [x] T014 [US3] Exercise unsafe-review expiry and wrong-digest tests in `xtask/src/supply_chain.rs`, retaining blocking failure on both conditions.
- [x] T015 [US3] Rebuild the exact Windows release feature closure and regenerate, stamp, inspect, and independently validate its CycloneDX 1.5 and third-party notices pair against the corrected root lock; record corrected-graph output identities without borrowing the initial candidate's hashes.
- [x] T016 [US3] Update `docs/maintainers/supply-chain.md`, `docs/plans/README.md`, and any affected current specification text with the factual review disposition and the separate #640 deadline; add `changelog.d/S215-supply-chain-reassessment.changed.md` and a dated decisions fragment if a pinned artifact changes.

## Phase 6: Polish and cross-cutting gates

- [x] T017 Re-run `cargo xtask msrv`, `cargo xtask ci`, and exact local release-evidence validation to terminal results on the corrected code, policy, and dependency tree; record hosted advisory and package-certification checks as pending until that tree is pushed. The initial candidate passed before both lock changes.
- [x] T018 Re-run Spec-Kit cross-artifact analysis on the bounded extension, inspect corrected graph and site changes, verify no private identifier or unreviewed #640 change, and check UTF-8, LF, and test-output cleanup.
## Phase 7: Hosted-gate findings on PR #647 (P1)

**Goal**: Clear two newly reported site advisories and one newly yanked root package through exact reviewed updates, then restore green final-head gates without a new exception.

**Independent Test**: Frozen site install, full unfiltered audit, site tests/build, governed Rust graph and yanked audit, regenerated release evidence, full local CI, and hosted PR checks pass on the same corrected head.

- [x] T020 [US4] Read the first hosted [PR #647](https://github.com/h8rt3rmin8r/fragcap/pull/647) audit and official [GHSA-hrxw-jjj6-2g2j](https://github.com/advisories/GHSA-hrxw-jjj6-2g2j) and [GHSA-qm7q-q8h9-jg8q](https://github.com/advisories/GHSA-qm7q-q8h9-jg8q) records; identify DOMPurify 3.4.17 and newly yanked `pin-project-lite@0.2.17` in the root and six isolated Rust audit locks as distinct blocking findings.
- [x] T021 [US4] Update only `site/pnpm-workspace.yaml` and `site/pnpm-lock.yaml` to the reviewed DOMPurify 3.5.1 override; pass a pinned frozen install, full unfiltered `pnpm audit --audit-level low`, four site unit tests, and site build without an ignore.
- [x] T022 [US4] Review non-yanked `pin-project-lite@0.2.19` source, checksum, features, and Rust floor, then replace the exact entry in the root and six isolated Rust audit locks, remeasure all three policy graph digests, and rebind the scoped unsafe review without a new yanked exception.
- [x] T023 [US4] Regenerate the corrected release SBOM/notices pair, run source and graph checks for all seven Rust audit locks, exact Windows release build, MSRV, focused tests, and full `cargo xtask ci`; record command results and corrected local evidence identities in `verification.md`.
- [x] T024 [US4] Add a dated S215 changelog decision for the site override and root-lock change, preserve the original failed hosted observation in `verification.md`, and keep #640 exceptions separate.
- [ ] T025 [US4] Push the corrected PR head, wait for terminal hosted site audit, Rust audit, package certification, and required CI checks, resolve review findings, and hand the public merge to the owner after all required checks are green.

## Phase 8: Owner handoff

- [ ] T019 After T025, reconcile the committed S215 change, final-head checks, and resolved reviews into the owner handoff; leave the public merge to the owner.

## Dependencies and execution order

T001-T004 establish scope and evidence authority. T005 and T009 gather independent package and exception evidence after T004. T006 and T010 establish negative behavior before T007 and T011 change policy. The initial S215 candidate completed those reviews and published PR #647. Hosted T020 then exposed the new findings. T021 repairs the site lock; T022 repairs the root and six isolated Rust audit locks. T022 must complete before the corrected-graph T008, T013, T015, and T023. T017-T018 require the corrected head. T025 and T019 remain open until final-head hosted checks and owner merge handoff are ready.

**Parallel opportunities**: T021 site remediation and T022 Rust lock review touch different graphs and can proceed independently. Shared `supply-chain/policy-v1.json` edits and final graph/evidence gates are serialized after T022.

**Implementation strategy**: Retain the initial reviewed policy authority, repair the exact new hosted findings without exceptions, then regenerate all affected evidence and qualify the corrected PR head. No product runtime work or #640 advisory replacement enters this slice.
