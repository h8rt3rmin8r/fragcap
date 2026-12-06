# Feature Specification: Installed capture stability and evidence

**Feature Branch**: `codex/s216-stability`

**Created**: 2026-12-06

**Status**: Exact-head hosted qualification and two review rounds complete; installed-candidate field gate pending

**Input**: Owner-approved S216 combines [#640](https://github.com/h8rt3rmin8r/fragcap/issues/640), [#643](https://github.com/h8rt3rmin8r/fragcap/issues/643), [#632](https://github.com/h8rt3rmin8r/fragcap/issues/632), [#644](https://github.com/h8rt3rmin8r/fragcap/issues/644), [#648](https://github.com/h8rt3rmin8r/fragcap/issues/648), [#633](https://github.com/h8rt3rmin8r/fragcap/issues/633), and [#637](https://github.com/h8rt3rmin8r/fragcap/issues/637) into one release-candidate stability and installed-test slice.

## User Scenarios & Testing

### User Story 1 - Run without expiring dependency exceptions (Priority: P1)

A maintainer builds and audits Fragcap's complete release and all-features graphs without the nine temporary unsoundness exceptions. An operator receives the same scoped direct-route behavior after the dependency replacement.

**Why this priority**: The exceptions expire on 2026-12-15 UTC and cannot remain the foundation of a maintained release.

**Independent Test**: Audit the locked graph with no affected dependency path or exception, then run controlled direct-route TCP, UDP, and IPv6 packet-path cases on the exact candidate.

**Acceptance Scenarios**:

1. **Given** the final locked graph, **when** the complete advisory gate runs, **then** no affected `heapless 0.8` path or nine scoped exceptions remain and all other unsound advisories retain blocking behavior.
2. **Given** the replacement direct-route stack, **when** the controlled TCP, UDP, IPv6, unrelated sentinel, and cleanup cases run, **then** selected and unrelated traffic retain their declared route and packet-accounting outcomes.

### User Story 2 - Receive truthful startup and readiness results (Priority: P1)

An operator can tell whether ordinary Capture can load the packet API before any session effect begins, and healthy retained history does not falsely make Doctor report Deep Capture unready.

**Why this priority**: A startup crash or false readiness failure blocks an installed workflow before target behavior can be measured.

**Independent Test**: Run controlled absent, non-loadable, and loadable packet-API cases; separately test Doctor's 200 and 201 healthy-history boundary and actionable-overflow countercases.

**Acceptance Scenarios**:

1. **Given** a non-loadable packet API, **when** Capture starts, **then** it reports the effective dependency failure and remediation through its structured error channel before any trace, capture, or `session.armed` effect.
2. **Given** a loadable packet API, **when** Capture starts, **then** Doctor and Capture agree on readiness and Capture reaches `session.armed`.
3. **Given** only healthy retained history beyond Doctor's display limit, **when** Doctor reports readiness, **then** it discloses limited display without inventing an omitted count or marking the native inventory failed.
4. **Given** unreadable, uncertain, stale, or capped actionable findings, **when** Doctor reports readiness, **then** the real blocker remains a failure and agrees with the prelaunch recovery gate.

### User Story 3 - Acquire a stored publisher chain from truthful process evidence (Priority: P1)

An operator's passive Capture can acquire an ordered stored launcher, publisher, and final-client chain even when Windows reports an image basename at process start. The result distinguishes verified full-path identity from weaker or unavailable evidence and never accepts a wrong or ambiguous process as exact.

**Why this priority**: The current generated full-path predicate can be impossible to satisfy on a valid basename-only event, yielding a header-only run after a long wait.

**Independent Test**: Replay a basename-only ordered chain through production acquisition and packet retention, with wrong-path, duplicate-image, escaped-ancestry, stale-PID-generation, and unavailable-path countercases.

**Acceptance Scenarios**:

1. **Given** a valid ordered chain and enough independent identity evidence, **when** ETW starts contain only basenames, **then** the final client is acquired with accurate fidelity and target-owned packets are eligible for retention.
2. **Given** missing identity evidence, wrong path, ambiguity, escaped ancestry, or reused PID, **when** a process is considered, **then** Capture does not claim exact acquisition and reports the unmet predicate within a bounded diagnostic.
3. **Given** acquisition never succeeds, **when** the bound expires, **then** the terminal report names failed acquisition and reconciles captured, watching-discarded, retained, and dropped counts.
4. **Given** an opened trace whose consumer thread cannot start, **when** startup fails, **then** the trace handle closes exactly once; normal stop and drop also close exactly once.

### User Story 4 - Repeat an installed field test without rebuilding the harness (Priority: P1)

A maintainer can prepare an installed-product test with one hidden worker, run no-game fixtures, announce READY only after the actual installed CLI arms, and read back a complete, scoped evidence report after the operator exits the target. Failures before launch remain fixture or startup failures and are recoverable within the prepared test window.

**Why this priority**: Repeated disposable runners, focus-stealing prompts, wrong stream parsing, and incomplete cleanup have consumed operator time and undermined field evidence.

**Independent Test**: Run the maintained runner against a relocated installed candidate and controlled fixtures without a real game. Verify the ready gate, timeline, output classification, and exact cleanup in both success and failure cases.

**Acceptance Scenarios**:

1. **Given** a candidate package, **when** preflight runs, **then** it records executable version and hash, effective default/native storage, output ownership, privilege and time bounds, and any approved path exception before target launch.
2. **Given** the installed CLI emits `session.armed` on stderr, **when** the runner waits, **then** it announces READY only while the Capture child remains live and the expected event has been parsed.
3. **Given** a fixture, early child exit, trace cap, delayed application log, delayed process exit, header-only capture, or cleanup failure, **when** the runner closes, **then** each is classified from received-time and source-time evidence without calling it a successful field capture.
4. **Given** a failed fixture or startup attempt before target launch, **when** the worker remains healthy, **then** the operator can retry within the same bounded hidden window without a new interactive setup sequence.
5. **Given** normal or failed completion, **when** cleanup runs, **then** exact owned children, traces, and outputs are reconciled and any residual is reported rather than silently removed.

### User Story 5 - Review a plan that matches actual direct-route timing (Priority: P2)

Before authorizing a Deep Capture session, an operator sees the candidate decision wait actually used by the runtime, with its nominal nature stated accurately.

**Why this priority**: The current plan says 100 ms while runtime uses 40 ms, undermining pre-effect authorization accuracy.

**Independent Test**: Build the plan and runtime decision from one effective value; change that value in a regression fixture and verify plan and runtime move together.

**Acceptance Scenarios**:

1. **Given** an exact direct-route plan, **when** it is displayed or serialized, **then** its candidate wait equals the runtime decision deadline.
2. **Given** a separate post-close retirement grace, **when** plan timing is explained, **then** it is not conflated with the preselection candidate wait or promised as a physical hold maximum.

### Edge Cases

- The selected dependency has a patched `heapless` 0.9 line but an earlier still-affected patch release, or a second all-features parent reintroduces `heapless 0.8`.
- The packet driver is installed while the effective process cannot load its compatibility API; a DLL in another directory must not count as loadable without the exact child environment.
- Doctor's finding limit is reached by healthy rows, actionable rows, or a mixture; scan incompleteness cannot be hidden behind a presentation limitation.
- ETW emits a basename, a verified absolute path, an unavailable path, or a delayed event after a PID generation has ended; ancestry can be ambiguous or escape the declared chain.
- A trace opens successfully but thread creation fails; cleanup itself can fail or encounter uncertain native ownership.
- An installed runner receives lifecycle JSON only on stderr, observes late source-log flush, sees a premature trace cap, or is interrupted after a header-only output.

## Requirements

### Functional Requirements

- **FR-001**: The shipped and all-features dependency graphs MUST exclude the affected `heapless 0.8` path and remove all nine temporary advisory exceptions while continuing to block unsound advisories.
- **FR-002**: The replacement direct-route implementation MUST retain scoped TCP, UDP, and IPv6 route, unrelated-traffic, packet-conservation, and cleanup behavior under controlled native tests.
- **FR-003**: The declared minimum toolchain, dependency inventory, release evidence, and pinned build gates MUST agree with the final dependency graph.
- **FR-004**: Ordinary Capture MUST test effective packet-API loadability before any trace or capture effect and return the normal structured diagnostic when unavailable.
- **FR-005**: Doctor and Capture MUST agree on absent, present-but-unloadable, and loadable packet-API cases without treating driver presence as proof of API availability.
- **FR-006**: Doctor MUST treat omitted healthy history as a nonblocking display limitation while actual incomplete or actionable native inventory remains blocking.
- **FR-007**: Stored-chain profile creation and passive process observation MUST use compatible identity predicates or issue a bounded, named unmet-predicate diagnostic; basename-only ETW events MUST not be silently treated as verified full paths.
- **FR-008**: Passive Capture MUST acquire a valid ordered chain when sufficient path and ancestry evidence exists and MUST refuse false exact acquisition for wrong path, ambiguous image, escaped ancestry, stale PID generation, or unavailable identity.
- **FR-009**: An acquisition timeout MUST remain a failed acquisition and reconcile captured, watching-discarded, retained, and dropped packet counts without presenting a header-only artifact as success.
- **FR-010**: Every successful ETW trace open MUST have one close even if consumer-thread creation fails, with normal stop and drop behavior preserved.
- **FR-011**: The installed field-test runner MUST record exact installed candidate identity, storage contract, owned outputs, privileges, time bounds, and path exceptions before announcing ready.
- **FR-012**: The runner MUST follow the installed CLI's actual lifecycle stream, verify a live armed process, classify fixture/startup/target/output/cleanup states separately, and retain source and receipt timestamps for phase events.
- **FR-013**: The runner MUST use a hidden, noninteractive, bounded worker for controlled retries within one prepared window, reconcile owned processes and native traces, and report residual or uncertain ownership without deleting unrelated evidence.
- **FR-014**: The runner MUST prove its event parsing, port byte order, readiness, trace limits, delayed events, orphan recovery, header-only failure, and cleanup failure using no-game controlled fixtures.
- **FR-015**: The Deep Capture authorization plan MUST derive its direct-route candidate wait from the same effective contract as runtime, distinguish nominal decision deadline from measured physical hold, and have a change-detecting regression.
- **FR-016**: Public fixtures, docs, and repository artifacts MUST contain no private target identity, endpoint, traffic, key, or raw trace.

### Key Entities

- **Dependency graph qualification**: Locked package versions, parent edges, advisory policy, minimum toolchain, and direct-route proof for the exact candidate.
- **Capture readiness**: Installed driver state, effective API loadability, structured startup error, and Doctor's independent native-inventory state.
- **Process identity evidence**: Image basename, verified path when available, process generation, ancestry, and acquisition fidelity.
- **Installed test window**: Exact candidate, hidden worker, fixture results, phase timestamps, trace ownership, artifact readback, and cleanup state.
- **Direct-route timing contract**: One effective candidate decision deadline reflected by plan and runtime, distinct from post-close grace.

## Success Criteria

### Measurable Outcomes

- **SC-001**: All nine temporary exceptions are absent, no affected `heapless 0.8` path remains in the locked shipped or all-features graph, and the complete locked audit passes without broad advisory waivers.
- **SC-002**: Every required TCP, UDP, IPv6, unrelated-sentinel, and cleanup case passes for the exact replacement package with zero unexplained route changes or packet-accounting gaps.
- **SC-003**: All three packet-API fixtures produce matching Doctor and Capture verdicts; unavailable cases create zero capture/trace effects and no `session.armed` event.
- **SC-004**: The 200/201 healthy-history boundary, actionable overflow, and mixed-history cases agree across human and JSON Doctor output, readiness, exit status, and prelaunch recovery behavior.
- **SC-005**: One basename-only ordered-chain fixture acquires the terminal client and retains eligible packets; every wrong-path, ambiguous, escaped, stale-generation, or unavailable-identity countercase refuses false exact acquisition with a named reason.
- **SC-006**: Every ETW open-to-spawn-failure fixture closes exactly one trace handle, and successful start, stop, and drop cases remain single-close with joined worker ownership.
- **SC-007**: The maintained no-game field-test fixture matrix passes, an installed candidate's identity and default target storage are verified, READY requires a live child and parsed stderr arm event, and every fixture reconciles owned residue. Packet-file readback is verified only for a fixture with an exact supplied output path; a no-output Capture run must state that no packet sink or native bundle exists.
- **SC-008**: The direct-route plan and runtime use the same candidate deadline in a change-detecting regression, and the displayed plan does not describe it as a measured physical maximum.
- **SC-009**: The full repository gate, package certification, and generic installed-candidate plugin host smoke test pass on the exact final candidate. No public release or private target live run is required for S216 completion.

## Assumptions

- The owner approved one large S216 work slice with separately testable dependency, readiness, acquisition, installed-harness, and plan-timing lanes. Each lane must pass its own acceptance before integrated candidate qualification.
- A maintained patched dependency line may require raising the declared Rust minimum; the concrete choice belongs in research and must update pinned toolchains and evidence together.
- The operator may need one coordinated Windows Administrator approval for native packet and ETW qualification after the candidate and runner pass no-elevation fixtures. No target launch is part of the public S216 gate.
- A private plugin has already completed local live qualification through the generic external host, but S216 makes no private packet-content or public-release claim.
- Related buffer-loss, short-lived-flow, destination-bypass, and broad documentation-audit issues remain independently scoped; this slice changes their claims only if its controlled evidence directly proves a defect.

## Scope In

- Permanent dependency and advisory repair, effective packet-API preflight, Doctor history-readiness correction, stored-chain acquisition, ETW trace lifetime, direct-route plan-timing agreement, maintained installed field-test harness, and exact candidate qualification.

## Scope Out

- Public release or registry publication, private game or endpoint testing, target-memory access, universal proxy compatibility, new packet-filter admission design, generic buffer-loss optimization, destination-bypass behavior change, and broad public documentation rewrite.

## Done When

- SC-001 through SC-009 pass on the exact final candidate, the Spec-Kit analyze gate has no blocking finding, controlled test outputs are cleaned or exact residuals reported, and the branch is ready for the repository's review and merge workflow.
