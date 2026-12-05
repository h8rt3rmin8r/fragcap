# Control Boundary Checklist: One-plugin external host lifecycle

**Purpose**: Verify local installation, process ownership, and identity-bound control claims.
**Created**: 2026-12-04
**Feature**: [S214 spec](../spec.md)

## Before child launch

- [x] CHK001 The chosen interpreter is an absolute installed path and loads the shared host without checkout or `PYTHONPATH` assumptions.
- [x] CHK002 Package validation and lock comparison occur before any child plugin starts.
- [x] CHK003 Package file paths remain within the declared package root; config and output remain outside it.
- [x] CHK004 Optional preflight reports ready, absent, or named unready within 30 seconds and 64 KiB.

## During run and stop

- [x] CHK005 The host child is hidden, noninteractive, redirected, and owned for cleanup after parent failure.
- [x] CHK006 Fragcap adopts the host's exact READY session and run IDs and never prints token contents.
- [x] CHK007 Stop request requires both IDs and is atomically written in the same-user control directory.
- [x] CHK008 A stale request does not stop a subsequent run; host stdin repeats the exact IDs.
- [x] CHK009 The local consumer receives a fixture event through the existing authenticated bounded stream.

## Terminal and record integrity

- [x] CHK010 Missing or mismatched `host_result` is incomplete even if the child exit code is zero.
- [x] CHK011 Session and cleanup status are reported independently, with failure reasons and residual ownership retained.
- [x] CHK012 The default stream run stores no bulk packet, event, or frame-body archive.

Readback: CHK001-CHK012 are supported by the repaired shared-host suite, the S214 Rust tests, and the installed synthetic fixture in [verification.md](../verification.md). CHK005 includes an abrupt Fragcap parent termination with independently held host and plugin process handles; both signaled exit, and the next run recovered the stale control record under the exclusive operating-system lock.
