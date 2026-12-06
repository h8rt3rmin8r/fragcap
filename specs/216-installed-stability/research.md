# Research: Installed capture stability and evidence

## Dependency and advisory repair

**Decision**: Resolve a maintained `smoltcp` line whose locked dependency graph contains patched `heapless >=0.9.4`; review the exact resolved source, then remove all nine `heapless 0.8` advisory exceptions from `deny.toml` and `supply-chain/policy-v1.json`. Update `xtask/src/supply_chain.rs` rules that currently require those exceptions. Synchronize Rust minimum, toolchain, CI, package, inventory, and policy digests with the final graph.

**Rationale**: The nine narrow exceptions expire on 2026-12-15. Newer `smoltcp` APIs and its Rust floor affect direct-route code and every build surface. A source-only Cargo update or an audit that still expects ignores would leave the repair incomplete.

**Alternatives considered**: Retain or extend exceptions, replace the stack, or move to an intermediate unpatched line. These do not close the dependency issue. A pinned candidate is accepted only after all-features graph and direct-route parity are measured.

## Npcap effective readiness

**Decision**: Probe the packet API under the effective child DLL search context before Capture opens ETW or Npcap, and share the verdict model with Doctor. Test absent driver, present but unloadable API, and loadable API.

**Rationale**: `doctor/probe.rs` currently reasons about WinPcap compatibility using installed DLL locations while the capture backend loads through the actual process search path. Driver presence cannot establish `wpcap` loadability. The failing case must produce a structured pre-effect diagnostic, not a late crash or header-only artifact.

**Alternatives considered**: File existence alone or `doctor` as the only gate. Both miss effective child environment failure. Avoid mutating global PATH or installed files to make a test pass.

## Doctor history and recovery authority

**Decision**: Count healthy terminal history only for presentation and keep authoritative actionable or incomplete inventory independent of the human display cap. Human and JSON reports, exit status, and prelaunch recovery must agree at the 200/201 boundary.

**Rationale**: `doctor/checks.rs` already has a bounded-history test, but a display cap can still be misread as incomplete native inventory. Healthy retained records require no cleanup. Unreadable, uncertain, stale, or capped actionable entries still require an honest failing verdict.

**Alternatives considered**: Increase the cap or hide all history. Neither fixes conflation of display truncation and inventory completeness.

## Basename-only process starts

**Decision**: Keep exact generated path predicates from `commands/target_resolve.rs` and enrich only a plausible ETW candidate with full path and creation time using a short-lived literal `PROCESS_QUERY_LIMITED_INFORMATION` handle. Bind the query to the ETW PID generation before and after; then apply the existing ordered ancestry match. Fail with a named unavailable, stale, wrong-path, or ambiguous reason if proof is insufficient.

**Rationale**: The stored profile can demand an absolute path while ETW supplies only a basename. Relaxing the profile globally would permit wrong same-named processes. Toolhelp and ETW remain low-cost broad observation; the narrow query is performed only for candidates. Constitution P-1 permits limited query rights, and `crates/fragcap-attr/src/platform/toolhelp.rs` already documents that alternative.

**Alternatives considered**: Remove path predicates, accept basename plus parent PID, or reuse `managed_shutdown.rs` ProcessIdentity. The first two weaken identity; the last opens broader rights and retains a handle for a lifecycle that passive Capture does not own. Update the exact process-open lint allowlist and negative tests for this reviewed call site.

## ETW handle ownership

**Decision**: Give the successful `OpenTraceW` handle one RAII owner until thread startup transfers it to the consumer; close on spawn failure. Keep normal drain-before-close and stop/drop idempotence.

**Rationale**: In `etw/consumer.rs`, the current handle is opened before `thread::Builder::spawn`, while closure is inside the spawned thread. If spawn fails, no thread owns the close. An injected failure can prove one close without relying on rare physical thread exhaustion.

**Alternatives considered**: Close only in the `map_err` branch. It may work, but a guard makes early returns and future branches safer; the public contract remains one close, not a particular wrapper type.

## Direct-route candidate timing

**Decision**: Define one effective candidate-decision deadline in a shared facade contract and render that value in the exact Deep Capture authorization plan. Keep `SELECTED_RETIRE_GRACE` separate and state that scheduler/queue delays can exceed the nominal deadline physically.

**Rationale**: `direct_runtime.rs` currently uses `CANDIDATE_WAIT_NS = 40_000_000` while `commands/deep_capture.rs` serializes `candidate_wait_ms: 100`. The separate 100 ms selected-retirement grace plausibly caused the mistaken display, but it is not the candidate deadline.

**Alternatives considered**: Change runtime to 100 ms only to match the plan. That would alter packet behavior without evidence; sharing the existing effective 40 ms value fixes authorization truth.

## Reusable installed field-test window

**Decision**: Maintain a hidden, bounded runner in `scripts/` and build on existing package and Windows integration primitives without replacing their different gates. Verify the installed executable hash/version and default target storage, parse lifecycle JSON from stderr, require a live child at READY, retain source and receipt timestamps, classify all outcomes, and reconcile only owned resources. Ordinary Capture has no automatic packet sink. The runner accepts an optional exact operator-approved `-Out` path for packet readback, otherwise reports zero-sink status. A healthy worker can retry a failed prelaunch fixture within one window.

**Rationale**: Existing hidden primitives and package contracts provide pieces but do not form a complete installed operator workflow. Custom storage used in controlled integration cannot prove default-path behavior. A runner whose readiness is based only on process start or stdout can send an operator into a failed run.

**Alternatives considered**: Continue disposable per-run scripts or treat CI package certification as installed field evidence. Both reproduce setup mistakes and overstate the evidence grade.
