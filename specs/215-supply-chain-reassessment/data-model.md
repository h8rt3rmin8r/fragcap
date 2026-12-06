# Data Model: Supply-Chain Reassessment

S215 changes repository review metadata, not product data or a public API. `supply-chain/policy-v1.json` remains the single versioned policy authority. The relationships below describe how the existing gate binds evidence to that policy.

## Governed graph view

- **Identity**: `linux-all`, `windows-all`, or `windows-release`, each with a package count, edge count, and digest derived from the locked workspace graph.
- **Invariant**: A graph digest changes only with measured graph evidence; a new review cannot claim an unmeasured or stale graph.

## Critical package review

- **Identity**: Exact package name and version, selected feature inventory, and applicable governed graph views.
- **Fields**: Owner, cadence days, last-reviewed date, compatibility boundary, and emergency expectation.
- **State**: Current when the exact record matches the locked graph and remains within cadence; stale or mismatched otherwise.
- **Invariant**: A changed date records a fresh source, advisory, checksum, feature, Rust-floor, and compatibility assessment. The policy gate remains blocking if the record is stale or mismatched.

## Release generator review

- **Identity**: Exact tool name and version for cargo-about or cargo-cyclonedx.
- **Relationships**: Its locked tool graph, workflow installation command, generated notices or SBOM, and exact Windows release graph.
- **Invariant**: Changing a pin requires updating every exact workflow and policy reference and revalidating generated evidence. A newer version does not implicitly clear a yanked package inherited through its graph.

## Duplicate-line exception

- **Identity**: Package name and the pair of compatibility lines in governed metadata.
- **Fields**: Owner, graph-specific rationale, creation date, finite expiry, and removal condition.
- **State**: Retained while the exact lines coexist and the exception is current; removed when its removal condition is met.
- **Invariant**: An expired, unused, or widened exception is refused. A selected runtime tree alone cannot discharge an optional all-feature metadata line.

## Yanked-tool exception

- **Identity**: Rule `tool-yanked`, exact yanked package and version, exact generator and version.
- **Fields**: Owner, reviewed rationale, creation date, finite expiry, and observable removal condition.
- **Invariant**: The exception does not apply to a shipped product dependency or any other generator closure; the checker rejects a version mismatch or broader scope.

## Unsafe review

- **Identity**: Windows-all governed graph digest.
- **Fields**: Owner, reviewed date, finite expiry, and source-based containment rationale.
- **Invariant**: A new date is based on a reviewed current graph and unsafe-source inventory. An expired review or changed digest remains a blocking failure.

## Release evidence

- **Identity**: Exact release graph and generated CycloneDX 1.5 SBOM plus third-party notices pair.
- **State**: Generated, stamped, independently validated, or failed.
- **Invariant**: Both files reconcile to the exact Windows release graph and selected tool versions before a package is certified. These files are build evidence, not user-session data.
