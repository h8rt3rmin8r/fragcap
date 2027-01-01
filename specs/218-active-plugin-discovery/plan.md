# S218 implementation plan

**Branch** `codex/s218-active-plugin-discovery` | [Requirements](spec.md) | 2026-12-31

## Summary

Extend S214 with an independent, per-user session listing. The run supervisor publishes after host validation and before flushing the existing startup announcement. A subscriber can come and go independently. [Design decisions](research.md), [data model](data-model.md), [contract](contracts/discovery.md) and [checks](quickstart.md) describe the boundary.

## Technical context

Windows Rust CLI, pinned workspace toolchain and existing filesystem, ring, Windows and serde_json dependencies. Python 3.12+ with the existing WebSocket package for the example and installed synthetic fixture. One bounded descriptor and one owner-held witness per active plugin. No new service or per-packet work.

## Constitution check

P-1 through P-5: local files only, no target access, core change, attribution, packet sink or silent cleanup failure. P-6 through P-8: document vocabulary, keep publication in Rust, keep the example a consumer and run house checks. P-9 through P-11: require authoritative host identity, preserve single CLI ownership and distinguish current source, controlled verification and releases. Recheck after design: no new dependency, exception or change to packet or trust behavior.

## Project structure and order

1. Under `crates/fragcap-cli/src/commands/plugin_runtime.rs`, reuse the installed plugin's existing exclusive control claim, ACL helpers and loopback validation. Add a private child module `plugin_runtime/discovery.rs` with ownership-bound publication, cleanup, recovery and tests.
2. In parallel, extend `crates/fragcap-cli/tests/cli_plugins_installed.py` and add `examples/plugin_discovery.py` for independent attachment, change watches and failure tests. Exercise the real installed host wheel with a synthetic plugin.
3. Update specification, glossary, slice ordering, changelog and verification. Run local gates in the foreground before local commit.

## Complexity tracking

The new generation lock is separate from the reusable control lock. The latter could make an earlier generation appear live during startup. Only the CLI mutates discovery. No new process query or background thread is needed.

## Verification prerequisite

The first local CI run stopped on two expired, 30-day reviews. T012 records a separate maintenance review of the existing TLS library and audit tool. Keep it separate from discovery, with no policy exemption, dependency update or workflow change. Recheck the three graph fingerprints and the exact minimum compiler. Reanalysis ties this step solely to T011 and preserves FR-001 through FR-005 and SC-001 through SC-003. The constitution still requires the same offline and hosted gates.
