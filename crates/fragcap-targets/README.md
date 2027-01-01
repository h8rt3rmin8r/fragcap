# fragcap-targets

The targets stores for fragcap: the shipped catalog store and the user-owned
local store, and the hint-database provider that resolves over them.

## Status

The catalog stores candidate game binaries and launch patterns. The local store preserves target definitions and attempt history. Compare target, version, launch, inspection scope and route before reusing an observation. Missing history never blocks an ordinary first Deep Capture.

The database is the provider at precedence 2 of the resolution cascade (issue
#77), stamping every hint `heuristic-unverified`: it is never a source of truth,
and a live runtime observation always overrides it. The JSON export conforms to
the `kind: "export"` variant of the published target schema, so an unmodified
schema validator reads it.

## About fragcap

Fragcap observes Windows game traffic from outside the target process. Passive Capture records packets and process attribution in standard-readable pcapng. Deep Capture adds an explicitly authorized local proxy. By default the launchers use native networking and inspection applies to the verified final game.

## License

Apache-2.0. See `LICENSE` and `NOTICE`.
