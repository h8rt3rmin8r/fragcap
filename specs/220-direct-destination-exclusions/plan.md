# S220 implementation plan

**Branch** `codex/s220-direct-destination-exclusions` | **Date** 2027-01-01 | [Spec](spec.md) | [#634](https://github.com/h8rt3rmin8r/fragcap/issues/634)

## Summary

Connect the authorized S122 policy to exact-client direct admission. Preserve listener, ownership, packet conservation and no-fallback guarantees. Reconcile the finite native event stream with the CLI and route report.

## Technical context

Use the existing Rust 1.96 workspace, Rust 1.91 minimum, Windows direct-route feature, existing JSON journal, CLI and controlled integration matrix. No new dependencies, system settings or persistent state. Keep decisions bounded by the authorized rules and existing candidate and event budgets. Avoid per-packet DNS, payload inspection, whole-flow scans or new queues.

## Constitution check

- P-1 through P-5. Exclude only with existing client and socket proof. Preserve passive Capture, all unrelated traffic, existing evidence limits and cleanup. Count every disposition.
- P-6 through P-8. Use the existing glossary, Rust ownership and project conventions. No additional shell interface.
- P-9 through P-11. Report only observed outcomes with a stated unit and authority. Align the shipped interfaces and master specification, including section 19 constraints.
- No deviation. Use verified test cleanup. Human review remains the merge boundary.

## Project structure and sequence

1. Reproduce the missing handoff in `crates/fragcap/src/deep_capture/routing.rs`. Validate direct inputs at plan and CLI boundaries and use a numeric matcher.
2. Carry the policy to `direct_runtime.rs`. Check the proven original endpoint after ownership revalidation and before selected-packet processing. Reuse the unchanged reinjection path.
3. Extend `route_events.rs` and `route_report.rs` to validate and summarize candidate exclusions separately. Reuse the projection from `crates/fragcap-cli/src/commands/deep_capture.rs` and update CLI events.
4. Extend `integration/direct-route-matrix-v1.json` and the existing staged CLI test. Reconcile help, documentation and the release fragments. Run [verification](quickstart.md).

The checklist prerequisite expects a plan file. The setup script supplied the template before the domain checklist. [Research](research.md), [data](data-model.md) and [contract](contracts/exclusions.md) record the decisions.
