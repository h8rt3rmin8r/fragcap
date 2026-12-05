# S214 verification: one-plugin external host lifecycle

Date: 2026-12-04. This is local source and installed-wheel evidence, not a published Fragcap installer or a game qualification.

## Exact integration candidate

- Shared package contract: `9f955cf0883ea61192a10d4f736c2d87a7c6ee75`.
- Shared authoritative preflight command: `3276c6bc132bba0677a674363d1aa1c872125294`.
- Shared Windows stdin-reader repair: `dae94d700c31dbdd82fa330a73972d1c254561e3`.
- The repaired shared wheel was built from that source and installed in an isolated Python 3.12 virtual environment with `websockets==17.3`. Wheel SHA-256: `87aefd12a1741f8b0322516bab3a63059c0deb14848e9963fcf9e901b6b576d9`. This wheel and virtual environment remain ignored test artifacts under `target/s214-wheel-proof`.
- Public candidate: local `codex/s214-external-plugin-host` branch. The exact commit is recorded at local closeout.

## Installed synthetic fixture

Command: `python crates/fragcap-cli/tests/cli_plugins_installed.py --fragcap target/debug/fragcap.exe --host-python target/s214-wheel-proof/venv-dae94d/Scripts/python.exe --scratch-root target/s214-wheel-proof`.

Result: exit 0. One relocated package with a Unicode path installed through `python -I -m fragcap_plugins.host` without `PYTHONPATH`; two concurrent installs produced one winner and one duplicate-ID refusal. List and doctor succeeded; absent optional preflight reported `package_valid` and `not_available`. A hidden, Job-owned host reported READY, delivered one event and frame to an authenticated consumer, emitted matching complete terminal and cleanup states, and exited 0. A second run accepted its exact stop and refused the previous run's identity. A competing live run was refused. The fixture then killed the Fragcap run owner while holding real Windows handles to both hosted processes; both signaled exit, a stale stop returned `plugin_not_running`, an immediate new run recovered only stale exact control records, and old stop IDs were refused. A focused Rust test also recovered a crash window with an exact empty, ACL-verified control directory but no lock file; an unknown entry still caused refusal. Source drift, escaping/non-file declared resources, and a missing interpreter were refused. A disposable supervisor double produced early exit, wrong READY identity, wrong final identity, partial cleanup, and a failure after an accepted stop; none was reported as complete. A fake host with a descendant holding both output pipes terminated the install attempt within the bound; its secret-bearing stderr did not enter the CLI. The run created zero default bulk archives. The fixture's temporary user store was removed at exit.

Before the shared Windows repair, the same installed host emitted a complete result but exited `0xC0000005` when the parent kept its stdin pipe open. Disabling Fragcap's outer Job did not change that result. The repaired shared host joins its stoppable reader before interpreter exit; the exact fixture above then passed with the outer Job restored. Rust additionally closes the stdin pipe after the final control record, but that alone was too late to fix the shared defect.

## Repository gates

- `cargo xtask ci` with normal Windows ACL access: format, clippy, full workspace `test-clean`, lint, dependency, and license stages passed.
- The same command stopped at `supply-chain` with 21 dated baseline findings: 14 expired critical reviews and 7 expired exceptions, all expiring on 2026-12-04. S214 adds Windows API features to an existing locked dependency but no new package or lockfile change; the supply-chain inventory, xtask gate, and policy are unchanged. The gate reports only those date expiries, not graph or digest drift. This separate repository gate is tracked in public [issue #645](https://github.com/h8rt3rmin8r/fragcap/issues/645); S214 does not renew those entries by changing expiry dates.
- `cargo test -p fragcap-cli --test cli_reference public_reference_matches_command_tree --locked` passed after the six new plugin command sections were added to the checked public reference.
- `cargo xtask docs check` reached the native product contract but could not complete in this environment because the selected Windows `bash.exe` cannot run the required script; this is separate from `cargo xtask ci`.

## Boundaries and remaining qualification

The public code contains only a generic synthetic plugin. No game, installed public MSI, real external plugin, or end-user distribution flow was exercised. The checked local wheel provisioning route is the first supported developer setup. The supply-chain gate remains red on unchanged baseline records, so the Spec-Kit CI-parity Done When condition is not yet met. No push, PR, release, or GitHub issue publication is part of this local closeout.
