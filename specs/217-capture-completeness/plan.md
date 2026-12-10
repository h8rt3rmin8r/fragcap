# Implementation Plan: Capture completeness and truthful loss

**Branch**: `codex/s217-capture-completeness` | **Date**: 2026-12-08 | **Spec**: [spec.md](spec.md)

## Summary

Repair the passive packet path so a new short target connection is not hidden by a stale endpoint-only driver filter, then measure and reduce the managed queue evictions reported by #620. The same slice corrects loss availability, scope narration, and the master specification so a successful run never equates zero observed drops with proven complete target coverage.

## Technical Context

**Language/Version**: Rust 1.91 minimum in the current workspace.

**Primary Dependencies**: Existing `pcap` 2.4.0, `windows-sys`, Npcap at native test time, socket-table attribution and ETW process evidence. Add no runtime dependency unless evidence requires one.

**Storage**: Existing pcapng and JSON Lines outputs. Controlled tests own exact temporary roots and verify cleanup; installed-product defaults remain separate.

**Testing**: Pure filter/gate/buffer tests, actual BPF evaluation on synthetic frames, fixed admitted-source managed Deep Capture load pairs, per-sink and manifest conservation, a Windows/Npcap short-flow test with separate raw packet and ETW process witnesses, ordinary Capture background-load and managed Deep Capture native load checks, and the full repository CI gate.

**Target Platform**: Windows x64 for native capture. Platform-neutral admission policy, buffer, and accounting tests run on hosted Linux and Windows.

**Project Type**: Rust CLI and capture, attribution, pipeline, and sink libraries.

**Performance Goals**: Each of three identical managed Deep Capture admitted-sequence burst pairs has at most half the baseline queue evictions; controlled 200-300 ms target flows retain their witnessed packets under available zero driver-drop reports, including when the unseen-endpoint refresh cooldown is occupied. Bounded TCP connection-origin state adds no packet-copy queue. The current candidate adds a sender-oriented socket-table lookup and a bounded raw-header parse for each broad-admitted TCP packet; their cost is unmeasured and must pass the existing load gate before closeout. Ordinary Capture broad admission retains target sentinels under concurrent unrelated traffic below a measured sustainable rate and reports overload honestly.

**Constraints**: Retained payload across the managed shared queue and deferred lane stays at or below 48 MiB at the default 65,535-byte snap length. Broad ordinary target Capture has a separate 4,096-packet and 64 MiB queue bound because it admits unrelated traffic before userspace scope. Per-source in-flight packets, output work, and shipped sink-owned copies have separately documented finite bounds; external sinks own their own memory limits. The 48 MiB value is not a whole-process memory cap. Keep a hard pending packet-count limit, finite pending interval, passive Capture, no target memory or packet redirection, no unrelated target-attributed output, and exact cleanup.

**Scale/Scope**: Two high-priority issues in one packet path. Release preparation is permitted; push, tag, release publication, and private-title compatibility are outside this kickoff's authorization.

## Constitution Check

*GATE: Initial design check and owner-directed target-scope recheck passed; no exception is requested.*

- **P-1**: Ordinary Capture remains passive and reads no target memory. Broader packet admission applies only to the ordinary exact-target capture path on selected interfaces; it does not change Deep Capture route selection. Unrelated payload never enters target-attributed output.
- **P-2/P-3**: Pure filter, queue, and TCP connection-epoch decisions remain in core. Npcap compilation and driver observations stay in capture. Process ownership remains an attribution decision; the capture source does not assign it.
- **P-4/P-9**: A packet excluded before driver delivery is not counted as a captured or dropped packet. A driver-delivered packet still lacking ownership after bounded resolution is admitted to target-scoped packet fan-out and marked unattributed when it is within operator-selected direction and volume limits, including in the managed packet artifact; those limits keep counted refusal reasons, and counted buffer or sink failure can still prevent final file retention. Eligible cross-process socket-table matches remain unresolved instead of using an arbitrary PID or newer row as ownership proof. An observed TCP epoch with exact opening-sender process-generation proof may carry that sender's origin to later continuous same-side packets with distinct `connection-origin` fidelity; peer-side packets remain independent. This is not a fresh OS PID observation on each frame. Without that proof, no target attribution or Deep Capture route authority is granted. Proven unrelated owners are excluded. Coverage state and unavailable driver counters remain separate from measured zero. Each observed packet and sink attempt receives a reconciled disposition. This owner-directed correction resolves the older S064/P-4 conflict without amending the constitution.
- **P-6**: Update specification sections 6.2, 11.1-11.4, 12.2-12.4, 28, and the relevant success claim where field evidence invalidated the old short-flow assumption.
- **P-11**: The master specification currently applies to public v0.11.2. Preserve its shipped-state statements and label S217 corrections as unreleased implementation changes until a later release changes Applies-To; record the public trait-method deviation in section 29.
- **Installed-product and cleanup**: Use controlled no-game fixtures before any physical native window. Any installed-default claim uses native paths; exact owned test outputs are cleaned and verified. Private identifiers and payloads never enter public artifacts.
- **Dependencies and pinned artifacts**: Prefer the locked graph and existing integration surface. If a pinned script or CI workflow must change, record the dated constitutional decision and run its dedicated gate.

## Decisions And Rationale

1. **Reproduce admission before changing it**: Add a source that enforces the actual compiled BPF before delivering synthetic frames. Existing fake sources only record filter installations and cannot reveal pre-userspace exclusion. Keep the historical field mechanism labeled as an inference until this fixture or native trace proves it.
2. **Admit new ports continuously**: Retire endpoint-only Npcap narrowing only from the ordinary exact-target Capture path and retain broad IP admission with bounded userspace scope decisions. Keep Deep Capture route selection and other Capture modes' admission policy unchanged. A driver filter cannot know a future ephemeral port. Event-driven owner metadata alone cannot recover a packet already rejected by BPF.
3. **Give ownership one finite chance, then admit unknowns**: Reuse the pipeline's bounded deferred decision lane for packets with a flow key but no current socket owner. Trigger and retry a fresh socket-table read promptly, including when a prior unseen endpoint has consumed the 200 ms refresh cooldown. Schedule native idle-cooldown and deliberately saturated-cooldown 200-300 ms cases. If ownership remains unresolved, admit the observed packet to target-scoped packet fan-out with an explicit unattributed marker and report the ownership limit. Count this gate decision as `scope_unresolved_admitted`; per-sink retention or loss stays separate. Apply the same packet-artifact rule to managed Deep Capture without permitting an unproven flow through its separate exact route or application inspection gate. When eligible socket-table rows name distinct owners, return no owner rather than granting authority to the lower PID, the newer creation, or the live row over a competing retained row. Preserve total ranking among rows of the same owner; a retained row's missing exact close instant cannot prove that it had stopped before the packet. Never infer a target from destination or a reused port; positively proven unrelated packets stay out. If either controlled 200-300 ms target flow still lacks independently proven `live` or `connection-origin` attribution, keep #638 and SC-001 open; recording it as unresolved does not satisfy that acceptance gate.
   The native TCP close-tail trace showed a PID 0 `TIME_WAIT` socket row and no packet-specific PID-tagged ETW event. The owner-directed correction uses the observed opening as the proof carrier: start a finite epoch only from an observed payload-free initial SYN, establish that sender socket's process generation from an exact socket-table match on a same-side packet, and carry that owner only to later packets sent from the same side while TCP continuity supports the epoch. Its close frame can therefore be `connection-origin` even when its current socket-table lookup is ambiguous. Peer-side frames use independent attribution. A new SYN, incompatible continuity, conflicting positive owner for the opening-sender socket, completed close, or expiry invalidates inherited authority. A missing SYN, a SYN carrying application data (TCP Fast Open), or missing origin proof stays `none` unless another independent method resolves it. A packet before the origin-proving frame requires its own exact sender proof; later same-side packets may inherit only while still pending in the continuous epoch, and emitted records cannot be relabeled. ETW remains an independent native process/tuple witness and diagnostic, not a per-frame PID provider. This changes no UDP attribution or Deep Capture route selection. Deterministic source countercases, native positive packet and owner proof, and dual-format output-fidelity readback must pass before the gap is called fixed.
4. **Measure the output path before tuning**: Record queue occupancy and evictions, packet age when dequeued, separate parse, attribution, gate, flow, sink, and deferred stage times, and per-interface driver-stat availability on the managed Deep Capture path where #620 occurred. The prior 16,488 evictions prove queue overflow, not which downstream work delayed the consumer. Preserve the resulting partial or complete manifest grade. Then measure a separate ordinary Capture run with target and unrelated traffic under broad admission; the synthetic fixed-sequence pairs isolate algorithmic improvement but cannot establish native load behavior after the filter changes.
5. **Select the bounded queue correction from evidence**: Before raising capacity, measure whether gate, attribution, sink, or another output stage holds the consumer. Fix a product-side bottleneck when one is measured. In the paired fixture the sink is deliberately held outside the product; its delay cannot be removed by Fragcap, so bounded burst absorption is the measured product-side correction. Replace the managed 511-slot queue with a byte-bounded, hard-count-bounded drop-oldest queue and reserve for the deferred lane so their combined retained payload stays within 48 MiB. At the default 65,535-byte snap length, reserve 258 maximum-sized packets (16,908,030 bytes) for the deferred lane, ready packet, and writer head, leaving at most 33,423,618 payload bytes for the shared queue out of 50,331,648 bytes. The current 511 maximum-sized queue slots alone could retain 33,488,385 bytes, so the new byte cap matters. Count every evicted packet even if one incoming packet displaces several. Source-thread in-flight packets, driver buffers, and shipped sink-owned copies remain outside this pending-payload ceiling and need separate finite bounds. A sustained overload still ends partial with exact counts rather than claiming queue size solved throughput; the historical live bottleneck remains unclassified.
6. **Preserve the public statistics API and honest outputs**: Keep `PacketSource::stats(&self) -> SourceStats`, the public `SourceStats` fields, and the `CaptureStats` struct shape for existing implementers and callers. Add a defaulted fallible read method that reports the legacy method as available unless the backend overrides it; the Npcap backend overrides it with the actual read result. Store only measured source rows; compare them with the already-declared selected interface inventory to identify unavailable reports without a new public field. For a JSON Lines trailer with any unavailable selected interface, omit aggregate driver numeric fields, list stable unavailable interface IDs, and retain exact available-interface measurements; retain the current numeric fields when all selected reports are available. In pcapng, omit that interface's ISB receive/drop numeric options and add a standard ISB comment stating the unavailable read. Human output says unavailable, never measured zero. Add exact output regressions. Replace misleading `filter.narrowed` narration for broad admission with an effective admission event and stable generation. Keep packet-level and per-sink conservation distinct. An admitted unattributed packet is counted before fan-out, not as a scope discard, proven target packet, or automatically retained sink record.
7. **Keep release separate**: S217 can supply a release-ready source candidate only after the native short-flow attribution gate, deterministic connection-epoch source countercases, output-fidelity readback, and final source gates pass. Attempt 23 met these source-candidate gates; the next patch tag, package publication, and normal installed-product readback require a separate owner-authorized release operation after merge.
8. **Prove both halves of the native witness**: The S216 field runner establishes lifecycle, packet-file readback, and ETW socket metadata but does not independently record raw packet identities. For S217, arm a separate broad-filter Npcap handle on the selected adapter before the synthetic client starts; give each client datagram or TCP payload a unique non-sensitive marker and retain only bounded local test evidence. Verify ETW exact PID, process generation, and tuple for target and unrelated sentinels, and compare raw-witness packet identities, Fragcap output, and available zero-drop reports from both capture handles. For TCP, the raw witness must also establish the payload-free opening SYN and sender-side closing sequence; the output verifier accepts `connection-origin` on later continuous packets from that same side only after exact same-epoch origin proof and checks distinct serialized fidelity. Peer-side packets retain their independent attribution outcome. Do not require an independent OS PID tag on every close frame or infer origin from ETW tuple alone. An unavailable or nonzero driver report makes packet parity inconclusive. Reuse S216's hidden process ownership and cleanup where possible without claiming its existing fixture is the complete witness.

## Project Structure

### Documentation

```text
specs/217-capture-completeness/{spec,plan,research,data-model,quickstart,tasks,evidence}.md
specs/217-capture-completeness/contracts/{admission-and-loss,load-and-native-gate}.md
specs/217-capture-completeness/checklists/{requirements,capture}.md
docs/fragcap-specification.md
docs/plans/README.md
changelog.d/
```

### Source Code

```text
crates/fragcap-core/src/filter.rs
crates/fragcap-core/src/pipeline/{mod,buffer,live_stats}.rs
crates/fragcap-core/src/{stats,traits}.rs
crates/fragcap-core/src/{attribution,packet,flow}.rs
crates/fragcap-attr/src/socket.rs
crates/fragcap-capture/src/live/mod.rs
crates/fragcap/src/session.rs
crates/fragcap-cli/src/{orchestrator,events}.rs
crates/fragcap-cli/src/live_status/mod.rs
crates/fragcap-sink/src/{json,pcapng}/mod.rs
crates/fragcap*/tests/
integration/ (controlled native raw witness and managed-load fixture if needed)
```

**Structure Decision**: Keep policy, queue, and bounded TCP connection-epoch state in the existing platform-neutral core; only the Npcap backend compiles filters or queries driver statistics. The facade retains exact target scope. A closing packet from the opening-SYN sender can inherit a verified same-epoch origin with `connection-origin` fidelity despite a PID 0 `TIME_WAIT` row; peer-side packets do not inherit it. Without an observed payload-free SYN and proven origin, it stays unattributed. The CLI drains bounded Windows connection events for diagnostics and reports their availability without granting packet ownership from a connect/disconnect timeline. The candidate reuses parsed flow and network-offset metadata but reparses bounded TCP header fields on the output path and performs an additional sender-oriented table lookup on acquisition. Measure that work under the existing load gate before accepting the implementation.

## Verification Sequence

1. Complete Spec-Kit tasks and blocking analyze with separate traceability for #638 and #620.
2. Establish failing baseline BPF and 511-slot burst fixtures, plus per-sink accounting and unavailable-stat countercases.
3. Implement each smallest correction and rerun those exact fixtures before broadening tests.
4. Arm the independent raw Npcap and ETW PID witnesses before a controlled Windows/Npcap short-flow fixture. Require both the idle and saturated 200 ms cooldown cases, a longer-lived control, unrelated sentinel, observed TCP opener and close, distinct output fidelity, and available zero driver-drop reports on both handles. Run the missing-opening, proof, continuity, reuse, and expiry countercases as deterministic source tests. Separately run three fixed-sequence managed Deep Capture baseline/candidate pairs, a controlled native managed-load/manifest case, and ordinary Capture load with concurrent unrelated traffic under broad admission.
5. Read back pcapng/JSON Lines, manifest, and diagnostic events; verify packet conservation, partial and complete outcomes, bounded occupancy across every lane, cleanup, and no private data in public artifacts. Omit unavailable source statistics instead of substituting zero.
6. Run `cargo fmt --all -- --check`, strict all-target/all-feature Clippy, `cargo test --all --locked`, and `cargo xtask ci` in the foreground. Record source, native, and installed claims separately.

## Completion Boundary

S217's implementation is locally complete only when both independent issue gates, the architecture correction, repository verification, and controlled cleanup pass on the same final source. Autopilot then commits locally and halts before push with the exact command and remaining evidence limits. A later public release is not a completion claim for this slice.
