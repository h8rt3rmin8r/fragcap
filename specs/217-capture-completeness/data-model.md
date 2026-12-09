# S217 data model

## Admission generation

One effective capture-driver program on one interface. Fields: interface identifier, generation number, program kind, effective expression or non-sensitive summary, install attempt time, acknowledgement time, result, and coverage limitation. A rejected install does not become the effective generation. Broad IP admission is opt-in for ordinary exact-target Capture, distinct from a target-owned output decision, and does not modify Deep Capture route selection. Driver delivery makes a packet observable, but cannot prove its process owner.

## Source statistics report

One interface's driver counter read through a defaulted fallible method that leaves the public `PacketSource::stats` signature, `SourceStats` field shape, and `CaptureStats` struct shape intact. State is `available` with received, kernel-dropped, and interface-dropped values, or `unavailable` with a generic reason. `CaptureStats.sources` holds measured rows only; a selected interface without a row is unavailable when compared with the declared interface inventory. An unavailable row is not a numeric zero and does not contribute a fabricated value to a measured aggregate. JSON Lines omits aggregate driver numbers if any selected report is unavailable and lists stable unavailable interface IDs plus exact measurements from available interfaces. Pcapng omits that interface's ISB receive/drop numeric options and uses a standard comment to state unavailable. A measured zero retains the existing numeric shape.

## Queue measurement

One bounded aggregate for the capture run: packet-slot high-water, pending payload high-water, eviction count, eviction interval, and packet-age summary at dequeue. The queue and deferred lane have separate occupancy and a combined retained-payload ceiling of 48 MiB at default snap length. Per-source in-flight packets, output work, and sink-owned copies are bounded separately and are outside that 48 MiB measure. Eviction counts packets, not bytes; a large incoming packet may displace more than one older packet. A byte-budget change follows measured consumer-stage evidence rather than being an assumed fix.

## Packet and sink outcomes

Each source-delivered packet enters the queue as a transient state, then receives one terminal capture-wide outcome: queue eviction, proven gate or scope refusal, or admission to fan-out. After bounded ownership resolution, a target-scoped packet still lacking an owner is fan-out eligible with `attr=none` in ordinary Capture and the managed packet artifact; it has no target role and cannot select a Deep Capture route. `scope_unresolved_admitted` counts this gate decision before independent sink delivery, so it must not be presented as a file-retained count. Positively proven unrelated packets are excluded. Each fan-out packet then has one outcome per sink, success or countable loss. Conservation is checked over terminal outcomes independently for every sink; transient queue admission is never summed as a separate terminal category. A packet excluded by Npcap never enters these equations and is represented only by the effective admission scope and external witness comparison.

## Coverage state

The terminal report distinguishes observed complete counts, observed loss, source-stat unavailable, retained unresolved ownership, and coverage uncertainty. A retained unknown is a packet fragcap saw but could not assign; its presence neither proves nor disproves target ownership. Zero observed drops is valid as a measured fact but cannot by itself assert that every target packet was delivered through the driver filter.

## Native witness

The controlled fixture has three independent identities: the synthetic client and peer's unique non-sensitive packet markers and send/receive ledger, a separate broad-filter Npcap raw-packet witness on the selected adapter, and ETW socket events binding the connection tuple to exact PID and process generation. The S216 field runner's ETW fixture does not by itself contain independent raw packet identities. A native parity verdict requires both Npcap handles' driver-drop reports to be available and zero, raw witness receipt for each expected marker, ETW connection-origin evidence, proven target attribution for each packet in Fragcap output, and exact output readback. The 200-300 ms connection is tested with both an idle and an already-consumed 200 ms unseen-endpoint refresh cooldown.

## Managed load measurement

The #620 workload enters the managed Deep Capture path with exact target sentinels and records queue admission, stage timing, final per-sink outcomes, and the bundle manifest's partial or complete result. Three paired synthetic baseline/candidate runs offer identical packet identities, sizes, pacing, and sink behavior. A separate native ordinary Capture run adds unrelated traffic under broad driver admission to expose any new load pressure; it does not substitute for the managed Deep Capture comparison.
