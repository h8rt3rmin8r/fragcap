# Review Evidence: S215 Supply-Chain Reassessment

**Review date**: 2026-12-06

**Authority**: Locked `Cargo.lock`, `cargo xtask supply-chain snapshot`, exact Windows release feature tree, selected package source and unsafe-boundary inspection, crates.io archive checksums, RustSec and yanked-package status, generator closures, release evidence, and `supply-chain/policy-v1.json`. This is a scoped selected-source review, not a line-by-line audit of every dependency. Final command results belong in the verification record and must not be inferred from this ledger.

| Governed graph | Packages | Edges | Measured digest |
| --- | ---: | ---: | --- |
| `linux-all` | 188 | 463 | `d82865ed7f1201830a394ce9778fedf322b9eb637a4a4a3f2298e8335b4f6683` |
| `windows-all` | 197 | 457 | `1db25293c897686789ca52aba17d64c3273a5ce663b1748510a4c475fea3cdb3` |
| `windows-release` | 172 | 383 | `e071af5dcda139c154fb4199e4ea443a0771a320f3ab525c08623f1376212080` |

The hosted audit found `pin-project-lite@0.2.17` newly yanked after the local cached-index gate had passed. The [upstream changelog](https://github.com/taiki-e/pin-project-lite/blob/main/CHANGELOG.md#0219---2026-12-02) attributes the yank to a macro parsing defect that could violate the drop guarantee. The crates.io registry confirms 0.2.19 is not yanked, has Rust 1.37 as its floor, and has SHA-256 `f120c8d5021b34abd2f2ffd7ee96687cbcd6c54a3e68d86b6169f4a5cd480ffe`; the downloaded archive matches that checksum. The root lock and all six separately audited Rust lockfiles changed only that package's version and checksum. Package and edge counts remain fixed, while all three graph digests change as shown above. Pinned cargo-deny 0.21.0 passed the root all-feature advisories, licenses, bans, and sources gate and all six isolated advisory gates after this update. The official cargo-about 0.9.3 and cargo-cyclonedx 0.5.9 locked tool graphs do not contain `pin-project-lite`.

## Critical dependencies: 12 records

The 12 cached crate archives matched their `Cargo.lock` and crates.io SHA-256 identities. The exact Windows release tree matched the versions and feature sets below. The reviewed versions are not yanked and had no active applicable RustSec finding at review time. Source and unsafe-boundary checks were scoped to selected code and relevant compatibility behavior; Rust 1.89 MSRV passed on the current branch. A fresh advisory result is still required on the published final head.

| Exact package | Cargo.lock SHA-256 | Selected features | Selected source and unsafe boundary |
| --- | --- | --- | --- |
| `async-compression@0.4.43` | `3976abdc8fe7d1133d43d304afd42abdf5bc3e1319d263d223bde07b5efc4be8` | `brotli,gzip,tokio,zlib` | Body decoder; buffer initialization in `src/tokio/bufread/generic/mod.rs:20-30`. |
| `base64@0.22.1` | `72b3254f16251a8381aa12e40e3c4d2f0199f8c6508fbecb9d91f575e0fbb8c6` | `alloc` | Proxy authentication encoding; selected source has no unsafe implementation. |
| `flate2@1.1.10` | `6e634e2e0ebac1ee034020da1ca582e17ffe4e0f5e985823721e168928136dcb` | `any_impl,default,miniz_oxide,runtime_detection,rust_backend` | WebSocket compression uses the Rust backend; `src/ffi/c.rs` requires the absent `any_c_zlib` feature. |
| `h2@0.4.19` | `ef8e5e5a340588f4452631496976cf8636d4a7ecf600239fdc27615d2530bc16` | none | HTTP/2 conformance; unchecked UTF-8 in `src/hpack/header.rs:283` remains a reviewed source boundary. |
| `h3@0.0.8` | `10872b55cfb02a821b69dc7cf8dc6a71d6af25eb9a79662bec4a9d016056b3be` | none | HTTP/3 conformance; unchecked VarInt constructor in `src/proto/varint.rs:48`. |
| `h3-quinn@0.0.10` | `8b2e732c8d91a74731663ac8479ab505042fbf547b9a207213ab7fbcbfc4f8b4` | none | HTTP/3 to QUIC adapter; selected source contains no unsafe implementation. |
| `http-body-util@0.1.5` | `23169fe34a5fbcdd3f3862e78fb9b6fccd5f02a6dc6f732547005d45631ce71c` | none | `src/either.rs:28` has an unsafe boundary; only conformance tests use the crate, although its normal dependency entry retains it in the release graph. |
| `httparse@1.10.1` | `6dbf3de79e51f3d586ab4cb9d5c3e2c14aa28ed23d180cf89b4df0454a69cc87` | `default,std` | HTTP/1 framing; `src/iter.rs` and `src/simd/*` use pointer and SIMD paths selected by `build.rs`. No declared Rust floor; the Rust 1.89 build passed. |
| `hyper@1.11.1` | `27b501faa50e7a26c3d3560ca625132f4078a17771f4810baf70475ae48cbe43` | `client,default,http1,http2,server` | HTTP conformance; unsafe HTTP/1 and IO internals in `src/proto/h1` and `src/rt/io.rs`; FFI in `src/lib.rs:141-143` is disabled. |
| `hyper-util@0.1.20` | `96547c2556ec9d12fb1578c4eaf448b04993e7fb79cbaad930a656880a6bdfa0` | `http1,http2,server,server-auto,tokio` | Tokio IO bridge in `src/rt/tokio*.rs`; only conformance tests use the crate, although its normal dependency entry retains it in the release graph. |
| `subtle@2.6.1` | `13c2bddecc57b384dee18652358fb23172facb8a2c51ccc10d74c157bdea3292` | none | Capability comparison uses `src/lib.rs:225,564` unsafe operations. No declared Rust floor; the Rust 1.89 build passed. |
| `zeroize@1.9.0` | `e13c156562582aa81c60cb29407084cdb54c4164760106ab78e6c5b0858cf64e` | `alloc,default` | Private-material cleanup uses volatile writes and a barrier in `src/lib.rs` and `barrier.rs`. |

The policy retains each exact version and selected feature set and records a current review date of 2026-12-06. It corrects the outdated Rust 1.88 references for these records without claiming a dependency version update.

## Release generators: two records

| Exact generator | Closure and output decision |
| --- | --- |
| `cargo-about@0.9.3` | Selected after comparative locked-tool-graph and exact-invocation review, with no claim that the full tool graph is advisory-clean. The authentic unyanked archive SHA-256 is `f2309e4e7cd6fbb25c4c8d68e69c728936dec58a0cb7940dcb382d5be32aa52b` and it declares Rust 1.88. The 0.9.2 exact-release notices output was 195,966 bytes, SHA-256 `55FFC56269DE2796129FB9C5CA784421B6F354B53E1A7EC76C0FDF46B198CD8B`; 0.9.3 produced 203,501 bytes, SHA-256 `8315844F95035C6C63445E20F42E16EFC205B12C1E5750694D9A6E7C4849C89E`, with 171 added ring 0.17.14 copyright/license lines and no deletions. The newer output passed `cargo xtask supply-chain stamp-evidence` with the same reproducible CycloneDX 0.5.9 SBOM and `SOURCE_DATE_EPOCH`. Its advisory reachability is bounded below; the older 0.9.2 graph also carried vulnerable `url`, `zstd`, `rustix`, and older `rustls` versions. |
| `cargo-cyclonedx@0.5.9` | Retain the pinned generator. Its exact locked tool graph still contains yanked `xml-rs@0.8.19`; the official 0.5.10 lock retains it as well. The yanked package is a generator dependency rather than a shipped Fragcap dependency. Renew only the exact finite `S130-TOOL-001` exception. |

The [official 0.5.10 lock](https://raw.githubusercontent.com/CycloneDX/cyclonedx-rust-cargo/cargo-cyclonedx-0.5.10/Cargo.lock) supplies the newer closure comparison. [RUSTSEC-2022-0048](https://rustsec.org/advisories/RUSTSEC-2022-0048.html) is withdrawn, which does not undo the separate yanked-package status.

The fresh local final-policy evidence run after the seven-lock soundness fix used `SOURCE_DATE_EPOCH=1795532276`. Its stamped CycloneDX 1.5 SBOM was 201,435 bytes, SHA-256 `dc23c837bc05748d374c8761b938f24f5bc9d1ab2619ee57e4aeb274bd2dfd7a`; its stamped notices were 209,203 bytes, SHA-256 `e7a04c9dd18bc1462e5bd4c24fe0e6ad1f57682159b02f9c69e8e250a20ff2b3`. Both `cargo xtask supply-chain stamp-evidence` and the independent `validate-evidence` command passed on this regenerated pair. These ignored local evidence copies are distinct from the raw notices comparison above and do not substitute for hosted final-head package certification.

Pinned cargo-deny 0.21.0 on the complete cargo-about 0.9.3 tool lock reported 15 advisories: 13 `zstd`/`zstd-safe` findings ([RUSTSEC-2026-0391](https://rustsec.org/advisories/RUSTSEC-2026-0391) and [RUSTSEC-2026-0395](https://rustsec.org/advisories/RUSTSEC-2026-0395) through [RUSTSEC-2026-0406](https://rustsec.org/advisories/RUSTSEC-2026-0406)), development-only [RUSTSEC-2026-0486](https://rustsec.org/advisories/RUSTSEC-2026-0486) in `rustix`, and normal [RUSTSEC-2026-0592](https://rustsec.org/advisories/RUSTSEC-2026-0592) in `url`. The exact normal CLI graph excludes the affected `rustix`. `spdx@0.13.6/src/detection/cache.rs:79` uses the zstd read decoder on a compile-time included cache; the reviewed affected calls and features are not used by this notice path, and [RUSTSEC-2026-0403](https://rustsec.org/advisories/RUSTSEC-2026-0403) explicitly excludes the read decoder. The `url` advisory's only affected sink is `Url::origin`; source inspection found no call in `cargo-about@0.9.3/src`, `ureq@3.5.0/src`, or `ureq-proto@0.6.5/src`. This is a scoped exact-invocation assessment, not an advisory exemption, a clean-lock verdict, or proof against every possible tool use. Refresh the upstream tool lock when a qualified release removes these findings.

## Duplicate compatibility exceptions: six records

| Exact lines | Current governed-graph reason and removal condition |
| --- | --- |
| `bitflags` 1/2 | `pcap@2.4.0` and `smoltcp@0.12.0` retain 1.3.2; `rusqlite` and other dependencies use 2.13.1. Remove when all reachable upstream packages converge on 2.x. The former SQLite explanation for 1.x was incorrect. |
| `defmt` 0.3/1 | Optional `smoltcp` metadata resolves 0.3.101 and its 1.2.0 dependency, absent from the selected Windows release runtime tree. Remove when optional metadata no longer resolves both lines. |
| `errno` 0.2/0.3 | `pcap` retains 0.2.8 while `rustix` resolves 0.3.14 in the all-target graph. Remove when all reachable parents converge on one line. |
| `getrandom` 0.2/0.4 | `ring` retains 0.2.17; direct workspace use and other dependencies resolve 0.4.3. Remove when the reachable parents converge on one line. |
| `syn` 2/3 | Different reachable proc-macro paths resolve 2.0.119 and 3.0.3. Remove when all reachable paths converge on one line. |
| `windows-sys` 0.36/0.61 | First-party platform bindings and `pcap` retain 0.36.1; newer network and TLS dependencies resolve 0.61.2. Remove when the older binding paths migrate without ABI or scope churn. |

The six records are retained with exact lines, owner `project-maintainers`, and finite 2027-03-06 expiries. The policy gate must still reject each if its exact line pair disappears or its expiry passes.

## Exact yanked-tool exception: one record

`S130-TOOL-001` remains `tool-yanked` for `xml-rs@0.8.19` in `cargo-cyclonedx@0.5.9` only. Its renewed rationale distinguishes yanked status from the withdrawn historical RustSec advisory, states that the dependency belongs only to SBOM generation, and expires on 2027-01-05. Remove it when an official qualified generator graph no longer contains that package. The checker must still refuse a different tool, version, package, or wildcard.

## Windows unsafe review: scoped renewal

The current Windows-all graph digest is `1db25293c897686789ca52aba17d64c3273a5ce663b1748510a4c475fea3cdb3` after the `pin-project-lite` update. A first-party source comparison from baseline `5119b3d4` to current main `35da14e5` found 37 added `unsafe` blocks in five files: two in the ETW consumer, one in the ETW session, one in the Doctor registry query, 31 in the WinDivert ABI module including one test-only block, and two in component locking. The same comparison found two `unsafe fn` declarations and six FFI typedefs. These are counts of source constructs, not a count of distinct vulnerabilities.

The reviewed call sites cover ETW trace handle close and consumer stop, read-only driver-service registry access, WinDivert packet and socket ABI wrappers, component locking, and QPC/WinSock conversion helpers. The WinDivert wrapper was checked against the pinned official 2.2.2 header and layout assertions for the 80-byte address and 64-byte socket record; the ETW stop path was checked against the `CloseTrace` contract. The checked boundaries did not reveal an apparent new undefined-behavior path. This is a scoped source and graph assessment, not a line-by-line whole-product audit or live-driver qualification.

The exact `pin-project-lite` 0.2.17 to 0.2.19 source diff adds rejection paths for incompatible `PinnedDrop` and `project_replace` syntax and handwritten `Drop` when a `PinnedDrop` definition is disabled by configuration. Its generated destructor still uses `Pin::new_unchecked` after entering `Drop`, while the new unsafe `GeneratedDrop` marker is implemented by generated code for that destructor and checked through `verify_drop`. This is a material third-party unsafe-boundary change that addresses the reported soundness defect; it is not merely a graph digest rebind. No first-party unsafe source or selected feature changed with the lock update.

The policy records review date 2026-12-06 and finite expiry 2027-01-05. One resource-lifecycle follow-up remains: a rare ETW thread-spawn failure may leak an `OpenTraceW` handle. That is not an observed memory-unsafety failure and does not expand the unsafe-review claim.

## Separate advisory work

The nine exact `heapless@0.8.0` exceptions under `smoltcp@0.12.0` expire on 2026-12-15 UTC and remain owned by [issue #640](https://github.com/h8rt3rmin8r/fragcap/issues/640). S215 does not extend them or change their cargo-deny mirrors.
