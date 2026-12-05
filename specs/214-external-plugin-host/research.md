# Research: One-plugin external host lifecycle

## Existing public seams

`fragcap-core::Dissector` in `crates/fragcap-core/src/traits.rs` is provisional and unused; master specification section 8.7 describes in-process Rust extension traits and section 28 defers separate-crate dissectors. Neither is an external package runner. `crates/fragcap-cli/src/cli.rs` and `src/lib.rs` declare and dispatch all commands; `src/paths.rs` resolves canonical current-user storage. Ordinary Capture has live sinks while Deep Capture constructs no external sink. S214 does not need either sink for its first generic plugin, so adding one would enlarge the route and test boundary without benefit.

## Shared contract consumed

Shared local commit `9f955cf0883ea61192a10d4f736c2d87a7c6ee75` defines `contracts/package-v1.md` and the existing v2 event stream. Follow-up `3276c6bc132bba0677a674363d1aa1c872125294` adds the authoritative bounded `preflight --config --package-lock` command. Windows lifecycle repair `dae94d700c31dbdd82fa330a73972d1c254561e3` stops and joins the host stdin reader before interpreter exit; it was required after the S214 installed fixture exposed a `0xC0000005` exit with parent stdin held open. `inspect-package` validates a package without execution; `prepare` emits strict host config and a content lock outside package; `serve --package-lock` rechecks it before the child starts. Host READY exposes `host_session_id`, `plugin_id`, `run_id`, and consumer URL. Its final `host_result` separately exposes session status and cleanup status. A parent writes exact stop JSON to redirected host stdin. The host creates/reuses its access token under the configured output root and never puts token contents in READY.

## Host provisioning

The first supported local setup installs the shared wheel and pinned WebSocket dependency into a separate Python 3.12+ environment. Fragcap receives that environment's absolute interpreter path and invokes `-I -m fragcap_plugins.host`; `inspect-package` proves the module and dependency can load under that interpreter. This is a source-independent local runtime route, not a public all-in-one distribution. A future installer can provision the same contract without changing the CLI's package/runtime ownership rules.

## Existing defect relationships

Public issue #643 concerns ordinary Capture's Npcap DLL pre-effect failure; S214's generic host fixture does not call Capture. Public issue #644 concerns stored-chain acquisition from basename-only ETW starts; S214 selects a plugin by ID and does not claim automatic stored-target binding. Both remain tracked independently and become prerequisites only for a later integration that actually reuses those paths. Existing Deep Capture epic #607 has distinct routing and inspection work and should not absorb this plugin seam.

## Private boundary

No private package, game identity, endpoint, key, binary sample, or capture transcript enters this public repository or its GitHub record. The separate plugin can later implement target-specific acquisition while Fragcap remains the generic CLI and supervision platform.
