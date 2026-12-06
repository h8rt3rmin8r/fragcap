# Data Model: Installed capture stability and evidence

## Dependency qualification

- **Fields**: Exact Cargo package and checksum, parent edge, enabled feature set, Rust minimum, source review identity, graph digest, advisory verdict, exception count, direct-route controlled outcome.
- **Rule**: The final shipped and all-features graphs contain no affected `heapless 0.8` path or nine corresponding exceptions. A changed graph requires fresh digest and exact-source review.
- **State**: `unqualified -> graph-reviewed -> behavior-qualified -> candidate-qualified`; any graph change returns to `unqualified`.

## Packet API readiness

- **Fields**: Installed driver evidence, effective `wpcap` API load result, process search context, diagnostic code, remediation, capture effect count.
- **Rule**: Only effective loadability permits a Capture effect. Doctor and Capture consume the same probe result; filesystem presence alone cannot be `ready`.
- **State**: `absent | installed-unloadable | loadable | indeterminate`. `indeterminate` remains non-ready with a named reason.

## Native inventory and presentation

- **Fields**: Healthy terminal records, actionable records, uncertain records, scan limitations, display count and cap, authoritative readiness and recovery verdict.
- **Rule**: Healthy display truncation does not change inventory readiness. An incomplete scan or actionable/uncertain row cannot be hidden by truncation.
- **State**: `complete-healthy | complete-actionable | incomplete | uncertain`; human and JSON output project the same authoritative state.

## Process candidate identity

- **Fields**: PID, ETW start instant, observed image basename, optional verified full path, queried creation instant, parent generation, declared role and path predicate, evidence fidelity, unmet-predicate reason.
- **Rule**: Path matches only when a candidate-scoped full-path query and stable generation agree with the event. Ordered ancestry is checked after path identity. Same basename never implies exact path.
- **State**: `observed -> candidate -> path-verified -> ancestry-verified -> acquired` or `refused(reason)`; a PID generation change invalidates prior candidate proof.

## ETW trace owner

- **Fields**: Native trace handle, owning startup/consumer state, close result, joined worker state.
- **Rule**: One successful `OpenTraceW` has one and only one `CloseTrace` through spawn failure, stop, or drop. A failed open has no close obligation.
- **State**: `not-open -> guard-owned -> consumer-owned -> closed`; failed spawn transitions `guard-owned -> closed`.

## Direct-route timing contract

- **Fields**: Nominal candidate-decision deadline in milliseconds and nanoseconds, independently named post-close retirement grace, plan value and runtime value.
- **Rule**: Plan and runtime use one effective deadline. The nominal deadline is not a measured physical maximum.

## Installed field-test window

- **Fields**: Installed executable absolute path, version and hash, default native storage root, optional approved report path, run nonce, worker PID and creation time, privilege/time bounds, capture child identity, phase events with source and receipt timestamps, fixture results, artifacts, trace identity, cleanup result, evidence grade.
- **Rule**: READY requires successful fixture gate, parsed stderr `session.armed`, and live capture child. The report distinguishes `fixture`, `startup`, `armed`, `acquired`, `packet`, `loss`, `bundle`, and `cleanup` outcomes. A zero-byte or header-only artifact is not a successful capture. Only exact owned children, traces, and reports may be removed.
- **State**: `prepared -> fixture-qualified -> child-started -> armed -> observing -> readback -> cleaned` or `failed(phase, reason)`; prelaunch failure can return to `prepared` inside a still-healthy bounded worker.

## Relationships

- One exact candidate has one locked dependency qualification, one package identity, and any number of controlled fixture results.
- One installed field-test window can contain multiple bounded prelaunch fixture attempts but at most one active target capture at a time.
- One process acquisition result attaches to a specific PID generation and declared stored-chain role; it cannot be reused for a later generation.
- One ETW trace owner attaches to one successful native trace open; the installed runner records its external trace identity separately from Fragcap's internal watcher handle.
