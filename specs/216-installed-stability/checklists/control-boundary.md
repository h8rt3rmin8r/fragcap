# Control Boundary Checklist: Installed capture stability and evidence

**Purpose**: Test whether the S216 requirements define identity, readiness, lifecycle, and evidence outcomes clearly enough to implement and verify.
**Created**: 2026-12-06
**Feature**: [spec.md](../spec.md)

## Identity and process authority

- [x] CHK001 [Completeness] Do the requirements distinguish a basename-only ETW observation from a verified full path and name the evidence needed for exact acquisition? [FR-007, FR-008]
- [x] CHK002 [Clarity] Do the requirements define wrong-path, ambiguous, stale-PID, escaped-ancestry, and unavailable-identity outcomes without allowing inferred exact ownership? [FR-008, SC-005]
- [x] CHK003 [Consistency] Is the required path enrichment compatible with the constitution's query-only process rights and no target memory access? [FR-008, Scope Out]
- [x] CHK004 [Completeness] Is failed acquisition required to preserve packet accounting and a terminal reason instead of a header-only success claim? [FR-009]

## Native readiness and lifetime

- [x] CHK005 [Clarity] Is effective packet-API loadability distinguished from installed driver presence and from a DLL loadable only under a different child environment? [FR-004, FR-005]
- [x] CHK006 [Completeness] Do startup requirements define the no-effect failure boundary before trace, capture, and armed lifecycle events? [FR-004, SC-003]
- [x] CHK007 [Consistency] Are healthy-history display limits separated from actionable or incomplete native inventory in both readiness and prelaunch recovery? [FR-006, SC-004]
- [x] CHK008 [Measurability] Is every successful ETW trace open paired with exactly one close under spawn failure, normal stop, and drop? [FR-010, SC-006]

## Dependency and timing truth

- [x] CHK009 [Completeness] Do the requirements cover the complete locked graph, the nine exceptions, retained advisory enforcement, and direct-route behavior after migration? [FR-001, FR-002, SC-001, SC-002]
- [x] CHK010 [Clarity] Is the direct-route candidate deadline distinguished from the post-close grace and from a measured physical maximum? [FR-015, SC-008]
- [x] CHK011 [Consistency] Are toolchain, dependency inventory, and release evidence required to match the final graph rather than an interim candidate? [FR-003, SC-009]

## Installed field evidence

- [x] CHK012 [Completeness] Does the runner record the installed candidate, default storage, owned outputs, privilege bounds, timing, and approved exceptions before READY? [FR-011]
- [x] CHK013 [Clarity] Does READY require both a parsed stderr lifecycle event and a still-running installed CLI? [FR-012, US4]
- [x] CHK014 [Coverage] Are fixture, startup, target, trace-cap, output, and cleanup outcomes independently classified with source and receipt times? [FR-012, FR-014]
- [x] CHK015 [Measurability] Is retry inside one hidden bounded worker and exact owned-residue reconciliation stated as an observable contract? [FR-013, SC-007]
- [x] CHK016 [Privacy] Are public fixture and evidence exclusions explicit for private targets, endpoints, traffic, keys, and raw traces? [FR-016]

## Notes

- These checks assess requirement quality. Runtime outcomes are proven by the tasks and exact-candidate gate.
