# fragcap-capture

Packet acquisition backends for fragcap.

## Status

Functional as of 0.2.0, the first functional release. This crate reads classic
pcap and replays it as a `PacketSource`, and, behind the `live` feature, binds
the npcap capture driver for live acquisition. The offline replay path needs no
driver and no elevation; live capture links against the npcap import library and
runs where that driver is installed.

## About fragcap

Fragcap observes Windows game traffic from outside the target process. Passive Capture records packets and process attribution in standard-readable pcapng. Deep Capture adds an explicitly authorized local proxy. By default the launchers use native networking and inspection applies to the verified final game.

## This crate

Backends implement the `PacketSource` seam. Acquisition is kept separate
from attribution by constitution principle P-3: the two have different
platform requirements, different failure modes, and different upgrade paths,
and separating them is what makes the pipeline testable offline.

## License

Apache-2.0. See [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).

Live packet capture requires Npcap. Fragcap does not bundle the driver or SDK. See [Npcap](https://npcap.com) for licensing and the [setup guide](https://fragcap.com/docs/getting-started) for installation options.

[repo]: https://github.com/h8rt3rmin8r/fragcap
