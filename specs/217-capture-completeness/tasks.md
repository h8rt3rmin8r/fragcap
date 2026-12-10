# Tasks: Capture completeness and truthful loss

**Input**: [spec.md](spec.md), [plan.md](plan.md), [research.md](research.md), [data-model.md](data-model.md), and [contracts](contracts/).

**Tests**: Required by S217 success criteria. Add a failing admission and buffer regression before changing their paths.

## Phase 1: Setup

**Purpose**: Freeze source and define separate evidence for the two defects.

- [x] T001 Record exact S217 baseline revision, #638's inferred prefilter cause, #620's observed managed Deep Capture buffer drops, source/native/package distinction, and exact test ownership in `specs/217-capture-completeness/evidence.md`.
- [x] T002 Map FR-001 through FR-008 and SC-001 through SC-005 to tests and #638/#620 in `specs/217-capture-completeness/evidence.md`.

## Phase 2: Foundational

**Purpose**: Make a driver-filter exclusion and a queue eviction independently observable before optimizing either.

- [x] T003 [P] Add a test source in `crates/fragcap-capture/tests/` that compiles actual BPF and filters synthetic frames before `next_packet`, with an independent sent-frame ledger.
- [x] T004 [P] Add a fixed admitted-sequence managed Deep Capture burst fixture with an exact process-scope sentinel and queue/gate/attribution/sink-stage baseline measurements in `crates/fragcap/tests/s217_managed_burst.rs`; separately test its terminal bundle manifest against loss and artifacts in the CLI suite.
- [x] T005 Record the red baseline for the short-flow and managed 511-slot burst cases in `specs/217-capture-completeness/evidence.md` without claiming the historic field filter expression was observed.

## Phase 3: User Story 1 - Retain short target connections (P1)

**Goal**: Admit and prove 200-300 ms fresh-port target flows after acquisition without assigning unrelated output to the target.

**Independent Test**: A filter-enforcing fixture and a Windows/Npcap independent witness both show target parity and zero unrelated target-attributed packets.

- [x] T006 [P] [US1] Add failing fresh-port idle and saturated 200 ms cooldown, known-port, unrelated-process, IPv4/IPv6, TCP/UDP, unresolved-owner, and non-target-mode countercases in `crates/fragcap-capture/tests/` and `crates/fragcap/src/session.rs`.
- [x] T007 [US1] Opt ordinary exact-target Capture into truthful broad IP admission generations while preserving other Capture modes and Deep Capture route selection in `crates/fragcap-core/src/filter.rs` and `crates/fragcap-core/src/pipeline/mod.rs`.
- [x] T008 [US1] Add an opt-in finite ordinary target-scope unresolved-flow retry and timely owner refresh, including an already-consumed 200 ms cooldown, in `crates/fragcap/src/session.rs`, `crates/fragcap-attr/src/socket.rs`, and `crates/fragcap-core/src/pipeline/mod.rs`. Native packet-owner acceptance remains open under T010.
- [x] T009 [US1] Preserve exact target, proven unrelated, ambiguous, expired, and unresolved ownership outcomes through ordinary and managed target-scoped packet output in `crates/fragcap/src/session.rs` and `crates/fragcap-core/src/pipeline/mod.rs`. After bounded in-window resolution, admit observed owner-unresolved packets as unattributed without target role; do not broaden managed route selection or application inspection, and preserve counted sink loss.
- [x] T023 [US1] Add bounded, TCP-only connection-epoch attribution in `crates/fragcap-core/src/{packet,flow,attribution}.rs` and the pipeline: observe a payload-free initial SYN, bind exact opening-sender socket/process-generation proof from a packet sent by that side, inherit only through consistent later same-side frames, and revoke it on new SYN, same-socket owner conflict, incompatible continuity, completed close, or expiry. Use parsed packet metadata and finite state; cover no SYN, SYN carrying application data (TCP Fast Open), no proof, loopback orientation, peer-side non-inheritance, retransmission/reordering, half-close, RST, tuple reuse, conflict, expiry, earlier packets requiring their own proof, later still-deferred versus already-emitted packets, and unchanged UDP behavior. Add FR-009 and its countercases to `evidence.md`; do not mark native acceptance complete.
- [x] T024 [US1] Serialize inherited TCP owner with distinct `connection-origin` fidelity in pcapng and JSON Lines, preserve `live`, `retained`, `direct-route`, and `none` semantics, and add exact output roundtrips. Do not assert an operating-system PID observation on each inherited packet or grant Deep Capture route authority from this output-only inference.
- [x] T010 [US1] Build and arm an S217 independent broad-filter raw Npcap packet witness plus ETW exact-PID/process-generation/tuple witness, then run both idle and saturated-cooldown 200-300 ms native short-flow cases against Fragcap output. Require available zero driver-drop reports from both handles, a longer-lived control, unrelated sentinels, raw observed payload-free TCP SYN/close continuity, same-epoch origin proof, `connection-origin` fidelity on inherited frames, exact packet-marker readback in both output formats, and verified cleanup in `specs/217-capture-completeness/evidence.md`. Preserve a bounded native diagnostic package that correlates raw SYN/sequence, exact process generation/tuple, and product packet identity/fidelity with explicit omissions; do not demand a separate OS PID tag on every close frame or a new product hot-path event. S216's ETW metadata alone is insufficient.

## Phase 4: User Story 2 - Sustain a controlled packet load (P1)

**Goal**: Explain and reduce bounded queue evictions without hiding driver or sink loss.

**Independent Test**: Three identical admitted-sequence pairs each cut evictions by at least half, while overload remains finite and accurately partial.

- [x] T011 [P] [US2] Add failing three-pair managed Deep Capture gate-and-pipeline burst in `crates/fragcap/tests/s217_managed_burst.rs`, plus multi-eviction, oversized-item, deferred-lane budget, separate in-flight/output/shipped-sink bounds, sink-failure, and cancellation tests in core; put manifest-completeness tests in the CLI suite.
- [x] T012 [P] [US2] Add source-stat success and failure contract tests in `crates/fragcap-capture/src/live/mod.rs` and `crates/fragcap-core/src/stats.rs`, proving existing `PacketSource::stats` implementers still compile and measured zero remains distinct from unavailable.
- [x] T013 [US2] Identify the saturated stage in the controlled managed fixture; if its external sink is deliberately held, classify that fixed backpressure and correct product-side burst absorption in `crates/fragcap-core/src/pipeline/` with a byte-bounded, hard-count-bounded drop-oldest queue and exact multi-eviction accounting. Preserve the 48 MiB combined queue-plus-deferred payload ceiling and separate finite per-source, output, and sink bounds. Do not infer the historical live bottleneck.
- [x] T014 [US2] Record queue high-water, eviction intervals, dequeue age, and sampled output-stage time through crate-private queue metrics mirrored by additive existing `LiveStats` methods, without per-packet log spam or new public `CaptureStats`/pipeline-report fields.
- [x] T015 [US2] Add defaulted `PacketSource::stats_result()` and an Npcap override, retain the public legacy method and `SourceStats` and `CaptureStats` struct shapes, identify unavailable selected interfaces by missing measured rows against the declared inventory, and encode JSON omitted aggregate driver numbers plus explicit status and pcapng omitted per-interface ISB numeric options with an availability comment. Qualify exact emitted shapes and per-sink conservation in `crates/fragcap-core/src/{stats,traits}.rs`, `crates/fragcap-capture/src/live/mod.rs`, and `crates/fragcap-sink/src/{json,pcapng}/mod.rs`.
- [x] T016 [US2] Run a candidate managed Deep Capture native load with exact process sentinels and manifest readback, plus three frozen managed gate-and-pipeline pairs. Separately run ordinary Capture with target and unrelated load under broad admission. Record measured stages, counters, observed rate, managed partial or complete outcome, overload observation or its absence, bounds, and cleanup in `specs/217-capture-completeness/evidence.md`.

## Phase 5: User Story 3 - Trust the completeness report (P1)

**Goal**: Make effective admission and measured versus unavailable loss clear to operators.

**Independent Test**: JSON and human results distinguish admitted scope, unknown prefilter coverage, driver-stat unavailability, queue evictions, and per-sink results.

- [x] T017 [P] [US3] Add exact CLI event, pcapng, JSON Lines, managed packet-artifact, and final-result regressions for admission generations, source-stat unavailable versus measured zero, partial/complete managed manifest, and owner-directed `scope_unresolved_admitted` scope uncertainty. Prove the count is before fan-out, retained packet records use `attr=none`, sink loss remains separate, and proven unrelated packets and unproven Deep Capture routes remain excluded.
- [x] T018 [US3] Replace misleading endpoint-count `filter.narrowed` narration with effective admission state and measured performance summary in `crates/fragcap-cli/src/orchestrator.rs`, `crates/fragcap-cli/src/events.rs`, and `crates/fragcap-cli/src/live_status/mod.rs`.
- [x] T019 [US3] Update `docs/fragcap-specification.md` sections 6.2, 11.2-11.3, 12.2-12.4, 28, 29, and success criteria plus `docs/plans/README.md` and a `changelog.d/` fragment. Preserve v0.11.2 shipped-state truth under its current Applies-To field while labeling S217 changes unreleased until a later release.
- [x] T020 [US3] Reconcile pcapng, JSON Lines, CLI event, managed manifest, and both native witness outputs against [the admission contract](contracts/admission-and-loss.md) in `crates/fragcap-sink/src/{json,pcapng}/mod.rs` and `specs/217-capture-completeness/evidence.md`; assert queue admission is transient, only terminal dispositions enter conservation, and inherited TCP origin remains distinct from live socket evidence.

## Phase 6: Integrated gate and closeout

**Purpose**: Establish one final exact-source acceptance and no test residue.

- [x] T021 Run format, strict all-target/all-feature Clippy, locked workspace tests, `cargo xtask ci`, and controlled Windows/Npcap short-flow and both native load gates on the final source; record exact commands and results by source, hosted, native, and installed grade in `specs/217-capture-completeness/evidence.md`.
- [x] T022 Reconcile every FR/SC and both issue outcomes, inspect changed files for private identifiers and encoding defects, verify exact test-owned cleanup, and rerun Spec-Kit analyze on `specs/217-capture-completeness/`.

## Dependencies And Execution Order

- T001-T005 establish the source and red-test baseline. US1 and US2 can then proceed in parallel because their initial edits occupy different crates; shared pipeline integration is serialized.
- US3 follows the effective US1 admission and US2 loss contracts but its tests may be written in parallel. The integrated gate uses one final exact source and invalidates earlier results after any behavior change.
- Newly discovered T023 and T024 precede T010's native short-flow acceptance and T020's artifact reconciliation; checked T008/T009/T017 are earlier work, not proof of the new connection-origin path. Attempt 23 passed the final source-candidate native gate with independent witnesses; installed-product and public-release claims remain separate.
- No public tag, installed game test, or future operator observation is an S217 issue-completion prerequisite.

## Parallel Example

- After T005, one agent can write US1 BPF/ownership regressions while another writes US2 queue and statistics regressions. A third can audit the master-spec contradictions without editing shared code.
- Serialize changes to `crates/fragcap-core/src/pipeline/mod.rs`, final artifact generation, and the full repository gate.

## Implementation Strategy

1. Prove the actual prefilter omission and queue overflow independently before modifying either path.
2. Deliver US1's short-flow regression and US2's measured burst improvement as separately failing and passing cases.
3. Integrate US3's truthful report and architecture correction, then qualify native behavior and the complete repository gate.
