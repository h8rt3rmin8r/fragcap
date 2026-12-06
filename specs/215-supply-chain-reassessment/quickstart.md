# Quickstart: S215 Review and Verification

## Preconditions

Work on the isolated S215 branch from current main. Read [the specification](spec.md), [research decisions](research.md), and [gate contract](contracts/review-and-release-gate.md). Confirm the locked Cargo graph and exact versions before changing review metadata. This slice requires no installed-product or game session.

## Evidence review before edits

Run `cargo xtask supply-chain snapshot` and read all three governed graph views. Compare each of the 12 critical package records and two pinned generator records with its exact version, selected features, source checksum, advisory state, and Rust 1.89 compatibility. Resolve the six duplicate-line exceptions against every governed metadata graph, including optional lines. Inspect the exact locked cargo-cyclonedx tool closure for `xml-rs@0.8.19` and record why any retained exception remains finite. Compare the Windows unsafe inventory and graph digest with the existing review, classifying the 37 newly found first-party `unsafe` markers by call site and selected features before renewing its date.

Record one disposition per expired record and one current unsafe-review assessment in `review-evidence.md`. Mark a source or advisory lookup that cannot be completed as missing evidence rather than a successful review. Keep the nine #640 advisory exceptions and cargo-deny mirrors unchanged.

## Negative policy fixtures

Before and after the policy update, run focused xtask tests that mutate one record at a time: stale critical review, wrong package version or features, expired or unused duplicate-line exception, broadened yanked-tool exception, wrong generator version, and expired or wrong-digest unsafe review. The final gate must reject each with a named error. Keep a positive exact-graph baseline.

## Offline and release checks

Run `cargo xtask supply-chain`, `cargo xtask msrv`, and `cargo xtask ci` in the foreground and read each result. The exact Windows release build is `cargo build --release --locked -p fragcap-cli --features live,socket-table,etw,direct-route` with the same static CRT and build identity environment as `.github/workflows/package-certification.yml`. Generate CycloneDX 1.5 and third-party notices with the pinned tools and exact workflow arguments, then use `cargo xtask supply-chain stamp-evidence` and `cargo xtask supply-chain validate-evidence` on the generated pair. Inspect content, graph reconciliation, and test-owned output cleanup. Do not claim package certification merely from a local build.

S215 compared cargo-about 0.9.2 and 0.9.3 locked tool graphs before selecting 0.9.3 for the exact notice-generation invocation. The full 0.9.3 tool lock has active advisory findings; read the scoped reachability assessment in [review-evidence.md](review-evidence.md) instead of calling the graph advisory-clean. The policy and package-certification workflow pins must match; regenerate and independently validate the final evidence pair. Keep cargo-cyclonedx at 0.5.9 with its exact finite tool exception. A red hosted advisory result is a release blocker, not a reason to suppress the scan.

## Closeout

Read the final diff for exactly supported review updates, corrected rationales, current guidance, dated decisions for any pinned artifact change, no changed #640 exceptions, no private identifiers, UTF-8 without BOM, and LF line endings. Re-run Spec-Kit analysis after tasks and after implementation. The local handoff names distinct local, hosted, release-evidence, and publication evidence tiers; the owner retains merge authority.
