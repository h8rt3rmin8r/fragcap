# S220 decisions

The first two Windows runs delivered all three exchanges on one UDP socket, while only the first had unique ownership. The [diagnostic run](https://github.com/h8rt3rmin8r/fragcap/actions/runs/53178661155/job/164677089754) showed two competing socket events and zero journal drops. Keep the existing ambiguity rule. Test repeated decisions under one known open in the driver-free fixture. On Windows, retain the repeats and add two more sockets so three independent positive decisions remain mandatory.

- **Policy.** The native adapter currently starts the runtime without its authorized policy. Use the same immutable rules in native and combined plans. Environment variables alone cannot express direct socket behavior.
- **Hostname.** An IP can serve several names. Reverse lookups, earlier DNS answers and later payload inspection cannot establish the requested name at this boundary. The approved behavior is an actionable preflight refusal for direct plans containing a name. Retain the S122 syntax and requested-name behavior elsewhere.
- **Proof.** The runtime has exact socket lifetime and client proof before the first selected-packet digest. Evaluate there, avoiding changes to unrelated traffic and preserving the existing ownership checks.
- **Evidence.** Generic pass-through reasons include mistaken ownership and queue limits. A distinct bounded event records the actual disposition. It must never allocate a selected-flow summary row.
- **Qualification.** Extend the controlled peer and sentinel tests on disposable Windows. Application availability and private gameplay are outside the issue.
