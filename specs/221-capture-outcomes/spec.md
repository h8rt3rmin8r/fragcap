# S221 capture outcomes and game-first guidance

**Branch** `codex/s221-capture-outcomes` | **Date** 2027-01-01 | [#615](https://github.com/h8rt3rmin8r/fragcap/issues/615) and [#622](https://github.com/h8rt3rmin8r/fragcap/issues/622)

## User scenarios and testing

### US1 - Understand a session (P1, #615)

An operator needs to know whether a game launched, a route carried bytes, and the capture actually contains inspected exchanges. Clean resource release cannot answer those questions.

**Independent test.** Compare one complete controlled session with a session that finished without an exchange and one with partial packet history.

1. Given evidence for dispatch and a proven final process, when a connection carries bytes without application inspection, then show transfer and inspection separately.
2. Given two successful TLS legs and no application request, then report those legs and leave the exchange unproven. Keep refusals, opaque connections and missing evidence distinct.
3. Given partial packet history or unknown owner, when cleanup succeeds, then preserve the partial or unknown outcome.

### US2 - Compare saved and displayed results (P1, #615)

The same run must support the same conclusions in terminal text, JSON, the manifest, compatibility evidence and retained facts.

**Independent test.** Reopen artifacts and history for the controlled session. Check missing, truncated, late and mismatched evidence as well as mixed flows and explicit operator input.

1. Given a launcher and a final game, when aggregating, then preserve each flow's evidence and do not credit a launcher exchange to the game.
2. Given no operator statement, then gameplay is unknown regardless of duration. A supplied statement applies only to its own run.
3. Given an older bundle, then it remains readable without invented outcomes. A malformed new summary is rejected.

### US3 - Follow accurate instructions (P2, #622)

A user can select a target, review one authorization, launch through its supported association, and understand the default exact-game results and optional full chain.

**Independent test.** Audit current examples and help against the production parser, current and legacy schemas, site links and packaged behavior. Preserve historical records and explicit limitations.

## Requirements

- FR-001. Derive independent dispatch, acquisition, route, transfer, client and upstream TLS, CA acceptance, inspection, packet/process correlation, gameplay and cleanup from attributable evidence. Keep missing evidence unknown and report mixed outcomes.
- FR-002. Reconcile human and JSON results with manifest, compatibility, route diagnostics and eligible history. Preserve loss and scope boundaries, finalization failures, skipped fact writes and existing suppression modes.
- FR-003. Use an additive versioned summary, validated when present. Preserve legacy readers and existing facts. Gameplay requires explicit session-bound operator input with no mandatory prompt.
- FR-004. Publish a disposition inventory and align current instructions, help, examples and schemas with implemented behavior. Separate historical, released and source-only behavior.
- FR-005. Exercise controlled outcomes, first and repeat, stale facts, version/scope/route drift, warm and cold dispatch, fallback, delayed TLS, refusal, scope isolation, default storage and teardown. Preserve authorization, ownership, packet accounting and exclusion tests.

## Success criteria

- SC-001. Full, transfer-only, opaque, TLS refusal, handshake without exchange, no-game, partial history and independent cleanup cases yield consistent supported claims across outputs.
- SC-002. Zero gameplay claims without explicit input. No launcher-only, unrelated, stale or late evidence grants a positive final-game fact. Absent cleanup results never imply success.
- SC-003. Current examples parse and schema fixtures validate. Each reviewed surface has a disposition and acceptance evidence or a named remaining gap.
- SC-004. Local checks and all applicable hosted checks pass on the proposed commit. No release, live title or operator merge is required for verification.

## Assumptions

Only #615 and #622 are in scope. [#610](https://github.com/h8rt3rmin8r/fragcap/issues/610) and [#613](https://github.com/h8rt3rmin8r/fragcap/issues/613) own outstanding platform and TLS behavior. Keep #622 open for any unmet final behavior rows. Do not change routing, protocol timeouts, platform ownership, capture selection or release bytes.

## Clarifications

### Session 2027-01-01

- What establishes gameplay? Only an explicit operator observation tied to this session. Missing input stays unknown and never triggers a mandatory question.
- Can a complete session indicate missing inspection? Yes. Operational finalization, cleanup and evidence completeness remain independent.
- What if #622 depends on another open behavior? Test current supported behavior and record exact uncovered acceptance rows against their owners. Keep the integration issue open until every row is satisfied.
