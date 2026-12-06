# S216 validation quickstart

## Before effects

1. Confirm the candidate source revision, `Cargo.lock`, Rust minimum, policy digest, and package version refer to one exact candidate. Read [readiness-and-identity.md](contracts/readiness-and-identity.md) and [installed-field-test.md](contracts/installed-field-test.md).
2. Run the locked dependency audit and source review. Verify `heapless 0.8` and the nine exceptions are absent from shipped and all-features graphs, while an unrelated unsound advisory still fails the policy fixture.
3. Run pure unit and CLI fixtures for Npcap states, Doctor healthy-history 200/201 plus actionable overflow, candidate path/generation/ancestry, ETW spawn failure, and direct-route plan timing. A failed preflight must leave no trace, capture output, or `session.armed`.

## Controlled native candidate

4. Run `cargo fmt --all -- --check`, `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test --all --locked`.
5. Run the repository's `cargo xtask ci` and Windows native direct-route matrix. Require TCP, UDP, IPv6, unrelated sentinel, conservation, and cleanup results on the same source and graph.
6. Build and certify the MSI using the existing package-certification workflow. Verify installed executable hash and version against the candidate. Run the generic installed plugin-host smoke without a private package or target.

## Installed field workflow

7. Run the maintained no-game field-runner fixtures first. These include swapped TCP/UDP port interpretation in the independent field recorder, stderr `session.armed`, early child exit, unrelated/orphan trace, trace cap, delayed log and process exit, header-only output, and failed cleanup.
8. Start the hidden installed worker only after fixtures pass. Use the normal installed executable and default target storage, without an agent scratch path. Ordinary Capture creates no packet file by default. If packet readback is required, obtain approval for the exact `-Out` path before supplying it; that run does not prove default output placement. An optional report path has the same approval boundary.
9. Confirm READY only after the installed CLI emits parsed stderr `session.armed` and remains live. Inspect a packet file only when `-Out` was supplied; otherwise state the zero-sink limitation. Reconcile counters after bounded stop and record source, package, native, and installed grades separately.

## Expected result

The same exact candidate passes SC-001 through SC-009, leaves no unexplained owned resource, and has an analyzed Spec-Kit task map. This quickstart requires no private game run and does not authorize public release.
