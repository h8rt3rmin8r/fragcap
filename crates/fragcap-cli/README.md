# fragcap-cli

Command line interface for fragcap. Installs the `fragcap` binary.

## Status

Functional as of 0.2.0, the first functional release. This crate installs the
`fragcap` binary and its command surface: capture and replay, profile
scaffolding and validation, diagnostics, Steam integration, and Wireshark
extcap integration.

## About fragcap

fragcap is a passive, process-attributed network capture tool for Windows,
written in Rust. Packet capture is a solved problem; attribution is not.
Standard tooling captures at the network driver, below the socket layer, where
the association between a packet and the process that produced it has already
been discarded. fragcap reconstructs that association for game clients
launched indirectly through platform and publisher launchers, and writes it
into an extended pcapng profile that unmodified analyzers still read as
ordinary pcapng.

Capture observes traffic without reaching inside the processes it names. Explicit Deep Capture adds scoped local proxy inspection as documented in the master specification. Separately packaged plugins run as external processes, not as Fragcap core code.

## Local plugin host integration

The first local integration supports `fragcap plugins install`, `list`, `doctor`, `run`, and exact-identity `stop`. It requires an absolute Python 3.12+ interpreter where the separate shared host wheel and its pinned dependency are already installed. Fragcap copies only declared package files under the current user's canonical plugin store, then runs the host through that interpreter. `doctor` distinguishes package validity from an unavailable optional plugin preflight. The run command reports the host-generated session and run IDs, an authenticated loopback consumer URL, and the token file path; it does not print the token value or create a default bulk archive. See the [S214 local integration quickstart](../../specs/214-external-plugin-host/quickstart.md).

The public installer does not yet provision the Python host runtime or associate plugins with targets. This integration is distinct from the provisional in-process `Dissector` trait.

## This crate

The binary is named `fragcap`. It is one consumer of the `fragcap`
library crate, which carries the whole surface; a wrapper that needs to parse
this tool's output means a missing capability in the library.

## License

Apache-2.0. See [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).

npcap is required at runtime but is never bundled, downloaded, or installed by
fragcap, and its Software Development Kit is never vendored. Obtain it from
[npcap.com](https://npcap.com) and review its license terms there.

[repo]: https://github.com/h8rt3rmin8r/fragcap
