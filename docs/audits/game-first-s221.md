# Game-first documentation and test inventory

S221, 2027-01-01. This source review covers [#622](https://github.com/h8rt3rmin8r/fragcap/issues/622) and the independent results in [#615](https://github.com/h8rt3rmin8r/fragcap/issues/615). The [publication record](../published-release.json) identifies v0.11.2. Current source also contains unreleased capabilities. The tables identify the evidence to check on a candidate. They do not report CI, publication or installed-product success.

## Operator journey

Select a stored game, review one authorized launch and check whether the exact game appeared. The default keeps launcher networking native. An already-running Steam instance may qualify after exact verification. Full-chain inspection requires explicit selection. For each flow, distinguish routing, verified transfer, inspection and packet evidence. Keep opaque, refused, incomplete and unknown results visible. A successful launch, negotiated TLS leg or clean shutdown alone cannot establish an inspected application exchange.

## Public surfaces

Paths in the site rows are relative to [the authored documentation](../../site/content/docs). Generated changelog and glossary pages have separate sources.

| Surface | Disposition | Scope |
| --- | --- | --- |
| [Root README](../../README.md), site home | Updated | One game launch, first measurement, native platform, limits and optional source-only reporting. |
| `crates/fragcap/README.md` | Updated | Curated API version 2 and two capture modes. |
| `crates/fragcap-cli/README.md` | Updated | Local plugin host is source-only and separately provisioned. No shipped decoded feed. |
| `crates/fragcap-targets/README.md`, `crates/fragcap-proxy/README.md` | Updated | Advisory history and separate ownership, TLS and exchange evidence. |
| README files in `fragcap-attr`, `fragcap-capture`, `fragcap-core`, `fragcap-profile`, `fragcap-sink`, `fragcap-steam` | Updated | Distinguish passive capture from deliberate proxy effects, driver and application boundaries. |
| `index.mdx` | Reviewed | Published baseline and two modes. |
| `getting-started.mdx` | Updated | Check the stored client before one game-scoped launch. Warm platform handling, cleanup and optional source-only gameplay report. |
| `architecture.mdx` | Updated | Native launcher, direct game route, installation-owned trust and separate evidence. |
| `contributing.mdx`, [CONTRIBUTING](../../CONTRIBUTING.md) | Updated | First-run eligibility, ordinary native paths, evidence and checks. |
| `guides/capture-modes.mdx` | Reviewed | Passive output, loss and sink semantics unchanged. |
| `guides/doctor-and-troubleshooting.mdx` | Updated | Diagnose acquisition, transfer, missing exchanges and correlation independently. |
| `guides/packaging-and-migration.mdx` | Updated | Current profile roots, retention and target-history migration. |
| `guides/security-and-privacy.mdx` | Reviewed | Installation trust, exact effects and private evidence. |
| `reference/cli.mdx` | Updated | Current options, acquisition and observation clocks, scope, paths, pre-effect consent and S221 input. |
| `reference/deep-capture-compatibility.mdx` | Updated | First and repeat runs, one dispatch, explicit broader scope, transfer without a passive packet and per-flow outcomes. |
| `reference/library-api.mdx` | Updated | Version 2 example and current scope. |
| `reference/native-documentation.mdx` | Updated | Executable examples, first-run support and explicit limits. |
| `reference/output-formats.mdx`, [schema notes](../schema/README.md) | Updated | Additive outcomes version 1, absent legacy evidence, existing outer formats and distinct stream coverage. |
| `reference/target-schema.mdx` | Reviewed | Target validation remains distinct from bundle validation. |
| [Specification](../fragcap-specification.md), [outline](../fragcap-spec-outline.md), [glossary](../glossary/index.md) | Updated | Current behavior, source extensions, history labels, installation trust and capture outcomes. |
| [Package guidance](../maintainers/package-certification.md), [installed field runner](../maintainers/installed-field-test.md) | Updated / reviewed | Separate controlled ZIP and MSI cases from passive installed field tests. |
| Brand, disclaimer, license, release-note instructions and current publication markers | Reviewed | Brand samples and legal pages do not direct a Deep Capture launch. Release identity remains unchanged. |
| Tagged release notes, changelog, release handoffs, prior slice records and historical package replay | Historical | Preserve earlier calibration, trust, scope and storage rules for their original versions. |

## Executable coverage and limitations

| Surface | Disposition | Evidence and limit |
| --- | --- | --- |
| CLI parser, root help, subcommands, examples | Updated | `crates/fragcap-cli/tests/{cli_help,cli_reference}.rs` and production command tree. Parse fenced examples without dispatch, check default and net reference variants, one ordinary launch and the API version. Retired controls remain migration history. |
| Golden output | Reviewed | `crates/fragcap-cli/tests/goldens`, `fixtures/goldens` retain passive packet and Doctor contracts. Controlled session assertions compare dynamic IDs and evidence across human, quiet, silent and JSON paths. |
| First, repeat, failed and partial runs | Updated | `cli_deep_capture.rs`, `cli_targets.rs`, `tests/common/outcomes.rs` and target history tests cover persisted facts, no acquisition, idle sessions, retries, cleanup and version, route and scope drift. A reached but idle client differs from failure before acquisition. |
| Facade and proxy | Updated / reviewed | `crates/fragcap/src/deep_capture` and lifecycle tests cover ownership, warm and cold binding, one dispatch and limited alternate. `fragcap-proxy/src/socks5.rs` and `tests/socks5_proxy.rs` separate opaque, refused, fragmented and verified paths. Full-chain launcher evidence cannot stand in for the game. |
| Windows routing and process ownership | Updated / reviewed | `integration/{direct-route-matrix-v1,windows-native-matrix-v1}.json` and `cli_direct_route_hosted.rs` separate staged composite authorization and teardown from the elevated native-default peer test. An ignored physical test requires its own run. Preserve unrelated sentinels, packet conservation, exclusions and no unrelated payload retention. |
| Fixtures and schemas | Updated / reviewed | `docs/schema/examples`, the versioned manifest reader, embedded schema parity and `fragcap-profile/tests/schema_conformance.rs` distinguish complete, partial, crash-prefix and legacy bundles from target documents. Validate a summary when present. |
| Candidate certification and historical replay | Reviewed | `scripts/Test-PackageCertification.ps1`, `xtask/src/package_certification.rs` and `integration/windows-package-contract-v1.json` require current exact-game child-environment observations and cleanup. Legacy calibration arguments are for historical replay. The controlled case cannot prove a physical game route. |
| Documentation and site | Updated | `cargo xtask docs check` covers the [topic registry](native-documentation-coverage.v2.json), linter and command examples. `cargo xtask docs build` and `site/tests/production-accessibility.spec.mjs` check production export, internal pages and anchors. |
| Workflows | Reviewed | `.github/workflows/{ci,docs,links,windows-integration,package-certification,published-review-candidate,release}.yml` separate workspace checks, documentation export, scheduled links, native matrices, candidate packaging, replay and publication. |

## Remaining integration work

| Scenario | Current check | Remaining evidence |
| --- | --- | --- |
| Associated launch | The orchestrator tests check warm and cold Steam identity, one dispatch, generation changes and a bounded direct alternate after failure to start the platform. | #610 must cover missing and wrong associations, other supported adapters, publisher handoff, a game already running, successors and unrelated namesakes. Establish exact client acquisition or refusal without a second launch outside the plan. |
| Delayed TLS | The SOCKS loopback fixture supplies the direct owner decision and waits 75 ms after tunnel setup before the first TLS bytes. It checks both TLS legs and two HTTP exchanges. | #613 must derive that immutable decision from the real direct receipt under game and chain scope. Check launcher and unrelated traffic, trust refusal, missing proof, packet history and no-payload behavior. |

Keep #622 open until the final behavior and corresponding tests settle. [#610](https://github.com/h8rt3rmin8r/fragcap/issues/610) owns broader associated-platform dispatch. [#613](https://github.com/h8rt3rmin8r/fragcap/issues/613) owns exact direct-game TLS under both scopes, including delayed traffic. Fragmented prefix coverage and controlled loopback success cannot establish that end-to-end result. Recheck the affected guidance, controlled matrices, package evidence and site on the final behavior. An installed-title observation remains a separate claim tied to exact published bytes.
