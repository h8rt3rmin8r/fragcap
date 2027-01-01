# S219 review evidence

Reviewed 2027-01-01 UTC against [the S218 merge](https://github.com/h8rt3rmin8r/fragcap/commit/8a1f0473bb26aeeae42cdb099bd4588bcb776cd2) for [#655](https://github.com/h8rt3rmin8r/fragcap/issues/655). All five decisions run through January 31 UTC. The three existing 30-day intervals, exact versions, owner, graph digests, lockfiles and empty advisory ignore list stay unchanged.

## Measured inputs

`cargo xtask supply-chain snapshot` reproduced [the policy](../../supply-chain/policy-v1.json) before the edits. The all-feature views use locked offline Cargo metadata filtered by platform. The release view uses the Windows CLI with `live,socket-table,etw,direct-route`.

| View | Packages | Edges | Digest |
| --- | ---: | ---: | --- |
| linux-all | 188 | 463 | `28801c4487e00a7089d74c333d842f0e5a43f35f11584b214643cb24560e3aa0` |
| windows-all | 196 | 456 | `0fe0421ab6ca2f79585b7b278b9e1a8b9076398e25b73b718c5c233920057df2` |
| windows-release | 172 | 383 | `ba4cf7ed0008a000e1d9584092e21fce057029c87d4d5c49de2fc5235b5bbda9` |

## Three critical dependencies

Each downloaded registry archive matched the SHA-256 in [Cargo.lock](../../Cargo.lock) and the published checksum. None of the three versions was yanked. The selection below comes from locked feature trees, including transitive feature unification, for both all-feature targets and the Windows release. Advisory review used [RustSec revision 013a20c6](https://github.com/RustSec/advisory-db/tree/013a20c60ebd033bb2a202ec0b133343eb0e54df/crates).

| Retain | Rust floor | Resolved features | Archive SHA-256 |
| --- | --- | --- | --- |
| [ring 0.17.14](https://crates.io/crates/ring/0.17.14) | 1.66 | alloc, default, dev_urandom_fallback | `a4689e6c2294d81e88dc6261c768b63bc4fcdb852be6d1352498b114f61383b7` |
| [tokio-rustls 0.26.4](https://crates.io/crates/tokio-rustls/0.26.4) | 1.71 | ring, tls12 | `1729aa945f29d91ba541258c8df89027d5792d85a8841fb65e8bf0f4ede4ef61` |
| [rustls-native-certs 0.8.4](https://crates.io/crates/rustls-native-certs/0.8.4) | 1.71 | none | `dab5152771c58876a2146916e53e35057e1a4dfa2b9df0f0305b07f611fdea4d` |

1. **ring.** The workspace disables direct defaults. Transitive selection retains the features above. [Server TLS](../../crates/fragcap-proxy/src/tls.rs) and [upstream TLS](../../crates/fragcap-proxy/src/upstream.rs) select the ring provider. Rustls 0.23.46 uses ring, std and tls12. The [0.17.12 fix](https://rustsec.org/advisories/RUSTSEC-2025-0009.html) is present, [the older-line notice](https://rustsec.org/advisories/RUSTSEC-2025-0010.html) excludes this series and [0007](https://rustsec.org/advisories/RUSTSEC-2025-0007.html) was withdrawn. Revisit provider selection when considering [rustls 0.23.48](https://github.com/rustls/rustls/releases/tag/v/0.23.48).
2. **tokio-rustls.** The [historical advisory](https://rustsec.org/advisories/RUSTSEC-2020-0019.html) was fixed by 0.13.1 on that line. The [0.26.6 correction](https://github.com/rustls/tokio-rustls/releases/tag/v/0.26.6) addresses an error propagation regression introduced in 0.26.5. The selected 0.26.4 predates it. Recheck read bounds and errors on upgrade.
3. **rustls-native-certs.** No matching advisory appeared in the reviewed database. [0.8.5](https://github.com/rustls/rustls-native-certs/releases/tag/v/0.8.5) deduplicates Unix files. On Windows the normal path uses Schannel 0.1.29 and the current user ROOT store. The loader honors certificate file or directory environment overrides. [Fragcap](../../crates/fragcap-proxy/src/upstream.rs#L1133) accepts a partial load with usable roots and refuses zero usable roots. [The platform loader](https://docs.rs/crate/rustls-native-certs/0.8.4/source/src/windows.rs) unwraps certificate property queries, so an error there can still panic.

## Windows unsafe-code assessment

Compare [S215 through S218](https://github.com/h8rt3rmin8r/fragcap/compare/8901ab7b...8a1f0473) with `git diff -U0 8901ab7b 8a1f0473 -- 'crates/**/*.rs'`. The first-party diff adds 48 and removes four lines containing unsafe blocks, including test sites and moved calls. These are source counts. They do not count compiled instructions or defects.

| Area | Added / removed | Selected boundary |
| --- | --- | --- |
| [ETW consumer](../../crates/fragcap-attr/src/etw/consumer.rs) and [session](../../crates/fragcap-attr/src/etw/session.rs) | 5 / 4 | The trace guard owns the handle before worker creation and covers spawn failure. Callback state lives through join. The session checks provider and disable results. This addresses the old S215 spawn concern. |
| [Process identity](../../crates/fragcap-attr/src/etw/path.rs) | 15 / 0 | Limited query handles are closed by their owners. Size and alignment checks precede token reads. Both buffers outlive the SID comparison. |
| [Plugin runtime](../../crates/fragcap-cli/src/commands/plugin_runtime.rs) | 22 / 0 | Descriptor conversions pair their allocations with LocalFree. The child job owns its handle. The relay clears inheritance and closes its standard handle copies after spawn. |
| [Doctor](../../crates/fragcap-cli/src/doctor/probe.rs) | 6 / 0 | Successful library loads and mappings pair with FreeLibrary. Symbol and path queries happen while the module is live. |

For the 196-package Windows all-feature view, compare each registry archive with its locked SHA-256 and its nonempty Rust sources under `src/` and build scripts with the local registry copies. All 185 archive checksums and 5,208 file comparisons matched. This establishes the source used for review. It does not certify every unsafe operation or a physical driver.

The lock delta removes defmt 0.3.101 and updates smoltcp, heapless and four Serde packages. The Serde source comparison found no added or removed unsafe statement lines. In smoltcp 0.14.0 the unsafe adapter code is under unselected Unix features. The IP, TCP and UDP path uses heapless 0.9.4 without optional features. Its source changed substantially. The selected interface address vector checks capacity before unchecked insertion and checks bounds on removal. Review the [interface implementation](https://docs.rs/crate/smoltcp/0.14.0/source/src/iface/interface/mod.rs) and [vector implementation](https://docs.rs/crate/heapless/0.9.4/source/src/vec/mod.rs) together. This renewal covers the measured graph and these selected paths.

## Generator exception S130-TOOL-001

Retain `cargo-cyclonedx@0.5.9` and the existing exact `tool-yanked` record through January 31. Both official archives matched the [registry index](https://index.crates.io/ca/rg/cargo-cyclonedx). The newer [0.5.10 release](https://github.com/CycloneDX/cyclonedx-rust-cargo/releases/tag/cargo-cyclonedx-0.5.10) changes license handling and leaves the removal condition unmet.

| Packaged lock | Packages | cyclonedx-bom | Packaged Cargo.lock SHA-256 |
| --- | ---: | --- | --- |
| [0.5.9](https://docs.rs/crate/cargo-cyclonedx/0.5.9/source/Cargo.lock) | 179 | 0.8.1 | `54427ad42d03748d660d891ba3ba113cc1b8a6ba60ef620f36af48dc8512b642` |
| [0.5.10](https://docs.rs/crate/cargo-cyclonedx/0.5.10/source/Cargo.lock) | 180 | 0.9.0 | `27c3a649a8455b338fab623f00ee2f4dc7a98084e1c1dfc7ef9e468ef753eafa` |

Both chains select [yanked xml-rs 0.8.19](https://index.crates.io/xm/l-/xml-rs). [RUSTSEC-2022-0048](https://rustsec.org/advisories/RUSTSEC-2022-0048.html) was withdrawn. The package is absent from the three product graphs. The [certification workflow](../../.github/workflows/package-certification.yml) installs the locked generator and emits CycloneDX 1.5 JSON. Requalify and remove the exception when an official packaged lock drops this XML version.

A version lookup across both complete locks found the same eight RustSec matches in each. The following static checks concern the selected command. The tool locks retain the findings, and the exception covers none of these advisories.

| Package | Advisory | Source assessment |
| --- | --- | --- |
| anyhow 1.0.80 | [0190](https://rustsec.org/advisories/RUSTSEC-2026-0190.html) | No affected mutable downcast found in the generator. |
| humantime 2.1.0 | [0542](https://rustsec.org/advisories/RUSTSEC-2026-0542.html) | The maintenance warning remains relevant through env_logger defaults. Recheck the next upstream lock. |
| rand 0.8.5 | [0097](https://rustsec.org/advisories/RUSTSEC-2026-0097.html) | phf_generator enables small_rng with defaults off and no logging feature. |
| serde_json 1.0.143 | [0649](https://rustsec.org/advisories/RUSTSEC-2026-0649.html), [0650](https://rustsec.org/advisories/RUSTSEC-2026-0650.html), [0659](https://rustsec.org/advisories/RUSTSEC-2026-0659.html) | No direct manifest enables raw_value. No affected boolean-keyed map use found in direct consumers. |
| time 0.3.36 | [0009](https://rustsec.org/advisories/RUSTSEC-2026-0009.html) | The timestamp uses integer SOURCE_DATE_EPOCH and ISO 8601 formatting. The advisory concerns RFC 2822 parsing. |
| url 2.5.4 | [0592](https://rustsec.org/advisories/RUSTSEC-2026-0592.html) | No affected origin call found in cargo-lock or validator. |

## Validation

A temporary test passed the real policy and measured graphs to `validate_policy` with fixed UTC dates. Before the update, January 5 had zero findings and January 6 had exactly the five expected failures. Afterward, both dates had zero findings. All five renewed records passed January 31 and failed February 1. The separate tokio and rcgen reviews come due January 23 and 29 respectively. The temporary probe was removed to avoid embedding a moving deadline in the suite.

The permanent regression test first failed because a matching Windows release name and digest passed as the full Windows review. It now rejects both alternate views and digest substitutions. All 27 supply-chain tests passed. The offline gate, Rust 1.91 workspace build and local cargo-deny 0.20.2 checks passed. The local audit reported duplicate-version warnings. CI independently runs pinned 0.21.0. See the PR for final hosted results.
