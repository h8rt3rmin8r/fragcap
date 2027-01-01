# Verify S221

1. Run focused outcome, manifest, CLI, guidance and reference tests via `cargo xtask test-clean`. Inspect declared test roots after completion.
2. Compare the terminal and reloaded artifacts for each controlled case. Exercise unknown gameplay and supplied observations, partial capture, no process, failure and clean release. Inspect the per-surface inventory.
3. Run `cargo xtask ci`, check text hygiene and the diff, and verify no local feature pointer or generated content is staged.
4. Verify Windows integration, packaged bytes, site and links, audit, performance and other applicable checks on the PR commit. Read back both issue dispositions. Leave the PR open for human review.

## Local verification on 2027-01-01

- The first controlled run reproduced the missing summary. A later no-client case exposed an unavailable trace counted as partial. The current test distinguishes unknown correlation from incomplete packet history.
- Five controlled direct-owner tests passed, including TLS starting 75 ms after the tunnel response. The owner decision is supplied in this test.
- The expanded site link test exposed a retired getting-started anchor. After correcting it, four unit tests, the 121-page static build and all 14 production browser tests passed.
- `cargo xtask ci` completed with 3,768 passing and 23 ignored tests across the gate. Format, Clippy, the specification, documentation, package contract and controlled conformance checks passed. The default build still warns about the existing unused `stop_on_managed_volume_bound` helper.
- [Audit and remaining scenarios](../../docs/audits/game-first-s221.md). Hosted checks belong to the proposed commit. No installed-game or release claim follows from these local checks.

## Review follow-up on 2027-01-01

Two regression tests first reproduced unknown results for established QUIC halves and client-facing non-HTTP TLS. After correcting the handshake projection, all 15 focused outcome and validation tests passed, including late, unrelated and unestablished QUIC cases. The controlled CLI bundle comparison, specification check and all-feature Clippy passed again. A client accepting the session certificate does not establish an application exchange.
