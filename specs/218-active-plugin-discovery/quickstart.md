# S218 verification

Use the pinned toolchain on Windows with a separate installed host wheel environment. Run the following from the repository root under noninteractive, windowless execution.

```text
cargo test -p fragcap-cli --lib plugin_runtime
cargo build -p fragcap-cli --locked
<venv-python> -I crates/fragcap-cli/tests/cli_plugins_installed.py --fragcap target/debug/fragcap.exe --host-python <venv-python> --scratch-root <isolated-root>
cargo xtask ci
```

Check explicit test counts and inspect remaining owned paths. Confirm both startup orders, concurrent read-only clients, a separate principal denial, stale and interrupted generations, recovery, same-address replacement and exact stop. No live target is part of these gates.

## Verification on Windows

On 2026-12-31 all 17 focused runtime tests passed. The installed fixture used the debug CLI with SHA-256 `03086e6d76b6c1cb0b10023d6143ef8bfe9b81f8dc3302258faa481fff7cfe30` and isolated host wheel `890372c1476402d537c9f2d49f9e05177f450ebc769d310b29041edacb1bb483`. The default build reported the existing unused `stop_on_managed_volume_bound` warning.

- SC-001. The first watcher observed a notification and the later subscriber found the existing run. With the startup pipe discarded both authenticated and received the matching synthetic frame.
- SC-002. All malformed inputs were rejected. Abrupt owner death invalidated the existing descriptor. A second generation interrupted before publication stayed undiscoverable. Even with every notification dropped, the replacement at the same address had a new generation, host and run. The stale session was rejected before credential access.
- SC-003. Each client's disconnect left another client able to answer a ping. The run remained active until the exact owner stop. All seven supervisor fault checks, normal terminal output, failed installation cleanup and stale stop refusal passed. No default bulk archive appeared. Temporary storage was removed.

Windows denied anonymous logon read attempts on both the descriptor and token file. On 2027-01-01 a separate synthetic run with the 1.91 build (`e224949587cf882a125951462de110856682ffd500cc379eb6137416582b612e`) checked each actual file's security descriptor with [AuthzAccessCheck](https://learn.microsoft.com/en-us/windows/win32/api/authz/nf-authz-authzaccesscheck). Requesting FILE_READ_DATA with single-SID contexts granted the owning account and denied Local Service, Authenticated Users, Users and Everyone individually. This supplemental permission check used no second interactive account or group expansion.

The first local CI run stopped at two overdue reviews. The [review record](review-evidence.md) covers both pins. The three graph digests, minimum compiler build and offline policy check passed. A separate documentation check initially hit a Windows access error on the debug executable and passed in isolation.

On 2027-01-01 the complete second `cargo xtask ci` passed, including format, all-target all-feature Clippy with warnings denied, locked workspace tests with temporary root cleanup, policy and documentation, specification checks and the 21 required conformance rows. Hosted CI, a second Windows login, installation of a public package and a release are unverified.
