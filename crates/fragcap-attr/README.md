# fragcap-attr

Flow attribution and process tree watching for fragcap.

## Status

Functional as of 0.2.0, the first functional release.

`SocketTableAttributor` implements specification section 11: it snapshots the
operating system socket table, joins captured flows against it by 5-tuple,
keeps a closing connection's tail attributed through a retention window, and
publishes each snapshot as an immutable value that any number of capture
threads read without locking.

The process watcher tracks process start and exit through Event Tracing for
Windows and maintains the process tree, so an attribution can carry a process
identifier, an image name, and a role from profile stage matching.

`ScriptedAttributor` remains, and remains useful: it answers from a declared
script rather than a socket table, which is what makes the whole pipeline
testable with no capture driver, no elevation, and no game.

## Features

| Feature | Default | What it gates |
| --- | --- | --- |
| `socket-table` | off | The Windows backends: the IP Helper socket table and query-only process enumeration |

The feature is off by default so the ordinary check set passes on any machine.
It is deliberately not named `live`, which is `fragcap-capture`'s feature and
means "links against the npcap import library". This one needs no npcap at all:
the IP Helper API ships with the operating system, so the backend builds and
runs on a bare Windows machine with no capture driver installed.

## About fragcap

Fragcap observes Windows game traffic from outside the target process. Passive Capture records packets and process attribution in standard-readable pcapng. Deep Capture adds an explicitly authorized local proxy. By default the launchers use native networking and inspection applies to the verified final game.

## This crate

Attribution reads the system socket table and watches process lifetime
events. It never opens a process handle carrying memory-read rights, never
injects code, and never hooks a function; the technique denylist in
constitution principle P-1 is absolute.

In this crate that is stronger than it sounds. Image names come from a toolhelp
process enumeration, which returns them in the snapshot, so no process handle
is opened at all and there are no access rights to audit. `cargo xtask lint`
fails if any fragcap source names a process-opening call, which makes the
argument mechanical rather than remembered.

## License

Apache-2.0. See [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).

Live packet capture requires Npcap. Fragcap does not bundle the driver or SDK. See [Npcap](https://npcap.com) for licensing and the [setup guide](https://fragcap.com/docs/getting-started) for installation options.

[repo]: https://github.com/h8rt3rmin8r/fragcap
