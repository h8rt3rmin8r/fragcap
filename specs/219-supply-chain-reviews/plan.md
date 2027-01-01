# S219 implementation plan

**Branch** `codex/s219-supply-chain-reviews` | **Date** 2027-01-01 | [Specification](spec.md) | [Issue #655](https://github.com/h8rt3rmin8r/fragcap/issues/655)

## Summary

Reproduce the three policy views, review five records due January 5 UTC, and preserve the selected release graph unless an actual finding calls for replacement. Demonstrate and fix the check that can accept a different platform's digest for the Windows assessment.

## Technical context

Rust 1.91 minimum, existing Cargo workspace and JSON policy. Inputs are the all-feature Linux and Windows graphs, Windows CLI release closure, packaged generator locks, upstream advisories and source changes since S215. No new dependencies, schema, network service, user storage or runtime overhead.

## Constitution check

- P-1 through P-5. No capture or routing changes. Preserve the crate boundaries, selected platforms and release artifacts.
- P-6 through P-8. Use existing vocabulary and Rust validators. Keep Markdown paragraphs on one line and maintain the existing changelog layout.
- P-9 through P-11. Distinguish observed source, audit, generated evidence and hosted certification. Keep one gate and report scope and limitations in [review evidence](review-evidence.md).
- Maintain blocking checks under specification sections 24.3 and 25.5. Use the owned test runner. No release or new publication path.

Design review found no constitutional conflict or new architecture. The checklist helper requires a plan file, so the standard setup script supplied its template before the domain checklist ran.

## Project structure and sequence

1. Establish graph identity, prior review baseline and required negative cases. See [research](research.md), [records](data-model.md) and the [gate contract](contracts/review.md).
2. In `xtask/src/supply_chain.rs`, test the inclusive dates and wrong graph with its own correct digest. Require the existing Windows all-feature identity without changing the policy schema.
3. Record the findings and update only the justified entries in `supply-chain/policy-v1.json`. Update `docs/maintainers/supply-chain.md`, `docs/plans/README.md` and `changelog.d`.
4. Follow [quickstart](quickstart.md) for local checks. Require hosted certification and audit on the pushed commit before the owner reviews it.
