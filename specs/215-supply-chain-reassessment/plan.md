# Implementation Plan: Supply-Chain Reassessment

**Branch**: `codex/s215-supply-chain-reassessment` | **Date**: 2026-12-06 | **Spec**: [spec.md](spec.md)

**Input**: The S215 feature specification and [issue #645](https://github.com/h8rt3rmin8r/fragcap/issues/645).

## Summary

Reassess 12 critical dependencies, two release generators, six duplicate-line exceptions, and one exact yanked-tool exception against the locked graphs and current advisories. Replace expired records only with a traceable current review, correct inaccurate reasons, and preserve the blocking gate. Reassess the Windows unsafe inventory before its December 8 UTC expiry. The first hosted PR audit additionally found two site advisories in the DOMPurify override and a newly yanked Rust package; resolve those bounded blockers through exact reviewed lock updates and repeat every affected gate on the corrected head. Keep the nine advisory exceptions owned by [issue #640](https://github.com/h8rt3rmin8r/fragcap/issues/640) unchanged.

## Technical Context

**Language/Version**: Rust toolchain 1.96.0; workspace MSRV 1.89; JSON policy; GitHub Actions package certification.

**Primary Dependencies**: Existing Cargo workspace, cargo-deny, scoped-reviewed cargo-about 0.9.3, cargo-cyclonedx 0.5.9, reviewed `pin-project-lite@0.2.19` in the root and six isolated audit locks, pinned pnpm 10.26.0, and xtask policy validators. No new direct product dependency is planned.

**Storage**: Committed root and six isolated Rust audit lockfiles, `supply-chain/policy-v1.json`, `site/pnpm-workspace.yaml`, `site/pnpm-lock.yaml`, Spec-Kit records, release documentation, and changelog fragments; no new user storage.

**Testing**: Governed graph snapshot, source and advisory review, focused policy mutation tests, pinned frozen site install, unfiltered site audit, site unit tests/build, `cargo xtask supply-chain`, `cargo xtask msrv`, exact Windows release and release-evidence validation, and `cargo xtask ci` on the corrected head.

**Target Platform**: Windows release package with Windows and Linux governed metadata graphs; repository CI on supported hosts.

**Project Type**: Repository supply-chain and release-evidence maintenance.

**Performance Goals**: No added product runtime work or dependency load. Preserve existing bounded gate execution.

**Constraints**: No date-only policy renewal, wildcard exception, advisory bypass, unqualified tool upgrade, product feature change, or #640 replacement in S215. A yanked dependency in a generator graph remains visible even if the generator version changes. New root and site locks require their own measured compatibility and release-evidence checks.

**Scale/Scope**: 21 expired review or exception records in #645, one imminent Windows unsafe review, two newly reported site advisories affecting one pinned override, and one newly yanked root-lock package.

## Constitution Check

| Principle or gate | S215 approach | Result |
| --- | --- | --- |
| P-8, house standards | Use the existing JSON policy, xtask, exact tool pins, UTF-8 Markdown, and dated changelog fragments. | Pass |
| P-9, evidence truth | Report source, graph, advisory, unsafe, and release-evidence results separately; never equate a new date with a new review. | Pass |
| P-11, shipped specification | Record current maintenance behavior without rewriting historical release claims or implying a product behavior change. | Pass |
| Supply-chain authority | Retain blocking offline and hosted checks; keep #640 separate and unmodified. | Pass |
| Fresh hosted findings | Resolve the exact DOMPurify and pin-project-lite findings with reviewed lock updates and remeasured graph evidence, without a new ignore. | Pass |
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
Cargo.lock  (exact reviewed replacement for one newly yanked package)
fuzz/Cargo.lock, performance/native-proxy/Cargo.lock,
spikes/native-proxy/Cargo.lock, spikes/native-proxy/audit/Cargo.lock,
spikes/http-mitm-proxy/Cargo.lock, spikes/http-mitm-proxy/audit/Cargo.lock
  (same exact reviewed replacement in six isolated audit graphs)
site/pnpm-workspace.yaml and site/pnpm-lock.yaml  (exact reviewed advisory remediation)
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

**Hosted-gate extension decision**: [PR #647](https://github.com/h8rt3rmin8r/fragcap/pull/647) exposed two new blocking site advisories against DOMPurify 3.4.17, [GHSA-hrxw-jjj6-2g2j](https://github.com/advisories/GHSA-hrxw-jjj6-2g2j) and [GHSA-qm7q-q8h9-jg8q](https://github.com/advisories/GHSA-qm7q-q8h9-jg8q), and a newly yanked root `pin-project-lite@0.2.17`. The same yanked release appears in six isolated Rust audit locks. Use reviewed DOMPurify 3.5.1 in the existing site override and frozen lock; the local frozen install, unfiltered audit, four unit tests, and build passed. Replace the yanked Rust package with reviewed non-yanked 0.2.19 in the root and six isolated audit locks; remeasure each governed graph digest in the policy and rebind the scoped unsafe review to the changed graph only after source and feature comparison. No advisory ignore or new yanked exception is introduced. The earlier local evidence remains associated with PR head `a4729904`; affected gates and release evidence must run again on the corrected final head before a green claim.

## Delivery Boundary

The implementation qualifies #645 only when all 21 records have current dispositions, the unsafe review has an exact evidence-backed scope after the root-lock change, the offline and complete repository gates pass, and generator output matches the corrected Windows release graph. The two newly reported site advisories and the root yanked package must be absent from the corrected final-head audit without an ignore. Hosted advisory and package-certification results must be read on that same head. Earlier local green gates do not establish a changed graph, installed-product behavior, or field behavior. The owner retains merge authority.
