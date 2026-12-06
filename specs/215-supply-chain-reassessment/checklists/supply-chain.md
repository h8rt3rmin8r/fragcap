# Requirements Checklist: S215 Supply-Chain Review

**Purpose**: Test whether the specification states the evidence and failure boundaries clearly enough to implement and review.

**Created**: 2026-12-06

**Feature**: [spec.md](../spec.md)

## Evidence scope

- [x] Does the specification require exact locked package and generator identities, selected features, governed graph views, source, advisories, and the current Rust floor before review renewal?
- [x] Does it distinguish a review-date change backed by new evidence from a date-only bypass?
- [x] Does it require release-evidence output validation if a generator changes?
- [x] Does it define the disposition of every expired record rather than treating one green gate as proof of complete review?

## Exception scope

- [x] Does it require each retained duplicate or yanked-tool exception to have an exact scope, owner, finite expiry, and observable removal condition?
- [x] Does it cover optional or platform-specific metadata so an exception is not removed after checking one runtime tree?
- [x] Does it keep the separate advisory exceptions under #640 in view without silently folding them into this slice?

## Blocking behavior and closeout

- [x] Does the specification retain blocking graph, advisory, source, license, ban, yanked, unsafe, and review-cadence checks?
- [x] Are stale, widened, and mismatched review or exception records negative cases?
- [x] Does it separate repository-controlled gate results from installed-product or future field claims?
- [x] Does the bounded hosted-gate extension name the exact new advisory and yanked-package findings, patched versions, and refusal to add ignores?
- [x] Does it require the yanked package to be removed from the root and all six isolated Rust audit locks, with no unreviewed graph substitution?
- [x] Does it require fresh graph, evidence, local CI, and hosted results after either lock changes instead of reusing the initial PR-head pass?

No unresolved requirements question remains before planning.
