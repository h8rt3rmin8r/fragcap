# fragcap-steam

Steam platform integration for fragcap.

## Status

Implemented as of slice S17: library discovery, profile scaffolding, and managed
launch. The Windows-only internals (the registry read for the Steam install path
and the `steam://` protocol handler) are behind `#[cfg(windows)]`, so the crate
builds on every target; the parser and the scaffolding classifier are portable.

## About fragcap

Fragcap observes Windows game traffic from outside the target process. Passive Capture records packets and process attribution in standard-readable pcapng. Deep Capture adds an explicitly authorized local proxy. By default the launchers use native networking and inspection applies to the verified final game.

## This crate

Library discovery, profile scaffolding, and managed launch. Contains no
capture logic and no attribution logic, and opens no process handle.

- **Discovery** reads Steam's local metadata (`libraryfolders.vdf` and every
  `appmanifest_*.acf`, in Valve's key-value text format) to enumerate installed
  titles with their application identifiers and install paths.
- **Scaffolding** (`fragcap steam profile <app_id>`) generates a profile skeleton
  for an installed title. It is a heuristic starting point, marked as such, and
  is validated before it is emitted.
- **Managed launch** (`fragcap run --launch`) starts a title through Steam's
  protocol handler once fragcap is already watching, so the launch chain is
  observed without an acquisition race. It reads no Steam metadata that requires a
  running Steam client and installs nothing.

## License

Apache-2.0. See [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).

Live packet capture requires Npcap. Fragcap does not bundle the driver or SDK. See [Npcap](https://npcap.com) for licensing and the [setup guide](https://fragcap.com/docs/getting-started) for installation options.

[repo]: https://github.com/h8rt3rmin8r/fragcap
