# Contract: Reviewed Policy and Release Evidence

## Inputs and authority

The gate consumes the locked Cargo workspace graph, `supply-chain/policy-v1.json`, `deny.toml`, exact tool pins in `.github/workflows/package-certification.yml`, and the repository's source and evidence validators. Current hosted advisory intelligence remains a separate blocking input. The policy itself does not authorize an exception from a different rule, package, parent, or tool graph.

## Positive result

For the final S215 head, the three governed graph digests and counts match the locked workspace; all 12 critical package and two generator records are current, exact, and supported by the review ledger; all six duplicate-line exceptions either match a present line pair with finite reviewed scope or are removed after their removal condition is met; the one yanked-tool exception is removed only with a clean generator graph or retained for the exact reviewed graph with finite scope; and the Windows unsafe review matches the current graph and remains in date. The nine separate advisory exceptions under #640 remain subject to their original blocking rules and expiry.

If a generator pin changes, the Windows release graph must yield a CycloneDX 1.5 SBOM and third-party notices that pass the existing stamp and independent validation paths. No success claim follows from merely invoking a generator or finding that its output file exists.

## Negative result

The gate refuses an expired review; a package, version, feature, or graph mismatch; an expired or unused duplicate exception; a widened tool exception; a changed tool pin without matching workflow and policy records; an expired or wrong-digest unsafe review; and release evidence that fails exact-graph reconciliation. Hosted cargo-deny refuses actionable advisories, yanked packages outside reviewed finite scope, disallowed licenses, bans, and sources in the governed product graph. Generator locked-tool graphs receive a separately documented exact-invocation assessment; the scoped cargo-about 0.9.3 decision does not turn its 15 tool-graph findings into a clean audit result or suppress the product audit.

## Reporting contract

The review ledger names each of the 21 dispositions and the unsafe review, cites exact current evidence, and states retained exceptions with removal conditions. The verification record distinguishes offline gate, live hosted advisory gate, Rust MSRV build, exact Windows release build, evidence readback, full CI, and publication status. A local result does not become a hosted or published result by inference.
