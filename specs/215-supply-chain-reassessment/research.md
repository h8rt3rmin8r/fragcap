# Research: Supply-Chain Reassessment

## Decision 1: Review the exact current graph, not the age of a record alone

At S215 kickoff, [issue #645](https://github.com/h8rt3rmin8r/fragcap/issues/645) lists 21 expired records: 12 critical dependencies, two release generators, six duplicate-line exceptions, and one yanked-tool exception. `supply-chain/policy-v1.json` identifies three governed graph views, exact package versions, selected features, review cadence, and the Windows unsafe review. The workspace declares Rust 1.89 as its minimum in `Cargo.toml`; `rust-toolchain.toml` pins Rust 1.96.0 for regular builds.

**Selected**: Use `cargo xtask supply-chain snapshot`, locked Cargo metadata and feature trees, current package source and checksum, Rust floor, and live advisory results to justify each changed record. Keep a per-record evidence ledger in this slice and current maintainer documentation. Reject a date-only renewal even if the existing gate would accept it.

**Rejected**: Extend all dates with one policy edit or treat a selected Windows tree as the entire governed graph. The latter misses optional and Linux-only entries that the policy intentionally includes.

## Decision 2: Keep duplicate lines only while the locked graph needs them

The current policy names `bitflags` 1/2, `defmt` 0.3/1, `errno` 0.2/0.3, `getrandom` 0.2/0.4, `syn` 2/3, and `windows-sys` 0.36/0.61. The all-feature metadata graph can contain optional compatibility lines absent from the selected runtime tree. The present `bitflags` rationale names SQLite despite the relevant older-line paths being `pcap` and `smoltcp`; the `errno` rationale is too broad for its `pcap` and `rustix` paths.

**Selected**: For each line, record the exact locked versions and upstream parent edges. Remove a record only if every governed graph and its stated removal condition support removal. Otherwise correct the rationale, owner, finite expiry, and observable removal condition, keeping the compatibility line exact.

**Rejected**: Remove `defmt` merely because it is absent from the selected release runtime graph, or retain inaccurate rationales after the current graph has disproved them.

## Decision 3: Qualify generators by their complete output and closure

At kickoff, the policy pinned `cargo-about@0.9.2` and `cargo-cyclonedx@0.5.9`; `.github/workflows/package-certification.yml` installed those exact versions. `S130-TOOL-001` is scoped to `xml-rs@0.8.19` in the latter tool's locked graph. The [official cargo-cyclonedx 0.5.10 lock](https://raw.githubusercontent.com/CycloneDX/cyclonedx-rust-cargo/cargo-cyclonedx-0.5.10/Cargo.lock) still resolves that XML writer. The [RustSec advisory RUSTSEC-2022-0048](https://rustsec.org/advisories/RUSTSEC-2022-0048.html) is withdrawn; yanked status remains independently governed.

**Selected**: Upgrade cargo-about to 0.9.3 on a scoped exact-invocation reachability review, not a claim that its whole locked tool graph is advisory-clean. Retain cargo-cyclonedx 0.5.9 because the official 0.5.10 closure does not remove the yanked XML writer, and retain one finite exact yanked-tool exception with the current reason and removal condition. The same CycloneDX 0.5.9 SBOM and a reproducible `SOURCE_DATE_EPOCH` qualified the notice-output comparison, but the comparative locked-tool-graph audit was also required before choosing the pin.

**Rejected**: Bump the generator version and delete `S130-TOOL-001` while the same yanked package remains, or convert yanked-package checks into warnings. The exception must not apply to a different generator, version, or package.

The exact Windows release notices comparison found 195,966 bytes with cargo-about 0.9.2 and 203,501 bytes with 0.9.3. The 171 added lines are ring 0.17.14 copyright and license excerpts, with no removed lines. The authentic unyanked cargo-about 0.9.3 archive has SHA-256 `f2309e4e7cd6fbb25c4c8d68e69c728936dec58a0cb7940dcb382d5be32aa52b` and a declared Rust 1.88 floor. Pinned cargo-deny 0.21.0 on its full lock reported 15 advisories: 13 `zstd`/`zstd-safe` findings ([RUSTSEC-2026-0391](https://rustsec.org/advisories/RUSTSEC-2026-0391) and [RUSTSEC-2026-0395](https://rustsec.org/advisories/RUSTSEC-2026-0395) through [RUSTSEC-2026-0406](https://rustsec.org/advisories/RUSTSEC-2026-0406)), development-only [RUSTSEC-2026-0486](https://rustsec.org/advisories/RUSTSEC-2026-0486) in `rustix`, and normal [RUSTSEC-2026-0592](https://rustsec.org/advisories/RUSTSEC-2026-0592) in `url`. The exact CLI normal graph excludes the affected `rustix` dependency. `spdx@0.13.6/src/detection/cache.rs:79` reads its compile-time included cache through `zstd::Decoder`; the reviewed zstd findings concern other advanced or writer paths, and [RUSTSEC-2026-0403](https://rustsec.org/advisories/RUSTSEC-2026-0403) expressly excludes the read decoder. `cargo-about@0.9.3/src/licenses/fetch.rs` parses repository URLs but has no `Url::origin` call; source search also found no such call in selected `ureq@3.5.0` or `ureq-proto@0.6.5`. The older 0.9.2 graph carried vulnerable `url`, `zstd`, and `rustix` versions and an older `rustls` as well. This supports the selected exact notice-generation invocation, not a blanket advisory-clean tool claim. The tool lock should be refreshed upstream when an official qualified release removes those findings. The official cargo-cyclonedx 0.5.10 graph still resolves the same yanked XML writer, so S215 retains the exact 0.5.9 generator and reviews its finite exception instead of pretending an upgrade removes it.

## Decision 4: Refresh the unsafe review before it becomes a blocker

The current Windows-all unsafe review is bound to a graph digest and expires on 2026-12-08 UTC. Its long rationale records prior scoped graph changes but does not by itself constitute a new review on this date.

**Selected**: Compare the current digest, package and feature inventory, and reviewed unsafe source containment, then record a bounded new review and finite expiry only if the comparison supports it. Keep the gate's stale-date and wrong-digest refusal tests.

The source comparison from baseline `5119b3d4` to main `35da14e5` found 37 added first-party `unsafe` blocks in five files, plus two `unsafe fn` declarations and six FFI typedefs. The callsite review classified ETW consumer and session work, read-only registry access, WinDivert ABI wrappers, and component locking against the selected graph. Pinned WinDivert 2.2.2 layout and ETW `CloseTrace` checks found no apparent new undefined-behavior path. The scoped policy review is dated 2026-12-06 and expires 2027-01-05; it does not claim a line-by-line whole-product audit or live-driver qualification. A rare ETW thread-spawn failure may leak an `OpenTraceW` handle and remains a separate resource-lifecycle follow-up.

**Rejected**: Change `expires` without examining the current source and graph, or inherit a previous digest as proof of a changed graph.

## Decision 5: Keep the adjacent advisory replacement independent

The nine exact `heapless@0.8.0` advisory exceptions under `smoltcp@0.12.0` expire on 2026-12-15 and belong to [issue #640](https://github.com/h8rt3rmin8r/fragcap/issues/640). Their replacement requires a coordinated network-stack graph and runtime qualification.

**Selected**: Leave those records and cargo-deny mirrors unchanged in S215. Report their date as a visible remaining release dependency and address their permanent replacement in the separate issue.

**Rejected**: Extend them during a different review, or declare #645 incomplete solely to wait for #640's future work.

## Evidence boundary

The first hosted PR audit reported a newly yanked `pin-project-lite@0.2.17` in the root product graph. The [upstream 0.2.19 changelog](https://github.com/taiki-e/pin-project-lite/blob/main/CHANGELOG.md#0219---2026-12-02) describes a macro parsing defect that could violate the drop guarantee and marks earlier 0.2.x releases yanked. The exact non-yanked 0.2.19 archive matched its registry SHA-256 and Rust 1.37 floor. S215 updated the root and all six independently audited Rust locks to that version without changing any other dependency or lockfile format. The three governed graph digests and Windows unsafe-review binding were remeasured, and the third-party unsafe macro delta was reviewed in [review-evidence.md](review-evidence.md). Neither pinned generator tool lock contains this crate. This is a security-driven graph update surfaced by live hosted intelligence after the earlier cached-index local gate, not a renewal of a yanked-package exception.

This document records design decisions and observed starting facts. The completed per-record review is in [review-evidence.md](review-evidence.md); final verification must still record command results from the final head. A local offline gate cannot substitute for fresh hosted advisory intelligence, Windows package certification, or installed-product field evidence.
