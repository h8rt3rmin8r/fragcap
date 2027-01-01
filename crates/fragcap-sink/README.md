# fragcap-sink

Output sinks and transports for fragcap.

## Status

Functional as of 0.2.0, the first functional release. This crate writes both
output formats, pcapng carrying attribution in packet comments and JSON Lines,
and carries the transports, streaming sinks, and ring mode.

## About fragcap

Fragcap observes Windows game traffic from outside the target process. Passive Capture records packets and process attribution in standard-readable pcapng. Deep Capture adds an explicitly authorized local proxy. By default the launchers use native networking and inspection applies to the verified final game.

## This crate

Output stays readable by unmodified analyzers. The extended pcapng profile
adds annotation blocks that a conforming reader skips, so compatibility
outranks richness whenever the two conflict.

## License

Apache-2.0. See [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).

Live packet capture requires Npcap. Fragcap does not bundle the driver or SDK. See [Npcap](https://npcap.com) for licensing and the [setup guide](https://fragcap.com/docs/getting-started) for installation options.

[repo]: https://github.com/h8rt3rmin8r/fragcap
