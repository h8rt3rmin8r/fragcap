# fragcap-core

Types, traits, and the capture pipeline for fragcap. Platform-neutral.

## Status

Functional as of 0.2.0, the first functional release. This crate carries the
type and trait vocabulary the rest of the workspace is written against, the
pcap parser, the buffered capture pipeline, the duration grammar, and the
process tree. It stays platform-neutral: nothing here opens a socket or binds a
capture driver.

## About fragcap

Fragcap observes Windows game traffic from outside the target process. Passive Capture records packets and process attribution in standard-readable pcapng. Deep Capture adds an explicitly authorized local proxy. By default the launchers use native networking and inspection applies to the verified final game.

## This crate

This crate is platform-neutral by constitution principle P-2: it takes no
platform-specific dependency, no I/O crate, and no capture library.
Continuous integration proves it by building this crate for a target where no
capture backend exists.

## License

Apache-2.0. See [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).

Live packet capture requires Npcap. Fragcap does not bundle the driver or SDK. See [Npcap](https://npcap.com) for licensing and the [setup guide](https://fragcap.com/docs/getting-started) for installation options.

[repo]: https://github.com/h8rt3rmin8r/fragcap
