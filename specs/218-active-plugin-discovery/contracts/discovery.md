# Active plugin descriptor v1

The default Windows directory is `%USERPROFILE%\.fragcap\local\plugins\<plugin_id>\discovery` under the same effective storage root as the CLI. A filename consists of 32 lowercase hexadecimal digits and `.json`. Its matching `.lock` must be exclusively held by the owner. An example for `0123456789abcdef0123456789abcdef.json` follows.

```json
{"version":1,"stream_version":2,"plugin_id":"sample","host_session_id":"host-1","run_id":"run-1","consumer_url":"ws://127.0.0.1:14567","token_file":"runs/access.token","generation":"0123456789abcdef0123456789abcdef"}
```

Read at most 4,096 UTF-8 bytes. Accept only this shape, valid nonempty identities, expected plugin, filename generation, exact versions and numeric IPv4 loopback port 1 through 65535. Treat `token_file` as a fixed reference relative to the plugin's local directory. No absolute or alternate credential paths. The descriptor contains neither the token value nor a stop secret.

Watch for changes before scanning. Rescan after notifications, missed notifications and timeouts, including when the directory first appears. Reject reparse points, untrusted ownership, missing witnesses, partial files and ambiguous generations. On Windows only sharing violation on opening the matching owner-exclusive file signals a busy witness. An unlocked file or any other error grants nothing. Revalidate before authentication and after connection. Match plugin, host and run on authenticated data. Discard the old connection on replacement. Never log credentials or infer event freshness from connection time.

The supervisor alone cleans its own listing. Reconciliation can retire a previous interrupted generation after establishing the plugin claim and absence of a live witness. Existing READY, stop and terminal records retain their formats.

Recovery inspects at most 32 generations. A generation requires an empty lock and may have one matching published record or an interrupted temporary file of at most 4,096 bytes. Invalid or unrecognized residue stops startup with a diagnostic. Readers ignore temporary files.

For a running installed example, use `python -I -B examples/plugin_discovery.py generic.stream.sample` from the repository root with the example's dependencies installed. The example waits for one authenticated v2 event, which may be history. It prints only status and sequence.
