# Capture Requirement Quality Checklist

**Purpose**: Review S217 admission, loss, and scope requirements before implementation

**Created**: 2026-12-08

**Focus**: Capture completeness and truthful loss reporting

## Requirement Completeness

- [x] CHK001 Are the short-flow duration, acquired-target state, and previously unseen port defined? [Spec FR-001, SC-001]
- [x] CHK002 Are target, unrelated, and unavailable ownership outcomes distinct? [Spec FR-002, User Story 1]
- [x] CHK003 Are scope generations and prefilter coverage limits defined separately from observed packet loss? [Spec FR-004, User Story 3]
- [x] CHK004 Are driver, queue, scope, retention, and sink dispositions all named? [Spec FR-005]

## Requirement Clarity And Consistency

- [x] CHK005 Is the 200-300 ms gate consistent with the shorter unresolved-ownership boundary? [Spec Clarifications, FR-001, SC-001]
- [x] CHK006 Does the spec avoid equating zero measured drops with full prefilter coverage? [Spec User Story 3, SC-005]
- [x] CHK007 Is the measured loss improvement quantified at an equal admitted sequence, repeated runs, and equal memory scope? [Spec FR-006, SC-003]
- [x] CHK008 Are public evidence and separate release authority explicit? [Spec FR-007, Assumptions]

## Scenario And Edge Coverage

- [x] CHK009 Are both the primary short-flow and unrelated-process countercase defined? [Spec User Story 1]
- [x] CHK010 Are overload, sink failure, cancellation, and uncertain ownership addressed? [Spec Edge Cases, User Story 2]
- [x] CHK011 Are IPv4, IPv6, TCP, and UDP cases included without implying one proves the others? [Spec Edge Cases, SC-004]
- [x] CHK012 Can the admission fix and buffer improvement each fail their own independent acceptance? [Spec SC-001, SC-002, SC-003]

## Dependencies And Evidence

- [x] CHK013 Does the spec require an independent witness and a real driver regression beyond a fake source that ignores filters? [Spec User Story 1, SC-001]
- [x] CHK014 Is correction of the architecture-of-record stale-filter claim required? [Spec FR-008, SC-005]
- [x] CHK015 Are cleanup and non-game controlled tests specified without making later private live testing a standing completion gate? [Spec SC-004, Assumptions]
