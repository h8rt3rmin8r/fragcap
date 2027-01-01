# S221 implementation plan

**Branch** `codex/s221-capture-outcomes` | **Date** 2027-01-01 | [Spec](spec.md)

## Summary

Derive an outcome for each question an operator can answer independently. Store the same result in terminal and durable output, and test the claims in user guidance against production behavior.

## Technical context

Rust 1.96 workspace, MSRV 1.91, existing JSON and SQLite contracts, Windows and portable controlled fixtures, CLI and site. No new dependency or driver. Reuse the existing observation window, session and flow identity checks, lifecycle journal and native route evidence. Keep work bounded by retained records. Use no network lookup or additional target access.

## Constitution check

- P-1 through P-5. No new capture, trust, process or routing effects. Retain losses and packet provenance. Preserve versioned readers.
- P-6 through P-8. Update the glossary and checked reference surfaces. Use existing wrappers and house conventions.
- P-9 through P-11. Report evidence at the level proven, respect the authorized game path and separate current source from shipped behavior. No deviation.

## Project structure and sequence

1. Add tests to the facade, CLI and documentation checks before implementation. Use the [outcome contract](contracts/outcomes.md) and [data model](data-model.md).
2. Implement the facade reducer and schema validation in `crates/fragcap/src/deep_capture`. Derive dispatch and game acquisition from actual attempt results in the CLI. Reconcile any late changes through existing publication and terminal boundaries.
3. Integrate `crates/fragcap-cli/src/commands/deep_capture.rs`, `events.rs`, terminal rendering and history. Check controlled and staged sessions.
4. Audit guidance, examples, specification, schemas and gates. Run [verification](quickstart.md). Maintain separate close criteria for #615 and #622 per [research](research.md).
