# Implementation Plan: Installed capture stability and evidence

**Branch**: `codex/s216-stability` | **Date**: 2026-12-06 | **Spec**: [spec.md](spec.md)

## Summary

Remove the expiring direct-route dependency exceptions and repair misleading installed-capture evidence for Npcap readiness, Doctor history, process acquisition, ETW cleanup, and plan timing. Ship a reusable hidden installed field-test runner, then qualify every lane on one final source, package, and native candidate.

## Technical Context

**Language/Version**: Rust workspace minimum 1.91 after the S216 dependency repair; the slice began at 1.89 and raised every pinned consumer with the selected patched dependency.

**Primary Dependencies**: Existing `smoltcp`, transitive `heapless`, `pcap`, `windows-sys`, Cargo deny, Windows package and integration tools. No new game-specific dependency.

**Storage**: Default current-user Fragcap target paths for installed-product proof. Ordinary Capture has no default packet file or bundle; packet readback requires an exact operator-approved `-Out` path and does not prove default output placement. Bounded owned fixture scratch remains separate.

**Testing**: Locked graph audit; Rust unit and CLI fixtures; direct-route TCP, UDP, IPv6 and unrelated-sentinel matrix; Windows ETW and Npcap fixtures; no-game installed runner matrix; exact package certification and generic plugin-host smoke; full repository gate.

**Target Platform**: Windows 11 x64 for native and installed qualification; portable pure logic on supported CI hosts.

**Project Type**: Rust CLI, libraries, native capture backends, and maintainer integration tooling.

**Performance Goals**: Preserve current nominal direct-route candidate decision deadline of 40 ms unless evidence calls for a separate change. Preserve bounded queues and finite worker windows; this deadline is not a measured physical hold maximum.

**Constraints**: Passive Capture may use only candidate-scoped `PROCESS_QUERY_LIMITED_INFORMATION` to read path identity, with prompt handle close; no target memory, debug, control, or termination rights. Hidden noninteractive workers only. No private target identifiers or traffic in public artifacts.

**Scale/Scope**: Seven issue lanes, one exact-head candidate, one maintained field workflow, bounded no-game matrices. No public release or private game run is a completion prerequisite.

## Constitution Check

*GATE: Passed before research and rechecked after design. No exception requested.*

- **P-1**: Query one passive process candidate's full path using literal query-limited rights. Verify process generation and ancestry, then close the handle. Never use memory, debugger, control, or managed-shutdown rights. Update the historical no-target-handle description truthfully.
- **P-4/P-9**: Driver files, basenames, healthy-history truncation, header-only output, or an armed line from a dead child cannot be promoted to success. Packet and resource conservation stay explicit.
- **P-6**: Source and public docs trace to FR-001 through FR-016. Unrelated buffer, bypass, and private-plugin work remain separate.
- **Supply chain**: The patched graph needs exact source review, policy digest and toolchain updates, nine exception removals, and intact unsound-advisory enforcement.
- **Installed product**: Default target paths, exact binary identity, honest zero-sink status or explicitly approved packet-file readback, and exact owned cleanup govern the candidate gate. Source, package, native, and installed evidence remain distinct.
- **Privacy**: Only synthetic roles and addresses enter repository artifacts. No private target, endpoint, payload, key, or local raw trace.

## Decisions and Rationale

1. **Patched graph first**: Qualify a maintained `smoltcp` line resolving `heapless >=0.9.4`, port direct-route APIs, and update pinned Rust consumers. Delete all nine advisory exceptions and validator expectations in the same change.
2. **One effective Npcap answer**: Share the effective `wpcap` API loadability probe between Doctor and pre-effect Capture. Installed driver or DLL presence alone is insufficient.
3. **Separate display from authority**: Doctor's healthy-history limit is presentational. The native inventory and recovery verdict remain complete or explicitly incomplete, with actionable and uncertain rows blocking.
4. **Enrich one candidate at a time**: Keep generated exact path predicates. For basename-only ETW events, query a candidate's full path under query-limited rights, verify its PID generation before and after, then apply ordered ancestry. Missing or ambiguous identity fails closed. Do not reuse managed shutdown's broader handle.
5. **Own every trace transition**: A single-owner `OpenTraceW` handle guard moves into the consumer only after thread spawn succeeds. Spawn failure closes it; normal stop/drop close once after draining.
6. **One wait contract**: Derive the displayed candidate deadline from runtime's effective 40 ms value and test that changing it changes both. Keep the independent 100 ms selected retirement grace distinct.
7. **Maintained installed runner**: Extend hidden package and Windows integration primitives into a complete operator-ready workflow. READY requires parsed stderr `session.armed` and a live child; record phase source/receipt times, binary identity, optional approved output readback, and exact cleanup. No-output Capture has no packet sink.

## Project Structure

### Documentation

```text
specs/216-installed-stability/{spec,plan,research,data-model,quickstart,tasks}.md
specs/216-installed-stability/contracts/{readiness-and-identity,installed-field-test}.md
specs/216-installed-stability/checklists/{requirements,control-boundary}.md
docs/fragcap-specification.md
docs/maintainers/package-certification.md
changelog.d/
AGENTS.md
```

### Source Code

```text
Cargo.toml; Cargo.lock; rust-toolchain.toml; deny.toml
supply-chain/policy-v1.json; xtask/src/{supply_chain,lint,package_certification,windows_integration}.rs
integration/; crates/fragcap/src/deep_capture/direct_*.rs
crates/fragcap-cli/src/commands/{capture,deep_capture,target_resolve}.rs
crates/fragcap-cli/src/doctor/{probe,checks,residue,mod}.rs
crates/fragcap-cli/src/assemble.rs; crates/fragcap-cli/tests/
crates/fragcap-attr/src/etw/{consumer,watcher,record}.rs
crates/fragcap-attr/src/platform/
```

**Structure Decision**: Use existing CLI, attribution, facade, xtask, and integration boundaries. A passive candidate-only path probe belongs in attribution, not managed shutdown. The maintainer runner belongs in integration tooling, not the shipped CLI.

## Verification Sequence

1. Run Spec-Kit analyze with every FR and SC mapped to tasks and no critical or high finding.
2. Qualify the patched locked graph and direct-route TCP, UDP, IPv6, unrelated-sentinel, conservation, and cleanup cases.
3. Run absent/unloadable/loadable Npcap fixtures; Doctor 200/201 and actionable inventory cases; basename-only ordered-chain and negative identity cases; ETW injected spawn failure; candidate-wait change test.
4. Run the complete no-game field-runner matrix, then exact package certification and generic installed plugin-host smoke. Finish all non-elevated preparation before any one coordinated native approval window.
5. Run `cargo fmt --all -- --check`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test --all --locked`, and `cargo xtask ci`. Inspect exact outputs and owned cleanup, with evidence grades labeled separately.

## Completion Boundary

S216 completes when SC-001 through SC-009 pass on the same final candidate, the Spec-Kit analyze gate is clear, and PR checks and permitted reviews are satisfied. The owner performs final merge. Public release and private target live testing remain separate later steps.
