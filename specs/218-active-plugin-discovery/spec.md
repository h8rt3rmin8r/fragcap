# S218 Active plugin discovery

**Branch** `codex/s218-active-plugin-discovery` | **Created** 2026-12-31 | **Scope** [#653](https://github.com/h8rt3rmin8r/fragcap/issues/653), specification sections 8 and 28, following S214.

## User scenarios and testing

### User story 1 - Join an independent run (P1)

A local subscriber starts before or after the producer. It must find the same running plugin even when startup output is gone. Independently test both orders with a synthetic installation and receive a matching authenticated event. Missing this handoff prevents independent use.

1. Given an idle installation, when the subscriber starts first, then it waits without repeatedly launching commands and notices the next ready session.
2. Given an active installation, when the subscriber starts late or misses an update, then a fresh scan finds the exact run.

### User story 2 - Observe without lifecycle authority (P1)

A second same-account subscriber can leave without interrupting the first. Run two subscriptions, close each independently and verify delivery and owner stop. A different account, a stale run and an unexpected endpoint must fail validation before credentials are sent.

### User story 3 - Replace a crashed run (P1)

A crash can leave an obsolete listing. Independently test interrupted publication, process death and a later session at the same address. Only the new owner remains discoverable. Cleanup must preserve unrelated files.

### Edge cases

A missing listener after discovery is transient. A busy producer can refuse a consumer. Neither condition warrants a stop or an inferred event. A partial record, missing lock, changed identity, expired owner or invalid path requires rediscovery.

## Requirements

- FR-001. Publish a bounded atomic current-user descriptor after verified host readiness. Include descriptor and stream versions, exact plugin, host and run identities, loopback address, local token reference and an independent proof of owner lifetime.
- FR-002. Document and demonstrate initial scan, change notification and reconciliation with no CLI polling. Validate the record and its lifetime before subscription and confirm the returned identity.
- FR-003. Keep token values, stop credentials and stop authority out of discovery and diagnostics. Preserve the startup, authentication, stop, result and cleanup contracts.
- FR-004. Retire only the matching generation on every normal or failed exit. Handle interrupted writes and crash residue under exclusive run ownership without removing a replacement or an unknown file. Report publication or cleanup failures.
- FR-005. Support two independent observers where the host has capacity. Disconnection must leave the other observer and run intact.

## Success criteria

- SC-001. Both startup orders deliver authenticated synthetic data without parsing startup output.
- SC-002. Zero stale, partial, foreign or mismatched descriptors qualify across the failure matrix. Zero replacement files are retired by a preceding owner.
- SC-003. Both subscribers can disconnect independently. Existing S214 fixture checks still pass, including terminal status and cleanup.

## Assumptions

Installed v2 host, current account local storage and S214 per-plugin exclusion. No additional listener, target association, capture behavior, new installation or stream semantics. Discovery establishes where to subscribe. The producer and subscriber own event freshness.

## Clarifications

### Session 2026-12-31

- How is a run distinguished from an address reused later? Use a new generation with a dedicated lifetime witness, then confirm the authenticated host and run IDs. The endpoint alone never identifies a session.
- What if discovery publication fails? Fail the launch explicitly, keep the normal guarded teardown and report the error. Refuse to silently run with a stale advertisement.
- What if no observer is present? The run and its existing control path work without any subscriber.
