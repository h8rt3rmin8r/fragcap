# S220 decisions

- **Policy.** The native adapter currently starts the runtime without its authorized policy. Use the same immutable rules in native and combined plans. Environment variables alone cannot express direct socket behavior.
- **Hostname.** An IP can serve several names. Reverse lookups, earlier DNS answers and later payload inspection cannot establish the requested name at this boundary. The approved behavior is an actionable preflight refusal for direct plans containing a name. Retain the S122 syntax and requested-name behavior elsewhere.
- **Proof.** The runtime has exact socket lifetime and client proof before the first selected-packet digest. Evaluate there, avoiding changes to unrelated traffic and preserving the existing ownership checks.
- **Evidence.** Generic pass-through reasons include mistaken ownership and queue limits. A distinct bounded event records the actual disposition. It must never allocate a selected-flow summary row.
- **Qualification.** Extend the controlled peer and sentinel tests on disposable Windows. Application availability and private gameplay are outside the issue.
