# Verification: S215 Supply-Chain Reassessment

**Local verification date**: 2026-12-06

**Source boundary**: Isolated S215 worktree on main baseline `35da14e5`, with the final local policy, generator pin, validator, documentation, and Spec-Kit changes. The local checks below are repository-controlled evidence; hosted PR checks and owner merge remain separate.

## Local gates

| Gate | Result | Scope and limit |
| --- | --- | --- |
| `cargo xtask supply-chain snapshot` | Passed | Three governed graph views matched the locked counts and digests recorded in [review-evidence.md](review-evidence.md). |
| Focused supply-chain tests | Passed, 24 tests | Expiry, exact identity, exception scope, unsafe digest, and workflow-pin negative cases remained blocking after the policy update. |
| `cargo xtask supply-chain` | Passed | Offline policy and graph gate accepted the final reviewed records. This does not replace live hosted advisory intelligence. |
| `cargo xtask msrv` | Passed at Rust 1.89 | The declared minimum build passed; a pre-existing dead-code warning in the orchestrator did not fail this gate. |
| Exact Windows release feature build | Passed | The `fragcap-cli` release closure with `live,socket-table,etw,direct-route` compiled; this is a build result, not installed-product qualification. |
| Pinned cargo-deny 0.21.0 root audit | Passed with existing #640 exceptions | The governed product audit stayed blocking and the nine separate `heapless` exceptions retained their December 15 deadline. Six isolated audits also passed. The generator's separate locked tool graph has the scoped findings described in the ledger. |
| Final-policy CycloneDX and notices | Passed | Exact release evidence was generated with the reviewed tools, stamped, and independently validated against the final policy hash. The stamped SBOM was 201,435 bytes, SHA-256 `2a5fae908908885fa072082fdc1842cdc8ac26d0202831f674b141db6655a002`; stamped notices were 209,203 bytes, SHA-256 `64c2230c11eef744751c23f2d0bf2392e68dbd9a8893a4886ca09c2dfd7d490b`. |
| `cargo xtask lint` | Passed | The final source tree excludes generated SBOM files from tracked source locations. |
| `cargo xtask ci` | Passed, terminal `ci: all checks passed` | The final local aggregate gate completed after correcting a test-assertion formatting issue and removing two generated untracked SBOM files that had caused earlier lint failures. |

## Final diff and analysis

The final Spec-Kit analysis mapped FR-001 through FR-008 and SC-001 through SC-005 to tasks and evidence without a critical conflict. The changed policy has current dispositions for all 21 expired #645 records and a bounded unsafe-review renewal. `deny.toml` is unchanged; all nine #640 policy exceptions still expire 2026-12-15. The package-certification workflow and policy both pin cargo-about 0.9.3. No private target identifier, unresolved placeholder, mojibake marker, en dash, or em dash was found in the S215 specification and changelog files. Those files use UTF-8 without BOM and LF, and `git diff --check` reported no whitespace errors. The two generated SBOM files that previously appeared in source directories are absent.

## Pending publication evidence

No branch push, public pull request, hosted final-head advisory audit, hosted package-certification result, external review result, or owner merge is claimed here. Those checks become available only after authorized publication and must be read at their own final source revision. The existing #640 advisory replacement remains separate and due before its finite exceptions expire.
