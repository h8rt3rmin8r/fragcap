# Agent guide (provider-agnostic)

This is the canonical, agent-neutral instruction file for this repository. Any
coding agent that reads `AGENTS.md` (Codex, Cursor, opencode, and others)
should treat this as the source of truth. Claude Code reads it through
`CLAUDE.md`, which imports this file.

These instructions OVERRIDE any default behavior. Follow them exactly.

## What fragcap is

fragcap is a Windows game-network observability tool, written in Rust. Its
shipped **Capture** mode is passive, process-attributed packet capture. Packet
capture is a solved problem; attribution is not. Standard tooling captures at
the network driver, below the socket layer, where the association between a
packet and the process that produced it has already been discarded. fragcap
reconstructs that association for game clients launched indirectly through
platform and publisher launchers, and writes it into an extended pcapng profile
that unmodified analyzers still read as ordinary pcapng.

The planned **Deep Capture** mode extends that product with explicit, scoped,
authorized local proxy inspection for selected targets whose traffic can be
routed through the proxy. Capture remains passive. Deep Capture is active by
design, and is permitted only when it is selected deliberately, visible to the
operator, reversible, and auditable. Neither mode reaches inside a target
process.

## Reference documents

Read these before acting. They are ordered by authority.

- **Constitution** (governing principles, versioned):
  `.specify/memory/constitution.md`
- **AI authorized-use context**:
  `AI_CONTEXT.md`. Read this before cybersecurity-sensitive work, and any time
  terms such as packet capture, MITM, proxying, TLS inspection, certificate
  authority, decryption, or traffic inspection are relevant. It records the
  project's authorized, defensive, game-development research context.
- **Master specification** (architecture of record):
  `docs/fragcap-specification.md`. Every feature traces to it. Section
  references in the constitution and in slice specs point here.
- **Specification outline** (a map of the above, useful for navigation):
  `docs/fragcap-spec-outline.md`
- **Slice ordering and dependencies**: `docs/plans/README.md`
- **Repository mechanical rules**: `CONVENTIONS.md`
- **Contributor workflow**: `CONTRIBUTING.md`
- **Active feature directory**: recorded in `.specify/feature.json`
  (`feature_directory`). Read that feature's `plan.md` before implementing; it
  carries the technologies, project structure, shell commands, and
  slice-specific context for the current work.

## Current state

**The authority for what has landed is `specs/`, `CHANGELOG.md`, and
`changelog.d/`, not this file.** Every completed slice leaves a directory under
`specs/`, so the highest-numbered one shows where the work has reached, and
`.specify/feature.json` shows what is in flight. For the narrative:
`CHANGELOG.md` carries every released change, and `changelog.d/` carries only
what has not shipped yet, because `cargo xtask changelog --release` consumes the
fragments and deletes them at release time. Looking for a landed slice in
`changelog.d/` alone will usually find nothing.

This file deliberately names no slice number as a completion marker, because any
number written here is wrong one slice later and a reader will quote it anyway.

The architectural summary below is written as of S11 and is extended by those
same records rather than rewritten here every slice. Notably, since S17 the
`fragcap-steam` crate is no longer a skeleton: it reads Steam's local
installation metadata to enumerate installed titles, scaffolds a validating
profile from one (`fragcap steam profile <app_id>`), and starts a title through
Steam's protocol handler under capture (`fragcap run --launch`), all with no
capture logic, no attribution logic, and no process handle.

The Cargo workspace exists with the eight
crates from the architecture of record, a task runner carrying the repository's
own checks, and six workflow files. `fragcap-core` carries the type and trait
vocabulary from specification sections 8.4 and 8.5, a `parse` module
implementing sections 12.5 and 12.6, a `pipeline` module implementing
sections 8.6 and 12.4, a `duration` module carrying the literal grammar three
later slices share, and, since S11, a `process` module carrying the process tree
of section 10. `fragcap-profile` carries section 15 in full: the schema, the
validation set, and the resolution order. `fragcap-capture` reads classic pcap
and replays it as a `PacketSource`. `fragcap-attr` answers attribution from a
declared script and, since S10, from the operating system socket table, and
since S11 watches process start and exit through Event Tracing for Windows.
`fragcap-sink` writes both output formats: pcapng carrying attribution in packet
comments, and JSON Lines. `fixtures/` holds the committed corpus of section 25.3
and, since S06, a golden per fixture per format.

**fragcap attributes flows to processes.** S10 filled in specification section
11. `SocketTableAttributor` snapshots the socket table, joins captured TCP flows
by 5-tuple and UDP flows by local endpoint, and publishes each snapshot as an
immutable value every capture thread reads without locking. TCP close-tail
attribution may use the thirty second retention window when ownership is not
contradicted. Retained UDP rows remain evidence but cannot establish a later
datagram's process owner on their own. Every attributor before S10 answered
from a text file a test wrote.

**The join's order is total within one owner.** Eligible rows for the same
process rank by exactness, then by the latest socket creation instant at or
before the packet, then by a deterministic tiebreak. Eligible rows from
different process owners leave the packet unattributed; ordering cannot prove
which process sent it. The permutation and cross-owner tests in `index.rs`
guard both properties. Do not replace them with a single unambiguous flow.

**A socket created after a packet cannot have owned it**, so both tables are
read by owning module rather than by owning process identifier, which is the
class that carries a creation instant. Appendix D attributes the timestamp to
TCP alone; it is on both, and the correction is in the S10 decisions fragment.
Creation time cannot prove a closed UDP socket still owned a later packet: its
local endpoint may be reused by a short-lived process between snapshots. A
retained UDP row alone therefore resolves no owner; a live UDP row can resolve
when no competing owner remains eligible.

**A retained answer is marked, and the window's origin is exact.** Retention
runs from the instant an endpoint was last observed present in a table, not
from the refresh that noticed it gone; those differ by up to one interval, and
measuring from the later one would make thirty seconds silently thirty-one.
TCP attribution from retention carries `Fidelity::Retained`; a PID 0 closing
row needs packet-specific owner evidence that current ETW connect/disconnect
events do not supply. UDP retention never promotes an
old owner on its own, because native IPv6 testing proved exact endpoint reuse
could otherwise mislabel an unrelated packet as target traffic.

**The pipeline no longer locks per packet.** S08 held the attributor behind a
mutex and said in `pipeline/mod.rs` that the lock was not the destination; S10
is where it went. `FlowAttributor` gained `Sync` through the deviation process,
the pipeline holds `Arc<dyn FlowAttributor>`, and `Pipeline::new` kept its
`Box` parameter because `Arc<dyn T>` is constructible from one, so no caller
changed.

**The socket table backend has actually run**, which the live capture source of
S09 still has not. A real socket was opened, found in this machine's real
socket table, attributed to the process that opened it, then closed and
observed to survive as a retained attribution. That was possible because the
backend needs no capture driver and no elevation: the IP Helper API ships with
the operating system. Its feature is `socket-table` and deliberately not
`live`, and folding the two together would make attribution unavailable to
anyone without an npcap software development kit it never calls.

**Target attribution does not read process memory.** Image names come from toolhelp enumeration. S173 permits ordinary output-recipient acquisition to query the exact desktop shell using PROCESS_QUERY_LIMITED_INFORMATION and token query/duplicate rights. S216 permits a basename-only ETW start candidate to open its exact process with PROCESS_QUERY_LIMITED_INFORMATION, verify full path and process generation against the declared stage, and close the handle promptly. Failed or unavailable proof cannot become a matched stage. The linter admits only reviewed process-open call sites and rejects memory, debug, synchronization, and termination rights for this candidate query. Constitution P-1 permits these stated query rights; no target memory access or instrumentation is introduced.

Constitution 1.6.0 adds a separate Deep Capture lifecycle exception for
session-created managed launches. After one pre-effect authorization naming
bounded shutdown, only an exact process object or causally proven owned
descendant may receive a process-bound graceful request or minimal query,
synchronize, and terminate rights. Creation time, canonical path, account,
session, launch receipt, and ancestry must all agree. This never applies to
ordinary Capture, warm or ambiguous processes, or target memory access.

**The section 25.1 claim is now demonstrated rather than asserted.**
`crates/fragcap/tests/pipeline.rs` reads a fixture, parses every packet, and
resolves every flow, with no capture driver, no elevated privilege, and no game.
Every slice from here is testable the day it is written.

**There is a pipeline, and the loss counters carry real values.** S08 composes
a source, the parser, an attributor, and any number of sinks across two threads
with a bounded drop-oldest buffer between them, and
`crates/fragcap/tests/corpus_pipeline.rs` runs the whole corpus through it with
both writers attached, reproducing the committed goldens. The
`CaptureStats` a writer receives is now the run's own rather than a snapshot a
test composed by hand.

The assertion that matters is conservation, not reachability: for every sink,
received plus `buffer_dropped` plus refusals equals `packets_captured`. It is
checked in every pipeline test, and a discard path added later with no counter
fails there rather than passing quietly. Prefer extending it over adding a
counter-specific test.

**A failed sink is retired, not fatal.** Every packet after the failure
advances `sink_dropped` for that sink, which is what section 12.4 already
defines the counter as; the run ends only when every sink has retired. This
reverses the first answer the slice wrote down, and the reasoning for the
reversal is in the S08 decisions fragment. Do not relitigate it without reading
that first.

**The pipeline runs one capture thread per interface.** S09 added `Send` to
`PacketSource` through the deviation process, which is what S08 predicted it
would have to. All capture threads feed the single bounded buffer of section
12.4; there is no second buffer and no multiplexing source, and a proposal to
add either should read the S09 clarification session first.

**Selection is a pure decision over a value, and that is load-bearing.**
`fragcap-core::interface::select` takes an inventory and returns the chosen
interfaces plus a named reason for every interface it passed over. It opens
nothing, so the whole section 12.1 precedence is tested on any machine. The
accounting invariant, that chosen plus passed-over equals the inventory, is
asserted for every case: capturing on the wrong interface produces a run that
exits zero and contains nothing, which is invisible unless the decision is
reported.

**Both writers now record more than one interface.** S06's blanket refusal of a
second is replaced by the narrower rule that was actually needed: every
interface must be declared before the first packet, because section 13.3 settles
the annotation `iface` key from the interface count and a written block cannot
be revised. A single-interface capture is byte-identical to what S06 and S07
produced, checked against the committed goldens.

Note that the two writers differ on the single-interface case and the difference
is deliberate: pcapng omits the `iface` key, JSON Lines always writes it. S09's
specification initially claimed both omit it, and the goldens caught that
during implementation.

**Loss accounting is per-interface where the cause is.** `CaptureStats` holds
one backend report per interface and computes the capture-wide view, so a kernel
drop names the driver buffer that is undersized. `buffer_dropped` and
`sink_dropped` stay capture-wide, because the buffer and the sinks are.

**A retired interface is not a lost packet.** A capture thread that fails
retires its interface, the run continues on the others, and the report names the
interface and the reason. It advances no drop counter: nothing was observed and
then discarded, and counting it as loss would report packets that were never
observed as packets that were thrown away.

**A profile cannot exist unvalidated, and being wrong well is the deliverable.**
S05 filled in `fragcap-profile`. `Profile::parse` returns either a validated
profile or every diagnostic found, and there is no other constructor, so section
15.4's requirement that validation run before every capture cannot be forgotten
by a later caller. Nothing on a diagnostic path uses `?`: a profile with four
mistakes reports four, which is what section 15.4 asks for and what an author
working against a game update needs.

Two of its checks exist because the failures they catch are invisible. A stage
bound to the wrong process among several sharing an image name, and a
`capture.roles` entry naming a role nothing declares, both produce a run that
exits zero, writes a well-formed file, and contains no gameplay. That is the
configuration-side form of the loss P-4 forbids: every packet lost, none
counted. The ambiguity decision is therefore exact rather than approximate, by a
reachability walk over the two patterns. Three further checks were added beyond
the section 15.4 list for the same reason and are recorded in the S05 decisions
fragment as candidates for promotion.

**Unknown keys in a profile are refused rather than ignored**, and the schema
version is what makes that safe. An author who writes `payloads = false`
intending `payload = false` is told, rather than handed a capture containing
contents they meant to exclude. Do not relax this to be helpful; read the S05
decisions fragment first.

**A packet with no flow key advances neither attribution counter.** Never
attempted is not attempted and failed, and `AttributionState` has kept the two
apart since S02. S07's corpus helper conflated them and put a wrong count into
the `malformed` golden, which stood for a whole slice because the goldens were
self-consistent and the definition lived in another crate. S08 found it by
driving the same writers from the pipeline. Corrected in both.

Attribution fidelity is carried on `Attribution`, not derived from whether an
attribution exists. S06 initially derived it and review caught that every
golden was claiming a live socket-table hit for a resolution that came from a
text file.

Two placements are load-bearing and worth not relitigating. The parser lives in
`fragcap-core` rather than `fragcap-capture`, because the capture thread that
calls it belongs to the pipeline, which specification section 8.2 places in
core; the other way round would invert section 8.3. The end-to-end test lives in
the `fragcap` facade rather than in either backend crate, because the facade is
the only crate that legitimately depends on both, and a dev-dependency between
capture and attribution would create exactly the edge P-3 exists to prevent
while slipping past `cargo xtask deps` unnoticed.

**Fixtures are generated, not hand-made.** The generator in
`crates/fragcap-capture/tests/corpus.rs` is the readable record of what each
one contains, and a drift check in the ordinary gate fails if a committed file
stops matching it. Regenerate with `FRAGCAP_UPDATE_FIXTURES=1 cargo test -p
fragcap-capture --test corpus`, then read the diff. See `fixtures/README.md`.

**Dependency inventory.** The table below lists the workspace's dependencies and
which slice added each; the runtime, optional-runtime, and dev distinction is
load-bearing rather than bookkeeping.

| Crate | Kind | Added by | Why |
| --- | --- | --- | --- |
| `bytes` | runtime | S02 | Reference-counted payload clones |
| `pcap` | runtime, optional | S09 | The capture driver binding, behind the `live` feature |
| `regex` | runtime | S05 | Compiles the `path_regex` match predicate |
| `arc-swap` | runtime | S10 | Lock-free publication of the attribution snapshot |
| `windows-sys` | runtime, optional | S10 | The IP Helper socket table, behind the `socket-table` feature |
| `serde_json` | runtime (in `fragcap-profile`), dev elsewhere | S07, promoted S25 | Parses target JSON for the master-schema validator (S25); parses the JSON writer's output in tests (S07) |
| `rusqlite` | runtime, optional | S034 | The embedded SQLite store the targets hint database is built on, behind the `targets` feature |
| `http_req` | runtime, optional | S035 | The HTTP client the live catalog seeder uses, behind the `net` feature; since S056 also `fragcap-cli`'s `doctor --fix` npcap installer fetch, same `net` gate (already in the graph, no `Cargo.lock` package added) |
| `winresource` | build, windows-only | S048 | Stamps the exe's PE FileVersion from `CARGO_PKG_VERSION` (issue #104), behind `[target.'cfg(windows)'.build-dependencies]` |
| `blake3` | runtime | S051, admitted to core in S210 | The 63-bit anchor identifier and exact complete-datagram identity for direct-route packet reconciliation; `default-features = false` |
| `unicode-normalization` | runtime | S051 | The NFKD step of handle normalization |
| `unicode-properties` | runtime | S051 | The `So`/`Sk`/`Cf`/`Mn` general-category tests of handle normalization |
| `getrandom` | runtime | S051 | OS entropy for the unanchored 63-bit identifier (already in the graph; a direct edge only) |
| `terminal_size` | runtime, transitive | S062 | Terminal dimensions for clap's `wrap_help`; not a direct dependency, it arrives with the feature (issue #177) |
| `tokio`, `hyper`, `hyper-util`, `http-body-util`, `rustls`, `tokio-rustls`, `rcgen`, `rustls-native-certs` | runtime | S102 | Exact-pinned native Deep Capture runtime and future HTTP/TLS/certificate stack in `fragcap-proxy`; default features off, ring is the sole crypto provider, Windows roots come from Schannel |
| `ring`, `subtle`, `zeroize` | runtime, direct | S103 | Capability entropy and constant-time comparison plus explicit private-material zeroization; all were already transitive, so no lock packages were added |
| `quinn` | dev, later runtime | S103, promoted S118 | Real loopback QUIC coverage in the controlled lab, later the native scoped QUIC path |
| `x509-parser` | dev, later runtime | S103, promoted S185 | Independent certificate inspection in the controlled lab, later exact installation-root validity and signature verification |
| `base64`, `httparse` | runtime, direct | S104 | Standard Basic proxy authentication and bounded HTTP/1.1 head parsing; both were already transitive, so no lock packages were added |
| `h2`, `bytes` | runtime, direct | S105 | Native bounded HTTP/2 stream and flow-control ownership; both were already lock-resolved |
| `async-compression` | runtime, direct | S105 | Exact-pinned pure-Rust gzip, zlib-deflate, and Brotli body derivations with only the selected Tokio codecs enabled |
| `flate2` | runtime, direct | S106 | Stateful raw DEFLATE for negotiated WebSocket per-message compression; exact-resolved and already present in the lock graph |
| `unicode-width` | runtime, direct CLI | S168 | Exact-pinned 0.2.2, default features off, for complete-string terminal widths including combining scripts and composed emoji; one lock package, Rust 1.66 upstream minimum |

S102 raises the workspace MSRV from 1.82 to 1.88 and adds the ninth product
crate, `fragcap-proxy`. This deliberately supersedes S100's external-backend
end state after native completion became an explicit product requirement under
issue #278. The two turnkey-candidate measurements remain valid: fragcap owns
the stack instead. S102 implements only loopback listener, finite connection
and task ownership, typed observation, and bounded idempotent cleanup. It does
not forward, decrypt, parse protocols, or claim inspectability, and the shipped
CLI continued to select mitmdump until S104 closed #290. The exact dependency and provider
arguments are in the S102 decisions fragment and research document.

S103 completes the native foundation beneath the then-unchanged production boundary.
It adds session capability admission, bounded and policy-checked upstream work,
per-session certificate authority and leaf ownership, direct current-user
CryptoAPI trust effects, a loss-accounted raw observation stream, and an offline
protocol matrix. Quinn is dev-only and supplies the real QUIC endpoint in that
matrix. S103 was not a production protocol or feature-completion claim.

S104 closes #290, #292, and #293 together because cutting production over before
HTTP and TLS were functional would have been a regression. The CLI now has one
native proxy path. `fragcap-proxy` owns strict session Basic authentication,
bounded HTTP/1.1 and CONNECT handling, client-facing TLS under the exact session
authority, and a separately verified upstream TLS connection. The facade owns
secret-bearing child routing and exact CA sharing. The CLI owns presentation and
child launch only. This is an HTTP/TLS production cutover, not the Deep Capture
feature-completion gate; #294 through #334 still own the remaining work.

S105 closes #294, #296, #297, and #301 as one coherent evidence boundary. The
native proxy now multiplexes HTTP/2 with distinct connection and stream
identity, retains protocol-faithful HTTP/1.1 and decoded HTTP/2 metadata,
streams raw body evidence under bounds independent from forwarding, records
bounded content-decoding derivations, and writes application JSON Lines version
2 during the session. Original HTTP/2 HPACK bytes and compressed cross-name
order remain explicitly unavailable. WebSocket, SSE, gRPC semantics, HAR
completion, client certificates, generic transports, recovery, packaging, and
the final #334 gate remain open.

S106 closes #295, #298, and #299 together at the streaming application-protocol
boundary. The proxy verifies HTTP/1.1 WebSocket upgrades, enables RFC 8441
extended CONNECT, preserves WebSocket frames and derived messages, incrementally
parses identity Server-Sent Events, and records bounded gRPC envelopes and
status without inventing protobuf meaning. All observers are bounded sidecars
to byte-transparent forwarding. `flate2` is promoted from the existing lock
graph for stateful RFC 7692 raw DEFLATE, so the slice adds no lock package.

S107 closes #300, #304, and #322 together because the client-facing TLS key
log and operator-supplied client identity create the strict artifact class whose
protection and lifecycle must ship with the producer. Key logging is attached
only to client-facing server configurations; upstream TLS cannot enter it.
Sensitive bundle protection now precedes proxy startup, completed evidence is
retained until exact confirmed cleanup, and sharing produces a separate atomic
copy with an exhaustive transformation manifest. The bounded sensitive-action
journal does not complete general session recovery, so #320 remains open. S107
adds no dependency or lockfile package.

S108 closes #302, #303, and #335 at the correlated-evidence boundary. Accepted
native proxy connections reconcile only after collection against timestamped
packet-flow ownership, including explicit unavailable and ambiguous outcomes.
HAR 1.2 is a bounded, atomic projection of complete application JSON Lines and
never fills missing status, size, timing, or body facts with placeholders.
Manifest version 2 separates schema and product versions and declares authority,
sensitivity, finalization, completeness, loss, correlation, and omissions for
every expected artifact. Version 1 remains read-only. S108 adds no dependency or
lockfile package, and Deep Capture remains incomplete until #334.

S109 closes #306, #320, and #336 at the lifecycle-authority boundary. Routing
is now an immutable, typed, target-scoped plan with child environment as the
first concrete strategy and explicit refusal for unavailable strategies. Every
current external effect is preceded by a synchronized resource obligation, and
exact recovery decisions are shared with doctor. `proxy.jsonl` and
`cleanup.jsonl` are versioned crash-readable streams with reconciling trailers;
`cleanup.json` is their derived compatibility projection. S109 also bounds the
localized application body-loss identity map and reports exact unlocalized
overflow totals. It adds no dependency or lockfile package.

S110 closes #305 at the native HTTP and TLS conformance boundary. Its closed,
versioned matrix requires two independent client and origin lineages per
standard protocol, exact expected and observed outcomes, zero skipped required
rows, complete artifact reconciliation, and unmodified TShark consumption in a
dedicated CI tier. Generic transports remain in milestone 3 under #310 through
#315, and Deep Capture remains incomplete until #334.

S111 closes #307 at the managed publisher-launcher boundary. The existing
stored target now carries ordered launch roles into one immutable shared
Capture and Deep Capture preparation. fragcap starts only a proven-cold exact
launcher root with child-scoped routing, binds declared intermediate ancestry
through the process tree, and treats only the final client as terminal. Exact
absolute entries may name external publisher installs; relative entries remain
confined beneath the game install root. Warm, escaped, ambiguous, and incomplete
chains remain explicit refusals. S111 adds no dependency or lockfile package,
and Deep Capture remains incomplete until #334.

S112 closes #308 at the cold platform-client ownership boundary. Deep Capture
now prepares an exact Steam root and retained application dispatch, applies the
session route only to that root, and withholds title dispatch until the exact
created process binds to the platform role. The terminal client must then bind
beneath that owned platform ancestry. Warm Steam, escaped clients, early
platform exit, failed dispatch, ambiguity, and timeout remain distinct
non-success outcomes. Ordinary Capture keeps its existing Steam protocol path.
Routing reachability and platform-to-client propagation remain separate facts.
S112 adds no dependency or lockfile package, and Deep Capture remains incomplete
until #334.

S113 closes #309 at the explicit warm-to-cold transition boundary. Direct,
Steam platform, and publisher launch observations now enter one bounded
operator-confirmed close-and-retry workflow only when selected explicitly.
Because the permitted snapshot cannot prove path identity for a same-named
process, fragcap never stops, signals, messages, or force kills one. The operator
uses the application's normal shutdown control while fragcap observes the full
declared image set. Cold state triggers fresh target resolution and preparation,
followed by a second authorization before any session effect. S113 adds no
dependency or lockfile package, and Deep Capture remains incomplete until #334.

S114 closes #310 at the authenticated SOCKS5 TCP routing boundary. The shared
native listener recognizes SOCKS5, accepts only RFC 1929 credentials bound to
the current session capability, and supports CONNECT for IPv4, IPv6, and
proxy-resolved domain destinations under the existing upstream policy. Relay is
bounded, byte-transparent, half-close aware, cancellable, and loss-accounted.
Typed application and lifecycle evidence records negotiation, address form, DNS
ownership, classification, byte totals, and terminal state without retaining the
capability or claiming generic TCP payload semantics. UDP ASSOCIATE remains #311,
generic TCP and non-HTTP TLS semantics remain #312, and Deep Capture remains
incomplete until #334. S114 adds no dependency or lockfile package.

S115 closes #311 at the scoped SOCKS5 UDP association boundary. Exactly one
authenticated TCP control connection owns one finite UDP relay. Its TCP peer IP
and declared or once-learned UDP port are immutable, its client-facing plus
IPv4 and IPv6 upstream sockets are fixed, and its exact contacted-peer map is
bounded without silent eviction. Every destination passes the existing policy
after proxy-owned resolution, and only an exact contacted peer may reply.
Fragmentation is explicitly unsupported; malformed, fragmented, spoofed,
unsolicited, refused, saturated, oversized, transport-failed, timed-out, and
cancelled outcomes remain counted. Evidence is metadata-only, generic UDP
payload truth remains #313, and Deep Capture remains incomplete until #334.
S115 adds no dependency or lockfile package.

S116 closes #312 at the generic TCP and non-HTTP TLS evidence boundary.
Authenticated SOCKS5 CONNECT now retains bounded directional plaintext or
opaque encrypted chunks, while trusted no-ALPN HTTP CONNECT can retain
protocol-unknown decrypted chunks after client-facing session-CA TLS and
separately verified upstream TLS both succeed. HTTP ALPN and recognizable
HTTP/1.1 retain the existing protocol engines. Forwarding remains independent
from retention, every omitted byte and queue loss is counted, and failed trust,
pinning, client-auth, protocol, or transport boundaries never silently
downgrade. S116 adds no dependency or lockfile package, generic UDP remains
#313, and Deep Capture remains incomplete until #334.

S117 closes #313 at the generic UDP evidence boundary. Every accepted ingress
datagram on an authenticated S115 association remains one typed application
record with exact direction, independent sequence, pinned client, selected or
observed peer, timestamp, observed length, bounded retained prefix, and
retention outcome. Forwarding uses the complete payload independently from
capture policy, retention, queue admission, and storage. Queue loss, bounded
identity overflow, and platform-observed socket errors remain explicit without
inferring ICMP facts. Unrouted UDP remains packet-only, QUIC remains #314, and
Deep Capture remains incomplete until #334. S117 adds no dependency or lockfile
package.

S118 closes #314 at the scoped QUIC and HTTP/3 boundary. An authenticated,
target-owned UDP route admits one immutable pair of client-facing QUIC TLS
under the session authority and separately verified upstream QUIC TLS. Exact
ALPN `h3` selects bounded HTTP/3 stream, datagram, metadata, and body handling
through existing artifact authorities. Unknown ALPN, zero round-trip
application data, and active migration are refused;
changed endpoints, trust failures, pinning, and unscopable traffic never
downgrade to transparent forwarding. S118 promotes Quinn 0.11.11 to runtime and
adds exact-pinned `h3` 0.0.8 and `h3-quinn` 0.0.10. The lockfile adds those two
packages plus four futures support packages. IPv6 parity remains #315, and Deep
Capture remains incomplete until #334.

S119 closes #315 at the complete IPv6 parity boundary. A Deep Capture plan now
owns one exact IPv4 or IPv6 loopback socket from authorization through bind,
routing, lifecycle, artifacts, and cleanup. IPv4 remains the compatibility
default and IPv6 is explicit. Bracketed and scoped IPv6 literals, mapped-address
canonical ownership, finite staggered dual-stack TCP selection, every supported
transport path, correlation, and separate Doctor readiness preserve address
family without wildcard binding or duplicate observations. S119 adds no
dependency or lockfile package, and Deep Capture remains incomplete until #334.

S120 closes #316 at the exhaustive protocol-classification boundary. One
versioned facade contract separates traffic family, detection, inspectability,
and stable reason across every shipped native protocol path. Application
records and terminal summaries reconcile from retained classifications,
compatibility facts require exact eligible evidence, and typed manifest
omissions retain independent artifact authority. Raw proxy detail remains
unchanged. S120 adds no dependency or lockfile package, calibration remains
#317, bypass policy remains #318, and Deep Capture remains incomplete until
#334.

S121 closes #317 at the complete native calibration boundary. One explicit
measurement is bound to the target, launch case, child-environment route, exact
IPv4 or IPv6 loopback family, selected routing or protocol case, native backend
and version, fragcap version, and target version when available. Store version
10 migrates additively, keeps legacy and conflicting rows append-only, and
centralizes applicability in `fragcap-targets`. Only the latest exact current
applicable routing row authorizes a prepared case, while protocol facts require
the matching S120 classification. S121 adds no dependency or lockfile package;
bypass policy remains #318 and Deep Capture remains incomplete until #334.

S122 closes #318 at the proxy-bypass and local-destination correctness
boundary. One immutable facade policy parses and canonicalizes DNS-domain,
IP, CIDR, port, and IPv6 rules; the selected listener is separate
session infrastructure; and controlled origins remain exact proxy-routed
grants. Uppercase and lowercase child proxy variables are fully plan-owned.
Bypass matches requested authorities before DNS, while every proxied answer is
rechecked by the native destination policy on every attempt. Plan and bundle
evidence expose policy identity, and intentional bypass is scope rather than
proxy loss. S122 adds no dependency or lockfile package, closes Native Deep
Capture milestone 3, and leaves Deep Capture incomplete until #334.
Bare and leading-dot DNS inputs intentionally share domain-boundary semantics;
this supersedes S122's initial exact-name distinction because conventional
`NO_PROXY` clients can broaden a bare domain to its descendants.
Proxy-retained evidence classifies successful, refused, and infrastructure
routes from their terminal outcome. Its bypass count is explicitly unavailable
until packet evidence localizes a direct destination; it is never reported as
a factual zero from proxy silence.

S123 closes #319 at the complete process lifecycle evidence boundary. The
shared capture orchestrator retains a bounded report of the startup snapshot,
managed launch receipt, streamed process starts and exits, declared stage
transitions, watcher loss, and terminal state. The facade reconciles relevant
process instances by PID plus observed creation time and derives socket-owner
intervals only from the existing flow registry. `process-trace.jsonl` is a
versioned crash-readable stream with one final trailer, and that trailer drives
compatibility and manifest finalization, completeness, loss, and correlation.
No target handle, memory right, second attribution mechanism, dependency, or
Deep Capture completion claim is added.

S124 closes #321 at the native Doctor runtime-readiness boundary. One bounded
read-only inventory classifies journaled resources and exact owner records as
healthy, active, stale, cleanup-failed, unknown, or unsupported. A held Windows
session-generation synchronization lease replaces PID-only liveness, so reuse
cannot transfer ownership and no process handle is introduced. Human and JSON
reports derive separate Capture and Deep Capture verdicts from one check set.
Confirmed repair reuses only the existing exact journal recovery plan and no
longer deletes recognized historical sidecars by filename. Legacy owners
require terminal journal proof or explicit repair confirmation, and native
check identifiers derive from session and resource identity rather than list
position; unsupported journal versions use a stable canonical-bundle fallback.
Inventory canonicalizes scan and owner identities before matching them, and a
confirmed header-only legacy recovery writes a terminal journal trailer before
retiring its exact owner record. S124 adds one
already-resolved `windows-sys` feature but no dependency or lockfile package;
packaging validation remains #329 and Deep Capture remains incomplete until
#334.

S125 closes #323 at the native Deep Capture threat-review boundary. The
versioned registry in `docs/security/` maps all shipped trust boundaries,
sensitive assets, and high-risk abuse cases to prevention, detection,
containment, evidence, and exact executable negative tests. `cargo xtask
threat-model` rejects incomplete rows, missing or ignored test references, and
unreviewed changes to the exhaustive protocol-family or direct
`fragcap-proxy` dependency inventories. S125 accepts no residual risk, changes
no runtime path, and adds no dependency package. Fuzzing and the remaining
completion gates remain #324 through #334.

S126 closes #324 at the native parser-fuzzing boundary. A versioned registry
maps twenty fragcap-owned native protocol and artifact surfaces to six bounded
coverage-guided targets, minimized synthetic corpora, deterministic stable
replay, and exact-pinned Linux CI. The owner-local exercise seams call production
parsers and state machines under 64 KiB input and smaller retention caps, with
no listener, network, trust, routing, or process effect. The `fuzz/` workspace
and lockfile are isolated from the product dependency graph. Rustls, h2, h3,
Quinn, httparse, and serde_json remain explicit dependency-owned decoder
boundaries. S126 adds no product dependency or runtime behavior, and Deep
Capture remains incomplete until #334.

S127 closes #325 at the native failure-evidence boundary. One versioned
registry generates before and after scenarios for seven journaled effects and
eight checked lifecycle transitions. Ten controlled failure families execute
through the production coordinator's exact boundary calls while terminal,
artifact, fact, event, cleanup, journal, and shared Doctor recovery truth remain
independent. `cargo xtask failure-matrix` rejects incomplete rows, stale tests,
and source-derived resource, effect, or endpoint-pair lifecycle inventory drift.
Terminal truth retains the ordered edges actually traversed, before-effect rows
prove the adapter was not invoked, and independent fact rows require at least
one evidence-backed append. S127 adds no
dependency, shipped fault switch, destructive host test, or Deep Capture
completion claim. Performance begins under #326.

S128 closes #326 at the bounded native performance-evidence boundary. A
reviewed versioned registry freezes fourteen protocol and payload-retention
rows plus short and manual two-hour soak profiles before measurement. Every
row executes the production native backend in fresh hidden workers, reports a
complete crash-readable identity set, and preserves exact loss and shutdown
truth. Runtime observations now bound failure details and expose connection
task, certificate-cache, and application-queue occupancy. The performance
workspace and lock are isolated from the product dependency graph. S128 adds no
product dependency or completion claim. The final reviewed soak was stopped by
explicit project-owner direction after 1,916 zero-failure case terminals across
4,316 seconds; its raw prefix remains incomplete while the sanitized acceptance
summary records that approval. No recurring soak remains scheduled. Windows integration remains #327, and
Deep Capture remains incomplete until #334.

S129 closes #327 at the finite native Windows integration boundary. One closed
registry maps every required Windows completion domain to a hosted or explicitly
authorized physical row. The runner uses direct argv, hidden finite child
processes created suspended and resumed only inside kill-on-close Windows jobs,
bounded local output, exact capability refusal, staged binary identity, and
content-aware before/after cleanup reconciliation. Physical trust work persists
an exact recovery obligation before mutation and reconciles it before any later
scratch replacement. Raw and summary evidence use closed schemas. Ordinary CI checks
retained evidence structurally; only the release gate enforces age and commit
ancestry. Hosted CI uses the temporary Npcap SDK as
a build input but does not install or publish it, and uploads only a sanitized
summary. Physical evidence covers non-admin refusal, installed Npcap,
current-user trust cleanup, unmodified analyzer consumption, and zero owned
residue. S129 deliberately validates a package-independent staged install
layout to break the #327/#329 dependency cycle. MSI and archive lifecycle,
signatures, checksums, and final contents remain #329. Supply-chain audit #328
is next, and Deep Capture remains incomplete until #334. The runner takes the
already-resolved `windows-sys` 0.36 as a Windows-only tooling dependency for
job-object ownership; it adds no package and changes no product dependency.

S130 closes #328 at the native supply-chain and compatibility boundary. The repository now binds complete all-feature Windows and Linux graphs plus the exact shipped Windows closure to a versioned offline policy, and blocking cargo-deny automation supplies fresh advisory, yanked, unmaintained, unsound, license, ban, and source intelligence. Critical pins, review cadence, compatibility lines, unsafe-review currency, and finite exceptions fail closed. Exact-pinned cargo-cyclonedx and cargo-about produce CycloneDX 1.5 and complete third-party notices, which must reconcile before the existing ZIP and MSI are assembled. S130 adds no product dependency or runtime behavior; package certification remains #329 and Deep Capture remains incomplete until #334.

S131 closes #329 at the final Windows package-certification boundary. A versioned contract binds the three primary downloads and checksum sidecars to the exact six-file ZIP/MSI payload, reviewed size ceilings, x86_64 PE machine and imports, machine-readable native build identity, current unsigned state, exact installer ownership, six finite lifecycle cases, bounded public evidence, and publication order. Pull-request and tag automation build candidate bytes once, certify those final bytes and real installer transitions on fresh Windows, and independently revalidate the transferred bundle before GitHub release creation. Crate publication remains last and separately approved. S131 adds no product runtime dependency; the stable Rust API remains #330 and Deep Capture remains incomplete until #334.

S132 closes #330 at the stable public Rust API boundary. The versioned `fragcap::deep_capture::api` module exposes product-owned configuration, preparation, authorization, lifecycle, routing, native backend, observation, classification, calibration, artifact, recovery, cancellation, and terminal-report contracts without promoting protocol engines or writer implementations. Checked builders provide additive construction, public failures implement the standard Rust error trait, coordinators and injected adapters remain serial and thread-confined, and the cancellation token alone is explicitly `Send` and `Sync`. A compile contract checks the curated inventory and CLI policy path, while a runnable no-CLI controlled example exercises the production native backend with exact cleanup. S132 adds no dependency or package change; final documentation remains #331 and Deep Capture remains incomplete until #334.

S133 closes #375 at the target-discovery integrity boundary and deliberately supersedes the prior plan to assign S133 to #331. Broad discovery and automatic persistence are now separate conserved decisions: Steam application identities remain authoritative, while path candidates require verified engine evidence for hero or Doctor registration. Exact Steam client subtrees are pruned before generic known-root classification. Explicit discovery remains non-persistent and gains a privacy-safe aggregate mode. Historical legacy rows can be previewed and confirmed for atomic removal only when exact tool provenance plus an exact client root, affirmative infrastructure root, stored anchored duplicate, or multi-engine aggregate establish ownership; authored, anchored, incomplete, changed, unrecognized descendants, and ambiguous rows remain. Issue #331 stays open for later documentation work. S133 adds no dependency, schema, or package change.

S139 closes #392 at the pure guided-calibration proposal boundary and deliberately splits XL parent #380 at its reusable policy seam. One stable deterministic facade operation derives strict Steam, direct, or ordered publisher topology from a resolved target, requires caller-supplied complete process evidence before declaring a cold case, applies child-environment and IPv4 defaults, and proposes only useful exact S121 reachability or protocol work with typed limitations and evidence reasons. It performs no target resolution, process enumeration, launch, trust, network, artifact, fact, store, schema, or ordinary-eligibility effect. S139 adds no dependency or package change, and #380 remains open for guided execution.

S140 closes #394 at the bounded guided reachability front-door boundary. `fragcap calibrate` resolves one existing target, obtains one complete query-only Tool Help image snapshot, consumes S139, and either delegates one exact reachability case through the unchanged plan-bound executor or emits stable ready, warm, or refused guidance without session effects. Warm restart remains explicit and reuses S113; durable next commands always use `--id`. S140 adds no dependency, package, schema, trust-policy, ordinary-eligibility, TLS-selection, multi-attempt, automatic-registration, or workflow-persistence change, and #380 remains open.

S141 closes #396 at the one-attempt guided protocol boundary. Repeatable concrete `fragcap calibrate --protocol` values remain measurement requests, current exact reachability gates one first S139 protocol step, and each invocation retains a separately authorized session. Typed terminal observations yield automatic continuation candidates only for the final client, then a fresh exact fact read reports requested, observed, completed, and remaining coverage. Unresolved candidates travel in the next durable command rather than storage. Protocol facts now require final-client ownership and retain the strongest directly observed same-session inspectability value per protocol. S141 adds no dependency, package, artifact or storage schema, automatic registration, internal multi-attempt loop, resume, or completion claim, and #380 remains open.

S142 closes #398 at the confirmation-gated guided registration boundary. Stored target resolution remains authoritative. Only a clean miss reaches the existing S133 discovery composition, and only one exact Steam application identifier or Unicode-aware case-insensitive display name can produce a plan. The plan binds the complete candidate, conserved discovery account and warnings, and effective store, is flushed before default-no or exact structured input, and is recomputed from fresh discovery before the one shared registration operation runs. Changed selection retains its exact ambiguity diagnostic. Registration consent is distinct from Deep Capture authorization. The resulting durable row replaces the discovery selector with its stable identifier throughout S139-S141 without converting executable hints into launch authority, so new discovery rows retain the existing missing-declaration limitation. S142 adds no dependency, package, schema, bulk auto-registration, internal multi-attempt loop, resume, or completion claim, and #380 remains open.

S143 closes #400 at the confirmation-gated Steam client-authoring boundary. Only a durable target with an absent launch field, one positive canonical Steam anchor, and one fresh exact application and install-root discovery candidate can produce the separate plan. The whitespace-free appinfo executable remains proposal evidence until the operator positively asserts that it holds the sockets. Ineligible authority is reported by exact condition. The plan binds the complete target, candidate, conserved discovery, effective store, proposed and resulting values, and a no-effect list. After input, fresh authority must reproduce byte-for-byte before an immediate complete-row conditional transaction fills only the client declaration and authored fidelity; every emitted plan receives a terminal outcome across target re-read, store, and post-update verification failures. Every present value, drift, race, and non-positive response remains unchanged. Registration, setup, and session authorization stay separate. S143 adds no dependency, package, schema, non-Steam topology authoring, internal multi-attempt loop, resume, or completion claim, and #380 remains open.

S144 closes #402 at the bounded guided calibration sequence boundary and deliberately supersedes S141's one-process-per-attempt choice while preserving separate authorization. Every useful reachability or protocol attempt freshly re-resolves the durable target, snapshots process state, reads exact facts, rebuilds S139, derives a distinct bundle, emits a complete S134 plan, and consumes its own response. Only a fresh current positive fact advances to a different exact case. One reachability plus thirteen concrete protocols is the closed bound. Decline, invalid input, interruption, failure, partial evidence, warm state, limitations, target drift, repetition, and bundle refusal stop later effects with exact coverage and continuation. Requested candidates, eligible final-client observations, and current facts remain distinct. S144 adds no dependency, package, storage or artifact schema, non-Steam topology authoring, persistent workflow state, resume, or completion claim, and #380 remains open.

S145 closes #404 at the durable guided calibration pause-and-resume boundary and deliberately supersedes S144's stateless cross-process continuation. Local-store schema version 11 adds one target-bound versioned checkpoint with canonical candidate and coverage sets, a bounded exact-case no-repeat history and attempt ordinal, closed lifecycle and pause vocabularies, and optimistic revision. `calibrate --resume <WORKFLOW_ID>` revalidates the complete target snapshot and rebuilds current process, fact, proposal, recovery, bundle, plan, and response authority. A row left in flight records interruption and starts no effect on its first resume. Login, EULA, gameplay, shutdown, and interruption are explicit no-effect operator pauses; authorization and failure remain exact terminal pauses. No checkpoint contains a plan, response, secret, trust state, endpoint, effect obligation, or compatibility claim. S145 adds no dependency, package, network behavior, artifact schema, non-Steam topology authoring, ambiguity resolution, advanced override, or completion claim, and #380 remains open.

S146 closes #406 at the explicit guided calibration choice and exact-case intent boundary. Ambiguous discovered targets and Steam executable metadata now carry canonical content-derived `candidate-v1` identities rather than positional selection. One current exact identity must narrow the existing confirmation plan, and duplicate, stale, malformed, unknown, already-consumed, or unused values stop before writes or effects. Local-store schema version 12 adds immutable optional launch-case assertion, routing strategy, and address family to each workflow, with prior behavior migrated exactly. Resume cannot mutate those dimensions, a launch assertion cannot contradict current inferred topology, unsupported routing remains a proposal refusal, and IPv6 reuses S119 authority. S146 adds no dependency, package, process control, new routing implementation, trust path, artifact schema, non-Steam topology authoring, or completion claim, and #380 remains open.

S147 closes guided-calibration parent issue #380 at the controlled implementation-acceptance boundary. A versioned registry maps all thirteen criteria to exact non-ignored Rust tests and the ordinary Linux and Windows CI gates validate its complete inventory and source currency. The audit adds a separate confirmation-gated plan for choosing one exact ambiguous non-Steam client-only launch entry, without rewriting Steam or publisher chains; store version 13 adds update and anti-cheat to the no-effect pause vocabulary while preserving version 12 checkpoints exactly. Controlled tests prove inferred direct, Steam, and publisher defaults, complete visible plan authority, durable resume, refusal, cleanup, coverage, and ordinary Deep Capture handoff. S147 adds no dependency, lockfile package, network behavior, trust path, or artifact schema. It does not close general Deep Capture issue #334, and it did not demonstrate live game compatibility. Optional real-game validation belongs only to the operator against an already published release.

S148 closes #379 at the embedded Deep Capture workflow-discovery boundary. Root, Doctor, target, calibration, Deep Capture, and bundle long help form one first-session journey with complete parser-checked Steam and direct or publisher examples. The Deep Capture page orders ordinary controls before advanced and sensitive controls, states exact-case compatibility and certificate-pinning limits, and labels sensitive artifacts. Human pre-session refusals and cleanup failures provide one bounded next command while JSON and runtime terminal contracts remain unchanged. S148 adds no dependency, lockfile package, schema, network, trust, target-launch, or sensitive-data behavior. General Deep Capture issue #334 remains open.

**Current completion policy.** The verified v0.10.2 release contains the native
Deep Capture implementation and current documentation boundary completed through
S159. Constitution 1.5.0 retires standing verification issues: implementation
issues close when their scoped behavior, documentation, and repository-controlled
gates are complete. Later failures observed against an active release become
specific defects. This completion state does not claim universal target
compatibility or an independent security audit.

S048 added `winresource`, the workspace's first build-dependency, to stamp the
Windows exe's version resource so `Get-Command fragcap` reports the real version
rather than `0.0.0.0` (issue #104). It is taken with `default-features = false`,
which is the load-bearing choice: the default `toml` feature pulls the `toml` crate,
which declares Rust 1.85 and would break the 1.82 MSRV gate exactly as it did in
S05, so it is dropped and every VERSIONINFO field is set through the API instead.
The delta to `Cargo.lock` is then exactly two packages, `winresource` and its one
transitive `version_check`, both MIT or Apache-2.0; no `toml`. It lives only under
`fragcap-cli`'s `cfg(windows)` build-dependencies, so a non-windows or cross build
never compiles it, and `cargo xtask deps` ignores build-dependencies, so the first
`[build-dependencies]` does not touch the runtime-graph gate; the only new gate
interaction is MSRV, verified green under 1.82. `embed-resource` was rejected because
its `toml` dependency is unconditional (no feature switch) and it carries a larger
graph; a hand-rolled `.rc` plus the SDK resource compiler was kept only as the
fallback had `winresource` failed the 1.82 floor, which it did not.

S051 added four, all on `fragcap-targets` alone and all non-optional there (the
crate is the unit gated at the facade behind `targets`, the same arrangement as
`rusqlite`, so a default build and the 1.82 MSRV gate compile none of them). The
lock delta is nine crates: `blake3` and its graph (`arrayref`, `arrayvec`,
`constant_time_eq`, `cpufeatures`), `unicode-normalization` with `tinyvec` and
`tinyvec_macros`, and `unicode-properties`; `getrandom` was already present, so
it adds only a direct edge. `blake3` computes the 63-bit anchor identifier, a
durable exported contract the handoff plan names it for; reusing the hand-rolled
SHA-256 was rejected because a durable id contract deserves the algorithm named,
and hand-rolling BLAKE3 was rejected because a wrong identity hash is a P-9 defect
that ships silently. NFKD and the Unicode general categories are large generated
tables, so `unicode-normalization` and `unicode-properties` are the
absurd-transcription case dependencies exist to avoid; a slug crate was rejected
because it would not reproduce the exact Appendix A vectors. `blake3` is
`CC0-1.0 OR Apache-2.0` (the OR resolves to the allowlisted Apache-2.0); every
other crate offers MIT/Apache/BSD/Zlib. `default-features = false` on `blake3`
drops the `std` feature the one-shot `blake3::hash` does not need; `rayon` is a
separate non-default feature never enabled.

S03, S04, S06, S08, S052, and S053 added none. The parser is arithmetic over a byte
slice, a pcap file is a header and a run of records, the attribution script format
is deliberately trivial, and pcapng is length-prefixed binary over a byte sink.

S053 (the data-driven detection signatures) not only added no dependency, it
removed one thing worth recording: the vendored SteamDB `FileDetectionRuleSets`
asset (`crates/fragcap-profile/assets/steamdb/`, MIT, hash-locked) and the
`fragcap-profile::technologies` module that compiled it, along with the crate's
hand-rolled `sha256` module that existed only to integrity-lock those bytes.
Detection moved from that embedded ruleset to a `signature` table in the catalog
database, matched by a generic matcher. The matcher and the `Signature` value type
live in `fragcap-profile` (the one crate both `fragcap-steam` and `fragcap-targets`
already depend on, so both detection consumers reach it with no new edge); the
table, its seed, and the discovery classifier live in `fragcap-targets`;
`fragcap-steam`'s scaffold takes an injected finding set rather than a new edge to
its sibling. The catalog schema advanced from version 4 to version 5 for the
`signature` table. Filename, directory-shape, and PE-version-string matching are
evaluated; the PE reader hand-parses a binary's version resource over its own bytes
(no `goblin`/`object` crate, no OS call), consistent with the hand-rolled pcap and
pcapng parsers. The binary-marker kind is carried but inert.

S052 (the TargetSource discovery seam and tiers) is the other worth noting for what
it did not add. The discovery model, the seam, the account, the known-roots and
user-pointed sources, the directory-shape classifier seam, and the volume
eligibility store, is pure computation and SQLite over crates already in the graph,
so it lands in `fragcap-targets` with no new dependency. Its two platform adapters,
the Steam walk and the Win32 fixed-volume inventory, land in the `fragcap` facade,
the one crate that already depends on both `fragcap-steam` and `fragcap-targets`, so
they add no new inter-crate edge either; the volume inventory reuses the
already-pinned `windows-sys` 0.36 (as a direct facade dependency behind
`cfg(windows)`, adding no `Cargo.lock` package). The schema advanced from version 3
to version 4 for the `volume_eligibility` table, and `TargetsError` gained a
`Discovery` variant for a whole-run source failure.

S08 is the one worth spelling out, because a concurrency crate is the obvious
reach and it would not have helped. Section 12.4 needs bounded, drop-oldest, and
a producer that never waits, together. The standard library's channels are
either unbounded or blocking, and their non-blocking form fails rather than
evicting, which is drop-newest. A third-party bounded channel has the same two
shapes and would still leave the eviction to be written by hand. The buffer is
therefore a `VecDeque` behind a `Mutex` and a `Condvar`, and a proposal to add
`crossbeam` or an async runtime here should say which of those three properties
it thinks the dependency supplies.

S05 is the other one worth spelling out, because it added two and the obvious
choice was not available. `toml` declares Rust 1.85 against this workspace's
1.82 minimum, and pinning it to `~1.0` does not help: `toml_parser` resolves to
1.1.3 underneath and declares 1.85 too. `toml-span` declares 1.70, brings one
transitive crate, has no serde in its graph, and carries the byte spans the
diagnostics are built on. A serde-derived deserializer was never available on
its own terms either: it returns the first error and stops, and section 15.4
requires every problem in one report. `regex` is taken with default features off
because the engine that validates a `path_regex` must be the engine that
evaluates it in S12, and because `aho-corasick` and `memchr` accelerate scanning
large haystacks while a haystack here is one image path. `regex-lite` was
rejected for reduced Unicode support against paths that can carry non-ASCII.

The `exe` glob matcher stays hand-rolled despite both, and the pairing only
looks inconsistent: section 15.4 needs glob intersection, every glob crate
answers glob matching, and a dependency would leave the harder half to be
written anyway. A proposal to replace it should say how it decides whether two
patterns can match one name.

`toml-span` does not implement TOML datetimes, which its own documentation
states and which the S05 analyze gate caught contradicting that slice's first
requirement. No key in schema version 1 has a datetime type, so the divergence
is confined to profiles that are invalid anyway; it is pinned by a test rather
than left in prose.

S09 is the third worth spelling out, and it broke the project's usual pattern of
adding nothing. The alternative to a dependency here is not arithmetic over a
byte slice, as it was in S03 and S06, but a C ABI whose struct layouts must be
transcribed by hand with nothing checking them against the header. A wrong
offset in the packet header yields plausible timestamps that are wrong, which is
the P-9 failure no test over synthetic data catches. `pcap` is MIT or Apache-2.0
across its whole graph and declares Rust 1.64.

Two things about it are worth keeping in working memory. **`libloading` is
pinned to the 0.8 line by `pcap`, and `libloading` 0.9 declares Rust 1.88**, so
taking it directly would break `cargo xtask msrv` in a check most contributors
cannot run locally. And **`pcap` can transmit, and fragcap never does**: `cargo
xtask lint` fails if any fragcap source names a transmit call, so the P-1
argument is mechanical rather than remembered.

S10 added two and both need their argument kept.

**`arc-swap` supplies one property: a reader that a writer cannot block.**
Specification section 11.6 requires the capture thread to read the current
attribution snapshot without locking while the control thread replaces it. The
tempting alternative is `RwLock<Arc<Index>>`, and it is a lock: a reader can
block behind a writer, and the reader here is the acquisition path section 11.6
exists to keep unblocked. It would satisfy a test and not the requirement,
which is worse than failing both because it looks like the requirement was met.
A hand-rolled `AtomicPtr` is correct and needs a reclamation scheme in `unsafe`,
in a workspace that has none outside a platform binding. A proposal to drop it
should answer whether a reader may be blocked at all, not whether a read lock is
fast enough.

Note that it adds **two** packages, not one: it has a build dependency on
`rustversion`. The planning research said one, from reading an empty
`[dependencies]` table without looking at `[build-dependencies]`. Recorded
because an audit that makes that mistake under-reports every proc macro in the
graph.

**`windows-sys` is pinned to 0.36 because `pcap` already resolves it there**, so
it adds no package to `Cargo.lock` at all. Taking the current line would put a
second complete `windows-sys` tree in the graph for declarations that have not
changed. If `pcap` later requires a newer line the graph gains a second copy,
which is Cargo working correctly rather than a defect.

Two further things about it. It is **unrelated to npcap**: the IP Helper API
ships with the operating system, which is why its feature is `socket-table`
rather than `live` and why that backend runs on a machine with no capture
driver. And the alternative to it is the same C ABI transcription S09 rejected:
a wrong offset in `MIB_TCPROW_OWNER_MODULE` yields a plausible process
identifier that is wrong.

S07's writer is hand-rolled and its `serde_json` was test-only on purpose:
verification is worth more the less it shares with what it verifies. S25 promoted
`serde_json` to a runtime dependency of `fragcap-profile`, and the argument
survives because the roles do not overlap: the pcapng and JSON Lines writers are
still hand-rolled and still verified by a test-only `serde_json`, while the new
runtime use only parses an input target file to a `Value` for the hand-rolled
master-schema validator. S25 evaluated taking a JSON Schema validator crate
(`boon`) instead and rejected it: it adds 42 transitive crates (the ICU4X stack
via `url`/`idna`) for machinery the schema does not use. The ecosystem value is
in publishing the schema document, not in consuming a validator, so validation is
hand-rolled like the glob matcher and the writers, and `serde_json` is the only
new crate (already in the graph, so `Cargo.lock` is unchanged).

S026 moved the profile format itself from TOML to JSON, which removed `toml-span`
from `fragcap-profile` entirely (the format it parsed no longer exists) and
promoted `serde_json` to a runtime dependency of `fragcap-steam` and `fragcap-cli`
as well, so the Steam scaffold and the ad-hoc `tap` build their JSON through it
rather than by hand. No crate is added to `Cargo.lock` by any of these, and one
(`toml-span`, and its one transitive crate) is removed. The profile-load path
reuses the S025 `jsonschema` validator for structural conformance and keeps only
the checks a schema cannot express (glob, regex, and duration compilation and the
semantic graph checks), so there is one structural implementation bound to the
published schema.

S034 added `rusqlite`, the first embedded-database dependency, and it is worth
spelling out because the obvious way to take it is wrong. rusqlite 0.40's default
features enable a WebAssembly FFI backend that drags roughly fourteen packages
(the wasm-bindgen stack, `js-sys`, `thiserror`, `bumpalo`) into `Cargo.lock` for
machinery this project never runs; taken with `default-features = false` and only
`bundled`, the delta is six packages: `rusqlite`, `libsqlite3-sys`,
`fallible-iterator`, `fallible-streaming-iterator`, `smallvec`, and `vcpkg`, with
`cc`, `bitflags`, `shlex`, `find-msvc-tools`, and `pkg-config` already in the graph
via `pcap`. `bundled` compiles the SQLite amalgamation through `cc`, so the store
needs no system libsqlite3 and the build is deterministic on a bare Windows
runner; the bundled SQLite carries JSON1. The alternative to the dependency is not
arithmetic over a byte slice but a hand-rolled indexed, transactional on-disk
format, which leaves the harder half to be written; `sqlx` was rejected for
bringing an async runtime and a far larger graph for a synchronous single-file
store. Every crate in the delta is MIT or Apache-2.0; the bundled SQLite
amalgamation is public-domain C compiled by the MIT `libsqlite3-sys`, so
`cargo deny` reads it as MIT and it imposes no attribution obligation. None of the
six declares a `rust-version`, and all compile under Rust 1.82, verified by
building through `rustup run 1.82`; it is taken as a `0.40` range with
`cargo xtask msrv` as the standing gate rather than exact-pinned, because unlike
`clap` nothing in the graph actively breaks the floor today. It is optional and
off at the facade behind the `targets` feature, so a default library build
compiles no SQLite engine, and it lands only in `fragcap-targets`, never in
`fragcap-core`.

S035 added `http_req`, the first HTTP client, for the targets hint database's live
catalog seeder, and the choice was forced by two constraints most 2025-era clients
fail. The license allowlist eliminated the rustls path: `minreq` with its `https`
feature is otherwise the minimal choice, but it forces `webpki-roots`, whose bundled
Mozilla root store is CDLA-Permissive-2.0, outside the allowed set; native-tls uses
the operating system trust store (schannel on Windows) and bundles no roots. The
no-gratuitous-graph rule eliminated every client built on the `url` crate: `ureq`
and `attohttpc` pull `idna` 1.x and the whole ICU4X stack, measured at 42 packages,
the same graph S025 rejected `boon` for. `http_req` does its own URL parsing, so
with `default-features = false, features = ["native-tls"]` it adds 18 packages, no
ICU4X and no `ring`, every one MIT or Apache-2.0. MSRV turned out not to bind it:
the `net` feature is off by default and `cargo xtask msrv` builds default features
only, so `http_req` (and a transitive `zeroize` that declares edition 2024) is never
compiled under 1.82, exactly as `pcap` behind `live` is not. Verified by building
net-off under 1.82 and net-on under the pinned toolchain. `http_req` is smaller and
less widely used than `ureq`; the risk is bounded because it sits behind the
`CatalogSource` trait (replacing it is a one-module change) and is compiled but never
run in continuous integration, so a client regression can break neither the default
build nor the tested pipeline. It lands only in `fragcap-targets`, never in
`fragcap-core`.

`fragcap-core` may depend only on crates named in the allowlist in
`xtask/src/deps.rs`, which is checked mechanically. Note that `cargo xtask
deps` ignores `[dev-dependencies]` by design, so a dev-dependency on a sibling
crate would pass the gate; S06 and S07 both keep their corpus tests in the
`fragcap` facade for that reason.

The remote is `origin`, at `https://github.com/h8rt3rmin8r/fragcap`. S01
integrated through pull request #1.

**A check that has not run is not a check that passed, and neither is to be
reported as green until someone has watched it.** That rule is standing and does
not expire when the list below empties. What follows is the current state of the
checks and demonstrations that rule has governed, each with the evidence that
discharged it or with what would discharge it. Verify before repeating any of
it.

Two kinds of claim appear below and they carry evidence differently. A claim
about something **observed once** (a workflow run, a manual demonstration) must
name its date, and one without a date is a claim to distrust. A claim about how
a check **behaves** is invariant and carries no date; it names instead how to
see the behavior for yourself. Do not read a missing date on the second kind as
the defect the first kind's date exists to prevent.

Discharged:

- **`platform` and `audit` have both run, and both are green.** They were red
  for a runner reason rather than a code reason during the GitHub incident of
  2026-08-06, and stayed unwatched for some time after. As of 2026-08-20 `audit`
  has two scheduled runs, 2026-08-10 and 2026-08-17, both green; `platform` has
  85 runs, 79 green, most recently 2026-08-19. Read as an accounting of the
  workflows, not of what runs inside them: `platform` going green does **not**
  mean its Tier 2 steps executed, for the reason in the outstanding item below.
- **The minimum-toolchain check runs for real.** Until S02 it built with the
  pinned toolchain and reported success, which said nothing about the declared
  minimum. It now builds through the workspace's declared minimum (1.88 as of
  S102) and exits 2 when that
  toolchain is absent, so a check that did not run can no longer look like one
  that passed. This is the clearest illustration of the rule above.
- **The npcap SDK acquisition step has run, and the live source links.** Both
  were first exercised on pull request 12, watched to completion. What that
  proves is that the kit is acquired at build time and that `fragcap-capture
  --features live` compiles and links against `wpcap.lib`.
- **`cargo deny` has run.** The `audit` workflow owns it, and that workflow ran
  green on 2026-08-10 and 2026-08-17. Before those runs its licenses had only
  been verified by hand against the allowlist.
- **Live capture has been executed, manually, on a developer machine with npcap
  installed.** On 2026-08-20 a `fragcap capture --launch` run against a Steam
  title ran 16 minutes wall clock, captured 18,234 packets, and wrote 16,427 of
  them to a pcapng. Managed launch, stage matching, the ETW process watch,
  socket-table attribution, kernel filter narrowing (observed engaging at
  t+22.5s), and a graceful `terminal-stage-exited` shutdown all ran. That run is
  also what produced issues #184, #185, and #186, so it demonstrated the
  pipeline and found real defects in the same pass.
- **The socket table backend has run.** S10's tier 2 tests were executed to
  completion on a Windows developer machine: a real socket opened, found in the
  real socket table, attributed to the process that opened it, and then closed
  and observed as a retained attribution. It was cheap for one reason worth
  remembering: the backend needs no capture driver and no elevation, so there is
  no external dependency between the test and the machine. Its workflow step is
  likewise the first in `platform.yml` that can go green on a bare runner.

Still outstanding, with what would discharge it:

- **Live capture is not exercised in continuous integration, and a green
  `platform` run does not demonstrate it.** The npcap SDK supplies the import
  library; `wpcap.dll` ships with the npcap driver, and a binary linked against
  `wpcap.lib` will not start without it. A runner with no npcap installed exits
  with STATUS_DLL_NOT_FOUND before `main`, which is how S09 found this. Tier 2
  tests therefore do not run in continuous integration, and the workflow says so
  rather than appearing green over nothing, which is correct and should stay.
  **Installing npcap on a runner would not, on its own, discharge this.** The
  Tier 2 tests degrade gracefully rather than failing when the environment is
  not there: `crates/fragcap-capture/tests/live.rs` prints a reason and returns,
  because Rust's harness has no skip and a hard failure would make the `live`
  feature unusable for local development. A test that returned early still
  passes, so a green Tier 2 step can mean the driver was found and used, or that
  every test declined to run. Discharging this therefore needs all of: npcap
  present, installed **with loopback capture support**, a runner with enough
  privilege to open the interface, and the test output read to confirm packets
  were actually captured rather than skipped. Another manual run discharges
  nothing here, because the claim is about continuous integration. Installing
  npcap on a runner remains a licensing decision for the operator.

## Mermaid diagram layout

- Lay out Mermaid diagrams from top to bottom. For flowcharts, use `flowchart TB`; for nested subgraphs with an explicit direction, use `direction TB`.
- Do not use left-to-right, right-to-left, or bottom-to-top flow directions (`LR`, `RL`, or `BT`) unless the user explicitly requests one for a specific diagram.
- Keep the primary reading order vertically stacked. When a diagram would become too wide, split it into multiple focused diagrams or vertically arranged subgraphs instead of changing it to a horizontal layout.
- Treat top-to-bottom layout as a required project convention for every new or modified Mermaid diagram, not as an optional formatting preference.
- Apply this convention only to project-authored diagrams. Do not reject, rewrite, or warn about a different valid direction contained in a user-owned file being processed by the product.

## GitHub planning and slice composition

- Bundle as many compatible GitHub Issues into one implementation slice as can be completed, validated, and reviewed coherently.
- Do not default to one GitHub Issue per implementation slice. Split work only when dependencies, risk, reviewability, platform boundaries, conflicting validation needs, or independent delivery value make separate slices materially clearer or safer.
- Preserve issue-level traceability inside a bundled slice by naming every included issue, satisfying each issue's acceptance criteria, and reporting any issue that remains incomplete instead of closing it implicitly.
- Prefer slices that deliver a meaningful end-to-end capability or release increment over artificially narrow issue-by-issue churn.
- Do not close an issue merely because it was included in a slice. Close it after its scoped acceptance criteria and repository-controlled gates are complete.
- Do not keep an implementation issue open, or create a standing issue, solely to await future operator testing, field measurement, independent review, release observation, or unspecified confirmation. File a concrete defect against the affected active release when an actual failure is observed.
- Treat native GitHub Issues, labels, and milestones as the authoritative project-management surface unless the repository explicitly designates another system.
- When approved specifications, plans, requirements, review findings, or implementation discoveries create actionable work, proactively create or update the corresponding GitHub planning records. Do not leave durable work tracked only in chat, temporary notes, or an implementation plan.
- Before creating or modifying GitHub records, verify that the local Git remote identifies the intended repository and inspect the repository's existing issues, milestones, labels, title prefixes, sibling repositories, and organizational conventions.
- Search open and closed issues before creating anything. Reuse or update an existing issue when it already represents the work, and never create a duplicate merely because its wording differs.
- Organize substantial work under outcome-oriented or release-oriented milestones. Give every planned issue the appropriate milestone unless the repository convention explicitly permits an unmilestoned backlog.
- Use coordinator or epic issues for work spanning several child issues or milestones. Each child issue must identify its parent, and each coordinator issue must maintain a linked child-issue index and a completion checklist.
- Record dependencies with explicit GitHub issue references. State what an issue depends on, what it blocks when useful, and the order in which dependent work can safely proceed.
- Give every issue a specific outcome, bounded scope, acceptance criteria, dependency section, and links to the specifications, decisions, incidents, or review findings that authorize it.
- Apply the repository's established label taxonomy consistently. Prefer structured label families for work type, functional area, priority, and estimated effort when those families exist.
- Treat "tags" as GitHub labels. Do not create synonymous, differently punctuated, or differently capitalized labels when an existing label already represents the same category.
- Create or revise labels when the roadmap introduces a durable new category. Every label must have a concise description, an intentional color, and a scope that does not overlap confusingly with existing labels.
- Follow the repository's established title-prefix convention, such as lifecycle, stability, release-stage, or work-type prefixes. Inspect existing usage before selecting a prefix, apply it consistently, and do not invent a new prefix for a single issue.
- Do not invent milestone deadlines, release dates, priorities, assignees, or completion claims without supporting project authority.
- Keep planned capabilities visibly distinct from shipped capabilities. Closing an issue or milestone must not cause documentation, associations, release notes, or public claims to advertise behavior that has not passed the repository's implementation and release gates.
- When completed historical work must be represented, create a clearly identified retrospective issue or milestone, attach the available implementation and release evidence, and close it as completed without rewriting project history.
- After bulk creation or reorganization, audit the complete planning surface for duplicate titles, missing milestones, missing required labels, broken issue references, missing parent links, invalid dependency ordering, and incorrect open or closed states.
- Prefer idempotent automation for bulk GitHub management. Match existing records by stable identity or exact canonical title so an interrupted run can resume without creating duplicates.
- Never create, modify, close, or reorganize issues in a repository that does not match the verified Git remote or the repository explicitly named by the user.

## Spec-driven development workflow (spec-kit)

Every slice MUST be spec'd through the spec-kit framework before
implementation. The slice ordering document scopes a slice but never
substitutes for its spec.

The engine is shared and agent-neutral; drive it the same way regardless of
which agent you are:

- Templates: `.specify/templates/` (`spec-template.md`, `plan-template.md`,
  `tasks-template.md`, `checklist-template.md`, `constitution-template.md`)
- Scripts: `.specify/scripts/bash/` (`create-new-feature.sh`, `setup-plan.sh`,
  `setup-tasks.sh`, `check-prerequisites.sh`, `common.sh`)
- Workflow registry: `.specify/workflows/workflow-registry.json`
- Constitution (the gate every phase checks against):
  `.specify/memory/constitution.md`

The full cycle, run end to end per slice:

1. **specify** - create or update the feature spec from the slice intent.
2. **clarify** - resolve underspecified areas; encode answers back into the
   spec.
3. **checklist** - generate a slice-appropriate quality checklist.
4. **plan** - produce design artifacts into the feature directory.
5. **tasks** - generate a dependency-ordered `tasks.md`.
6. **analyze** - non-destructive cross-artifact consistency check. This gate
   MUST pass and MUST NOT be weakened or skipped.
7. **implement** - execute `tasks.md`.
8. **verify** - run the full gate set in the foreground (see below).
9. **commit** - stage only the slice's files, add a changelog fragment under
   `changelog.d/`, and commit. `.specify/feature.json` is local, gitignored
   state; never stage it.

Agents with native spec-kit command wrappers may invoke those. Four surfaces
are installed and all drive the same `.specify/` engine:

| Agent | Command surface |
| --- | --- |
| Claude Code | `.claude/skills/speckit-*` |
| Codex | `.agents/skills/speckit-*` |
| Cursor | `.cursor/skills/speckit-*` |
| opencode | `.opencode/commands/speckit.*` |

Agents without a wrapper should follow the phases above directly against the
templates and scripts. The result is identical; the wrappers are convenience,
not capability.

Do not re-point or hand-edit `.specify/integration.json` or
`.specify/init-options.json`. Those record the generated command surfaces and
are regenerated by the spec-kit CLI.

## Skills

`skills/README.md` is the authority for this surface: the admission test, the
add and remove procedures, and the gate. What follows is the policy summary,
not a substitute for it.

Portable skill content is vendored in `.agents/skills/` and committed, with
provenance in `skills-lock.json`. First-party skills authored for this
repository live in `skills/`. There are none yet.

The vendored set comes from the Apache-2.0 [ShruggieTech skills repository](https://github.com/shruggietech/skills). A skill is admitted if a named constitution principle binds the project to it or a repository gate executes it. Workflowy is a specific owner-directed exception for project continuity. Each lock entry names its source release. See S071 for the consolidation that established the general rule.

A skill is checked against P-1 before it is vendored. A skill that teaches a
denylisted technique does not land here, whatever else it is useful for. It is
then copied in unmodified: an edited vendored copy is no longer the standard it
claims to be, and `skills/README.md` records what that cost last time.

Codex reads `.agents/skills/` directly. Claude Code and Cursor read their own
directories, which an external skills CLI populates with machine-local symlinks;
those are gitignored because they carry absolute paths, the CLI is not part of
this repository, and **a checkout may carry none of them at all**. Nothing here
depends on their existing. Spec-kit's own generated `speckit-*` skills are real
tracked files in every surface and are the exception.

`cargo xtask skills` holds the directory, the lock, and git's index to
agreement. It does not verify hashes; `skills/README.md` says why.

## Workflowy

This project opts into the `workflowy` skill and its private agent workspace.
Load the skill when available. Use the operator's project link or find this
repo or folder under **AI Agent Workspace > PROJECTS**. Reuse its branch or
insert it alphabetically. Search **STANDARDS** by title or topic tag. Read the
applicable rules, defaults, and scopes before governed work.

Use normal bullets for candid discussion, drafts, decisions, and evidence.
Never store work in Workflowy comments or comment drafts. Give `info` exactly
three direct children: `tags`, `links`, and `details`. Put purpose, current state,
next actions, blockers, and supporting evidence under `details`.
Use lowercase letters and underscores for reusable field names. Use inline
code for exact technical literals. Link to the exact canonical finding or evidence.
Git and the established tracker govern official progress where used.
Otherwise use the project artifacts. The operator decides what is published.

In `notes`, keep major sessions and substantive updates as a flat, oldest-first
list. Use only the ISO 8601 date or timestamp as the title. Retain the finest
supported precision and offset. Put the description, scope tags, and prose
under `title`, `tags`, and `details`. Use label-only field bullets with each
value or link nested in its own bullet. Require the Workflowy bullet format
for fields and values. Only the contents of `details` may use other formats.
Keep tags out of names and other fields. Use one hashtag per `tags` value.
Put any project-level tags in `info > tags`. Link related updates. The operator
owns timeline construction. Agents record dates without creating timeline
metadata, views, saved searches, or exports.

For Spec Kit, use one direct `spec-kit` bullet per formal slice in code order.
Use only its code and short title. Nest the verified date under `date` and
the documented epic under `epic` when applicable. Use the skill for shared
reference records, migration, and precise field rules.

Desktop MCP requires a running, signed-in Workflowy app with Local MCP
enabled and a connected client. A cloud or other nonlocal agent uses a
separately configured, operator-authorized connector when available. Confirm
the destination and read back writes. If no connector is available, continue
under the available instructions and provide an appropriately private,
ready-to-paste nested outline with its exact destination. Mark it unsynced.

## Non-negotiables

Every application-authored human multi-column report MUST use actual emitted display-cell widths and a gap of exactly four spaces beyond the maximum preceding column width, for every adjacent column pair. Include headings, delimiters, optional/indexed labels, Unicode, ANSI styling, stdout/stderr, and continuation rows. Use the shared `fragcap-cli::display` layout; narrow terminals retain anchors and exact tokens rather than reducing gaps or truncating values. Any development-time exception requires explicit operator permission. Preserve structured schemas and machine protocols independently.

These restate the constitution's sharpest edges. The constitution is
authoritative; this list is the one to keep in working memory.

- **The technique boundaries are exact.** Capture stays passive. Deliberately selected Deep Capture may use the official signed WinDivert component for a bounded direct route after exact authorization, isolation, and cleanup are implemented. A finite prearmed TCP/UDP handle may briefly intercept unrelated packets solely to reinject them promptly after header-only candidacy classification and without application-payload inspection or retention; selected routing still requires exact client and destination proof, a progress watchdog, and measured continuity. No target code injection, function hooking, process handles carrying memory-read rights, layered service providers, in-place game-file modification, or memory-derived TLS key extraction is permitted. Proxy-owned key logging remains separate; voluntary application-supported key export is research, not a shipped capability. A driver signature alone proves neither target scope nor anti-cheat compatibility. See constitution P-1 and specification section 19 before changing route behavior.
- **Any process handle states its access rights explicitly at the call site.**
  A request carrying memory rights fails review.
- **`fragcap-core` takes no platform-specific dependency.** Dependencies flow
  concrete toward abstract, and continuous integration proves core builds for
  a target with no capture backend.
- **Every discard path has a named counter.** A dropped packet that is not
  counted and surfaced is a defect.
- **npcap is never bundled, hosted, embedded, or redistributed by fragcap, and
  its SDK is never vendored.** fragcap detects it and reports its absence with the
  official download location. It may fetch and launch the vendor's own signed
  installer, storing nothing of it in any fragcap artifact, only under an explicit
  interactive confirmation (as in `doctor --fix`); absent that confirmation, and in
  any non-interactive or machine-readable context, it neither fetches nor launches.
  This carve-out was authorized in constitution 1.3.0 (slice S056); the
  redistribution, bundling, and SDK-vendoring prohibitions remain absolute.
- **Compatibility outranks richness.** Output stays readable by unmodified
  analyzers.
- **A new term gets a glossary entry in the same change that introduces it.**
- **Wrappers stay thin.** A wrapper that needs to parse output means a missing
  capability in Rust.
- **Pinned artifacts change only with a dated decision recorded in
  `CHANGELOG.md`:** `.github/workflows/**`, `rust-toolchain.toml`,
  `release.toml`, `scripts/**`, and release documentation. Write the decision
  as a `changelog.d/<key>.decisions.md` fragment; `CHANGELOG.md` is assembled
  from those fragments at release time, and editing it from a feature branch
  conflicts with every other concurrent pull request. `release.toml` now exists
  (added 2026-08-08 with the release automation), so the rule binds it.
- **All text files are UTF-8 without BOM with LF line endings. No em-dashes or
  en-dashes anywhere, including code comments.**
- **Never introduce hard wrapping in Markdown files.** Keep each prose paragraph and each list item you author or modify on one source line, regardless of length. Display wrapping belongs to the renderer. Tables, URLs, headings, link definitions, and fenced blocks also remain intact. Existing wrapped prose is migration debt, not a pattern to copy or an invitation to rewrite unrelated historical files from a feature branch.
- **Release notes are short AI-written summaries, never changelog extracts.** Before cutting a release tag, an AI must synthesize `release-notes/v<version>.md` from the completed release record, emphasizing only user-relevant highlights. The file must end with guidance and a link to the complete tagged changelog. `cargo xtask notes <version>` enforces the required file, structure, link, and one-screen length budget and has no changelog-copy fallback.

## Verification discipline

Run verification in the foreground and watch it to completion. Never background
it, never infer a result you did not read.

The gate set, all of which `cargo xtask ci` runs in order:

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo run -p xtask -- test-clean --workspace --locked
cargo xtask lint          # repository conventions, CONVENTIONS.md
cargo xtask deps          # dependency direction, specification section 8.3
cargo xtask license       # per-crate license text for registry publication
```

Two further checks are not in `ci` because they need a target or a toolchain
the runner may not have: `cargo xtask neutral` (constitution P-2) and
`cargo xtask msrv`. Both exit 2 rather than 0 when they cannot run.

The documentation linter and the shell wrapper compliance checkers arrive with
the slices that own them.

Automated, package-certification, controlled application, and installed-product tests own their exact temporary files, downloads, helpers, and child outputs and close them on success, assertion failure, and timeout. The `test-clean` command prints its effective canonical temporary root, runs Cargo tests under that root, and fails when any newly owned child remains. An assertion result and cleanup result are separate facts. If the command reports residue, use `cargo run -p xtask -- test-clean-inspect <EXACT-ROOT>` for read-only inventory; verify the owner marker, inactive processes, and native recovery obligations before any manual removal. Never delete by a shared prefix or treat an interrupted run as clean. Use supported product cleanup for eligible native bundles after evidence is consumed. Record unresolved paths in the handoff, including any redirected physical location.

**Claims require evidence.** Do not report a slice complete, a test passing, or
a defect fixed without having run the command and read its output. If tests
fail, say so and include the output. If a step was skipped, say that. Reporting
an unverified success is worse than reporting a known failure, because it
removes the operator's ability to trust any other report.

## Installed-product field-test discipline

A request to test an installed Fragcap build authorizes its native outputs at documented defaults, not an agent-selected audit tree. Use the shipped default target stores and generated session bundle, and exercise native retention and cleanup without silently setting `--bundle`, store-path flags, `FRAGCAP_SESSION_DIR`, profile-root overrides, or alternate application-data roots. Do not create or leave test-specific reports, transcripts, duplicate logs, downloads, helpers, or build scratch at a chosen local path without the owner's explicit, path-specific authorization. If a different path is technically necessary, disclose the exact path and changed behavior and obtain agreement before using it; that result cannot prove the default installed journey.

Keep conclusions in the conversation and concrete privacy-scrubbed findings in GitHub issues. Retain native session evidence under the product's own rules, remove transient agent files after use, and never move or delete native bundles or captures without proving exact path, inactive ownership, and settled recovery obligations. Use supported product cleanup when available; preserve path-bound owner records, manifests, journals, recipient access, and Doctor inventory. Report a refused cleanup instead of trying another deletion mechanism. In the handoff, name the effective canonical store, session-registry, and bundle paths, actual retained artifact names, cleanup performed, and any residual; mark an unproven location unverified. A packaged agent host can redirect writes into `LocalCache` even when `%APPDATA%` and `%LOCALAPPDATA%` look ordinary. Reviewers must not accept a custom-path run as evidence of default placement or retention. See the worked default-path example in `CONTRIBUTING.md`.

## Deciding versus asking

Default to deciding: enumerate the alternatives, evaluate them against the
constitution, the master specification, and the slice scope, pick the best,
proceed, and record the rationale in the slice.

Halt to the operator only when no option is clearly best on an irreversible or
architecture-defining choice, the slice intent is genuinely ambiguous, or a
constitution conflict needs a human call. A P-1 conflict is always a halt.

## Reconnaissance gate

**Closed.** Open questions Q-1 through Q-6 (specification section 29) are
resolved. The findings are recorded in Appendix D and were applied to the
specification; the protocol that produced them is
`docs/plans/reconnaissance.md`.

Slices S09, S10, and S17 were gated on those answers and are now unblocked.
Q-7 and Q-8 (the brand session) are resolved as of 2026-08-10: Geist Mono for
the monospace face, and fragcap as an independent ShruggieTech sub-brand carrying
an "A ShruggieTech project" endorsement rather than a combined logo. The approved
identity is vendored in `brand/` and recorded in `docs/brand/README.md`, so S18 is
unblocked.

## Integration workflow

Work integrates through pull requests reviewed by the operator
(`@h8rt3rmin8r`). Never push directly to `main`, and never merge your own pull
request. See `CONTRIBUTING.md` for the full workflow.

Never push, tag, cut a release, or publish a crate without explicit
authorization.
