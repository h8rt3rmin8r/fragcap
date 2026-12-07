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
8. For a no-game candidate maintenance window, use `scripts/tests/Invoke-InstalledCandidateWindow.ps1` with exact approved MSI, executable, installation, and log paths and hashes. Its `-PreflightOnly` mode checks these facts and the inactive stored target without elevation or installer effects. The actual run needs one already elevated hidden worker, temporarily replaces the registered product, invokes the maintained field runner, and restores the public MSI after proving Windows Installer is idle and its client outcome is known. If that cannot be proven, it reports unresolved state without starting a competing restore. The default target store is not redirected, no packet output or report path is selected, and unexpected installer residue fails the window.
9. Confirm READY only after the installed CLI emits parsed stderr `session.armed` and remains live. The runner's bounded `field.summary` JSON line states acquisition, stop reason, zero-sink status, cleanup, and owned residue without writing a report file. An absent-target no-game timeout is expected to have an `incomplete` field verdict, despite READY and clean cleanup. Inspect a packet file only when an exact `-Out` path was approved and supplied; that run does not prove default output placement. Record source, package, native, and installed grades separately.

## Expected result

The same exact candidate passes SC-001 through SC-009, leaves no unexplained owned resource, and has an analyzed Spec-Kit task map. This quickstart requires no private game run and does not authorize public release.
