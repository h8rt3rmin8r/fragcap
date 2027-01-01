# S220 direct destination exclusions

**Branch** `codex/s220-direct-destination-exclusions` | **Date** 2027-01-01 | [Issue #634](https://github.com/h8rt3rmin8r/fragcap/issues/634)

## User scenarios and testing

### US1 - Review enforceable rules before launch (P1)

An operator wants to exclude one destination from direct Deep Capture without changing unrelated connections. The approved plan must describe the actual rule and where it applies.

**Independent test.** Compare a numeric exclusion and a hostname on native, combined and name-aware routes.

1. Given an IP address, optional IP port or canonical network, when reviewing a direct session, then the operator sees the normalized rule and its original-route effect.
2. Given any hostname rule on a direct session, including combined launcher routing, when preparing the session, then refuse it with actionable guidance before effects. Existing requested-name matching remains available without direct routing.

### US2 - Leave excluded connections alone (P1)

The operator needs a matching connection to use its original peer while an eligible control continues through the existing proxy.

**Independent test.** Compare original peer addresses, ports and bytes for a matching destination against the control and an unrelated sender.

1. Given an exactly owned client, when TCP or UDP matches the rule, then the original packet stays on the original route without proxy processing or a selected-flow record.
2. Given a nonmatching port, different owner, stale identity, unavailable evidence or an empty rule set, then preserve the previous behavior. Only an exact owned match earns an operator exclusion.

### US3 - Reconcile results (P1)

A reviewer must distinguish a requested exclusion, an observed decision, a successful return to the original route and a real loss.

**Independent test.** Compare the native journal, report, terminal, compatibility and manifest against the controlled peer observations and packet accounting.

1. Given a recorded decision, when reporting it, then count the observed candidate packet once, independently of proxied flow totals. Record any actual delivery error.
2. Given missing, incomplete or proxy-only evidence, then expose uncertainty. Never infer delivery from proxy silence.

## Edge cases

Check mapped IPs, IPv6 ports, network boundaries, numeric DNS labels, duplicate rules, listener collisions, same-IP different ports, repeated datagrams, socket reuse and truncated evidence. Preserve existing bounded queues, listener safeguards and ordinary Capture.

## Requirements

- FR-001. Reuse one authorized policy on native and combined direct routes. Reject unverifiable names before effects. Preserve name-aware matching elsewhere.
- FR-002. Apply only typed IP and network rules to the proven original destination and exact client before proxy processing. Preserve nonmatching, unproven and unrelated behavior.
- FR-003. Record bounded operator decisions with authority, rule, destination, owner and outcome. Count reinjection failures as actual losses. Preserve proxy and passive accounting.
- FR-004. Align preauthorization, human and JSON summaries, session artifacts and route reports. Keep unobserved and partial evidence explicit.
- FR-005. Verify exclusions, controls, unrelated traffic and cleanup using repository fixtures and the hosted Windows gate. Update focused help, specification, documentation and changelog.

## Success criteria

- SC-001. Every valid numeric rule in the matrix produces the expected decision. All direct hostname cases refuse before effects.
- SC-002. The controlled matching peers see unchanged bytes and the original client endpoint. Nonmatches retain positive proxy evidence. No excluded or unrelated flow appears as selected.
- SC-003. Received packets reconcile with reinjected, consumed and lost packets. Exclusions add zero proxy loss. Missing observations produce no invented counts.
- SC-004. All applicable local and hosted gates pass on the proposed change.

## Assumptions and scope

Only #634 closes. Include reporting and guidance specific to the exclusion. Broader #615 and #622 remain open. No live game, new driver, TLS change, machine proxy setting or dependency is needed.

## Clarifications

### Session 2027-01-01

- Can a hostname be inferred from a shared IP? No. The owner approved rejecting a hostname on every plan with direct routing. Keep normal requested-name support where available.
- What is counted? An observed decision on a candidate packet, not inferred sessions, all subsequent packets or unique destinations. A failed reinjection is loss.
- Which proof qualifies? Use the existing controlled Windows environment and independent peers. No private application is required.
