# Two scheduled reviews on 2027-01-01 UTC

S218's first local gate found two overdue 30-day reviews. This is a separate maintenance record for the existing pins. No package, version requirement, lock, feature, audit setting, cadence, exception or graph digest changed.

## Evidence shared by both reviews

The crates.io metadata and cached archive SHA-256 checksums matched. Both direct versions were unyanked. Compare the target-specific feature trees with `cargo tree --locked --offline -e features` for the Linux and Windows all-feature views and the CLI release view defined by `supply-chain/policy-v1.json`. The offline snapshot reproduced all three policy digests and their package/edge counts (188/463, 196/456 and 172/383, respectively). The locked workspace built with Rust 1.91. The advisory comparison used [RustSec at 1b4cf146](https://github.com/RustSec/advisory-db/tree/1b4cf146bd6414dab203c41c203a025b7bf3ed59). The review matched the 60 relevant advisory blobs against that tree. The workflow's fresh audits remain required.

## TLS library

- [rustls 0.23.46](https://crates.io/crates/rustls/0.23.46) has SHA-256 `48e13bd8c0e9365c43cfa5c9e8f9ad49d3c8444926c9aac819e0e4dc503c8fdf`, a Rust 1.71 floor and Apache-2.0, ISC or MIT licensing.
- The three views continue to select only `ring`, `std` and `tls12`. The async adapter retains `ring` and `tls12`, and Quinn uses `rustls-ring`. The explicit provider in `crates/fragcap-proxy/src/tls.rs` and `upstream.rs` and the Windows root loading boundary are unchanged.
- [RustSec's rustls list](https://rustsec.org/packages/rustls.html) and the [0.23.46 release](https://github.com/rustls/rustls/releases/tag/v/0.23.46) support retaining the fixes through RUSTSEC-2026-0349. Continue the coordinated TLS patch rule.

## CI audit tool

- [cargo-deny 0.21.0](https://crates.io/crates/cargo-deny/0.21.0) has SHA-256 `1f157ad008ab03dc465a9c255fa4caff59f3d7f86f005cb34f401142d1b269b5`, a Rust 1.89 floor and MIT or Apache-2.0 licensing. The workflow installs that exact locked tool. The local PATH copy (0.20.2) was excluded as evidence of that version.
- The tool's own published Linux normal/build lock closure has 129 package/version pairs. Inspect its packaged Cargo.toml with `cargo tree --offline --locked --target x86_64-unknown-linux-gnu -e normal,build` and inverse feature trees. This graph is separate from the workspace and six isolated audit inputs.
- Three locked 1.0.229 versions are yanked ([serde](https://crates.io/api/v1/crates/serde/1.0.229), [serde_core](https://crates.io/api/v1/crates/serde_core/1.0.229) and [serde_derive](https://crates.io/api/v1/crates/serde_derive/1.0.229)). Four advisory ranges match. For serde_json 1.0.154, the feature set is default and std. The raw_value feature involved in [0649](https://rustsec.org/advisories/RUSTSEC-2026-0649.html) and [0650](https://rustsec.org/advisories/RUSTSEC-2026-0650.html) is disabled. Source inspection of cargo-deny, krates 0.22.0 and tame-index 0.27.2 found no affected boolean-keyed map use for [0659](https://rustsec.org/advisories/RUSTSEC-2026-0659.html) or affected origin call for url 2.5.8 [0592](https://rustsec.org/advisories/RUSTSEC-2026-0592.html). This is limited path evidence. The tool lock still has those findings.
- The [0.22 series](https://github.com/EmbarkStudios/cargo-deny/releases) requires Rust 1.95 on the reviewed releases through 0.22.3. The newer [0.22.3 lock](https://github.com/EmbarkStudios/cargo-deny/blob/0.22.3/Cargo.lock) still contains serde_core 1.0.229 and serde_json 1.0.154. The scoped advisory filtering correction in 0.22.1 matters if scope filters are enabled. The repository examines all scopes for unsound and unmaintained dependencies and has an empty ignore list.
- Retain the exact CI invocation under the existing cadence. Revisit on an upstream lock refresh or a change in the toolchain or audit configuration. Keep the yanks and advisories visible. No exception or suppression is authorized. No tool installation, clean-tool claim or hosted audit is implied by this review.
