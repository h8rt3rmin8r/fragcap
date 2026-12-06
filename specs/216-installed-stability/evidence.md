# S216 evidence ledger

**Baseline:** `af717365d6c15ae64a37313001246c741088bf7b` on `main`, 2026-12-06. The S216 candidate is `codex/s216-stability`. The baseline carried `smoltcp 0.12`, `heapless 0.8`, Rust 1.89, and nine finite advisory exceptions expiring 2026-12-15 UTC. Candidate evidence below is not release or private-target evidence.

The immutable final candidate revision is the pull request head SHA recorded by hosted CI after publication. A file inside that revision cannot contain its own final commit SHA. Every hosted result must be checked against that PR head before the candidate is called qualified.

## Locked dependency identity

| Item | Exact candidate value |
| --- | --- |
| Direct dependency | `smoltcp 0.14.0`, crates.io checksum `b6f8b28ad56c6e35524a37dd492af5d1a47e31e1a4d175cd12f89c075f01980f` |
| Transitive dependency | `heapless 0.9.4`, crates.io checksum `411fdef4df93751117bd9ef8caa0e7f99c65dafec5bd84313eb8e2fdd75e32f2` |
| Parent chain | `fragcap-cli` -> `fragcap` -> `smoltcp` -> `heapless`; `cargo tree --locked --all-features -i heapless` shows one resolved copy |
| Direct features | `std`, `medium-ip`, `proto-ipv4`, `proto-ipv6`, `socket-tcp`, `socket-udp`; default features disabled in the workspace manifest |
| Resolved heapless feature | `default` through `smoltcp`, confirmed by `cargo tree --locked --all-features -e features -i heapless` |
| Rust floor | Workspace and pinned build consumers use 1.91; `cargo xtask msrv` passed on the candidate |

The selected-path source review covers the IP-medium, TCP, UDP, and bridge APIs used by Fragcap; the locked graph and exact checksum are recorded above. It does not establish behavior of unrelated upstream device adapters. The reviewed graph counts and source boundary are in `docs/maintainers/supply-chain.md` and `supply-chain/policy-v1.json`.

## Requirement and issue map

| Issue | Requirements | Success criteria | Owning proof |
| --- | --- | --- | --- |
| [#640](https://github.com/h8rt3rmin8r/fragcap/issues/640) | FR-001 to FR-003 | SC-001, SC-002 | Locked graph audit, policy negative canary, exact Rust floor, controlled direct-route matrix |
| [#643](https://github.com/h8rt3rmin8r/fragcap/issues/643) | FR-004, FR-005 | SC-003 | Native DLL loader fixture, Doctor/Capture agreement, zero-effect preflight |
| [#632](https://github.com/h8rt3rmin8r/fragcap/issues/632) | FR-006 | SC-004 | Healthy 200/201 and actionable inventory tests, human/JSON/readiness agreement |
| [#644](https://github.com/h8rt3rmin8r/fragcap/issues/644) | FR-007 to FR-009 | SC-005 | Ordered basename-only chain and wrong-path/ancestry/generation countercases |
| [#648](https://github.com/h8rt3rmin8r/fragcap/issues/648) | FR-010 | SC-006 | OpenTrace consumer-spawn failure and normal single-close cases |
| [#637](https://github.com/h8rt3rmin8r/fragcap/issues/637) | FR-011 to FR-014 | SC-007 | Maintained hidden runner, no-game fixture, installed identity/storage check, optional exact output readback, owned cleanup |
| [#633](https://github.com/h8rt3rmin8r/fragcap/issues/633) | FR-015 | SC-008 | Shared plan/runtime candidate deadline and distinct retirement grace regression |
| All seven | FR-016 | SC-009 | Full gate, package certification, generic plugin-host smoke, artifact hygiene and Spec-Kit analysis |

## Evidence classes

| Class | What it can establish | Current state |
| --- | --- | --- |
| Source and controlled fixture | Code behavior against synthetic process, packet, and lifecycle inputs | Local full gate and no-game suites passed before hosted publication; rerun if source changes |
| Exact candidate package | Final ZIP/MSI bytes, dependencies, packaged smoke, and certificate contract | Pending |
| Native Windows | Actual DLL load, ETW handle, and controlled packet route on Windows | Local DLL loader fixture passed; elevated ETW and driver matrix pending hosted CI |
| Installed product | Exact installed executable, default target store, actual arm, output and cleanup in one field run | Pending |
| Public release | Tag, published artifacts, installed end-user behavior | Out of S216 scope |

Ordinary `fragcap capture` has zero packet-file sinks when neither `--out` nor `--sink` is supplied. Its no-output result cannot prove packet readback or default packet output placement. An explicitly approved `--out` proves only that selected output path. The runner must report those cases separately.

## Controlled results recorded during implementation

- The locked Windows Rust 1.91.0 workspace compiled with `smoltcp 0.14.0` and `heapless 0.9.4`; all nine temporary advisory exceptions were removed. The locked cargo-deny audit, 25 supply-chain policy tests, and 63 direct-route source tests passed. Nineteen physical direct-route tests remain ignored because they require a separate package or physical fixture.
- The focused `fragcap-attr` ETW suite passed 150 tests. Session path checks passed 2 focused tests, and 19 CLI orchestrator tests passed. The protected process-rights lint and strict Clippy check passed for that lane.
- A later controlled Windows `etw` fixture drove the production passive `apply_live_event` adapter with a real current-process publisher and a finite hidden child. Basename-only starts acquired the exact ordered chain after query-only path verification, retained one post-acquisition packet, and counted one pre-acquisition discard; a wrong publisher path refused acquisition and retained zero. Its focused test passed 1/1. This exercises process matching and session retention without Npcap, an installed package, or a real game.
- Controlled acquisition-timeout checks passed at two source-level boundaries. The exact-chain session fixture bound only the launcher, offered three packets, observed three watching discards, retained zero, and ended with `AcquisitionTimeout`; its conservation identity held. The offline CLI replay fixture without a process script exited 1, emitted `acquired=false`, `stop_reason=acquisition-timeout`, and zero captured, attributed, dropped, and discard counters in `session.complete`, and retained zero packet blocks if it produced an output file. These do not prove native watch-time capture or an installed candidate's timeout behavior.
- A third, ignored no-game Windows fixture now starts an exact candidate hidden, waits for its native `session.armed` event, sends finite loopback datagrams during the acquisition window, and requires `acquired=false`, `stop_reason=acquisition-timeout`, nonzero observed packets, matching watching-discard accounting, and zero retained pcapng packet blocks. The first unelevated local attempt ended before arming with `live capture requires Administrator`; it proved neither Npcap packet capture nor ETW lifetime. Hosted Windows CI runs the fixture only if a system-loadable Npcap runtime is present, and reports an explicit unqualified skip otherwise. T024 remains open until an elevated native run passes against the exact candidate.
- Doctor's healthy-history and direct-route timing focused tests passed. The complete `cli_doctor` integration test passed 22/22 after its fixtures and ready golden were corrected to use effective DLL loadability.
- A native Windows no-elevation DLL loader fixture passed four cases through the production `LoadLibraryW` and export-check path: an absent top-level file is `Missing`, a malformed present file is `Unloadable`, a loadable system DLL is `Loadable`, and a missing required export is `Unloadable`. Windows error 126 can name either the top-level DLL or one of its dependencies; an inert data-file mapping distinguishes a missing top-level DLL from a present DLL whose dependency cannot load without executing DLL code.
- A separate Windows fixture placed a valid DLL file only beneath an isolated `Npcap` directory and confirmed the process's normal DLL search could not load that name. The production classifier returned `Missing` for that effective-search case without modifying system DLL paths. The probe remains a startup result, not packet-capture proof.
- The controlled packet-API preflight fixture counted downstream live-startup calls: zero for missing API, zero for unloadable API, and one for loadable API. Doctor's paired readiness fixture classified those states as failure, failure, and ready. These are controlled decision and callback counts; the fixture did not count native ETW/device effects or emitted `session.armed` events.
- After the process-chain fixes, the all-feature CLI suite and the full locked workspace test suite passed. Rust 1.91.0 built and ran the CLI suite; the repository-pinned toolchain passed strict all-targets/all-features Clippy. These results preceded final harness integration and are not the final candidate gate.
- The generic synthetic plugin-host smoke passed against the current source-built Windows CLI and an isolated wheel installation of the public shared host: one consumer event and frame, clean stop, stale stop refused, package drift refused, no default bulk archive, and bounded fault cases. Its exact owned test root under `target/` was removed after readback. This does not establish MSI-installed provenance or the default installed Capture journey.

## Final candidate gate

- `cargo xtask ci` passed after the S216 source changes and constitution-required planning and changelog entries. Its format, strict Clippy, full locked workspace tests, lint, dependency, license, supply-chain, static package-certification, wrapper, documentation, specification, conformance, and Windows-integration contract gates passed. Source changes after this result require a rerun.
- `cargo deny --locked --all-features check advisories licenses bans sources` passed with all four categories accepted. Known duplicate-license warnings did not change the exit status. `cargo xtask msrv` passed with Rust 1.91.0; the pinned toolchain passed strict all-targets/all-features Clippy.
- `pwsh -NoLogo -NoProfile -NonInteractive -File scripts/tests/Test-InstalledFieldTest.ps1` passed the maintained no-game runner fixture. `Test-InstalledFieldOrphan.ps1` passed 21 controlled cases and stopped zero real ETW sessions. Both were run outside the restricted sandbox because the fixture owns a hidden local worker and temporary files. Their result proves the controlled script contract, not an elevated native recovery.
- The first PR-head hosted Windows integration stopped in the new field runner before the native matrix because an empty ETW event array did not bind to a mandatory PowerShell parameter. The repair admits empty arrays but reports the fixture as unproven, adds raw/provider/shape/protocol counts, and tests empty TCP/UDP windows. The first hosted run is a failure, not native qualification; the repaired head requires a new hosted result. The same repair replaces every production field-runner `Process.MainModule` and `Process.Path` image lookup with a query-limited Windows image-path call, retaining exact process-generation checks. Its local no-game field and orphan suites passed, while the cross-elevation journey remains pending hosted proof.
- The first PR-head Ubuntu Clippy job also failed because the non-Windows packet-API stub had no callers. The corrected stub is compiled only for a Windows build without the `live` feature; Linux uses neither this Windows probe nor the stub. The first Ubuntu job is a failure, and the corrected head requires a new hosted result.
- The second PR head (`8836923f`) passed Ubuntu CI. Its hosted Windows native-integration field fixture observed eight records from the expected network ETW provider, all with at least six payload properties, but classified zero TCP/UDP records. The parser depended on human-readable task or opcode labels that this runner did not supply. The new classifier accepts only the documented provider send/receive event IDs (TCP 10, 11, 26, 27; UDP 42, 43, 58, 59), retains exact PID and port-tuple proof, and leaves unknown IDs unclassified. A bounded event-ID/version/task/opcode/property-count diagnostic makes a future schema mismatch visible without reporting other applications' addresses or payloads. Synthetic empty-label, misleading-label, wrong-provider, unknown-ID, and short-payload cases and both no-game field suites passed locally. The second hosted run remains a failure; the revised classifier still requires its own hosted Windows result.
- The generic plugin-host smoke passed against the source-built candidate SHA-256 `e6c7613fcc65134938b6e5ff4c1049518741d9ac78948aeebb202a64bcd58f09` with a synthetic host, one body-verified event, exact stop, wrong-stop refusal, complete terminal, and zero bulk archives. The MSI-installed candidate plugin-host smoke, exact package certification, elevated ETW/orphan fixtures, and hosted direct-route matrix remain pending. These cannot be promoted from the local source result.
- Local read-only provenance against the already installed public v0.11.2 returned `msi_registered_path`. That binary is not the S216 candidate and does not satisfy installed-candidate acceptance.

A passing source test never substitutes for an installed field result, and a no-game fixture cannot prove real target acquisition. The final PR head and hosted check URLs own the immutable source, package, native, and installed verdicts.
