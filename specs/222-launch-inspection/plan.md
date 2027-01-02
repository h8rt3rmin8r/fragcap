# S222 implementation plan

2027-01-01 | [Spec](spec.md) | [Tasks](tasks.md)

## Summary

Resolve the existing launch method once for review and revalidate it before effects. Bind actual method to history. Keep the original game socket eligible when the user also selects launcher traffic. Run the same controlled cases through current guidance and reporting.

## Technical context and structure

Rust workspace on Windows with portable decision tests. No dependency, store schema or public launch command addition planned. The CLI assembles authorization in `commands/deep_capture.rs`, verifies association in `commands/{target_resolve,capture}.rs` and dispatches through `orchestrator.rs`. The facade owns managed paths and the observation ledger under `fragcap/src/deep_capture`. The native proxy consumes an immutable per-connection decision. Retain existing finite timeouts, flow limits and separate accounting. See [research](research.md), [model](data-model.md), [contract](contracts/launch-and-flow.md) and [quickstart](quickstart.md).

## Constitution check

Before and after design, P-1 permits the existing scoped identity query without instrumentation or new process rights. No warm termination. P-2/P-3 keep system queries outside core and packet ownership independent. P-4/P-5/P-9 preserve counted omissions, compatibility and unknown evidence. P-6 through P-8 use current terms, thin CLI composition and repository conventions. P-10 retains shared stored targets. P-11 identifies new behavior as unreleased. No exception required.

## Delivery

Run controlled regressions before corrections. Launch and inspection can proceed independently after the identity contract, then documentation and integration use the resulting behavior. Run `cargo xtask ci`, site checks and Windows hosted gates before owner merge review. No game launch, release or expanded platform integration.
