# fragcap-profile

Game profile schema, parsing, and stage matching for fragcap.

## Status

Functional as of 0.2.0, the first functional release. This crate carries the
profile schema, the validation set that runs before every capture, and profile
stage matching.

## About fragcap

Fragcap observes Windows game traffic from outside the target process. Passive Capture records packets and process attribution in standard-readable pcapng. Deep Capture adds an explicitly authorized local proxy. By default the launchers use native networking and inspection applies to the verified final game.

## This crate

A profile describes how a title is launched and which stage of a launcher
chain owns the socket, so that attribution has something declarative to match
against rather than a hardcoded table.

## License

Apache-2.0. See [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).

Live packet capture requires Npcap. Fragcap does not bundle the driver or SDK. See [Npcap](https://npcap.com) for licensing and the [setup guide](https://fragcap.com/docs/getting-started) for installation options.

[repo]: https://github.com/h8rt3rmin8r/fragcap
