# Feature Specification: Complete short flows and account for capture loss

**Feature Branch**: `codex/s217-capture-completeness`

**Created**: 2026-12-08

**Status**: Draft

**Input**: Owner-approved S217 addresses [#638](https://github.com/h8rt3rmin8r/fragcap/issues/638) and [#620](https://github.com/h8rt3rmin8r/fragcap/issues/620) as one capture admission, throughput, and evidence slice. Public release preparation follows implementation; tag publication and installed-game claims are separate decisions.

## Clarifications

### Session 2026-12-08

- Q: What duration defines the reproduced short-flow gate? A: A controlled 200-300 ms connection, matching the observed field class; shorter unprovable ownership must remain explicitly unresolved.
- Q: Must the short flow still work when another unseen endpoint has just consumed the 200 ms refresh cooldown? A: Yes. The native witness gate includes both an idle cooldown and a deliberately saturated cooldown; a successful long-lived control alone is insufficient.
- Q: What counts as a material buffer-loss improvement? A: Each of three paired runs admits the same paced packet sequence and produces at most half the baseline queue evictions, while a documented bound includes both the queue and deferred packets.
- Q: Which workload does #620 cover? A: Its originating observation was a managed Deep Capture run. The paired workload and terminal manifest gate exercise that path; a separate ordinary Capture test checks whether broader driver admission raises queue pressure from unrelated traffic.
- Q: Does the 48 MiB bound cover all process memory? A: No. It bounds retained payload bytes in the shared queue and deferred lane together. Per-source in-flight packets, output work, and sink-owned copies have separate finite bounds and are reported separately.
- Q: May an unavailable driver-stat read be encoded as zero or require a breaking public trait change? A: No. Existing `PacketSource::stats` implementers and public `SourceStats` fields remain compatible. A defaulted fallible read path and explicit availability metadata distinguish an unavailable read in public outputs.
- Q: Does this kickoff authorize publication? A: No; S217 prepares source and release evidence, while push, tag, and release require their own explicit authorization.
- Q: How should a target-scoped packet with unresolved ownership be handled after the finite retry? A: The owner chose to admit it to the target-scoped packet output path with explicit unattributed marking, in accordance with constitution P-4. Ordinary counted buffer or sink loss can still prevent file retention. It is not assigned to the target. A packet proven to belong to another process is excluded. This applies to ordinary Capture and managed Deep Capture packet output; it does not broaden Deep Capture route selection. The published v0.11.2 unresolved-owner omission remains a historical fact, not the S217 target behavior.
- Q: Can later TCP packets inherit a proven process owner from the connection opener? A: Yes, within one observed TCP connection epoch for packets sent by the sender of a payload-free opening SYN. An exact socket/process-generation proof on the SYN or a later same-side packet establishes that sender's owner. Subsequent same-side packets, including close frames, may carry that owner with distinct `connection-origin` fidelity. Peer-side packets use their own attribution evidence; this handoff does not label them. A new SYN, conflicting proof for the sender socket, incompatible continuity, or bounded expiry ends the authority. An unseen opener, a SYN carrying application data (TCP Fast Open), or unproven origin leaves later frames without inherited ownership; they remain captured and may be independently attributed. This does not assign a fresh operating-system PID to each frame, and it does not change UDP attribution or Deep Capture route authority.

## User Scenarios & Testing

### User Story 1 - Retain a short target connection (Priority: P1)

An operator running ordinary passive Capture receives packets from a target-owned connection that opens and closes between routine ownership snapshots, including after the target has already been acquired and the former endpoint-only filter would have narrowed.

**Why this priority**: A successful run with zero reported drops omitted three independently observed target connections lasting less than one third of a second.

**Independent Test**: Establish an acquired target and a prior narrowed-filter condition in the baseline, then exchange uniquely marked bytes on a new target-owned port for less than one normal ownership refresh interval. The corrected candidate must retain broad admission. Compare Fragcap output with an independent raw packet capture on the same interface and ETW evidence that binds the exact PID, process generation, and tuple. For TCP, verify the observed SYN, the packet that first proves the origin, same-epoch continuity, and the fidelity of inherited close frames. Repeat after another unseen endpoint has consumed the 200 ms refresh cooldown.

**Acceptance Scenarios**:

1. **Given** an acquired target with an existing endpoint, **when** the same exact target process opens, exchanges bytes on, and closes a new connection before the next routine ownership snapshot, including while the unseen-endpoint refresh cooldown is occupied, **then** its independently witnessed packets remain eligible for target attribution and the final target output.
2. **Given** an unrelated process using the same interface, **when** its packets overlap the short target connection, **then** they do not enter the final target-attributed output.
3. **Given** a driver-delivered packet whose owner cannot be established after bounded resolution, **when** target-scoped output finalizes within the operator-selected direction and volume limits, **then** the packet is admitted to the packet output path with an explicit unresolved attribution marker, subject to separately counted buffer or sink loss, and an ownership limit is reported without assigning it to the target. Direction and volume refusals retain their existing counted reasons. A packet never delivered by the driver remains unobserved, not an admitted unresolved packet.
4. **Given** an observed payload-free TCP SYN followed by exact proof of its sender's process generation, **when** the same TCP epoch later yields packets from that sender after its socket-table row disappears, **then** matching frames, including its FIN/ACK or RST, may inherit that origin with `connection-origin` fidelity. Peer-side frames need independent attribution. A new SYN, contradictory owner, incompatible sequence, or expiry prevents inheritance; missing proof keeps those frames unattributed.

### User Story 2 - Sustain a controlled packet load (Priority: P1)

An operator can see where packets were lost under load, and a controlled workload that previously saturated the capture path retains more target evidence without unbounded memory or delayed shutdown.

**Why this priority**: A prior run counted 16,488 capture-buffer drops, but the available evidence did not identify the saturated stage.

**Independent Test**: Run three deterministic baseline/candidate pairs through the real managed Deep Capture session gate and packet pipeline with exact process-scope sentinels. Compare the same admitted sequence and a deliberately held sink, then reconcile losses with managed manifest tests. Separately exercise candidate native managed load and broader ordinary Capture admission with concurrent unrelated traffic. Native stress with no observed loss demonstrates only behavior at its measured rate.

**Acceptance Scenarios**:

1. **Given** a repeatable load below the demonstrated sustainable rate, **when** Capture runs, **then** no packet admitted to the capture path is lost without a named outcome.
2. **Given** an overload, **when** a finite buffer or output path discards an admitted packet, **then** the report names the responsible stage, quantity, and affected interface when known.
3. **Given** cancellation or a failed sink during load, **when** Capture ends, **then** it remains bounded and reports retained, refused, and dropped evidence without double counting.
4. **Given** the managed Deep Capture workload that reproduces queue evictions, **when** it finalizes, **then** its manifest marks an incomplete run partial and a genuinely complete controlled run complete, using the measured losses and artifact readback rather than an inferred absence of loss.

### User Story 3 - Trust the completeness report (Priority: P1)

An operator can distinguish observed packet loss from a capture coverage gap that occurs before Fragcap receives a packet, and can inspect the effective scope changes that led to that distinction.

**Why this priority**: Zero queue and sink drops did not reveal connections excluded by the installed driver filter, while the existing specification incorrectly treated every stale exclusion as countable.

**Independent Test**: Exercise each filter transition and a deliberately unobserved short connection, then compare filter state, independent network observations, native output, and the terminal completeness claim.

**Acceptance Scenarios**:

1. **Given** a capture scope transition, **when** the effective rule changes, **then** the run records its generation, timing, admitted scope, and any interval whose coverage cannot be proven.
2. **Given** zero observed queue, sink, and driver drops but an independently observed packet outside the admitted scope, **when** the run finalizes, **then** it does not claim complete target coverage solely from those zeros.
3. **Given** complete controlled evidence, **when** the run finalizes, **then** all reported packet counts and completeness categories reconcile without treating an unobserved packet as an observed drop.

### Edge Cases

- A new target flow opens and closes entirely between ownership snapshots, during a filter debounce, or during a filter reinstall floor.
- Another unknown endpoint consumes the unseen-endpoint refresh cooldown immediately before a new 200-300 ms target connection.
- A target and an unrelated process reuse a local port in different generations, or overlap on one interface.
- The same TCP tuple is reused after a close or expiry; a half-close continues; a retransmitted SYN or packet arrives out of order; a loopback packet has no inferred local direction. Opening-sender authority must not cross an epoch, label peer-side packets, or treat a duplicate as new owner proof.
- Unrelated traffic increases source admission after the ordinary Capture filter broadens; the managed Deep Capture route retains its separate selection policy.
- The target exchanges TCP, UDP, IPv4, or IPv6 traffic while a filter generation changes.
- The packet driver reports loss without identifying individual packets; a queue overflows after the driver has admitted packets; a sink fails independently.
- Load exceeds a finite capacity, cancellation arrives during a burst, or cleanup fails after a correct packet assertion.

## Requirements

### Functional Requirements

- **FR-001**: Ordinary Capture MUST admit target-owned 200-300 ms flows that begin after target acquisition, including new ephemeral ports absent from the preceding ownership snapshot and flows starting during a saturated unseen-endpoint refresh cooldown, under the controlled cases defined here; shorter flows without timely ownership proof MUST remain unresolved rather than misattributed.
- **FR-002**: The broader ordinary Capture driver admission MUST NOT change Deep Capture route selection or assign unrelated, ambiguous, or unavailable ownership to the target. Under target-scoped packet output in both ordinary Capture and managed Deep Capture, a driver-delivered in-window packet still lacking proven ownership after finite resolution MUST be admitted to packet fan-out with an explicit unattributed marker when it is within the operator-selected direction and volume limits, subject to separately counted buffer or sink loss; direction and volume refusals retain their existing counted reasons. A packet with positively proven unrelated ownership MUST be excluded. An unresolved packet may in fact come from another process and MUST NOT be presented as verified target traffic or used for Deep Capture route, holder, or compatibility claims. The owner-selected default retention can increase packet artifact size amid ambient workstation traffic. The broad ordinary queue MUST remain bounded by both 4,096 packets and 64 MiB of captured payload with counted displacement under unrelated load; the finite managed defer and queue bounds remain in force.
- **FR-003**: The managed session MUST retain a finite, documented pending-payload bound covering both queued and deferred packets, separately bound per-source in-flight packets, output work, and shipped sink-owned copies, and end within bounded time under expected load and overload. External sink implementations are responsible for their own memory bounds.
- **FR-004**: Capture MUST expose effective scope generations, transition times, admitted scope, rejected update attempts, and coverage limitations sufficient to distinguish driver exclusion from later attribution or buffer loss. An attempted expression rejected by the driver MUST NOT be labeled effective.
- **FR-005**: Capture MUST distinguish available driver measurements from unavailable reads and measure packet admission, queue loss, proven scope exclusion or refusal, unresolved retention, and per-sink outcomes without double counting within each sink's conservation equation or claiming observation of a packet never delivered by the driver. Its unavailable-stat encoding MUST preserve the existing public `PacketSource::stats` and `SourceStats` source-compatibility contract.
- **FR-006**: After identifying the stage and cause of controlled managed Deep Capture queue saturation, the corrected path MUST produce at most half the baseline queue evictions in each of three paired runs admitting the same paced packet sequence, while preserving exact loss accounting, target scope, honest manifest completeness, and a combined queue-plus-deferred pending-payload ceiling of 48 MiB. The correction MUST follow that measurement: when the fixture deliberately holds an external sink, the product cannot accelerate that sink, so bounded burst absorption is the measured correction. This does not identify the historical live bottleneck or prove native saturation recovery. A separate controlled ordinary Capture load with unrelated traffic MUST expose any pressure introduced by broader driver admission and retain target sentinels at its measured rate.
- **FR-007**: Public evidence MUST remain generic and exclude private target names, destinations, raw traffic, and credentials.
- **FR-008**: The architecture of record MUST distinguish coverage guarantees from evidence that cannot observe prefilter exclusions, and the slice's controlled tests MUST enforce the revised claim.
- **FR-009**: For TCP only in ordinary exact-target Capture packet output, Fragcap MUST preserve an independently proven opening-SYN sender process generation within an observed connection epoch and MAY carry it to later packets from that same sender after its socket row disappears. The epoch MUST begin with an observed payload-free initial SYN, gain origin authority only from an exact packet-time socket/process-generation proof on a packet sent by the opening-SYN side, use packet direction and TCP sequence/acknowledgment continuity to reject a different epoch, and be bounded in time and memory. Peer-side packets MUST use independent attribution evidence, never the opening-sender handoff. A new initial SYN, incompatible continuity, contradictory owner proof for the sender socket, completed close, or expiry MUST prevent stale authority from labeling a later connection. One FIN is a half-close: it does not immediately erase the epoch, and a continuous sender-side final acknowledgment may inherit within the finite 30-second close bound. After that bound, the packet remains captured but unattributed unless another independent method proves its owner. RST ends the epoch after the RST packet is handled. A packet before the origin-proving frame MUST NOT inherit later origin proof; it needs its own independent exact sender proof. Later same-side packets may inherit while still deferred and within the proven, continuous epoch. Already emitted records cannot be relabeled. Inherited output MUST use distinct `connection-origin` fidelity rather than `live` or `retained`, and MUST NOT claim a fresh operating-system PID observation for each packet. If the opener or origin proof is missing, the packet remains unattributed unless another independent attribution method succeeds. A SYN carrying application data (TCP Fast Open) MUST NOT seed inherited ownership; its packets remain captured and may be independently attributed. UDP behavior and Deep Capture route admission are unchanged.

### Key Entities

- **Capture scope generation**: One effective admission rule, its installation time, represented endpoints or broader scope, and its transition or uncertainty state.
- **Packet disposition**: The capture-wide gate outcome for an observed packet, followed by independent per-sink delivery outcomes, with interface and stage attribution where available.
- **Coverage interval**: A period for which admitted target traffic is proven or target completeness is limited by unavailable evidence.
- **Load measurement**: Fixed offered traffic, admitted packets, processing and queue measurements, output results, and exact cleanup state.
- **TCP connection epoch**: A bounded state entry established by a captured payload-free initial SYN, with wire direction and sequence context, an optional exact proven process generation, terminal state, and an expiry. Its inherited attribution is separately labeled.

## Success Criteria

### Measurable Outcomes

- **SC-001**: In a controlled Windows test, the independent raw packet capture records exact marked packet identities and available zero driver-drop counters, while ETW binds the target's PID, process generation, and tuple. Every witnessed 200-300 ms target-originated packet is retained with proven target attribution in both idle and saturated 200 ms refresh-cooldown cases; peer-side packets retain their independent attribution outcome. For TCP, a raw witnessed payload-free initial SYN and a same-epoch packet sent by that side with exact process-generation proof allow later continuous same-side packets, including its closing frames, to use distinct `connection-origin` fidelity; this does not require a new OS PID tag on each close frame. Deterministic source countercases cover missing SYN, missing origin proof, retransmission and reordering, half-close, new SYN and tuple reuse, conflicting owners, incompatible continuity, and expiry; the native window separately proves positive packet, owner, and close-tail behavior across both address families. An unrelated sentinel receives no target attribution: if Fragcap proves its unrelated owner, the sentinel is excluded; if Fragcap cannot establish its owner, it may be retained only as `attr=none` without process identity. Independent ETW proof of the sentinel's real owner does not by itself establish what Fragcap knew when it made its gate decision. Shorter unproven target ownership is retained only as explicitly unresolved. Retaining a target packet with unresolved ownership does not pass the target-attribution gate. An unavailable or nonzero source or witness driver-drop report makes packet parity inconclusive, not passing.
- **SC-002**: The same test detects a deliberate regression to endpoint-only narrowing, rather than passing on a long-lived control connection alone.
- **SC-003**: Three deterministic managed Deep Capture gate-and-pipeline pairs admitting the same packet sequence each demonstrate baseline buffer drops and at most half as many candidate queue evictions, with the held sink identified as the fixture bottleneck, a 48 MiB combined queue-plus-deferred pending-payload ceiling, separate finite in-flight/output/sink bounds, reconciled packet counts, and truthful partial or complete manifest tests. A separate candidate native managed case verifies real process-scope sentinels and packet/manifest accounting at its observed load. A native ordinary Capture case combines target and unrelated load under broad admission, retains target sentinels at its measured rate, and reports any observed overload loss by its actual counter and stage. Zero native loss at a finite stress rate is not evidence of a saturation fix or the historical native bottleneck.
- **SC-004**: Controlled overload, sink failure, cancellation, IPv4/IPv6, TCP/UDP, ambiguous-owner, unavailable-stat, and cooldown-saturated cases report their actual limits and finish with verified cleanup. Unavailable driver counters are never rendered as measured zero in human, JSON Lines, or pcapng output.
- **SC-005**: The revised master specification, slice artifacts, and public diagnostic labels agree on what is observed, inferred, and not observable. Target-scoped outputs admit and mark observed unresolved-owner packets, count them before fan-out as `scope_unresolved_admitted`, exclude proven unrelated owners, and keep per-sink retention or loss separate. Pcapng and JSON Lines distinguish `connection-origin` from current socket-table `live`, grace-map `retained`, and `none`; process generation and epoch proof remain inspectable in bounded diagnostic evidence without asserting packet-specific OS PID evidence on inherited frames. Neither unknown admission nor zero-drop counts prove universal target coverage.

## Assumptions

- Ordinary Capture stays passive and does not inspect target memory or redirect traffic.
- Controlled Windows and Npcap tests can use synthetic local clients and independent network observation; a live game is not an issue-completion prerequisite.
- Public release and private game-specific analysis remain separate from this implementation slice, although the merged work should be ready for a later patch release.
