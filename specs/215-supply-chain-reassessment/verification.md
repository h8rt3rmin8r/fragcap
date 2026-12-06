# Verification: S215 Supply-Chain Reassessment

**Local verification date**: 2026-12-06

**Source boundary**: The passed local gates below belong to the initial S215 candidate published as PR #647 head `a4729904` from main baseline `35da14e5`. The hosted audit then found new site and Rust-lock blockers. The current remediation changes the site lock, seven Rust audit locks, and governed graph digests; the earlier local passes must not be reused as final-head proof.

## Initial-candidate local gates

| Gate | Result | Scope and limit |
| --- | --- | --- |
| `cargo xtask supply-chain snapshot` | Passed | Three governed graph views matched the locked counts and digests recorded in [review-evidence.md](review-evidence.md). |
| Focused supply-chain tests | Passed, 24 tests | Expiry, exact identity, exception scope, unsafe digest, and workflow-pin negative cases remained blocking after the policy update. |
| `cargo xtask supply-chain` | Passed on the initial candidate | Offline policy and graph gate accepted the then-current reviewed records. It did not replace fresh hosted advisory or yanked intelligence. |
| `cargo xtask msrv` | Passed at Rust 1.89 | The declared minimum build passed; a pre-existing dead-code warning in the orchestrator did not fail this gate. |
| Exact Windows release feature build | Passed | The `fragcap-cli` release closure with `live,socket-table,etw,direct-route` compiled; this is a build result, not installed-product qualification. |
| Pinned cargo-deny 0.21.0 root audit | Passed with existing #640 exceptions | The governed product audit stayed blocking and the nine separate `heapless` exceptions retained their December 15 deadline. Six isolated audits also passed. The generator's separate locked tool graph has the scoped findings described in the ledger. |
| Initial-policy CycloneDX and notices | Passed on the initial candidate | Exact release evidence was generated with the reviewed tools, stamped, and independently validated against the initial policy hash. The stamped SBOM was 201,435 bytes, SHA-256 `2a5fae908908885fa072082fdc1842cdc8ac26d0202831f674b141db6655a002`; stamped notices were 209,203 bytes, SHA-256 `64c2230c11eef744751c23f2d0bf2392e68dbd9a8893a4886ca09c2dfd7d490b`. These hashes do not certify the corrected root graph. |
| `cargo xtask lint` | Passed | The final source tree excludes generated SBOM files from tracked source locations. |
| `cargo xtask ci` | Passed on the initial candidate, terminal `ci: all checks passed` | The initial local aggregate gate completed after correcting a test-assertion formatting issue and removing two generated untracked SBOM files that had caused earlier lint failures. It must run again after the lock changes. |

## Hosted findings and bounded remediation

The first hosted audit of [PR #647](https://github.com/h8rt3rmin8r/fragcap/pull/647) found [GHSA-hrxw-jjj6-2g2j](https://github.com/advisories/GHSA-hrxw-jjj6-2g2j) and [GHSA-qm7q-q8h9-jg8q](https://github.com/advisories/GHSA-qm7q-q8h9-jg8q) against the site DOMPurify 3.4.17 override. It also rejected newly yanked root `pin-project-lite@0.2.17`; the same version appeared in six isolated Rust audit locks. These are real blocking results on `a4729904`, not flaky hosted checks or reasons to add an ignore.

The site override and frozen lock now resolve DOMPurify 3.5.1. Local frozen installation, unfiltered pnpm audit, four site unit tests, and site build passed for that change. The root and six isolated Rust audit locks now resolve reviewed non-yanked `pin-project-lite@0.2.19`; its downloaded archive matched registry SHA-256 `f120c8d5021b34abd2f2ffd7ee96687cbcd6c54a3e68d86b6169f4a5cd480ffe`. The upstream source delta and unsafe boundary are classified in [review-evidence.md](review-evidence.md). The three governed graph digests changed while package and edge counts remained fixed. Pinned cargo-deny passed the root and six isolated audit gates, `cargo xtask supply-chain` passed against the corrected graph, and 24 focused supply-chain tests passed. No new yanked exception or advisory ignore was added.

The corrected release-graph CycloneDX 1.5 SBOM and notices passed `stamp-evidence` and independent `validate-evidence` after the policy rebind. The stamped SBOM is 201,435 bytes, SHA-256 `dc23c837bc05748d374c8761b938f24f5bc9d1ab2619ee57e4aeb274bd2dfd7a`; stamped notices are 209,203 bytes, SHA-256 `e7a04c9dd18bc1462e5bd4c24fe0e6ad1f57682159b02f9c69e8e250a20ff2b3`. These are local evidence identities. The exact corrected-lock Windows release build passed with `live,socket-table,etw,direct-route`, and `cargo xtask msrv` passed at Rust 1.89. The combined repaired-tree `cargo xtask ci` passed to terminal `ci: all checks passed` after the site and seven Rust audit lock corrections. This local pass precedes the final verification/task bookkeeping and does not certify the eventual pushed commit or hosted package.

## Initial diff and analysis

The initial Spec-Kit analysis mapped FR-001 through FR-008 and SC-001 through SC-005 to tasks and evidence without a critical conflict. The policy had current dispositions for all 21 expired #645 records and a bounded unsafe-review renewal at that revision. `deny.toml` was unchanged; all nine #640 policy exceptions still expired on 2026-12-15. The package-certification workflow and policy both pinned cargo-about 0.9.3. No private target identifier, unresolved placeholder, mojibake marker, en dash, or em dash was found in the initial S215 specification and changelog files. Those files used UTF-8 without BOM and LF, and `git diff --check` reported no whitespace errors. The two generated SBOM files that previously appeared in source directories were removed before the initial CI pass. Final-head analysis and hygiene checks must be repeated after remediation.

## Pending corrected-head evidence

The S215 branch was pushed and [PR #647](https://github.com/h8rt3rmin8r/fragcap/pull/647) opened; its first hosted audit was red as described above. The corrected local code, policy, and dependency tree passed full CI, with final documentation lint/spec readback still required after this verification update. No corrected-head hosted green advisory audit, hosted package-certification result, resolved external review, or owner merge is claimed here. Each hosted result must be read at the final pushed revision. The existing #640 advisory replacement remains separate and due before its finite exceptions expire.
