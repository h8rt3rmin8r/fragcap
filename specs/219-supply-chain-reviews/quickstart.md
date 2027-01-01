# Verify S219

1. Run `cargo xtask supply-chain snapshot`. Compare all three digests, package counts and edge counts with `supply-chain/policy-v1.json`. Inspect selected features with `cargo tree --locked --offline -e features` for the corresponding target and feature selection.
2. Review the [evidence](review-evidence.md) against the registry archives, advisory sources and source delta since S215. Check the official generator locks for the exact XML package.
3. Run `cargo test --locked -p xtask supply_chain::tests`. The calendar fixtures cover the inclusive deadline and next day. Only the matching Windows all-feature pair qualifies.
4. Run `cargo xtask supply-chain`, `cargo xtask msrv`, `cargo deny --locked --all-features check advisories licenses bans sources` and `cargo xtask ci`. Check both test and cleanup results.
5. On the PR commit, confirm the isolated Rust and site audits and the full Windows package workflow, including generation, stamping and validation of both evidence files. Check every applicable job and leave merging to the owner.
