# Implementation Plan: Supply-Chain Reassessment

**Branch**: `codex/s215-supply-chain-reassessment` | **Date**: 2026-12-06 | **Spec**: [spec.md](spec.md)

**Input**: The S215 feature specification and [issue #645](https://github.com/h8rt3rmin8r/fragcap/issues/645).

## Summary

Reassess 12 critical dependencies, two release generators, six duplicate-line exceptions, and one exact yanked-tool exception against the locked graphs and current advisories. Replace expired records only with a traceable current review, correct inaccurate reasons, and preserve the blocking gate. Reassess the Windows unsafe inventory before its December 8 UTC expiry. Keep the nine advisory exceptions owned by [issue #640](https://github.com/h8rt3rmin8r/fragcap/issues/640) unchanged. Preserve product runtime behavior and validate the exact release evidence if a generator changes.

## Technical Context

**Language/Version**: Rust toolchain 1.96.0; workspace MSRV 1.89; JSON policy; GitHub Actions package certification.

**Primary Dependencies**: Existing Cargo workspace, cargo-deny, scoped-reviewed cargo-about 0.9.3, cargo-cyclonedx 0.5.9, and xtask policy validators. No new product dependency is planned.

**Storage**: Committed `supply-chain/policy-v1.json`, Spec-Kit records, release documentation, and changelog fragments; no new user storage.

**Testing**: Governed graph snapshot, source and advisory review, focused policy mutation tests, `cargo xtask supply-chain`, `cargo xtask msrv`, exact Windows release and release-evidence validation, and `cargo xtask ci`.

**Target Platform**: Windows release package with Windows and Linux governed metadata graphs; repository CI on supported hosts.

**Project Type**: Repository supply-chain and release-evidence maintenance.

**Performance Goals**: No added product runtime work or dependency load. Preserve existing bounded gate execution.

**Constraints**: No date-only policy renewal, wildcard exception, advisory bypass, unqualified tool upgrade, product feature change, or #640 replacement in S215. A yanked dependency in a generator graph remains visible even if the generator version changes.

**Scale/Scope**: 21 expired review or exception records in #645 and one imminent Windows unsafe review.

## Constitution Check

| Principle or gate | S215 approach | Result |
| --- | --- | --- |
| P-8, house standards | Use the existing JSON policy, xtask, exact tool pins, UTF-8 Markdown, and dated changelog fragments. | Pass |
| P-9, evidence truth | Report source, graph, advisory, unsafe, and release-evidence results separately; never equate a new date with a new review. | Pass |
| P-11, shipped specification | Record current maintenance behavior without rewriting historical release claims or implying a product behavior change. | Pass |
| Supply-chain authority | Retain blocking offline and hosted checks; keep #640 separate and unmodified. | Pass |
| Development workflow | Complete specify, clarify, checklist, plan, tasks, analyze, implementation, and required gates before closeout. | Pass |
| Verified test cleanup | Give any generated evidence and test fixtures exact ownership and verify cleanup or report residue. | Pass |

No constitution deviation is proposed. Recheck the table after final source and policy changes.

## Project Structure

### Specification and verification

```text
specs/215-supply-chain-reassessment/
  spec.md
  checklists/requirements.md
  checklists/supply-chain.md
  plan.md
  research.md
  data-model.md
  contracts/review-and-release-gate.md
  quickstart.md
  tasks.md
```

### Source and current documentation

```text
supply-chain/policy-v1.json
xtask/src/supply_chain.rs  (change only for a demonstrated checker defect or changed exact tool pin)
.github/workflows/package-certification.yml  (change only if a qualified generator pin changes)
rust-toolchain.toml  (correct its stale MSRV comment if confirmed)
docs/maintainers/supply-chain.md
docs/plans/README.md
docs/fragcap-specification.md  (only if current text needs alignment)
changelog.d/S215-supply-chain-reassessment.changed.md
changelog.d/S215-supply-chain-reassessment.decisions.md  (required for pinned artifact changes)
```

**Structure Decision**: Keep the existing policy schema and xtask gate. Review each exact record against the three governed graph views and selected release features. Upgrade cargo-about to 0.9.3 after comparing its official locked tool graph with 0.9.2: both carry advisory findings, but the exact notice-generation path does not call the affected `url::Url::origin` sink, its `spdx` cache uses the zstd read decoder rather than the affected writer/advanced APIs, and the vulnerable rustix is development-only. Record this as scoped reachability, not an advisory-clean tool graph. The 0.9.3 notice output adds 171 ring copyright/license lines without deletions; keep its policy and workflow pins aligned and the release-evidence gate blocking. Keep cargo-cyclonedx at 0.5.9 because the next official locked graph still carries `xml-rs@0.8.19`; retain a finite exact exception. The renewed unsafe review classifies 37 first-party `unsafe` markers by call site and selected features. Correct the recorded `rust-toolchain.toml` MSRV comment after verifying `Cargo.toml`; the declarative toolchain and MSRV values remain unchanged. Do not alter #640's advisory records or cargo-deny mirrors.

## Delivery Boundary

The implementation qualifies #645 only when all 21 records have current dispositions, the unsafe review has an exact evidence-backed scope, the offline and complete repository gates pass, and generator output matches the Windows release graph. A hosted advisory or package-certification result is a separate gate that must be reported on the final published head. Local green gates do not prove installed-product or field behavior. The owner retains merge authority.
