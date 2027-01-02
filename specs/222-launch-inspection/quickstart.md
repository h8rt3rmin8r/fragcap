# Controlled validation

Use the repository toolchain. No game, additional launcher, or account is needed.

1. Run focused tests through `cargo xtask test-clean --locked` for the CLI, facade and proxy. Check launch refusal, alternate, same-name and history cases alongside delayed TLS and negative ownership cases.
2. Run `cargo xtask ci`, `cargo xtask docs check` and `cargo xtask docs build`. Run the site's production link checks. Review the [current inventory](../../docs/audits/game-first-s221.md).
3. On the PR commit verify Windows native integration including the direct-route matrix and staged CLI, Windows package certification, and all applicable hosted checks. Keep conditional skips and installed evidence separate.
