# Feature Specification: One-plugin external host lifecycle

**Feature Branch**: `codex/s214-external-plugin-host`
**Created**: 2026-12-04
**Status**: Local implementation and CI-parity verification complete after the merged [#645](https://github.com/h8rt3rmin8r/fragcap/issues/645) repair; publication is tracked separately.
**Input**: Owner-directed sequence after shared S006: connect one separately installed, generic plugin package to Fragcap's CLI and lifecycle without importing any plugin implementation into Fragcap.

## User Scenarios & Testing

### User Story 1 - Install and inspect one plugin (Priority: P1)

An operator with an installed generic host runtime and one local plugin package can install that package under Fragcap's canonical user storage, then ask Fragcap to list and check it. The check names missing or changed components before the plugin is started.

**Why this priority**: A checked installation is the stable input to every later run.

**Independent Test**: Install a relocated synthetic package and run list and doctor from a working directory unrelated to any source checkout.

**Acceptance Scenarios**:

1. **Given** a valid package, local plugin configuration, and installed host executable, **when** the operator installs it, **then** Fragcap stores the exact declared package files and configuration under its canonical user root and lists the package by its declared ID.
2. **Given** a package whose declared file changed after installation, **when** doctor runs, **then** it reports package drift and no plugin process starts.
3. **Given** a source package with an escaping or non-file resource, **when** install runs, **then** it refuses the source and leaves no registered plugin.

### User Story 2 - Run and watch one plugin (Priority: P1)

The operator starts a registered plugin by ID. Fragcap runs the separate host without a visible console, reports the host's actual session identity and consumer address, and follows the host to its terminal result. A live consumer receives the synthetic fixture event through the host's existing authenticated, bounded stream.

**Why this priority**: This makes the shared stream usable through the public CLI while preserving the external plugin boundary.

**Independent Test**: Run the installed synthetic plugin through Fragcap and read one event and terminal result from a local consumer.

**Acceptance Scenarios**:

1. **Given** a checked installation, **when** the operator runs it, **then** Fragcap starts the exact installed host, adopts its READY session ID, and reports its consumer endpoint without printing its token.
2. **Given** the fixture reaches complete with complete cleanup, **when** the host exits, **then** Fragcap reports complete with matching host and run identities.
3. **Given** a host that dies before READY or sends a mismatched terminal result, **when** the run ends, **then** Fragcap reports incomplete with the actual failure and does not invent a complete result.

### User Story 3 - Stop an active plugin (Priority: P2)

The operator can request a stop for the exact active plugin run from another Fragcap command using the host and run identities printed by `plugins run`. Fragcap passes the host's identity-bound stop record and reports the observed terminal and cleanup outcome. A failed or stale request cannot stop a later run.

**Why this priority**: The CLI must be able to end an unattended session without an agent or unsafe process termination.

**Independent Test**: Run a waiting synthetic plugin, issue stop in a second command, and read back the exact host result and cleanup status.

**Acceptance Scenarios**:

1. **Given** an active run, **when** stop names its plugin ID and exact host and run IDs, **then** the host receives a stop record bound to those IDs and Fragcap waits for owned cleanup.
2. **Given** a stale or wrong run identity, **when** stop is requested, **then** the active host is not stopped by that request.

### Edge Cases

- The package ID already exists, a previous installation is incomplete, or a run is already active.
- The installed host executable is missing, changed, unable to run, or is a script backed by an unavailable Python interpreter.
- Package paths include spaces or non-ASCII characters; source files change while copied.
- A plugin preflight is absent, unready, malformed, oversized, slow, or returns nonzero.
- The host refuses package lock verification, emits malformed or oversized READY/result output, exits unexpectedly, or fails cleanup after successful plugin work.
- A second consumer attaches late or its cursor expires from the bounded stream.

## Requirements

### Functional Requirements

- **FR-001**: Fragcap MUST accept an explicit package root, the absolute Python interpreter from an environment with the shared host wheel installed, and plugin configuration for local installation. It MUST invoke that interpreter with the installed `fragcap_plugins.host` module for all host commands. It MUST NOT assume a source checkout, `PYTHONPATH`, or a host found through an unverified PATH search.
- **FR-002**: Fragcap MUST use the shared package-v1 inspection contract, copy only its declared package files into one canonical per-user plugin subtree, and refuse path escape, nonregular files, and package changes during installation. Plugin configuration, prepared host configuration, lock, and outputs MUST remain outside the copied package root.
- **FR-003**: Installation MUST be atomic from the registry user's perspective; a failed inspection, copy, preparation, or metadata write MUST not publish a usable plugin entry. An exact residual that cannot be removed MUST be reported.
- **FR-004**: `plugins list` MUST discover locally installed package IDs from Fragcap's canonical store without executing plugins. `plugins doctor` MUST verify the exact installed host interpreter and package/lock contract and run a declared preflight within the shared contract's bounds when present. It MUST use shared host preflight expansion and validation rather than a second Rust parser for the package command.
- **FR-005**: `plugins run <id>` MUST start only the checked installed host in a hidden, noninteractive child process with the prepared config and package lock. On Windows, process ownership MUST be established before host code can execute, so early descendants remain subject to bounded cleanup. The host-generated session ID MUST be authoritative, and Fragcap MUST preserve the READY identity and the final `host_result` identity.
- **FR-006**: `plugins stop <id> --host-session-id <id> --run-id <id>` MUST target only that active identity through a same-user, atomic request file in that plugin's canonical run-control directory. The owning `plugins run` process MUST hold an exclusive operating-system lock for its lifetime, poll and verify both IDs, send the versioned stop record to its child host's redirected stdin, and not treat a stale request as authority for a later run. A stop without a live lock owner MUST be refused; a later run MAY clear only proven-stale exact control records while holding the lock. No network listener is added for stop control.
- **FR-007**: Fragcap MUST distinguish host session status from cleanup status; both must be complete for a complete CLI outcome. Absent, invalid, mismatched, or interrupted terminal evidence MUST be reported as incomplete.
- **FR-008**: Fragcap MUST retain the host's authenticated loopback WebSocket and bounded volatile event window without default bulk frame or packet archives, and MUST NOT print the consumer token in normal or JSON output.
- **FR-009**: The public plugin supervisor MUST remain generic and external-process based. No game-specific name, endpoint, key reader, packet decoder, target-memory capability, or private plugin dependency enters Fragcap's source or artifacts.
- **FR-010**: Installation and run diagnostics MUST name the failing stage and preserve exact local cleanup and ownership state without declaring an unstarted or unqualified run successful.

### Key Entities

- **Plugin installation**: An exact package ID, immutable copied package root, explicit installed host interpreter, configuration, lock, and canonical output root.
- **Host run**: The external host process and its authoritative host session and plugin run identities, READY consumer endpoint, terminal state, and cleanup state.
- **Stop request**: A one-run control record bound to the active host and run identities.

## Success Criteria

### Measurable Outcomes

- **SC-001**: A clean, relocated synthetic package installs, lists, passes doctor, runs through Fragcap, delivers at least one verified event to an authenticated consumer, and ends with matching complete terminal and cleanup identities.
- **SC-002**: Every controlled malformed package, source drift, missing host, unready preflight, bad READY, wrong final identity, early host exit, and stale stop case produces a named non-complete outcome without starting or stopping an unintended plugin.
- **SC-003**: The controlled run creates zero default bulk packet, frame-body, and event archives, and Fragcap does not print the consumer token.
- **SC-004**: The real public CLI fixture exercises hidden child launch and cleanup on Windows, including proof that a waiting relay cannot start the host before process ownership is established; cross-platform unit tests cover parsing, identity, path, and terminal reconciliation without a game or elevation.

## Assumptions

- Shared S006's local `contracts/package-v1.md` and v2 stream contract are the wire authority; S214 documents the exact shared commit it consumes. The generic host runtime is installed separately as a Python 3.12+ wheel with its pinned dependency for this first local integration and invoked through the explicit installed interpreter; S214 is not a public installer or release.
- The first runtime chooses one explicit plugin ID. Automatic target matching, multiple simultaneous plugin runs, a broad registry policy, UI settings, and semantic event interpretation belong to later work.
- The plugin owns its data acquisition and interpretation. S214 does not route Fragcap's Capture or Deep Capture packet stream into the plugin, and does not implement the provisional in-process `Dissector` trait.
- The default canonical Windows root is the current user's `%USERPROFILE%\.fragcap` as resolved by Fragcap, with roaming installation material and local transient run output. Controlled tests use exact temporary roots and verify cleanup.

## Scope In

- One installed generic package and shared host runtime, explicit CLI lifecycle, bounded preflight, session/cleanup readback, synthetic end-to-end fixture, and public documentation of the external-process seam.

## Scope Out

- Private game adapters, automatic game association, packet-feed duplication, released plugin API or installer, plugin marketplace, many-plugin ordering, UI, downstream semantic schema, and changes to Deep Capture routing.

## Done When

- The synthetic installed path meets SC-001 through SC-004, all Spec-Kit analysis findings are closed, and repository CI-parity checks pass. The local branch is committed; publication remains a separate authorized step.
