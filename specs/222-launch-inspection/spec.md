# S222 Reliable existing launches and exact game inspection

Branch `codex/s222-launch-inspection`. Approved 2027-01-01. Parent [#607](https://github.com/h8rt3rmin8r/fragcap/issues/607). Implements the revised [#610](https://github.com/h8rt3rmin8r/fragcap/issues/610), [#613](https://github.com/h8rt3rmin8r/fragcap/issues/613) and remaining [#622](https://github.com/h8rt3rmin8r/fragcap/issues/622). See master specification sections 10, 15, 17, 25 and the S209 and S221 decisions.

## User scenarios

### US1 Launch one game (P1)

An operator reviews exactly how the stored game will start. An uncertain first launch cannot justify a second. Independently exercise a running or stopped Steam client, a publisher chain and a direct game. Given missing Steam and a separately verified client, review the available method before any effect. Given conflicting identity or an existing client, do not dispatch.

### US2 Inspect the same game in either scope (P1)

Selecting additional launcher traffic must preserve eligibility for a verified game connection. Given a controlled client waiting 75 ms after tunnel setup, verify both TLS legs and a retained exchange under automatic, game and chain selection. Independently test refused trust and absent data. A launcher must never borrow game proof.

### US3 Read accurate guidance and evidence (P2)

A first or returning operator can follow the same current examples. Given a changed build, scope or route, distinguish previous advice from new observations. Verify current help, examples, outputs, docs and package behavior against the controlled cases.

## Requirements and edge cases

- FR-001. Verify the association, installation and final executable before consent. Separate unavailable, absent, conflicting and unsupported information. Do not guess a command from a name or identifier.
- FR-002. Recheck process identity before effects, including unrelated namesakes, restarted processes, existing games and successors. Keep warm processes outside shutdown authority. Permit one approved alternate only after proving no title dispatch and no game present. Preserve the reviewed scope and cleanup.
- FR-003. Keep selected and actual method, failure, acquisition and cleanup distinguishable. Retained results are advisory. A later update can succeed without calibration.
- FR-004. Decide each connection once using its own session, original socket, destination, active route registration and exact game instance. Preserve eligible launcher handling. Missing, stale, conflicting or reused game proof cannot establish inspection.
- FR-005. Reconcile route, transfer, per-leg TLS, application, packet and cleanup evidence including no payload, refusal and partial observations. Do not infer success across connections.
- FR-006. Reconcile the S221 surface inventory, first and repeat guidance, examples, schemas, Windows tests, site and package checks. Preserve history and the published version distinction.

## Entities and assumptions

One launch plan binds a stored target to approved effects. One process instance has a path, PID and creation time in its account and session. One route receipt links an original flow to its local helper. Evidence belongs to one attempt and connection. Existing target and history storage remain authoritative. No new platform integration, installation, operator game session or release. Broader chain packet, relay and refusal work remains in #596, #617 and #621.

## Measurable outcomes

- SC-001. For each US1 case, observe at most one game dispatch, exact acquisition or a specific refusal, and no extra effects.
- SC-002. All three US2 selections preserve the controlled delayed exchange. Zero foreign or expired registrations confer game ownership. Failure cases disclose missing evidence.
- SC-003. All six requirements map to controlled checks. Production examples, documentation links, package certification and required CI pass on the reviewed commit.

## Clarifications

### 2027-01-01

- What if Steam cannot be used? Review a separately established stored path if identity is clear. Refuse ambiguity. Keep this preflight choice distinct from the one alternate after failed root creation.
- Does chain selection replace exact game proof? No. Authorize eligible launcher connections separately. Bind active game registration before SOCKS setup completes and reconcile consumption before crediting transfer.
- Is a second store or live game an acceptance dependency? No. The revised #610 scope and controlled Windows fixtures govern.
