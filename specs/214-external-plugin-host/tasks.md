# Tasks: One-plugin external host lifecycle

**Input**: [spec.md](spec.md), [plan.md](plan.md), [research.md](research.md), [data-model.md](data-model.md), [CLI contract](contracts/cli-control.md)
**Prerequisite**: Shared S006 `contracts/package-v1.md` at commits `9f955cf0883ea61192a10d4f736c2d87a7c6ee75` (package), `3276c6bc132bba0677a674363d1aa1c872125294` (authoritative preflight), and `dae94d700c31dbdd82fa330a73972d1c254561e3` (Windows stdin-shutdown repair found by the S214 installed fixture).

## Phase 1: Setup and contract

- [x] T001 [P] Record exact shared S006 package/preflight contract and constitution interpretation in `specs/214-external-plugin-host/plan.md`, `docs/fragcap-specification.md` §§8.7/28, and the suitable glossary page; distinguish the external runtime from the provisional in-process `Dissector` trait (FR-009).
- [x] T002 [P] Add a sanitized public GitHub planning issue draft in `specs/214-external-plugin-host/` for the generic host lifecycle, separate from Deep Capture epic #607 and without private identity or findings (FR-009).
- [x] T003 Extend the CLI grammar/dispatch with `plugins install|list|doctor|run|stop` and exact JSON/human fields in `crates/fragcap-cli/src/cli.rs`, `lib.rs`, and `commands/mod.rs`; test command help and parse in the existing CLI tests (FR-001, FR-004, FR-005, FR-006).

## Phase 2: User Story 1, install and inspect

- [x] T004 [US1] Add regressions for canonical placement, ID listing, traversal and nonregular resource refusal, duplicate/refused install, package drift, missing interpreter, and no usable entry after preparation failure in `crates/fragcap-cli/src/commands/plugins.rs` and `tests/cli_plugins_installed.py`; implement reparse refusal in the install path (FR-001 to FR-004, FR-010).
- [x] T005 [US1] Implement package-v1 descriptor parsing and declared-file copy with temporary owned staging, path validation, exact source/destination identity, and canonical per-user storage in `commands/plugins.rs` and `paths.rs`; call installed `python -I -m fragcap_plugins.host inspect-package` and `prepare` under finite output/time bounds (FR-001 to FR-003).
- [x] T006 [US1] Implement list/doctor using canonical installation metadata and shared host lock/preflight CLI, reporting available, ready, or named unready without starting a game in `commands/plugins.rs` (FR-004).

## Phase 3: User Story 2, run and watch

- [x] T007 [US2] Add supervisor regressions for bounded READY/result parsing, exact session identity, early exit, mismatch, cleanup failure, token absence, and normal owned host exit in `commands/plugin_runtime.rs` and `tests/cli_plugins_installed.py` (FR-005, FR-007, FR-008, FR-010).
- [x] T008 [US2] Implement hidden noninteractive external host supervision, authoritative READY callback, terminal reconciliation, and owned-process cleanup in `commands/plugin_runtime.rs`; integrate `plugins run` in `commands/plugins.rs` (FR-005, FR-007, FR-008).
- [x] T009 [US2] Run one relocated synthetic package through the built public CLI and shared installed host with `PYTHONPATH` absent; attach authenticated consumer, verify at least one event, exact final identities/statuses, host exit zero with stdin held open through result, and zero default bulk archives in `tests/cli_plugins_installed.py` (SC-001, SC-003, SC-004).

## Phase 4: User Story 3, stop exact run

- [x] T010 [US3] Add regressions for same-user atomic mailbox, exact ID and nonce check, wrong/stale ID refusal, duplicate stop, host failure after accepted stop, live competing run, and abrupt-owner recovery in `commands/plugin_runtime.rs` and `tests/cli_plugins_installed.py` (FR-006, FR-007).
- [x] T011 [US3] Implement `plugins stop` request publication and run-owner forwarding to redirected host stdin with identity and process lifetime bounds in `commands/plugin_runtime.rs` and `commands/plugins.rs` (FR-006).

## Phase 5: Verification and closeout

- [x] T012 [P] Document first supported local wheel provisioning and its limits, CLI use, authenticated consumer token path, and default storage in `specs/214-external-plugin-host/quickstart.md` and public CLI reference without claiming a released installer (FR-001, FR-008, FR-009).
- [x] T013 Run non-destructive Spec-Kit analyze against every FR/SC and reconcile any finding before implementation or closeout; complete `checklists/control-boundary.md` from actual evidence.
- [x] T014 Run Rust format, clippy, xtask CI-parity and controlled installed-host fixture in the foreground; record result and cleanup in `specs/214-external-plugin-host/verification.md`.
- [x] T015 Add unreleased changelog feature/decision entries, check UTF-8/LF, privacy, and `git diff --check`, then commit only S214 public files locally with the repository's message/trailer convention. PR publication and release are separate gates.

T001 through T015 are complete for the local implementation gate. The previous T014 supply-chain blocker in [#645](https://github.com/h8rt3rmin8r/fragcap/issues/645) was resolved by S215; the rebased S214 branch passed the full CI-parity gate and controlled installed-host fixture. See [verification.md](verification.md) for exact evidence and limits. Hosted PR checks, reviews, and release qualification remain separate.
