# Data Model: One-plugin external host lifecycle

## Package installation

An installation has `plugin_id`, canonical package directory, plugin config file, host config file, package lock, exact host Python interpreter, and canonical output directory. It is discoverable only after all prepared files and metadata exist. Its package directory contains only the descriptor, runtime manifest, and declared resource files; no config or runtime output lives inside it.

## Host ready

The shared host emits one READY record containing its `host_session_id`, `run_id`, `plugin_id`, and consumer URL. Fragcap checks all required fields and binds the control mailbox to those two host-generated IDs. READY proves host and plugin start, not terminal success.

## Active control record

The active record belongs to one `plugins run` process. It stores plugin ID, the two READY IDs, and a random per-run nonce under the canonical local plugin control directory. A stable `control.lock` file is held exclusively by the live run owner; its operating-system lock is the liveness proof, so PID reuse does not authorize stale commands. A stop request carries the same IDs and nonce and is written once. The owner compares the request with its current record before sending the host's exact stdin control JSON. An old request is never promoted to a newer active record.

## Terminal result

The final host result contains `host_session_id`, `run_id`, `status`, `next_seq`, `cleanup_status`, and stable reasons for non-complete dimensions. Fragcap accepts it only for the matching READY identities and only after host exit; a zero host exit without the record is incomplete. Normal cleanup removes the active and stop records but leaves the private directory and stable lock file. If the owner dies abruptly, the operating system releases the lock; a later run can clear only those exact stale records while holding a new exclusive lock. Unknown directory content remains a named refusal.
