# Build plans

This directory sequences the work. `docs/fragcap-specification.md` is the
architecture of record and says *what* to build; these documents say *in what
order* and *what has to be true first*.

They are distinct from the per-slice `specs/NNN-slug/plan.md` files that the
spec-kit plan phase generates. A document here scopes a slice. The slice's own
spec and plan are still mandatory; see `AGENTS.md`.

## Documents

| Document | Purpose |
| --- | --- |
| [`000-repository-foundation.md`](000-repository-foundation.md) | What the repository foundation established, and why. Complete. |
| [`deep-capture.md`](deep-capture.md) | Product positioning, shipped MVP history, native completion direction, and the S108 correlated evidence and bundle-authority boundary for Deep Capture. |
| [`deep-capture-proxy-backends.md`](deep-capture-proxy-backends.md) | Historical candidate measurements and the S102 owned-stack supersession. |
| [`steam-launcher-proxy-inheritance.md`](steam-launcher-proxy-inheritance.md) | Privacy-preserving measurement protocol for Steam and publisher-launcher proxy inheritance. |
| [`reconnaissance.md`](reconnaissance.md) | Protocol for Q-1 to Q-6. Complete. |
| [`recon/findings-2026-08-06.md`](recon/findings-2026-08-06.md) | Findings from both focal titles. |
| [`../../specs/001-workspace-scaffold/`](../../specs/001-workspace-scaffold/) | S01 slice artifacts. Complete. |

## Gates before implementation

### Gate 1: reconnaissance (Q-1 through Q-6)

**Status: CLOSED, 2026-08-06.** Findings in
[`recon/findings-2026-08-06.md`](recon/findings-2026-08-06.md) and in
specification Appendix D.

Two sessions across both focal titles resolved all six questions. Assumptions
A-1 through A-4 confirmed; **A-5 refuted**: the launcher-to-client handoff is
not visible on loopback in either title. S09, S10, and S17 are unblocked and
are now implemented against evidence rather than assumption.

The sequencing paid for itself. The refutation changed three specification
sections, and the measurements behind A-2 and A-3 removed a roadmap item that
would otherwise have been scheduled on intuition. Building the attribution
machinery first would have produced a loopback strategy aimed at traffic that
does not exist.

### Gate 2: the npcap constraint (specification section 20.2)

**Status: understood, unimplemented.** This is not a license footnote. It
turns into four product requirements that touch packaging, continuous
integration, first-run experience, and the diagnostic command:

1. No bundling in any artifact, including container images.
2. Detection rather than installation. fragcap never invokes an installer.
3. Documented prerequisite ahead of every usage instruction.
4. Continuous integration acquires the SDK at build time; it is never
   vendored.

It also forces two non-default npcap installation options (loopback capture
support, WinPcap API compatibility mode) that `fragcap doctor` must verify and
name individually when absent.

Consequence for slice scoping: S01 carries requirement 4, S14 carries
requirement 2 through `doctor`, and S18 carries requirement 3. Requirement 1 is
a release-workflow assertion. None of these are afterthoughts to bolt on later.

## Resolved: the glossary has a home

Raised by the S01 analyze gate and closed the same day, 2026-08-06.

Constitution P-6 requires a glossary entry in the same change that introduces a
term, but the glossary was scheduled to live in the documentation site that S18
owns. Seventeen slices therefore had nowhere to write, and the backlog would
have landed on the slice least able to reconstruct why each term was chosen.

`docs/glossary.md` was the interim home while the vocabulary accumulated. S18c
split it into the per-category pages of specification section 22.4 under
`docs/glossary/`, one page per section-4.4 category, with a generated
alphabetical index (`docs/glossary/index.md`); nothing had to be reconstructed.

The documentation linter of section 4.6, `scripts/lint-docs.sh`, arrived with
S18c and enforces entry completeness, cross-link resolution, and index
reproducibility mechanically, wired into `cargo xtask ci`. **P-6 is now
enforced** rather than kept by hand.

## Release milestones

There is one first public release, `v0.2.0`, and it comprises the whole roadmap:
all eighteen slices, S01 through S18. It is cut only once every slice is complete
and operational; there is no earlier functional release. `v0.1.0` is the crates.io
namespace-reservation stub already published, carrying no functionality, and it is
not a functional release. The crates.io publication of the functional crates
happens at `v0.2.0`, that is, only after all slices are complete.

| Release | Scope | Slices |
| --- | --- | --- |
| v0.1.0 | crates.io namespace reservation; no functionality | published stub |
| v0.2.0 | First public release; the complete roadmap | S01 through S18 |

The workspace stays at `0.1.0` through S18; the bump to `0.2.0` is the final
release action, a `cargo release minor` taken only once every slice is complete.
That bump is necessary but not sufficient: the pcapng `USER_APPL` and JSON Lines
`VERSION` strings derive from `CARGO_PKG_VERSION`, so the release commit must also
regenerate the golden corpus and update the two version assertions in
`fragcap-sink`, or the release branch fails `cargo xtask ci`. See specification
section 27.3.

## Slice ordering

Eighteen slices, from specification section 27.3. Each is sized to complete
within a single autopilot run.

| ID | Slice | Release | Depends on | Spec sections | Gated by |
| --- | --- | --- | --- | --- | --- |
| S01 | Workspace scaffold, licensing, CI skeleton | v0.2.0 | none | 20, 21, 24 | **done** |
| S02 | Core types and traits | v0.2.0 | S01 | 8.4, 8.5 | |
| S03 | Header parsing and flow keys | v0.2.0 | S02 | 12.5, 12.6 | |
| S04 | Replay source and fixture corpus | v0.2.0 | S03 | 25.1, 25.3 | |
| S05 | Profile schema, parsing, validation | v0.2.0 | S02 | 15 | |
| S06 | pcapng writer and annotation encoding | v0.2.0 | S03 | 13.1 to 13.4 | |
| S07 | JSON Lines writer | v0.2.0 | S03 | 13.5 | |
| S08 | Pipeline, buffering, drop accounting | v0.2.0 | S04, S06 | 8.6, 12.4 | |
| S09 | Live capture source and interfaces | v0.2.0 | S03 | 12.1, 12.2 | Q-5 resolved |
| S10 | Socket table attributor | v0.2.0 | S02 | 11 | Q-1..3 resolved |
| S11 | ETW process watcher and tree | v0.2.0 | S02 | 10 | |
| S12 | Stage matching and session lifecycle | v0.2.0 | S05, S11 | 10.3 to 10.6 | |
| S13 | Filter management | v0.2.0 | S09, S10 | 12.2, 12.3 | |
| S14 | CLI: run, tap, doctor, profile | v0.2.0 | S08, S12, S13 | 17, 26.3 | |
| S15 | Transports and streaming sinks | v0.2.0 | S08 | 14.1 to 14.4 | |
| S16 | Ring mode and triggers | v0.2.0 | S08 | 7.2 | |
| S17 | Steam integration and managed launch | v0.2.0 | S05, S12 | 16 | Q-4 resolved |
| S18 | Extcap, wrappers, documentation site | v0.2.0 | S14, S15 | 14.5, 18, 22 | Q-7, Q-8 resolved |

### Follow-up slices and directory numbering

The roadmap slices above keep their S-numbers. Follow-up slices that refine an
already-merged slice (rather than adding a roadmap capability) take the next free
`specs/NNN-slug` directory ordinals as they are written, which decouples the
directory number from the roadmap S-number. The first is
`specs/015-attribution-pipeline-integration` (the S13 attribution follow-ups,
issues #18 and #19). Because these occupy ordinals starting at 015, the roadmap's
own future slices S15 through S18 take the later directory ordinals 018 through
021 when they are specified. The S-number is the roadmap identity; the directory
ordinal is only a filesystem sequence.

## Critical path

```mermaid
graph LR
    S01 --> S02 --> S03 --> S04 --> S08 --> S14
    S03 --> S06 --> S08
    S02 --> S11 --> S12 --> S14
    S02 --> S05 --> S12
    S09 --> S13 --> S14
    S10 --> S13
    S14 --> S18
```

The critical path runs through core types, header parsing, the replay source,
the pipeline, and the CLI. Everything on it is testable at tier 1, so the
project reaches a demonstrable end-to-end pipeline before any
platform-specific code exists.

This ordering is deliberate. S09 through S11 are the slices requiring Windows,
elevated privilege, and a capture driver, and they are the hardest to verify.
Placing them after a proven pipeline means each is integrated against a
known-good consumer rather than debugged alongside one.

## Suggested sequencing

Two observations shape the practical order.

**Reconnaissance is done**, ahead of S01, which is where its value was.

**S01 has an external dependency worth checking early.** Open question Q-9
(crate name reservation on the registry) blocks nothing technically, but the
names become harder to secure the moment the repository is public. Worth
handling alongside S01 rather than at first release.

A reasonable order:

1. ~~Reconnaissance session per focal title.~~ Done 2026-08-06.
2. ~~S01.~~ Done 2026-08-06. Crate name reservation (Q-9) still open.
3. S02 through S08, the offline-testable pipeline.
4. S09 through S13, the platform-specific work, now against evidence.
5. S14, the first genuinely usable build.
6. S15 through S18, the remaining roadmap capabilities.
7. Release `v0.2.0` once every slice is complete: the single first public
   release, comprising all of S01 through S18.

## Recording deviations

Any divergence from the specification discovered during implementation is
recorded in the slice and promoted to specification section 29 at the next
version. Silent divergence between the specification and the code is a defect
in both.

## Native completion follow-up

S114 (`specs/114-authenticated-socks5-tcp`) follows S113 and closes #310 as the
first Native Deep Capture 3 transport-coverage slice. The shared native listener
admits SOCKS5 TCP only through the current session capability, owns domain
resolution and destination policy, relays bounded full-duplex bytes with
half-close, and records typed correlated metadata without claiming generic TCP
payload semantics.

S115 (`specs/115-socks5-udp-associate`) follows S114 and closes #311 at the
scoped UDP association boundary. One authenticated TCP control connection owns
one finite relay, an immutable declared or once-learned client endpoint, fixed
IPv4 and IPv6 upstream sockets, and bounded exact contacted-peer mappings.
Every destination passes existing policy after proxy-owned resolution, only
contacted peers may reply, fragmentation is explicitly unsupported, and all
drops and terminal cleanup are counted. Generic TCP and non-HTTP TLS semantics
remain #312, generic UDP payload evidence remains #313, and Deep Capture remains
incomplete until #334.

S116 (`specs/116-generic-tcp-tls`) follows S115 and closes #312 at the generic
TCP and non-HTTP TLS evidence boundary. Authenticated SOCKS5 CONNECT retains
bounded directional plaintext or opaque encrypted chunks. Trusted no-ALPN HTTP
CONNECT can retain protocol-unknown decrypted chunks after the existing
client-facing session authority and independently verified upstream TLS both
succeed. HTTP protocol selection remains unchanged, forwarding is independent
from evidence retention, and interception failure never downgrades silently.
Generic UDP payload evidence remains #313, and Deep Capture remains incomplete
until #334.

S117 (`specs/117-generic-udp-observations`) follows S116 and closes #313 at the
generic UDP evidence boundary. Each accepted ingress on an authenticated S115
association produces one exact directional datagram record with independent
sequence, timestamp, endpoints, observed length, bounded retained prefix, and
retention outcome. Complete forwarding remains independent from capture policy,
retention, queue admission, and storage. Queue loss, bounded identity overflow,
and platform-observed socket errors are explicit without inferred ICMP facts.
Unrouted UDP remains packet-only, QUIC and HTTP/3 remain #314, and Deep Capture
remains incomplete until #334.

S118 (`specs/118-quic-http3-inspection`) follows S117 and closes #314 at the
scoped QUIC and HTTP/3 boundary. Authenticated target-owned UDP routing admits
one immutable client-facing and upstream QUIC pair with separate TLS identity,
trust, endpoint, and connection facts. Negotiated `h3` produces bounded HTTP/3
stream, datagram, metadata, and body evidence through the existing application
artifact authority. Unknown ALPN, zero round-trip application data, active migration, endpoint changes, trust
failure, and unrouted traffic remain explicit refusals without fallback. Full
IPv6 parity remains #315, and Deep Capture remains incomplete until #334.

S119 (`specs/119-ipv6-parity`) follows S118 and closes #315 at the complete
address-family boundary. One immutable session plan authorizes one exact IPv4
or IPv6 loopback socket, with IPv4 as the compatibility default and explicit
IPv6 selection. Bracketed and scoped IPv6 authorities, mapped-address canonical
identity, finite 250 millisecond staggered TCP selection, and exact selected
peer evidence apply across HTTP, HTTPS, SOCKS, TCP, UDP, QUIC, artifacts, and
correlation. Doctor probes IPv4 and IPv6 loopback readiness separately. No
wildcard bind or hidden family fallback is introduced, and Deep Capture remains
incomplete until #334.

S120 (`specs/120-protocol-classification`) follows S119 and closes #316 at the
exhaustive evidence-classification boundary. One versioned facade contract
separates traffic family, detection, inspectability, and stable reason across
every shipped protocol path. Application records and terminal output reconcile
from retained classifications, typed manifest omissions retain their own
artifact authority, and only exact eligible classifications may create
compatibility facts. Calibration expansion remains #317, bypass policy remains
#318, and Deep Capture remains incomplete until #334.

S121 (`specs/121-native-calibration-matrix`) follows S120 and closes #317 at the
complete native calibration boundary. Each measurement names one exact launch
case, target-scoped child-environment route, IPv4 or IPv6 loopback family,
protocol case, native backend and version, fragcap version, and target version
when available. Store version 10 preserves legacy and conflicting evidence
append-only, but only the latest exact current applicable route fact authorizes
work. Protocol facts require a matching S120 classification. Bypass policy
remains #318, and Deep Capture remains incomplete until #334.

S122 (`specs/122-proxy-bypass-policy`) follows S121 and closes #318 at the
explicit bypass and local-destination boundary. DNS-domain, IP, CIDR, port,
and IPv6 rules form one canonical immutable policy. Bare and leading-dot DNS
inputs both include descendants at a label boundary. The exact listener
is separate session infrastructure, controlled origins remain proxy-routed,
and all uppercase and lowercase child proxy variables come from the reviewed
plan. Requested names match before resolution, while every proxied answer is
rechecked by the existing destination policy with no transparent fallback.
Bypass is recorded as scope rather than proxy loss; proxy-only evidence marks
the direct bypass count unavailable instead of inferring zero. S122 closes
Native Deep Capture milestone 3; Deep Capture remains incomplete until #334.

S123 (`specs/123-process-lifecycle-evidence`) follows S122 and closes #319 at
the complete process lifecycle evidence boundary. Managed launch receipts,
bounded ETW starts and exits, query-only snapshots, declared stage transitions,
packet-derived socket ownership, and terminal state reconcile into one
versioned `process-trace.jsonl` stream. PID plus observed creation time defines
an instance, so reuse and out-of-order delivery cannot transfer identity.
Watcher, retention, and unresolved-join loss remain distinct, while the trace
trailer drives compatibility and manifest truth. Deep Capture remains
incomplete until #334.

S124 (`specs/124-native-doctor-readiness`) follows S123 and closes #321 at the
native runtime-readiness boundary. Doctor now derives independent Capture and
Deep Capture verdicts from one ordered check set, inventories bounded resource
journal and session-owner evidence without mutation, and distinguishes healthy,
active, stale, cleanup-failed, unknown, and unsupported state. A held
generation-specific lease replaces PID-only ownership. Confirmed fixes replay
only exact journal recovery and preserve healthy evidence. Packaging validation
remains #329, and Deep Capture remains incomplete until #334.

S125 (`specs/125-native-threat-model`) follows S124 and closes #323 at the
native security-review boundary. One versioned registry enumerates every trust
boundary, sensitive asset, and high-risk abuse case with owned prevention,
detection, containment, evidence, and exact executable negative tests. The
ordinary CI gate rejects incomplete rows, missing or ignored tests, and drift
in the exhaustive protocol-family or direct proxy dependency inventories.
Fuzzing begins with S126 under #324, and Deep Capture remains incomplete until
#334.

S126 (`specs/126-native-parser-fuzzing`) follows S125 and closes #324 at the
native parser-fuzzing boundary. One versioned registry maps twenty fragcap-owned
protocol and artifact surfaces to six bounded libFuzzer targets, minimized
synthetic corpora, deterministic stable replay, and exact-pinned CI. The fuzz
workspace and lockfile remain outside the product graph, dependency-owned wire
decoders are explicit exclusions, and Deep Capture remains incomplete until
#334.

S127 (`specs/127-native-failure-injection`) follows S126 and closes #325 at the
native failure-evidence boundary. One versioned registry generates before and
after scenarios for seven journaled effects and eight checked lifecycle
transitions. Controlled adapters exercise ten native failure families through
the production coordinator, while journal prefixes produce exact actions,
no-actions, or refusals through the shared Doctor recovery authority. S127 adds
no dependency or runtime fault switch. Performance work begins with S128 under
#326, and Deep Capture remains incomplete until #334.

S128 (`specs/128-native-performance-envelope`) follows S127 and closes #326 at
the bounded native performance-evidence boundary. One reviewed registry fixes
all fourteen protocol and payload-retention rows before measurement. Release
campaigns exercise the production backend with seven independent process
windows, exact off/on policy, bounded runtime resource gauges, complete row
identity, and immutable JSON Lines evidence. Pull requests run the short matrix
on Windows and Ubuntu; Windows exposes the genuine two-hour soak by explicit manual dispatch, while S128's final evidence carries a separately recorded project-owner approval.
Windows-host integration begins with S129 under #327, and Deep Capture remains
incomplete until #334.

S129 (`specs/129-windows-integration-matrix`) follows S128 and closes #327 at
the finite native Windows integration boundary. A closed registry maps every
required completion domain to an exact hosted or physical evidence row. Hosted
CI builds the official feature set from a temporary Npcap SDK, stages the
relocated executable, and retains only a sanitized summary. Explicit physical
execution covers non-admin refusal, installed Npcap, current-user trust
cleanup, unmodified analyzer consumption, and residue reconciliation. This
validates package-independent Windows behavior and the staged install layout;
S131 under #329 retains MSI and archive install, upgrade, repair, uninstall,
checksum, signature, and content validation. Supply-chain audit S130 under
#328 is the next release-critical slice, and Deep Capture remains incomplete
until #334.

S130 (`specs/130-native-supply-chain`) follows S129 and closes #328 at the native dependency policy and release-evidence boundary. A closed offline authority covers complete all-feature Windows and Linux graphs plus the exact shipped Windows closure, while blocking cargo-deny automation supplies fresh advisory, yanked, abandoned, unsound, license, ban, and source intelligence. Finite exceptions and critical maintenance records expire mechanically. Exact-pinned standard generators produce CycloneDX 1.5 and complete third-party notices, and repository-owned reconciliation must pass before both existing release packages are assembled. S131 under #329 is the next release-critical slice and owns authoritative archive/MSI installation, upgrade, repair, uninstall, checksum, signature, and final-content certification. Deep Capture remains incomplete until #334.

S131 (`specs/131-native-packaging`) follows S130 and closes #329 at the final Windows package-certification boundary. One closed contract binds the three primary downloads and checksum sidecars to the exact shared payload, size ceilings, native build identity, PE imports, current unsigned policy, exact installer ownership, six finite lifecycle cases, and publication order. Pull requests and tag releases build candidate bytes once, certify final ZIP/MSI content plus the real installer lifecycle, and publish only the independently revalidated certified bundle. S132 under #330 is the next release-critical slice and owns the stable public Rust API. Deep Capture remains incomplete until #334.

S132 (`specs/132-public-rust-api`) follows S131 and closes #330 at the stable public Rust API boundary. One versioned facade module exposes checked construction, preparation, authorization, lifecycle, routing, native proxy selection, observations, classification, calibration, artifacts, recovery, cooperative cancellation, and terminal truth without promoting backend engines or writers into the compatibility contract. The CLI policy path and a no-CLI production-native controlled example prove the boundary. S132 adds no dependency or package change. Deep Capture remains incomplete until #334.

S133 (`specs/133-target-discovery-integrity`) is an approved priority deviation from the earlier #331 ordering and closes #375 before further completion-line documentation. It separates broad discovery from high-precision automatic registration, excludes exact platform-client subtrees from generic known-root classification, adds privacy-safe aggregate discovery, and supplies previewed atomic reconciliation for exact legacy tool-owned residue. This deviation is required because the prior location-based structural claim produced whole-platform and infrastructure targets; documenting that disproven behavior first would violate P-9 and P-11. Issue #331 remains open for a later slice. S133 adds no dependency, schema, or package change.

S134 (`specs/134-plan-bound-authorization`) follows S133 and closes #382 at the complete Deep Capture authorization boundary. One canonical plan binds the stored target plus its fully resolved profile, client executable, platform root, dispatch, and retained managed launch, the process-local session CA identity, loopback family and routing policy, requested artifacts, exact millisecond deadlines, possible fact writes, cleanup obligations, and refusal boundaries before any session effect. Interactive execution confirms that plan once on a complete line. Structured execution returns its versioned BLAKE3 identifier through `--authorize-stdin` in the same process. Plan output failure, expired certificate authority, and target drift in either the immediate or final facade resolution refuse. A bounded read-only scan directs pending prior-session recovery to Doctor and never replays it under the new plan. Hidden legacy Deep Capture `--trust-ca` and `--yes` inputs only return migration guidance for one release. S134 adds direct dependency edges for `blake3` and `subtle`, both already in the locked workspace graph, and adds no package or schema change.

S135 (`specs/135-doctor-residue-guidance`) follows S134 and closes #373 at the operator-facing native residue boundary. Doctor keeps each stable machine check identity but renders a short human label with health-specific ownership, readiness, and exact review guidance. Terminal reports select aligned or compact layouts between 40 and 80 display columns using shared Unicode display-cell accounting, without truncating identities. Native JSON check records gain exact structured session, resource, kind, state, health, ownership-authority, and recovery-eligibility fields. S124 inventory classification and shared cleanup planning remain the sole recovery authorities. S135 adds no dependency, package, storage schema, or cleanup behavior.

S136 (`specs/136-steam-list-layout`) follows S135 and closes #374 at the installed-title presentation boundary. `steam list` replaces raw tab separators with one human layout chosen for the complete result: a display-cell-aligned four-column table when every value fits, or labeled vertical records when it does not. Neither form truncates values, embedded layout controls are represented visibly, and the 40-through-80 stdout-width policy is shared with Doctor. Steam discovery, target identity, ordering, JSON, diagnostics, exits, and read-only store behavior remain unchanged. S136 adds no dependency, package, storage schema, or discovery behavior.

S137 (`specs/137-fresh-start-uninstall`) follows S136 and closes #377 at the explicit destructive-uninstall boundary. Ordinary uninstall and every maintenance transition preserve user state. An unchecked current-user choice passes the initiating user's exact canonical roots to one product-owned inventory, Doctor recovery, contained deletion, and bounded report authority. The impersonated MSI adapter verifies those roots and carries a fresh inventory identifier into execution rather than exposing a confirmation bypass. Silent cleanup requires both exact properties. All-users cleanup is a separate elevated preview-and-confirm workflow whose digest binds every profile and root, because static WiX UI cannot truthfully display a dynamic inventory. S137 adds no dependency, storage migration, broad search, or Deep Capture completion claim.

S138 (`specs/138-target-readiness-groups`) follows S137 and closes #376 at the hero target-listing action-hierarchy boundary. Human output renders non-empty `Ready to capture` and `Needs setup` groups in that order, sorts handles inside each group, assigns one continuous row sequence, and measures the two tables independently without hiding or truncating evidence. The listing snapshot persists the exact rendered order, and the next-command footer never recommends setup while any ready row exists. Target entries, readiness derivation, export, stable identity, discovery, and storage schema remain unchanged. S138 adds no dependency or package change.

S139 (`specs/139-calibration-case-proposals`) follows S138 and closes child issue #392 at the pure guided-calibration policy boundary. One stable deterministic facade operation derives strict Steam, direct, or ordered publisher topology from a resolved target, requires caller-supplied complete process evidence before declaring a cold case, applies conservative child-environment and IPv4 defaults, and proposes only useful exact S121 reachability or protocol work with typed limitations and reasons. This is a deliberate split of XL parent #380: S139 adds no CLI, target resolution, process enumeration, execution, trust, network, artifact, fact, store, schema, dependency, or ordinary-eligibility change, and #380 remains open.

S140 (`specs/140-guided-calibration-front-door`) follows S139 and closes child issue #394 at the bounded existing-target reachability boundary. `fragcap calibrate` resolves one registered target, takes one complete query-only process image snapshot, consumes the S139 proposal, and either delegates one exact reachability case through the existing plan-bound executor or emits durable ready, warm, or refused guidance without session effects. An explicit warm retry reuses the existing operator-owned close-and-retry workflow. S140 adds no dependency, package, schema, trust-policy, ordinary-eligibility, TLS-selection, multi-attempt, automatic-registration, or workflow-persistence change, and #380 remains open.

S141 (`specs/141-guided-protocol-calibration`) follows S140 and closes child issue #396 at the one-attempt protocol-guidance boundary. Repeatable concrete candidates feed S139 only after current exact reachability, one invocation delegates at most the first plan-bound protocol step, and typed terminal observations yield automatic candidates only for the final client. A fresh exact fact read divides completed from remaining work, and unresolved candidates travel in the next durable command rather than workflow storage. S141 also requires final-client ownership for protocol facts and retains only the strongest same-session inspectability value for one protocol. It adds no dependency, package, artifact or storage schema, automatic registration, internal multi-attempt loop, resume, or completion claim, and #380 remains open.

S142 (`specs/142-guided-target-registration`) follows S141 and closes child issue #398 at the confirmation-gated registration boundary. `fragcap calibrate` preserves stored selection precedence, falls back to the existing bounded discovery composition only on a clean miss, and offers only one exact Steam application identifier or Unicode-aware case-insensitive display-name match. One complete domain-separated plan binds the candidate, conserved discovery account and warnings, and effective store before it is flushed for interactive default-no or exact structured confirmation. Discovery is repeated before the unchanged authority reaches the shared registration operation, with exact changed-selection diagnostics preserved. The resulting durable stable identifier replaces the discovery token throughout S139-S141 without promoting discovery hints into launch topology, so a new row truthfully retains the existing missing-declaration limitation. S142 adds no dependency, package, schema, automatic bulk registration, internal multi-attempt loop, resume, or completion claim, and #380 remains open.

S143 (`specs/143-guided-steam-topology`) follows S142 and closes child issue #400 at the confirmation-gated Steam client-authoring boundary. Only a durable Steam target whose launch field is absent can join one fresh exact application and install-root discovery candidate. Its whitespace-free appinfo executable remains a displayed proposal until the operator explicitly asserts that it holds the target's sockets under a separate domain plan. Ineligible authority is reported by exact condition. Target and discovery authority are reproduced after input, then one immediate complete-row conditional store operation fills only the client declaration and authored fidelity before exact re-resolution; every emitted plan receives a terminal outcome across target re-read, store, and post-update verification failures. Every present launch value, drift, race, and non-positive response remains unchanged. S143 adds no dependency, package, schema, non-Steam topology authoring, internal multi-attempt loop, resume, or completion claim, and #380 remains open.

S144 (`specs/144-guided-calibration-sequence`) follows S143 and closes child issue #402 at the bounded multi-attempt orchestration boundary. It deliberately supersedes S141's process-exit choice while preserving the separate-authorization reason: every useful reachability or protocol attempt freshly re-resolves the durable target, snapshots process state, reads exact facts, rebuilds S139, derives a distinct bundle, emits a complete S134 plan, and consumes its own response. Only a new current positive fact advances to another distinct case. One reachability plus thirteen concrete protocols is the closed bound, and decline, drift, interruption, failure, partial evidence, warm state, limitations, repetition, or bundle refusal stops later effects with exact coverage and continuation. S144 adds no dependency, package, storage or artifact schema, non-Steam topology authoring, persistent workflow state, resume, or completion claim, and #380 remains open.

S145 (`specs/145-guided-calibration-resume`) follows S144 and closes child issue #404 at the durable pause-and-resume boundary. Local-store schema version 11 adds one target-bound, versioned, revision-checked workflow checkpoint before the first effect. `calibrate --resume <WORKFLOW_ID>` preserves candidate intent, the durable attempt ordinal, and a bounded exact-case history that keeps S144's no-repeat rule across processes while freshly rebuilding target, process, fact, proposal, recovery, bundle, plan, and response authority. A crash-shaped in-flight row first becomes an effect-free interruption pause. Login, EULA, gameplay, shutdown, and interruption can be recorded as no-effect operator intent; authorization and failure remain exact terminal pause reasons. The checkpoint contains no secret, trust state, endpoint, effect obligation, or compatibility claim. S145 adds no dependency, package, network behavior, artifact schema, non-Steam topology authoring, ambiguity resolution, advanced override, or parent completion claim, and #380 remains open.

S146 (`specs/146-guided-calibration-choice`) follows S145 and closes child issue #406 at the explicit choice and advanced exact-case boundary. Ambiguous discovered targets and Steam executable metadata receive canonical content-derived `candidate-v1` identities, and one current exact choice must be supplied before the existing registration or client-authoring plans. Duplicate, stale, malformed, unknown, already-consumed, and unused identities stop before writes or effects. Local-store schema version 12 adds immutable optional launch-case assertion, routing strategy, and address family to each workflow; prior rows retain inferred launch, child-environment routing, and IPv4. Resume cannot mutate intent, and every proposal and delegated attempt reuses the exact values only after fresh authority checks. S146 adds no dependency, package, process control, routing implementation, trust path, artifact schema, non-Steam topology authoring, or parent completion claim, and #380 remains open.

S147 (`specs/147-guided-calibration-acceptance`) follows S146 and closes parent issue #380 at the controlled implementation-acceptance boundary. One versioned registry maps all thirteen criteria to exact non-ignored Rust tests and is checked by ordinary Linux and Windows CI. The acceptance audit adds confirmation-gated exact selection for an ambiguous non-Steam client-only stored declaration, update and anti-cheat no-effect pauses through store version 13, automatic topology-default proof, and complete authorization-plan assertions. Steam and publisher authority remain protected, and all session effects keep their existing separate plan. S147 adds no dependency, lockfile package, network path, trust behavior, artifact schema, or general Deep Capture completion claim. It did not demonstrate live compatibility; optional real-game validation is operator-owned and restricted to an already published release. Issue #334 remains open.

S148 (`specs/148-deep-capture-help`) follows S147 and closes issue #379 at the embedded workflow-discovery boundary. Root and related long-help pages now lead from Doctor through target discovery, stored-target setup, and calibration to one managed Deep Capture command. Complete Steam and direct or publisher examples are parsed by the production command tree. Deep Capture controls are grouped from ordinary through advanced and sensitive use, while exact-case compatibility, pinning, and artifact sensitivity limits stay visible. Human pre-session refusals and bundle cleanup failures provide one bounded next command without changing JSON or runtime session contracts. S148 adds no dependency, package, schema, network, trust, target-launch, or sensitive-data behavior, and issue #334 remains open.

S149 (`specs/149-deep-capture-session-ux`) follows S148 and closes issue #332 at the controlled native session-presentation boundary. Required human consent gains a plan-derived consequence summary alongside unchanged canonical JSON. Typed lifecycle stages receive truthful progress, while fixed canonical six-state observation-delivery counters remain distinct from existing live packet counters. The post-run terminal report survives quiet, preserves actual outcome and independent artifact status, confirms retained evidence paths, and names exact cleanup obligations plus confirmation-gated recovery. Silent suppresses optional prose. JSON schemas, consent, protocols, storage, and effect authority remain unchanged. S149 does not demonstrate live game compatibility or close final gate #334. Independent security review #333 and complete native documentation #331 remain before final completion.

S150 (`specs/150-native-review-release`) follows S149 and prepares current native documentation, twelve-area independent-review readiness and v0.10.0 release records under #411. It parser-checks nonhistorical command examples without dispatch, links reader-validated artifact specimens, adds discoverable Doctor/troubleshooting, security/privacy, packaging/migration and stable API guidance, and preserves an explicitly not-started independent-review record. The existing release branch policy governs local version-only preparation and controlled evidence. The operator owns merge, tag/publication and validation on newly published bytes; agents do not run installed sensitive software or games. #331/#333 remain open pending independent review and documentation reconciliation; #372 retains published-byte Doctor reproduction and #334/#278 retain final completion.

S151 (`specs/151-doctor-release-stabilization`) follows S150 and delivers controlled slow-probe engineering diagnostics and published-state reconciliation under #414, with parent #372 and documentation #331. One scoped worker preserves serial read-only probing while caller-thread fixed-vocabulary elapsed progress identifies nested readiness boundaries; visible timing and automatic slow durations do not alter final reports, verdicts or effects. A reviewed publication identity reconciles actual v0.10.0 with current applicability independently from candidate source version, preserving S150 history. S151 diagnostics are unreleased. Actual elevated first-run/repeat measurements #372, independent installed review/retest #333/#413 and final #334/#278 remain open; no agent-installed sensitive product, real games, new release or registry-setting mutation is included.

S152 (`specs/152-registry-patch-release`) follows S151 under #416 and configures verified owner-required registry approval, owner-initiated self-review, retained administrator bypass and a tag-only `v*` allowance on the existing environment. Fresh fail-closed public-metadata checks precede release creation and post-approval registry execution; configuration verification never approves a deployment. It prepares v0.10.1 candidate identities, S151 diagnostics, release records and hosted package certification without changing actual published v0.10.0, unsigned policy or third-party dependencies. Human merge and later release tag/publication remain separate; #372 field measurements, independent #333/#413 and final #331/#334/#278 remain open. No installed sensitive product or real game is agent-run.

S153 (`specs/153-release-publication`) follows human-merged S152 under #418 and fulfills the owner's explicit actual-publication request. Immutable v0.10.1 selects exact reviewed merged source a7d24962999d38d7ff130722859d473543864862; all four release jobs pass, normal owner environment approval is recorded, six public certified assets reconcile independently and all ten non-yanked crate versions are verified. Actual publication JSON, fourteen current markers and S151 applicability are then reconciled through a separate human-merge records PR without product, version, workflow, dependency or policy changes. Historical v0.10.0 evidence and unsigned state remain intact. Optional owner #372 field measurements, independent #333/#413 review, final documentation #331 and final #334/#278 acceptance remain open; no installed sensitive product or real game is agent-run.

S154 (`specs/154-regression-documentation`) follows human-merged S153 and resolves #420's nondeterministic stalled-TCP loss assumption through acknowledged in-process writer backpressure, twenty fresh controlled isolation scenarios, full ordered independent file truth and exact consumer conservation. Real TCP coverage remains active for healthy accepting readers. Documentation engineering child #421 under open parent #331 adds eleven-topic current-page and executable-test traceability using existing validators and harness discovery, a discoverable readiness reference and bounded published Doctor/TLS corrections. It changes no product runtime, dependency, storage schema, version, release identity or owner bypass. Independent #333/#413 review and final #331/#334/#278 reconciliation remain open; optional #372 field measurements are owner-only, and no installed sensitive software or real game is agent-run.

S155 (`specs/155-independent-review-intake`) follows human-merged S154 under #423 and turns the published v0.10.1 handoff into reproducible candidate evidence without self-certifying independent acceptance. One immutable registry binds source, lockfile, release run, official features, six public assets and the predecessor. A strict completed-record validator rejects incomplete scope, unsafe public evidence and unresolved findings while leaving reviewer authenticity and #333 acceptance external. Disposable hosted Windows replay reuses package certification and records separate portable and installed controlled-smoke surfaces. The immutable CLI cannot run the source-only QUIC performance harness, so #413 and #333 remain open with #331/#334/#278. No installed product or game runs on the owner's workstation.

S156 (`specs/156-deterministic-package-certification`) follows human-merged S155 under #425 and permanently corrects its timing-sensitive loopback certification authority. Report schema 4 requires exact ordered structured native proxy-start and same-session terminal reached-client evidence while retaining exact-program firewall containment, descendant ownership, sampled non-loopback rejection and cleanup. Rust owns event parsing and summary projection so the PowerShell harness stays an orchestrator. Socket-table samples remain bounded diagnostics and negative evidence, so missing a transient loopback socket cannot fail an otherwise complete run. Schema 2 and schema 3 remain read-only, every schema-4 predicate is mutation-tested, and public failures use closed bounded identifiers. Product execution remains confined to disposable hosted Windows; independent #333/#413 and final #331/#334/#278 gates remain open.

S157 (`specs/157-native-documentation-contract`) follows human-merged S156 under documentation child #427 and replaces S154's readiness inventory with one complete current Native product contract. Thirteen canonically ordered topics bind exact current pages and headings to supported Cargo-discoverable tests; five example authorities cover the complete command corpus, versioned manifest specimens, generated packet goldens, controlled native bundle contracts and the stable API. Published v0.10.1 remains separate from S154 through S157 source engineering. Production site search, links, anchors and accessibility keep the contract discoverable. No product runtime, dependency, storage schema, version, release, policy or sensitive host execution changes; independent #333/#413 and final #331/#334/#278 gates remain open.

S158 (`specs/158-windows-gate-determinism`) follows human-merged S157 and corrects the two post-S157 first-attempt Windows failures under #413 and #429. The bounded application sink is not published until its dedicated writer proves receive readiness, closing the startup scheduling race without changing the 4,096-event queue, record identity, forwarding independence or exact loss accounting. Capture duration owns Capture only; terminal proxy collection uses explicit complete or incomplete drain evidence under the remaining shutdown authority, so completed evidence cannot be invalidated by the earlier capture clock. Controlled calibration tests recover poisoned environment ownership and restore exact prior values on unwind. S158 adds no dependency, package, storage or artifact schema, public deadline field, release version, policy or sensitive host execution. Independent #333, documentation closure #331 and final #334/#278 remain open.

S159 (`specs/159-v0-10-2-release`) follows human-merged S158 under #431 and publishes all merged S154 through S158 work as the v0.10.2 patch. Candidate package, output, conformance, specification, changelog and highlight identities move together before the human-reviewed candidate merges. Annotated v0.10.2 selects exact merged source 13c9230d1e91b1fddd34de1f279963fa0e711ef4; all four release jobs pass, normal owner environment approval is recorded, six certified public files reconcile independently and all ten registry versions are non-yanked. A separate records-only human-review pull request moves current publication and review-candidate markers without changing product code, workflow, dependency, version or published bytes. Independent #333 review, #372 field validation and final #331/#334/#278 completion remain open. No installed sensitive product or real game runs locally.

S160 (`specs/160-quic-observation-headroom`) follows the post-S159 merged-main Windows performance failure and corrects scheduler-dependent QUIC observation loss. It explicitly supersedes S150 and S158's conclusion that serialization batching plus writer readiness made the 4,096-event queue sufficient. Product and canonical performance paths share a finite 16,384-event default with an independent 32 MiB retained-payload bound, exact producer attempts prove the complete burst fits independently from favorable draining, and post-readiness stall regressions prove exact event and byte admission plus counted nonblocking refusal beyond either bound. Performance report schema 2 corrects queue and storage payload conservation without reinterpreting historical schema 1 evidence. Forwarding, cleanup, memory, artifact size, protocol behavior, sensitive host restrictions and first-attempt hosted acceptance remain unchanged.

S161 (`specs/161-interactive-cli-input-ownership`) follows merged S160 under #437 and corrects the v0.10.2 CLI self-deadlock at Doctor, target registration, and warm-restart prompts. Deep Capture and calibration keep exact bounded plan authorization while stdin is locked only for an authorization read. Completed answers retain their existing meaning; Doctor prompt I/O failure stops the action phase instead of being reported as a decline. Controlled regressions cover lock lifetime, prompt decisions, and no unconfirmed effects. The focus-dependent Print Screen report remains separate because no fragcap-specific hotkey cause has been established. No capture, proxy, target schema, artifact, dependency, or release behavior changes.

S162 (`specs/162-v0-10-3-release`) follows merged S161 under #439 and publishes v0.10.3 from all unreleased changes since v0.10.2. Ten crate versions, generated output, conformance identities, specification applicability, chronological changelog, and bounded highlights moved together in candidate PR #440. Annotated tag v0.10.3 selects exact operator-merged source `9decf214dd58f2467c4f2fdd7228893ffafd17f9`; all four release jobs pass, normal owner `crates-io` approval is recorded, six certified public files reconcile independently, and all ten registry versions are non-yanked with checksums. A separate records-only operator-reviewed PR reconciles current publication and review-candidate identity without changing product code, release workflow, dependencies, version or published bytes. No Print Screen correction, installed local product execution, real-game compatibility or independent whole-product security acceptance is claimed.

S163 (`specs/163-steam-calibration-first-run`) follows the observed v0.10.3 first-run calibration failures under #443 through #447. The cold Steam root binds from its exact managed launch receipt even when ETW reports a basename; title dispatch remains one-shot and final-client and proxy reachability remain separate observations. Guided client setup labels appinfo as a launch hint, offers bounded owned-chain socket observation or an explicit manual declaration, and writes only after a distinct exact client plan is confirmed. Target detail shows authored launch roles separately from hints, terminal output names the earliest supported failure stage without repeated cleanup progress, and the published guide follows setup through calibration and retry. Controlled tests and the repository gate establish implementation behavior; universal title compatibility and a new release are not claimed.

S164 (`specs/164-v0-10-4-release`) publishes v0.10.4 from merged S163 and every unreleased fragment since v0.10.3. It advances first-party identities, generated output, conformance metadata, specification applicability, changelog, and public-safe highlights together, and aligns both release wrappers and release.toml on the annotated-tag and ten-crate instructions. Candidate PR #449 passed final-head CI and two Codex review rounds before operator merge. Annotated tag v0.10.4 selects exact merged source `f8bf4914e310a54ae83b41d8afbbe66d149168b8`; all four release jobs pass after a normal protected-deployment review under explicit owner authorization. Six certified public files and all ten non-yanked crate versions reconcile independently before a separate records-only PR advances current publication markers. Optional owner field testing follows published bytes and is not a release acceptance gate.

S165 (`specs/165-route-owner-lifetime`) follows the active-release managed-route incident in #452. After a managed launch attempt, ordinary Deep Capture and calibration keep the session proxy active for a separate finite route-owner release interval while the operator closes Steam, a direct client, or declared publisher stages normally. A complete query-only inventory authorizes release; a remaining or unobservable owner produces explicit partial cleanup and fresh-launch recovery guidance before proxy retirement. Controlled lifecycle and inventory tests prove ordering without target process control or a real-game compatibility claim. S165 adds no dependency or storage migration and does not publish a new release.

S166 (`specs/166-v0-10-5-release`) publishes v0.10.5 from merged S165 and every unreleased change since v0.10.4. Candidate version, generated evidence, specification applicability, changelog and bounded highlights moved together before owner merge of PR #454. The owner explicitly delegated the annotated tag push on exact merged source `4e2869a972abfee11e5c0eae3101c1b1e16f6404`. All four release jobs passed after normal protected registry approval; six certified public files and ten non-yanked crate versions reconciled independently before the separate publication-records PR advances current markers. The records gate also required renewal of four elapsed 30-day critical review dates after unchanged locked graphs and a passing fresh cargo-deny audit; no package or feature changed. S165's controlled correction does not establish universal real-title compatibility.

S167 (`specs/167-dependency-alert-reconciliation`) follows the published v0.10.5 record and addresses eight newly reported dependency alerts in four historical proxy spike lockfiles and the documentation site. The spike locks move rustls to its fixed version; the site uses exact pnpm workspace overrides because Mermaid still constrains KaTeX to its affected 0.16 line. Locked spike tests, frozen site installation, production build, browser checks, and the ordinary repository gate establish the proposed source correction. The product dependency graph, release version, and published records remain unchanged. Default-branch alert closure follows the owner merge and GitHub rescan.

S168 (`specs/168-operator-diagnostics-calibration-verdicts`) follows S167 and groups #459, #460, #461, #462, #463, #465, #466, and #467 at the operator-diagnostics boundary. One shared four-space display-cell layout covers all human reports; Doctor summarizes wholly healthy historical sessions while preserving every exact check; discovery becomes source chapters with selected-target diagnostic provenance; and warm Steam is observed before expensive calibration setup or new workflow effects. Bounded typed proxy causes distinguish connection endings from completed exchanges and observation from owner release. Attempted results, current exact stored readiness, artifact access/completeness, process evidence, and cleanup remain independent. The single exact-pinned `unicode-width` runtime package replaces incomplete handwritten width tables. Storage reclamation #458, ordinary-user artifact access repair #464, and final-client acquisition/correlation #468 remain separate defects; the slice diagnoses their limits without claiming those repairs.

S169 (`specs/169-packet-flow-acquisition-and-correlation`) follows human-merged S168 and addresses #468 at the packet acquisition through final correlation boundary. Deep Capture requires recognized loopback even with explicit physical interfaces, supplies exact listener locality for address-less adapter inventories, and preserves its exact TCP listener through per-loopback filter narrowing. Facade role stamping selects a unique stage-bound owner over either exact TCP loopback orientation without changing canonical identity or inner creation-time/retention ranking. Closed diagnostic reason counts retain separate absent, withheld, bounded, timing and ownership outcomes; read-only Doctor inspection is a prerequisite check, not compatibility proof. Controlled real endpoints and synthesized packet frames establish implementation behavior without claiming live Npcap acquisition or the owner's incident root cause. Access repair #464 and retention #458 remain separate.

S170 (`specs/170-initiating-user-bundle-access`) follows human-merged S169 and addresses #464's new-output and historical-repair contract. Default Windows desktop identity is exact and same-account; a different recipient requires an explicit SID, destination and finite authenticated ordinary helper. Private retained artifacts and independently protected journals preserve exact recipient, distinct producer and SYSTEM grants through writer threads and atomic publication. Post-reconciliation ordinary-context verification separates written output, readable output, content completeness and cleanup. Read-only exact inspection and digest-authorized pinned repair validate terminal manifest/closed-journal provenance and any matching owner lease, preserve content and retention, and correct only necessary proven-owned parent traversal without sibling permission changes. Real synthetic filesystem evidence includes full ordinary reads and explicitly labeled group-denied/unrelated-access equivalents; no actual elevated Administrators-owned fixture, second human account, owner-sensitive bundle or real game is claimed. Existing BLAKE3 and getrandom runtime edges add no lock package. Retention/empty-container work #458, dependency PR #470 and release remain separate.

S171 (`specs/171-session-retention-garbage-collection`) follows human-merged S170 and addresses #458 at the complete session-storage lifecycle boundary. Declared finite managed history, exact preview-authorized backlog collection, protected external retirement authority and separate empty-container purge reconcile content removal with whole-session provenance and generation leases. Routine collection preserves empty containers; saved/custom and legacy evidence preserve their declared retention promise. Read-only Doctor reserves actionable capacity independently from healthy/empty history and surfaces inventory limitations. Controlled filesystem and backlog tests establish implementation without owner-data or real trust mutation. Dependency PR #470 and release remain separate.

S172 (`specs/172-v0-10-6-release`) publishes v0.10.6 from merged S167-S171 and every remaining unreleased fragment since v0.10.5. The exact site dependency patch from #470 joins one candidate with aligned first-party and generated identities, conformance, audited graph digests, chronological changelog and short highlights. PR #474 passed final-head hosted acceptance and both bounded review rounds before owner merge. The authorized annotated tag selects exact merged source `a2967166531c6f0430ceef6fe9d13e97e63ceb4e`; all four release jobs pass after normal protected approval. Six certified public files and ten non-yanked downloaded crate archives reconcile independently before this separate publication-records PR advances current markers and the frozen review candidate. Historical evidence and independent-review status retain their authority. IGDB #155 and community sync #94 remain deferred.

S173 (`specs/173-bundle-access-stabilization`) follows published S172 and addresses #476/#477 together. Same-account elevated output acquires the exact desktop shell's genuine ordinary token with explicitly query-limited process and query/duplicate token rights, account/session and elevation/integrity proof, stage-specific failures and final access verification. The recorded narrow lint exception changes the historical no-process-handle implementation choice without adding target memory access. Historical inspection/repair is retired while authenticated different-account output, legacy sensitive cleanup, collection and Doctor recovery/retention remain. Controlled disposable Windows Sandbox evidence exercises genuine UAC elevation and actual ordinary recipient reads; a separate unrelated standard principal supplies denial with a readable sibling positive control. This is current-source work, not a release publication. IGDB #155 remains deferred.

As of the 2026-09-21 Constitution 1.5.0 governance amendment, the S159-era outstanding acceptance language records the planning state at that time rather than continuing completion gates. The delivered implementation and documentation issues are closed after their scoped repository-controlled gates passed. Future operator, field, review, or release observations do not remain as standing verification work; an actual failure against an active release is filed as a concrete defect. Universal target compatibility and an independent security audit remain explicit non-claims, not open completion requirements.

S174 (`specs/174-v0-10-7-release`) follows accepted S173 and publishes all remaining merged work since v0.10.6 as v0.10.7 under #481. Coherent candidate identities, generated output, governed graph digests, chronological changelog and short highlights precede exact-head review/CI and delegated release-specific integration. An annotated tag selects accepted merged source, final Windows certification precedes GitHub release creation, and normal protected approval precedes all ten registry crates. Only independently reconciled actual public files and archives authorize the separate publication-records change and current site deployment. The owner explicitly delegates this complete release without further input; protection settings, historical evidence and unperformed independent-review status remain unchanged. IGDB remains excluded.

S175 (`specs/175-capture-contract-stabilization`) follows S174 and closes #484, #485, #486, #490, #496, and #497 as one Capture contract repair. Elapsed deadlines stop epoch packet timestamps from ending a live session early; exact profile roles and selected directions govern retained packets with separate omission counts; metadata-only pcapng retains validated headers across file, rotation, stream, FIFO, ring, and Deep Capture packet paths; doubled commas name literal destination characters; and help describes shipped modes and retained-volume bounds. Controlled regression and repository checks establish the implementation boundary; real-game compatibility is separate field evidence. No dependency, storage schema, or release marker changes.

S176 (`specs/176-managed-shutdown-cleanup-truth`) follows S175 and addresses #498 and #499 together at the session cleanup authority boundary. An exact cold managed Deep Capture plan names its shutdown scope, finite grace and force schedule, and unsaved-progress consequence before effects. Process-object identity and complete start-event ancestry govern bounded close and force requests. The original process watcher stays active through shutdown and reconciles late descendants plus queued events before verified exit can establish route release; uncertainty retains a partial outcome while proxy cleanup still follows the finite deadline. Doctor reports terminal cleanup failure from the manifest and cleanup projection independently from present resource readiness, including after the routed application exits. Controlled Windows child-process and synthetic history tests establish the repository behavior without claiming real-title compatibility. No dependency, storage schema, or release marker changes.

S177 (`specs/177-capture-first-use-truth`) follows S176 and closes #487, #494, and #495 at the first-use operator contract. Doctor classifies the current unelevated token as a blocking live Capture and Deep Capture prerequisite. Successful Steam client authoring produces a setup-complete verdict and same-store calibration continuation without inventing reachability or a workflow; exact LF authorization remains required. Deep Capture help marks `--launch` required, keeps the output-recipient example copyable at 80 columns, and explains the sensitive output controls. Controlled CLI tests establish these presentation and persistence boundaries without claiming a real-game run. No dependency, storage schema, or release marker changes.

S178 (`specs/178-command-action-truth`) follows S177 and addresses #489, #491, #492, and #493 at the CLI action-truth boundary. Bundle collection recommends exact authorized Apply only for complete positive eligible previews and explains deletion scope, retained selection, path refusals and cleanup/export preflight. Target export refuses conflicting selector forms before emitting JSON; show, remove and export misses give action-specific guidance. Catalog seed validates document and tier before store creation, deduplicates tier requests, counts actual fills and names only available source flags. Discover help states its local eligibility-store effect without claiming candidate registration, while scan help states its registration effect. Disposable filesystem and store tests establish these contracts without owner bundle deletion or real-game testing. No dependency, storage schema, or release marker changes.

S179 (`specs/179-cli-result-contract`) follows S178 and addresses #488 at the global CLI result boundary. JSON mode gives target, catalog, schema, technology, extcap administration, and bundle action results typed records from observed domain values while preserving Doctor checks, Capture lifecycle channels, JSON export documents, build identity, and extcap analyzer grammar. Human silent hides optional success prose and warnings while preserving required actions and errors; JSON plus silent retains the chosen machine stream. A controlled command matrix and existing CLI regressions establish source behavior without a live game, capture driver, or owner evidence. No dependency, storage schema, or release marker changes.

S180 (`specs/180-v0-10-8-release`) follows accepted S179 and publishes every merged update since v0.10.7 as v0.10.8. Candidate version, generated evidence, governed graph digests, chronological changelog and short highlights precede exact-head CI and bounded review. A reviewed merge selects one immutable annotated tag; final Windows certification precedes public GitHub files, and normal protected approval precedes ten registry crates. Only independently verified public files and archives authorize the separate current-records PR and site deployment. Owner delegation is limited to this release, existing protection remains, and IGDB #155 is excluded.

S181 (`specs/181-dependabot-main-reconciliation`) follows S180 and resolves #511 through a consolidated dependency and CI correction. It incorporates the Zod bot update #510, patches DOMPurify and affected isolated Rust graphs, prepares locked dependencies before identical PR/main documentation contracts, adds complete recurring ecosystem audits and explicit cold-cache qualification, then reconciles final main checks, Pages deployment, and Dependabot state. Source qualification, deployment, and scanner closure retain distinct evidence. Published release identity remains unchanged.

S182 (`specs/182-installed-product-recovery`) follows S181 and addresses the v0.10.8 installed-product audit findings #514-#518 and #520-#522 as one recovery slice. It adds reviewable single-target Steam library relocation, finite real calibration observation timing, timestamped packet omissions with exact-window correlation, proven-owner shutdown with passive helper exit accounting, final proxy diagnostics after timeout, static CRT package startup, refreshed physical Windows evidence, and version-scoped plain-English guidance. Controlled production-path, Windows, package, protocol, advisory, and two-hour soak evidence remain separate authorities. The owner authorized automatic PR publication and two bounded review rounds; merge and release publication #519 remain owner decisions.

S183 (`specs/183-v0-10-9-release`) follows merged S182 and prepares the v0.10.9 patch-release candidate for #519. It advances coherent source, lock, golden, conformance, changelog, notes, graph and specification identities while public v0.10.8 markers remain current. Product and isolated advisory graphs, controlled Windows packages and physical trust require separately recorded outcomes. The owner authorized automatic candidate PR publication and at most two Codex review rounds, with final review and merge reserved. Annotated tag, protected registry approval, public artifact reconciliation and field calibration follow a later owner decision.

S184 (`specs/184-deep-capture-session-lifecycle`) follows the published v0.10.9 installed-session findings #526 and #527. In one repair slice it releases exact proven managed owners even when a separate same-name event lacks ownership proof, reconciles live inherited routing with cleanup and retained session trust, and preserves ordinary Deep Capture duration beyond the calibration maximum through the plan, runtime and terminal result. Controlled Windows owner and timing regressions, repository gates, exact-head CI, and at most two external review rounds precede the owner-reserved final review and merge. Persistent installation trust and final live-client continuity remain #529 and #528; no release is part of this slice.

S185 (`specs/185-clean-break-installation-ca`) follows merged S184 and addresses #528 and #529 together. First installation removes exact identified pre-S185 Fragcap user and session state, then provisions one machine-specific CA with a protected signer and an exact root in `LocalMachine/Root`. Reinstall, repair, upgrade, ordinary uninstall, session teardown and Doctor recovery retain that identity. A portable copy uses explicit elevated `ca install`; startup and Doctor report read-only health, while Deep Capture proves signing and exact trust before effects and binds the fingerprint to its plan and manifest. Explicit `ca repair` and exact-fingerprint `ca remove` own later changes. Controlled signer, CLI, lifecycle and Windows package checks precede exact-head CI and at most two review rounds. Final review and merge remain with the owner; no release is part of this slice.

S186 (`specs/186-installed-deep-capture-truth`) follows published v0.10.10 and closes installed-product defects #534 and #535 in one reviewable repair. Read-only CA health separates observable public trust from intentionally inaccessible private signer metadata while elevated pre-effect signing proof remains mandatory. HTTPS CONNECT parses inner HTTP/1.1 and HTTP/2 with the effective TLS port and exact authority, refuses unsupported cross-authority forwarding, and retains a distinct inner-header timeout. Controlled verified forwarding, restricted ordinary-account CA status, exact six-connection cause accounting, and protocol-specific artifact facts establish source behavior without claiming a real-title retest. The owner authorizes automatic PR publication and at most two external review rounds; final merge and patch release remain owner decisions.

S187 (`specs/187-slow-launcher-session-ownership`) follows merged S186 and the standalone #539 governance change, then addresses #540 and #541 together. It preserves explicitly requested calibration observation through two minutes, ordinary Deep Capture observation through ten minutes, and managed launch wait through five minutes across authorization, runtime, terminal, and manifest. Cold Steam targets can carry ordered exact publisher stages; process trace includes bounded managed descendants and independent inception-time socket/process-instance ownership while control stays limited to proven preauthorized process objects. Timeout retains the proxy through finite owner release and names unresolved late helpers for Doctor. Controlled timing and chain fixtures, an isolated installed-binary default-path check, exact-head CI, and at most two external review rounds precede the owner-reserved final review and merge. First-second protocol failure diagnosis remains #542; no release is part of this slice.

S188 (`specs/188-managed-stage-path-verification`) follows published v0.10.12 and repairs #547 in one end-to-end work slice. A basename-only managed process event receives a separately queried canonical path only when its PID, creation instant, account, session, and declared exact stage path agree; simple Steam and ordered publisher acquisition continue through the existing ancestry gate. Named evidence limitations and the typed `acquisitiontimeout` result keep failed acquisition explicit while packet, proxy, manifest, and cleanup facts remain independent. Controlled Windows regression and exact-head CI precede at most two external review rounds, then the owner-reserved final review and merge. Private installed-title retesting and release publication are separate.

S189 (`specs/189-managed-launch-observation-continuity`) follows published S188/v0.10.13 and addresses #552 and #553 together. Managed Deep Capture keeps a first client exit provisional while its exact owned descendants hand off, binds only a verified successor, and reports an incomplete handoff if none arrives within the finite wait. The requested observation duration begins at verified client acquisition; simple and multi-stage defaults, runtime budget, plan, terminal output, and manifest use the same phase origins. Ordinary Capture retains its prior behavior. The #547 basename-path source fix shipped in S188; later installed-product defects return as GitHub issues. The owner retains final review, merge, and release decisions.

S190 (`specs/190-session-causal-diagnostics`) follows merged S189 and completes #551 proxy causal records with the remaining #553 measured phase report. The native runtime records bounded reached and completed stages, client-facing or upstream failure boundary, safe TLS alert or transport category, and completed HTTP work under the accepted connection ID. The local lifecycle stream, calibration assessment, terminal event, and manifest expose those facts with exact retention accounting and measured phase elapsed and remaining time. Existing application correlation owns exact process-instance joins. Controlled checks and CI qualify the source change; later installed-product defects return as GitHub issues. The owner retains final review, merge, and release decisions.

S191 (`specs/191-game-inspection-ownership`) follows merged S190 and combines #552 handoff regression coverage with #558 exact-game inspection ownership. Controlled multi-stage cases retain the observation interval across provisional client exits and refuse unproven successors. A library-first pre-inspection decision uses bounded client-side TCP and UDP socket evidence plus exact managed process identity; it runs before TLS and content work, records stable uncertainty, and keeps the current public CLI on launch-chain behavior until blind relay and operator integration ship separately. The Npcap SDK import library remains a required input on every live-capture link and is acquired for each CI build. Controlled checks and CI precede owner final review and merge; installed-product findings after release become GitHub issues.

S192 (`specs/192-consistent-user-storage`) follows merged S191 and addresses #556. Windows defaults resolve from the current account's profile into `.fragcap\roaming` and `.fragcap\local`, independent of an ordinary or packaged host's AppData view. First default writes inventory exact old roots, copy one unambiguous SQLite store with a consistent snapshot, preserve authored profiles, and retain path-bound legacy sessions for Doctor inventory and recovery. Doctor reports the selected location and opened-handle destination; terminal Deep Capture reports the retained bundle destination. Fresh-start and the MSI adapter use the new exact roots while leaving legacy AppData files intact. Controlled source and package checks plus CI precede owner final review and merge; installed-product findings after release return as GitHub issues.

S193 (`specs/193-native-blind-relay`) follows merged S192 and addresses #559. The S191 frozen connection or UDP association decision now selects authenticated, destination-checked blind forwarding for middleware and unresolved owners. HTTP/1 CONNECT and SOCKS TCP preserve opaque bidirectional bytes; plaintext HTTP and cleartext HTTP/2 preserve framing while suppressing excluded application exports; HTTP/2 CONNECT relays stream bytes; SOCKS UDP preserves original datagrams and bypasses session-CA QUIC termination for excluded owners. Directional relay totals enter bounded diagnostics, while exact route-owner release remains separate from game observation end. Controlled same-hostname pinned TLS, transport, policy, loss, and timing checks precede owner review and merge. Public exact-game CLI selection and calibration remain #561 and #560; #542 remains an independent launcher failure investigation. Installed-product findings follow release as new issues.

S194 (`specs/194-scope-calibration-journey`) follows merged S193 and combines #560 with #561 to complete parent #557. One exact typed contract carries requested scope, effective scope, middleware handling, and policy identity through compatibility facts, workflow intent, attempt keys, authorization, target detail, Doctor, terminal guidance, artifacts, and package certification. `auto` resolves before effects to exact-game inspection with blind middleware relay for launcher-mediated topology and to launch-chain inspection for direct topology; explicit choices remain unchanged. The initial workflow can separately authorize one fresh exact-game successor after a failed launch-chain attempt and packet-only evidence retention after a failed inspected attempt. Legacy facts remain readable but cannot qualify the new scope-specific cases. Controlled repository checks, CI package bytes, and hosted review precede owner final review and merge. Installed-product behavior is assessed after release, with defects returning as GitHub issues.

S195 (`specs/195-v0-10-14-release`) follows merged S194 and prepares the v0.10.14 patch candidate under #567 while closing the concrete hosted-Windows timing defect #566. The controlled setup-to-fresh-calibration regression uses the same finite seven-second launch allowance as adjacent calibration cases, without changing production defaults or exact operator deadlines. Candidate version, generated output, conformance identity, dependency authorities, specification, changelog, notes, and package identity advance together; verified current-public records remain on v0.10.13 until separately authorized publication and independent readback. Complete source checks, exact-head hosted CI, package certification, and at most two Codex review rounds precede owner final review and merge. Installed-product and private-title observations occur only after release, with failures returning as version-specific issues.

S196 (`specs/196-v0-10-14-publication`) follows merged S195 and completes #567 in one owner-authorized publication slice. Annotated tag v0.10.14 selects the exact merged source; all four tagged jobs pass after normal protected registry approval. Six public GitHub files, three sidecars, the tagged package-certification report, and ten non-yanked crate archives reconcile independently before current records move. The public portable executable confirms official identity and current-user `.fragcap` defaults. The unelevated workstation cannot replace its existing machine-wide v0.10.13 installation, so local installed v0.10.14 and private-title behavior remain explicitly unobserved while hosted package lifecycle evidence remains distinct. The records PR, bounded hosted reviews, merge, Pages deployment, issue closeout, and housekeeping complete without a second release slice.

S197 (`specs/197-causal-chain-coverage`) follows merged S196 and combines #570, #571, and #573. One managed Deep Capture packet scope admits only exact session-created launch generations from launch inception through route-owner release, including proven intermediates and undeclared helpers. The existing bounded queue holds at most one pending writer head for delayed proof, and source, scope, window, volume, and sink omissions remain explicit. `auto` now selects full-chain application inspection for every topology, while explicit game-only retains blind middleware handling and the same packet scope. New policy identity prevents historical positive facts from qualifying this default; resume refuses drift before effects. The pre-effect plan authorizes bounded close and force for receipt-backed causal descendants after client observation, with incomplete proof left unresolved. Direct-socket routing and generic TLS refusal remain #572 and #574. Controlled tests, exact-head CI, and hosted reviews precede owner final review and merge; private-title behavior remains unverified.

S198 (`specs/198-launcher-tls-refusals`) follows merged S197 and closes #574 at the TLS refusal evidence boundary. Stable diagnostics separate a transport-ended handshake from a structured invalid TLS message while retaining stage, alert, transport, and completed-work truth. A controlled launch-chain pair proves two independent authenticated CONNECT, client TLS, verified upstream TLS, and inspected HTTP exchanges; EOF and malformed cases fail without blind relay. Exact process-owner correlation remains an independent authority, and launcher-only success does not qualify final-client compatibility. Header timeout before a request and after completed work remains distinct. No new dependency or schema is required. Focused checks, exact-head CI, and at most two hosted Codex review rounds precede owner final review and merge. Private-title behavior remains unverified; #572 owns direct-socket reachability.

S199 (`specs/199-signed-direct-route-foundation`) follows merged S198 and
combines #577 with #579. Constitution 2.0.0 and the master specification
reconcile the owner-approved signed direct-route boundary before component
implementation. The exact official WinDivert 2.2.2-A x64 DLL, signed driver,
LGPLv3 license and corresponding source are pinned, staged and certified in
both Windows packages with read-only Doctor evidence. Capture remains passive,
Npcap separate, installation CA behavior unchanged, and no WinDivert route
handle opens in this slice. Controlled direct-socket, unrelated-process and
proxy-bridge acceptance remain #578 and #581-#582; CLI integration and final
operator journey remain #583-#584. #580 is independent deferred research.
Hosted audit discovered RUSTSEC-2026-0459 against the bundled SQLite graph;
S199 updates rusqlite and the bundled SQLite library and raises the workspace
MSRV to 1.89 as the exact-head gate repair.
The isolated fuzz and native-proxy performance lockfiles move to the same
patched pair for their locked hosted gates.

S200 (`specs/200-direct-socket-route`) follows merged S199 and combines #578, #581, and #582. A disposable WinDivert probe showed that opening a narrow packet rule after the PID-bearing socket event misses the first TCP SYN. The owner approved a finite prearmed broad TCP/UDP pass-through after short paired tests measured roughly 0.07-0.08 ms of added p99 loopback delay and no missing replies; constitution 3.0.0 records this exact exception. Unrelated packets must be promptly reinjected without inspection or retention, while only a proven final-client generation and original destination may enter the native proxy through a one-use receipt. The required synthetic chain, TCP/UDP bridge, active sentinels, worker-stall watchdog, packet accounting, cleanup, complete Windows matrix, and CI/review gates remain the slice completion authority. Public CLI/calibration selection remains #583, final operator journey #584, and key-export research #580 remains independent.

The feature-gated S200 library adapter now binds selected TCP and UDP first packets to the managed final-client generation and original tuple before using the authenticated native proxy. The controlled final client exercises direct TCP and UDP in one cold platform and publisher chain, while the publisher's configured HTTP proxy path remains separate. The versioned matrix maps required Windows rows to executable probes and fails on missing or skipped probes. Broad pass-through, worker release, authenticated refusal, driver faults, writer loss, cleanup uncertainty, HTTP/TLS/opaque classification, and QUIC/HTTP/3 are tested on disposable Windows; pre-receive WinDivert queue loss remains explicitly unmeasurable. No public CLI selection or private-title success is claimed in S200.

S201 (`specs/201-direct-route-qualification`) follows merged S200 and combines #587, #583, and #584 under parent #572. It measures candidate receipt, socket and process proof timing, starts the bounded 100 ms comparison from packet receipt, applies available proof before expiry, and promptly passes proven unrelated or helper traffic. The public Windows command and guided calibration authorize one composite child-environment and direct-socket route with an exact versioned fact identity. Positive direct routing requires correlated final-client original-flow, proxy, and packet evidence; old environment facts cannot authorize it. README and site first-use instructions distinguish MSI and portable CA setup, separate Npcap and bundled WinDivert, optional Wireshark/extcap, and command privilege boundaries. Complete source, disposable Windows, package, CI, and review gates precede owner final review and merge; #580 remains independent.

S202 (`specs/202-v0-11-0-release`) follows merged S201 and publishes v0.11.0 under #589 from S197 through S201. The owner merged reviewed candidate PR #590 and explicitly authorized the remaining publication work. Annotated tag v0.11.0 selects that exact merge. Final Windows certification and the public GitHub release passed; a transient crates.io HTTP/2 failure after nine crates was resolved by retrying the protected registry job. Six independently downloaded GitHub files, three matching checksum sidecars, the final package report, and ten non-yanked registry archives agree before current records and site guidance advance. The downloaded portable executable reports v0.11.0. A missing security-bot receipt, future private-title observation, and independent #580 research do not add release gates; concrete observed failures become version-specific defects.

S203 (`specs/203-direct-route-recovery-and-debug-report`) follows published S202 and groups #593, #594, #595, and #598. It repairs selected external TCP reply injection and checksum handling, separates exact direct-route client transfer proof from passive Npcap packet presence, and adds a bounded protected route stream with a source-preserving debug-report export. Current auto inspection-scope help follows the full launch-chain resolver. Controlled external IPv4/IPv6, package, CI, and review evidence are required before claiming the route defect fully resolved; #596, #597, and #580 remain independent.

S204 (`specs/204-direct-route-acceptance`) follows merged S203 and finishes controlled acceptance for #593, #594, #595, and #598. It exercises selected external IPv4 and IPv6 TCP through an ephemeral controlled peer with exact two-way bytes, unrelated sentinels, and diagnostics on and off. Candidate work-queue admission reserves space for selected packets under unrelated traffic and waits for bounded worker readiness before route publication; UDP reachability requires actual two-way payload bytes. The existing native route and report contracts are checked against partial and no-payload evidence, and package certification checks ZIP and MSI help wording. Final issue closure follows the exact controlled, package, CI, and review results; #596, #597, and #580 remain separate.

S205 (`specs/205-installed-route-acceptance`) follows merged S204 and groups the remaining installed route, calibration, and debug-report acceptance for #593, #594, and #595. A public target registration and cold client exercise candidate package bytes against an external peer while leaving the installed store and session bundle at their native defaults. The client and peer prove exact two-way exchange under paired before, during, and after unrelated sentinels; the candidate enforces the established 50 ms or four-times-baseline latency allowance. A managed direct-root receipt can resolve the first packet before ETW, and a known other socket owner bypasses the candidate queue. An exact session-plan upstream grant admits only its named local endpoint. Report source status reads the actual bounded process-trace format and joins route process generation to the matching application correlation, while compatibility supplies a separate final-client receipt. The observation-window classifier recognizes the exact managed direct-root target stage. Candidate MSI and ZIP, observed Npcap original-packet orderings, native-path readback, CI, and hosted reviews determine each independent issue closeout. #596, #597, and #580 remain separate.

S206 (`specs/206-correlation-integrity`) follows merged S205 and pairs #594 with #596 around flow-local packet, process-generation, and proxy-window truth. It distinguishes missing socket attribution, expired causal proof, and cooldown without relaxing the managed gate, and records bounded omission intervals in the protected process trace. Controlled launcher, publisher, final-client, helper, and unrelated cases must reconcile packet and proxy windows and conserve every observed disposition. #594 additionally requires a packaged physical original-present and original-absent Npcap result plus later admission; each issue has an independent closeout. #597 is closed as not planned after its unsupported field claim was audited, and #580 remains deferred.

The v0.11.1 patch release follows merged S206 and publishes the accepted S203 through S206 fixes for fresh testing. The owner merged candidate PR #603; annotated tag v0.11.1 selects the exact merge. Final Windows certification, the public GitHub release, and all ten crates.io packages completed in release run 43358210848. A transient crates.io HTTP/2 error after nine crates was resolved through the normal protected job retry. Six public downloads, three checksum sidecars, and ten registry archives passed independent readback; the downloaded portable executable reports v0.11.1. Installed positive calibration and physical original-present Npcap packet ordering remain separate field observations under #594 and #596.

S207 (`specs/207-game-first-capture`) follows the published v0.11.1 baseline and groups #611, #608, #612, #614, and #609. Ordinary Deep Capture now plans exact-game inspection and direct-socket routing without requiring a prior positive calibration fact. Its managed packet gate retains only the proven final-game generation, while intermediate launchers keep their native network environment. Explicit full-chain capture may select SOCKS-only launcher exposure; authorization binds the selected environment actions and the facade refuses route drift before effects. Short or absent SOCKS prefixes remain undetermined rather than positive plaintext evidence, and an HTTP CONNECT client close before TLS has its own stage. Store version 16 transactionally admits the truthful direct route strategy and identities while preserving existing fact rows. Public calibration entry points and their stale acceptance gate retire while historical facts and bundle readers remain. Controlled tests establish these contracts; installed ESO success and the wider public documentation audit remain separate work.

S208 (`specs/208-verified-test-cleanup`) follows merged S207 and groups #605 with #606. It turns test-owned temporary output into a verified completion obligation: unique fixture roots, fallible close after success or assertion panic, an isolated aggregate test run, exact residual reporting, and read-only inspection for interrupted or uncertain ownership. Repository CI and hosted Windows test steps use the aggregate runner. Constitution 3.1.0 and contributor, agent, reviewer, and testing guidance distinguish assertion success from cleanup success and preserve unresolved native evidence. The slice does not claim an installed game result or delete historical session material.

S209 (`specs/209-platform-dispatch-history`) follows merged S208 and pairs #610 with #616. A Steam-associated target uses one exact cold or query-verified existing Steam root, while unassociated targets retain direct launch. Warm Steam receives one title dispatch after watcher and route readiness and no process-control authority. A cold Steam root creation failure may use one authorized exact direct client alternate before title dispatch if no game image is present; a successful or uncertain dispatch never retries. Store version 17 retains up to 100 ordered capture attempts per target, with explicit unknown dimensions and advisory comparable drift. `targets show` reads the history. Controlled source and package gates do not claim installed ESO success or completion of the wider public documentation audit.

S210 (`specs/210-direct-packet-process-correlation`) follows merged S209 and pairs #594 with #618 at the packet and process evidence boundary. Direct-route reconciliation records the one-use receipt, selected original-packet disposition, client transfer, and passive original-packet observation separately. A cryptographic digest joins the selected raw IP datagram to a complete passive packet when one survives; a later packet on the same tuple cannot stand in for the original. Process trace version 2 retains observed TCP flags and socket creation time, and binds a post-exit reset or continuous ACK/FIN tail only to a unique observed process generation within 100 ms and complete event history. Controlled source tests establish these rules. Packaged WinDivert/Npcap original-present and original-absent qualification remains a separate physical closeout for #594, and no installed ESO success is claimed.

S211 (`specs/211-direct-route-reliability`) follows merged S210 and pairs #619 with the remaining physical closeout for #594. Selected TCP SOCKS admission leaves the packet worker, keeps a finite exact-flow pending owner, and records stage, elapsed time, and error kind. Controlled 60-100 ms success, refusal, timeout, cancellation, packet conservation, and unrelated sentinel cases verify the repair. A portable packaged WinDivert/Npcap matrix must observe original-present and original-absent orderings, incomplete history, TCP/UDP negatives, and agreement among route, compatibility, result, and manifest before #594 closes. This is controlled package evidence, not an installed ESO outcome.

The earlier S211 exact portable candidate (SHA-256 `8279C62F...`) passed that eight-case TCP/UDP refusal and transfer matrix after the established TCP bridge stopped imposing a one-millisecond idle read wait on each packet-work item. A bounded deferred output lane lets later selected packets proceed while earlier causal proof settles; exact packet digests bind retained originals without borrowing an owner from a reused tuple. That earlier physical run retained a TCP original-present packet, reported honest original-absent states, and reconciled required native artifacts. Process traces remained partial and pre-receive loss unmeasurable. Installed ESO remains unqualified.

A subsequent source audit found that one pending helper caused unknown-owner packets from another game socket to be prematurely reinjected. The receive path now bypasses only the exact proxy endpoint or a positively known Fragcap helper PID; other unknown owners enter finite candidate resolution. The prior portable matrix had one selected flow per attempt and does not physically prove concurrent selected-flow admission.

The later observed socket-epoch repair binds each selected route and returned-data ACK witness to tuple, endpoint identifier, PID, and OPEN QPC. Receive and worker checks refuse a stale epoch, and an observed CLOSE or competing OPEN retires its route and receipt with explicit loss or packet-omission accounting. WinDivert's separate network and socket handles do not provide an atomic owner snapshot while an event is in flight. A separate unknown-owner UDP burst had displaced a target TCP SYN before candidate resolution; finite TCP SYN reservation at both candidate stages addresses that observed case without promising unlimited admission. Repeated native stress proved that a payload-free RST+ACK after the exact socket CLOSE remains explicitly lost rather than being returned to a reused tuple.

The first nine-case exact portable candidate exposed another lifetime defect: a refused proxy connection lost its helper-to-game association before artifact readback, so route and packet truth disagreed with compatibility and manifest. The source now archives an exact, bounded helper association for already accepted proxy connections after live inspection authority ends. The rebuilt static-CRT candidate `2D4732F2...` passed eight external TCP/UDP cases plus a separate connected-zero-byte TCP case. Its TCP refusal retained and reconciled one original-present game packet, and independent Npcap retained 488 packets with zero driver drops. UDP original-present was not exercised, and installed ESO remains unqualified. Final PR-head CI is a separate pending gate.

Deeper readback of `2D4732F2...` found five generic selected packet losses and only two of three UDP finish datagrams at the external peer. Its runner pass therefore did not establish complete packet delivery. The next source candidate retains an exact retired UDP association for bounded pre-CLOSE work and gives unprovable outbound UDP one counted, unchanged, uninspected return. The peer gate now requires each UDP finish from the same source endpoint as its routed request, so a direct return cannot masquerade as continuation of the proxied session. At that stage, a new exact portable run, full artifact readback, and final PR-head CI remained open.

The v0.11.2 release follows accepted S207 through S211. The owner squash-merged S211 PR #627, then release PR #629 as `20c027130db0b51151844c7ced4ba6430325b0f8`; annotated tag v0.11.2 selects that exact merge. Release PR #629 had 24 successful and two expected skipped hosted checks at its final head. Tagged run 44207796116 passed final Windows certification and published six GitHub files and all ten crates.io packages. Independent readback checked the public sizes, SHA-256 digests, three checksum sidecars, registry archive digests and non-yanked state; the downloaded portable executable reports v0.11.2. The documentation site's picomatch 4.0.5 advisory has one exact finite exception tracked by #630, expiring 2026-12-01; the site audit is exception-qualified. The final-head nine-case physical WinDivert/Npcap matrix under #594 and a separate installed default-path game-only observation remain unverified.

S212 (`specs/212-evidence-diagnostic-reconciliation`) follows the published v0.11.2 baseline. It reconciles #607 and its affected issue set against completed comparisons and still-actionable product defects, retaining historical evidence while removing unobservable client decisions and unspecified later field runs as implementation gates. A reviewed 20-file disposition separates one general HTTP/1.1 head-read failure count from experimental TLS, route, and timing changes. The count is bounded and content-free in native connection diagnostics and terminal diagnostics JSON. A seventh, newly authored source path adds only counted, sanitized failure rows to the derived bundle debug report. Controlled read-error, partial EOF, limit, clean EOF, success, and native-to-bundle readback tests qualify the diagnostic. A separate seven-file governed CI repair resolves a pre-existing dependency-audit blocker with a pinned tool, finite parent-scoped exception, offline policy mirror, maintainer guidance, and two patched isolated spike locks; #640 retains the permanent replacement. #617's generic relay work and installed-target behavior remain separate.

S213 (`specs/213-site-advisory-withdrawal`) follows merged S212 and targets closure of #630. GitHub withdrew GHSA-fc5q-39xc-vjpf on 2026-11-18 because it is not a security issue. The site-only CVE ignore, finite exception record, and exception validator are removed; offline and hosted gates instead reject workspace and package-manifest audit ignores, repository `.npmrc` files, and hosted pnpm/npm configuration overrides. The hosted audit uses a fresh empty home and XDG configuration directory before the unchanged full-graph `pnpm audit --audit-level low`. The locked site graph, product runtime, and separate Rust advisory exceptions under #640 are unchanged. The v0.11.2 paragraph above remains an accurate publication-time record of its then-active exception; current maintainer guidance records the dated withdrawal and the unfiltered site audit.

S215 (`specs/215-supply-chain-reassessment`) follows merged S213 on main and addresses #645 independently of the concurrent S214 plugin lifecycle branch. It re-reviews twelve exact release dependencies and two evidence generators against the locked graph, advisory state, features, source boundaries, and Rust 1.89 floor. Six still-needed duplicate-line exceptions receive corrected graph explanations and finite expiry; the exact yanked tool-graph exception remains finite after a current replacement check. The imminent unsafe review receives a separate graph and source reassessment. The blocking policy and hosted audit stay intact, while #640's nine separate advisory exceptions and S214 behavior remain outside this slice. Offline policy, MSRV, generated evidence, full CI, and hosted audit establish completion before owner review and merge.

S214 (`specs/214-external-plugin-host`) merged after S215 and adds the generic external plugin lifecycle under #649. Fragcap installs and verifies a declared local package, starts the separate host without a visible console, reports the host's own READY and terminal identities, and accepts only an exact active-run stop request. The public CLI owns no game-specific decoder or target-memory capability; the host's authenticated bounded event stream remains external and has no default bulk archive. Controlled installed-wheel, fault, cleanup, and source checks are recorded in the slice verification; hosted merge results belong to PR #649. A private plugin and a public release are separate outcomes.

S216 (`specs/216-installed-stability`) follows those merged slices and groups #640, #643, #632, #644, #648, #637, and #633 at the installed-capture stability boundary. It replaces the expiring `heapless 0.8` path and its nine advisory exceptions, checks effective packet-API loadability before Capture effects, corrects healthy-history Doctor readiness, verifies basename-only passive process chains, closes ETW traces on every owned path, and makes the direct-route plan use the runtime candidate deadline. A maintained hidden field-test runner and generic installed-plugin smoke are designed to qualify the source, native, package, and installed boundaries separately. The exact PR head must pass the controlled and hosted gates before merge; this slice makes no public release or private target result claim.

S217 (`specs/217-capture-completeness`) follows merged S216 and pairs #638's short target flow omission with #620's managed buffer loss. Ordinary target Capture keeps a broad IP driver filter so future ports reach userspace, then gives unknown flow ownership one finite retry without fabricating a target. After inconclusive ownership resolution, ordinary and managed target-scoped packet outputs admit the observed packet with an unattributed marker; positively proven unrelated packets remain excluded, and managed route selection remains exact. Managed capture gains a count-and-byte-bounded shared queue, measured stage and queue pressure, and truthful unavailable driver-stat output. The source fixture, independent Windows/Npcap packet-and-owner witness, and three paired burst results are separate gates; synthetic success cannot close either issue without its native comparison. S217 changes remain unreleased until the normal package cycle.

S218 (`specs/218-active-plugin-discovery`) extends the S214 external lifecycle on S217 main for #653. Independent subscribers locate a ready installed host through an account-local descriptor with a distinct lifetime witness per run. The synthetic installed fixture covers attach order, concurrent consumers, recovery and replacement. No packet pipeline or target selection changes belong to this slice.

S219 (`specs/219-supply-chain-reviews`) follows S218 for #655. It reassesses the three critical dependencies, Windows unsafe-code review and generator exception due January 5 UTC. The offline gate now requires the full Windows graph for the unsafe-code assessment. The [review record](../../specs/219-supply-chain-reviews/review-evidence.md) separates the tool's own findings from the shipped dependencies.

S220 (`specs/220-direct-destination-exclusions`) follows S219 for #634. The direct runtime applies the authorized numeric exclusions to the original destination of a proven client socket. Plans with direct routing refuse hostname rules before effects. Controlled Windows peers check the original sender and bytes alongside a proxied control, unrelated traffic and packet accounting.

S221 (`specs/221-capture-outcomes`) follows S220 for #615 and the current surfaces of #622. Deep Capture reports what each session proves about the final game, route, transfer, TLS, application exchange, packet ownership and cleanup. An optional operator answer records gameplay. The [game-first audit](../audits/game-first-s221.md) records the remaining platform and delayed TLS cases under #610 and #613.

S222 (`specs/222-launch-inspection`) follows S221 for #610, #613 and the remaining #622 cases. Verify existing Steam, publisher and direct launch paths without adding a platform. Preserve exact game identity under either inspection scope. Compare selected and observed methods, failed and recovered runs, delayed application traffic, packet evidence and cleanup through the [game-first audit](../audits/game-first-s221.md).
