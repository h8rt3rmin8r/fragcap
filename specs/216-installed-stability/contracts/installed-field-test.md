# Maintained installed field-test contract

## Invocation and authority

- Provide a maintained PowerShell 7 entry point such as `scripts/Invoke-InstalledFieldTest.ps1` with a generic stored target ID, finite wait/duration bounds, and optional explicit `-ReportPath`. The maintainer controls any game or application UI.
- Use the installed CLI from its verified path, not a checkout binary. Launch `fragcap capture --id <stored ID> --wait <bound> --duration <bound> --json` without `--launch` or storage environment overrides. Ordinary Capture has no default file sink or generated native bundle. An optional `-Out` supplies an exact operator-approved `--out` path for packet-readback qualification; the runner never selects that path itself, and the resulting run does not prove default output placement.
- Record executable version and hash, effective storage root, expected native outputs, selected target ID as a local evidence field, privilege/elevation boundary, worker identity, and time bounds before READY. Recheck the executable bytes against preflight under a read-only file lease before child creation and again at READY, and verify the armed child's image path. Refuse a changed candidate instead of attributing its run to the stale preflight hash. Public fixture and PR evidence use synthetic target IDs only.
- The entry point creates one hidden noninteractive worker with finite lifetime. If elevation is needed, prepare and verify the worker before one coordinated prompt. A worker can retry prelaunch fixtures while healthy; it cannot reuse uncertain native ownership.

## READY and phase evidence

- READY requires a passed no-game fixture gate, a parsed `session.armed` JSON event from the installed CLI's stderr, and proof the exact Capture child remains live. Stdout, command creation, and a stale event alone do not count.
- Record source timestamp and local receipt timestamp for every phase. Classify fixture, startup, armed, acquisition, packet retention, loss, optional output readback, and cleanup separately. No-output runs explicitly report a zero-sink packet-readback limitation.
- Use the independent field recorder, if enabled, for exact-PID TCP/UDP endpoint events and swapped-port fixtures. Fragcap's production ETW watcher supplies process start and exit, not TCP/UDP network events.
- A trace cap, delayed log flush, delayed process exit, orphan or unrelated trace, early child exit, header-only output, or cleanup failure is an explicit non-complete or partial result, not a silently successful field capture.

## Artifact and cleanup contract

- Read back a packet file only when the operator supplied an exact approved `-Out` path, and report parseability, packet count, attribution, retention, loss, and artifact completeness independently. Without `-Out`, do not infer a bundle or retained packets from lifecycle status or exit code.
- A report file is written only when `-ReportPath` is explicitly supplied. Any such path must follow the repository's installed-field-test path rule. Without that option, bounded terminal status is sufficient.
- Reconcile exact owned child PID, creation time, path, run nonce, trace identity, and output ownership before cleanup. Stop owned children and traces; do not terminate unrelated processes or erase unrelated evidence. Report every residual or uncertain owner.
- Fixture tests cover stderr arming, early exit, swapped network-event ports, orphan/unrelated trace, trace cap, delayed log/exit, header-only capture, and cleanup failure. No game launch is required to prove the runner contract.

## Evidence grades

- `source`: repository unit and integration checks on a source revision.
- `package`: package certification of the built MSI and its declared contents.
- `native`: controlled Windows driver, ETW, and direct-route cases on the exact candidate.
- `installed`: installed executable with verified hash/version, default target storage, actual arming, and cleanup. Packet-file readback is a separate installed subgrade that requires an operator-approved output path and cannot prove default output placement.
- A grade is claimed only when its own checks pass. A controlled no-game installed fixture does not claim a private game field result or public release.
