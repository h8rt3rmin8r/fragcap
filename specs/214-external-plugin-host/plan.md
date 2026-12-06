# Implementation Plan: One-plugin external host lifecycle

**Branch**: `codex/s214-external-plugin-host` | **Date**: 2026-12-04 | **Spec**: [spec.md](spec.md)

## Summary

Connect one locally installed, separately implemented plugin to Fragcap's public CLI using the shared host's local package-v1 and v2 stream contracts. Fragcap owns registration and parent process supervision; the shared host retains authoritative host-session identity, authenticated bounded stream delivery, and its plugin child. The first qualification uses a generic synthetic package without a game or elevated capture.

## Technical Context

**Language/Version**: Existing Rust workspace and an external Python 3.12+ host wheel from shared package commit `9f955cf0883ea61192a10d4f736c2d87a7c6ee75`, authoritative preflight commit `3276c6bc132bba0677a674363d1aa1c872125294`, and Windows stdin-shutdown repair `dae94d700c31dbdd82fa330a73972d1c254561e3`.

**Primary Dependencies**: Existing `serde_json`, `clap`, `windows-sys`; shared local `fragcap-plugin-host-local` wheel with `websockets==17.3`. No Python code or target-memory reader enters Fragcap's Cargo dependency graph.

**Storage**: Current-user `paths::storage_root()`; package and registration under `roaming/plugins/<id>/`, ephemeral run/control output under `local/plugins/<id>/`. On Windows this root resolves from the current user's token to `%USERPROFILE%\.fragcap`, not AppData.

**Testing**: Rust unit and CLI fixture tests, shared S006 synthetic package, standard format/clippy/xtask CI parity, and a controlled Windows host-child fixture with no game or elevation.

**Target Platform**: Windows 11 x64 installed Fragcap; pure parsing and protocol tests remain portable.

**Project Type**: CLI plus external process supervisor.

**Performance Goals**: Bounded 64 KiB host control lines, 30-second preflight, finite readiness and stop timeouts; event throughput and replay window remain shared-host responsibilities.

**Constraints**: No automatic target association, no default bulk archive, no source-checkout path assumptions, no unbounded child output, no hidden network stop listener, no client-process memory rights.

**Scale/Scope**: One explicit installed package ID and one active run for that ID; no market, load ordering, or simultaneous multi-plugin orchestration.

## Constitution Check

- **P-1**: Fragcap launches a generic external runtime through a normal child-process handle. It does not open the target process with memory rights, embed the private plugin, depend on its code, or alter a target. The shared generic host has no target-memory capability. A user-installed plugin is a separate executable package, not one of Fragcap's compiled crates or an implicit Capture technique.
- **P-4/P-9**: READY is not completion. Missing host result, mismatched identity, stream failure, package drift, and cleanup failure remain separate observable non-complete outcomes. No synthetic success is inferred from process exit code alone.
- **P-6 and docs**: Add the external runtime seam to the architecture of record and glossary; preserve the provisional in-process `Dissector` trait as a different future seam.
- **Installed-product and cleanup**: Controlled fixtures use exact transient roots and delete only owned files after result readback. This slice does not claim a default installed-product game field test or a released installer.
- **Packaging/licensing**: The generic Python wheel is not bundled with Fragcap. The operator explicitly supplies its installed interpreter; Fragcap verifies the module through that interpreter. Any eventual redistribution is a separate packaging/release decision.

## Decisions and Rationale

1. **One explicit interpreter**: `plugins install` receives absolute `--host-python`. All host calls use `python -I -m fragcap_plugins.host`, so the interpreter used by packaged `{host_python}` run/stop/preflight commands is exactly the interpreter whose installed module Fragcap checked. Isolated mode prevents checkout and `PYTHONPATH` leakage and avoids guessing which Python a console-script wrapper uses.
2. **Package as immutable child**: Copy `package.json`, the declared runtime manifest, and declared resources only into `roaming/plugins/<id>/package/`. Keep plugin config, generated host config, lock, and metadata as siblings. This satisfies shared `prepare`'s strict outside-package paths and makes registry discovery a bounded scan of canonical entries.
3. **Host owns session identity**: The shared host generates `host_session_id` and plugin `run_id`; Fragcap adopts both from READY and requires them again in the final `host_result`. The run is complete only when host status and cleanup status are both complete.
4. **Local stop mailbox**: The long-running `plugins run` process owns host stdin and holds an exclusive operating-system lock on a stable file in the current user's plugin control directory. A second `plugins stop` process proves that lock is held before writing one atomic request; the request must include exact host and run IDs printed at READY. The run process compares both with its live record before forwarding shared v1 stop JSON to host stdin. On abrupt owner death, the OS releases the lock; the next run clears only known stale active/stop records while holding its new lock. PID reuse cannot make an old record live. No stop TCP listener is introduced.
5. **No Fragcap packet feed yet**: The first external plugin owns its acquisition and decoding; S214 need not add a Deep Capture sink or reinterpret the unused in-process `Dissector` trait. A later generic packet-feed slice can be justified by a real plugin requirement and a separate acceptance gate.
6. **Shared preflight authority**: S214 doctor delegates package preflight expansion, 30-second limit, and strict JSON result to the shared host's S006 follow-up `preflight --config --package-lock` command. Rust does not duplicate that package parser.
7. **Job membership before host execution**: On Windows, Fragcap starts a hidden copy of its own CLI in an internal gated relay mode. The relay waits for one parent control byte before it can launch the selected Python host. Fragcap assigns the waiting relay to its kill-on-close Job first, then sends the byte. The Python host and its descendants inherit the Job. This closes the launch-to-Job assignment window without replacing Rust's bounded child and pipe supervision.

## Project Structure

### Documentation

```text
specs/214-external-plugin-host/
  spec.md
  plan.md
  research.md
  data-model.md
  quickstart.md
  contracts/cli-control.md
  checklists/requirements.md
  checklists/control-boundary.md
  tasks.md
docs/fragcap-specification.md
docs/glossary/
```

### Source Code

```text
crates/fragcap-cli/src/cli.rs
crates/fragcap-cli/src/lib.rs
crates/fragcap-cli/src/main.rs
crates/fragcap-cli/src/paths.rs
crates/fragcap-cli/src/commands/mod.rs
crates/fragcap-cli/src/commands/plugins.rs
crates/fragcap-cli/src/commands/plugin_runtime.rs
crates/fragcap-cli/tests/cli_plugins_installed.py
crates/fragcap-cli/tests/fixtures/plugin-generic/
```

**Structure Decision**: Put registry and CLI orchestration in the existing CLI crate; the generic host protocol is an external process contract, not a new Rust packet or dissector crate. Shared Python remains in the separate local plugin project.

## Verification Sequence

1. Complete Spec-Kit analyze with requirements mapped to tasks and P-1 checked against actual dependency and process rights.
2. Run pure Rust path, identity, protocol, and error tests; run the shared generic installed fixture with explicit interpreter and cleared `PYTHONPATH`.
3. Run the built CLI command from a relocated working directory, attach the existing authenticated consumer, verify one frame, exact READY/result identities, complete cleanup, and zero default bulk archives. Keep the host's redirected stdin pipe open through final result and require exit zero; this catches the shared host's Windows control-reader shutdown regression.
4. Run `cargo fmt --all -- --check`, `cargo clippy --all-targets --all-features -- -D warnings`, and the repository's xtask CI-parity gate in the foreground. Record any platform-only gate separately if not run.

## Completion Boundary

Commit the public S214 code and docs to its local feature branch after verification. Push and PR publication require the operator's explicit authorization and hosted review gates. This slice does not claim a release, an installed public Fragcap package, or qualification of a private plugin.
