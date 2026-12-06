# Feature Specification: S215 Supply-Chain Reassessment

**Feature Branch**: `codex/s215-supply-chain-reassessment`

**Created**: 2026-12-06

**Status**: Draft

**Input**: Owner-approved S215 follow-up to issue #645: reassess the expired critical dependency and generator reviews and finite compatibility/tool exceptions with current evidence, restore the blocking supply-chain gate, and keep issue #640's separate December 15 replacement visible without absorbing it into this slice.

## User Scenarios & Testing

### User Story 1 - Trust a current release gate (Priority: P1)

A maintainer preparing a plugin-lifecycle pull request needs the supply-chain gate to pass only when the current dependency graph has a fresh, specific review record for every critical package and no stale exception is silently accepted.

**Why this priority**: The present gate stops release work on 21 expired records. Replacing those records with unsupported dates would make the green result misleading.

**Independent Test**: Run the governed offline graph and policy gate against the reviewed records, then inject stale dates and mismatched records in controlled copies and verify refusal.

**Acceptance Scenarios**:

1. **Given** the locked current graph and reviewed policy, **when** the maintainer runs the supply-chain gate, **then** every critical review is current and the gate succeeds without a date-only bypass.
2. **Given** an expired or graph-mismatched critical review, **when** the same gate runs, **then** it fails with the exact offending record.

### User Story 2 - Keep exceptions narrow and truthful (Priority: P1)

A maintainer needs each duplicate-line and yanked-tool exception to remain only while its documented upstream condition is still true, with a reviewed reason, owner, finite expiry, and removal condition.

**Why this priority**: Six duplicate compatibility exceptions and one generator-tool exception expired; deleting needed records or extending them without review would misstate the graph.

**Independent Test**: Resolve every exception against the locked governed graph and exact tool dependency closure, then verify the gate rejects an expired, unused, widened, or mismatched record.

**Acceptance Scenarios**:

1. **Given** an exception whose removal condition is met, **when** the policy is reconciled, **then** the exception is removed and the gate still passes.
2. **Given** an exception still needed by the exact current graph, **when** it is reviewed, **then** its corrected rationale, finite expiry, and removal condition are recorded and checked.
3. **Given** an exception for a different tool, version, package, or compatibility line, **when** the gate runs, **then** it refuses that record.

### User Story 3 - Produce dependable release evidence (Priority: P2)

A release maintainer needs current generator tools to produce a complete software bill of materials and third-party notices that match the exact shipped graph, while the unsafe-code review remains current through the pull-request gate.

**Why this priority**: The two generator reviews are stale, the XML writer in one generator remains yanked, and the unsafe-review record expires shortly after this slice begins.

**Independent Test**: Regenerate and validate both release evidence files from the exact release graph, check the current unsafe inventory and its time boundary, and run the full repository gate.

**Acceptance Scenarios**:

1. **Given** the selected reviewed generator versions, **when** release evidence is generated, **then** both files pass the repository's independent content and graph reconciliation.
2. **Given** a stale unsafe review or a changed unsafe graph without matching review evidence, **when** the gate runs, **then** it fails.

### Edge Cases

- A generator upgrade can keep the same yanked transitive package; the exception may not be removed merely because the generator version changed.
- A duplicate package may appear only in optional or platform-specific governed metadata; absence from one selected `cargo tree` is not proof that the exception is unused.
- A newly published advisory or yanked package can make a current dated policy fail; the live advisory gate remains blocking.
- A graph or tool version change requires new exact evidence and must not borrow a review from the prior graph.

## Requirements

### Functional Requirements

- **FR-001**: The project MUST reassess each of the 12 expired critical dependency records against its exact locked version, enabled features, governed graph presence, source and advisory status, compatibility boundary, and current Rust floor before changing its review date or rationale.
- **FR-002**: The project MUST reassess both expired release-generator records against their exact versions, transitive dependency closures, and generated release-evidence outputs before changing their review dates or versions.
- **FR-003**: The project MUST evaluate each of the six expired duplicate-compatibility records against every governed graph and its stated removal condition, removing unneeded records and correcting retained rationales with finite expiries.
- **FR-004**: The project MUST resolve the expired exact yanked-tool exception by a verified generator graph without the yanked dependency or a newly reviewed, narrowly scoped finite disposition for the exact remaining graph; it MUST NOT suppress unrelated yanked packages.
- **FR-005**: The project MUST re-evaluate the current Windows unsafe inventory and graph digest before its existing review expires, recording only the supported scope and retaining a finite expiry.
- **FR-006**: The project MUST keep graph, advisory, yanked, license, ban, source, review-cadence, unsafe-review, and exception gates blocking for the governed product graph; generator-tool graph advisory findings MUST receive a separate exact-invocation assessment and MUST NOT be represented as a clean product or tool audit; tests MUST reject stale and mismatched records.
- **FR-007**: The project MUST produce a traceable review record mapping each changed policy entry to current graph, source, advisory, and compatibility evidence and describe any residual exception honestly.
- **FR-008**: The project MUST preserve the current product runtime behavior and must not absorb issue #640's separate `smoltcp` and `heapless` replacement into this review slice.

### Key Entities

- **Critical review record**: Exact package or generator version, selected features, compatibility boundary, review date, owner, and expected response to a new advisory.
- **Compatibility exception**: Exact duplicate lines, current upstream reason, owner, finite expiry, and observable removal condition.
- **Tool exception**: Exact yanked package and generator version with a reviewed reason and finite lifetime.
- **Unsafe review**: Exact governed Windows graph identity, observed unsafe scope, date, owner, and expiry.

## Success Criteria

### Measurable Outcomes

- **SC-001**: All 21 currently expired critical-review and exception records receive an evidence-backed disposition, with zero expired records left in the current policy and no gate weakened.
- **SC-002**: The unsafe review remains current for the completed pull-request gate and is backed by an exact current-graph comparison rather than a date-only change.
- **SC-003**: The governed offline supply-chain gate and full repository CI gate pass on the final slice head; controlled stale, mismatched, and widened-record tests still fail as designed.
- **SC-004**: The exact release graph produces software-bill-of-materials and notice outputs that pass independent repository validation after any generator change.
- **SC-005**: The final review record names each retained finite exception and its removal condition, and issue #640's separate December 15 expiry remains visible without a claim that this slice repaired it.

## Assumptions

- Issue #645 supplies the 21 expired entries as of 2026-12-05 UTC; the gate itself and the locked graph are authoritative if the inventory changes during implementation.
- Issue #640 owns permanent replacement of the temporary `smoltcp` and `heapless` advisory exceptions and remains a separate release dependency.
- Fragcap S214's generic plugin lifecycle remains on a separate branch and can resume its official pull request after this supply-chain gate passes.
- No public runtime capability, plugin contract, or target-specific behavior is changed by this maintenance slice.

## Clarifications

### Session 2026-12-06

- The accepted scope is the 21 records enumerated by #645 plus the Windows unsafe review that expires on December 8; the nine advisory exceptions owned by #640 remain unchanged.
- A current locked graph and current source/advisory review determine whether each record is removed, corrected, or renewed. A newer generator version is not inherently safer if its locked transitive graph retains the same yanked package.
- The existing review cadence remains a hard gate. A changed review date must identify reviewed evidence, and a retained exception must name one exact condition, finite expiry, owner, and removal condition.
- Repository-controlled tests and release-evidence validation establish this implementation slice; installed-product field testing and unrelated product runtime changes are outside scope.
