# S219 supply-chain reviews

**Branch** `codex/s219-supply-chain-reviews`

**Date** 2027-01-01

**Source** [Issue #655](https://github.com/h8rt3rmin8r/fragcap/issues/655), master specification sections 24.3 and 25.5

## User scenarios and testing

### User story 1 - Review the release dependencies (P1)

A maintainer needs to decide whether to keep the three TLS-related dependencies before their January 5 UTC deadline. These decisions affect every release build.

**Independent test** Compare each selected package with its published source and advisory history, then evaluate the review on both sides of its deadline.

1. Given the locked graphs, when a maintainer checks each dependency, then the recorded decision identifies the version, checksum, enabled features, platform behavior, compatibility and advisory disposition.
2. Given a stale or future review, when the gate runs, then it rejects that record even if the package is unchanged.

### User story 2 - Account for Windows unsafe code (P1)

A reviewer needs to know what changed since the previous Windows assessment before accepting another period of coverage.

**Independent test** Compare the source changes and selected dependencies against the measured Windows graph. Substitute an unrelated graph digest or expired review and require rejection.

1. Given changed unsafe sites, when a reviewer reads the assessment, then each changed boundary has a stated owner, lifetime or bounds argument and remaining limitation.
2. Given unchanged package counts, when a graph identity changes, then counts alone cannot authorize renewal.

### User story 3 - Decide the generator exception (P1)

A release engineer needs to know whether an official generator upgrade would eliminate the yanked XML package, and exactly what a retained exception allows.

**Independent test** Compare packaged generator locks, check the registry and advisory records, then exercise the exact exception and an expired or mismatched version.

1. Given an eligible replacement, when the affected package disappears, then remove the exception and requalify the changed tool and outputs.
2. Given no such replacement, when the existing tool is retained, then bound the exception to the exact generator, package, rule, owner, expiry and removal condition. Separate any other tool findings from the product audit.

## Edge cases

Missing source or advisory data leaves a decision unverified. A withdrawn advisory does not reverse a registry yank. Optional features can appear in an all-feature inventory without entering the Windows binary. Dates use UTC and remain valid through the last named day.

## Requirements

- FR-001. Review the locked `ring`, `tokio-rustls` and `rustls-native-certs` records against source, versions, checksums, resolved features, compiler floor, advisories and available alternatives.
- FR-002. Bind the Windows assessment to the reproduced all-feature digest and review the selected release paths and first-party changes since the previous assessment.
- FR-003. Recheck the removal condition of `S130-TOOL-001` against official packaged locks. Record other tool findings independently.
- FR-004. Preserve the 30-day review window, exact policy checks, zero advisory ignores and blocking audits. Keep unrelated reviews and graph identities unchanged unless the evidence requires a dependency change.
- FR-005. Verify the date boundary and mismatched identities, the full local gate and hosted audit and package certification. Leave the merge to the owner.

## Success criteria

- SC-001. Five dated decisions have reproducible evidence, with all three measured graphs reconciled and no missing advisory lookup reported as clean.
- SC-002. The five records are valid on January 6 UTC. Stale, future or misbound records are rejected in focused checks.
- SC-003. All applicable checks pass on the proposed revision. No release, installed-product claim or runtime change is required.

## Assumptions

The existing maintenance procedure applies. A newer version alone does not compel an upgrade. Separate work on product features and sibling repositories is outside S219.

## Clarifications

### Session 2027-01-01

- Which digest controls the unsafe review? Only the Windows all-feature view is valid, even if another view supplies a correct digest for itself.
- What sets the renewal date? Use the actual UTC assessment date, with January 31 inclusive for the two finite records if retained. Preserve the exception's original creation date.
- Does a tool finding change the product audit? Keep the shipped graph and generator locks separate. Check the affected use on the repository invocation and preserve all failing checks.
