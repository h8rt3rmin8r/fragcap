# Verify S220

1. Exercise numeric rules, listener conflicts, empty policy, hostname refusal and name-aware compatibility with focused Cargo tests. Check both the default and Windows direct-route builds.
2. Check the native journal, CLI and route report using complete, partial and unavailable evidence. Verify loss accounting and exclusion from selected totals.
3. Run `cargo xtask ci` and check its owned temporary root. Inspect the final diff and UTF-8 text.
4. Require the Windows integration workflow to execute the controlled matrix probe and staged CLI check on the PR commit. For each IP family, require positive exclusions on one TCP connection and three distinct UDP sockets. Check the original endpoint and bytes for all five UDP exchanges. A repeat on the first socket may pass without exclusion credit only with observed ownership ambiguity and a competing socket event. Reconcile every credited decision by source and socket epoch. Verify the proxied controls, unrelated traffic, packet accounting and teardown.
5. Read all applicable PR checks, including audit and package certification, before owner review.
