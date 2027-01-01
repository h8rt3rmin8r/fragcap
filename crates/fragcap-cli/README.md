# fragcap-cli

Command line interface for fragcap. Installs the `fragcap` binary.

## Status

Functional as of 0.2.0, the first functional release. This crate installs the
`fragcap` binary and its command surface: capture and replay, profile
scaffolding and validation, diagnostics, Steam integration, and Wireshark
extcap integration.

## About fragcap

Fragcap observes Windows game traffic from outside the target process. Passive Capture records packets and process attribution in standard-readable pcapng. Deep Capture adds an explicitly authorized local proxy. By default the launchers use native networking and inspection applies to the verified final game.

## Local plugin host integration (unreleased source)

S214 adds the separately packaged host. S218 adds discovery for independent local subscribers. Neither capability ships in v0.11.2. A capture session alone does not start a plugin host.

The first local integration supports `fragcap plugins install`, `list`, `doctor`, `run`, and exact-identity `stop`. It requires an absolute Python 3.12+ interpreter where the separate shared host wheel and its pinned dependency are already installed. Fragcap copies only declared package files under the current user's canonical plugin store, then runs the host through that interpreter. `doctor` distinguishes package validity from an unavailable optional plugin preflight. The run command reports the host-generated session and run IDs, an authenticated loopback consumer URL, and the token file path; it does not print the token value or create a default bulk archive. See the [S214 local integration quickstart](../../specs/214-external-plugin-host/quickstart.md).

The public installer does not yet provision the Python host runtime or associate plugins with targets. This integration is distinct from the provisional in-process `Dissector` trait.

## This crate

The binary is named `fragcap`. It is one consumer of the `fragcap`
library crate, which carries the whole surface; a wrapper that needs to parse
this tool's output means a missing capability in the library.

## License

Apache-2.0. See [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).

Live packet capture requires Npcap. Fragcap does not bundle the driver or SDK. See [Npcap](https://npcap.com) for licensing and the [setup guide](https://fragcap.com/docs/getting-started) for installation options.

[repo]: https://github.com/h8rt3rmin8r/fragcap
