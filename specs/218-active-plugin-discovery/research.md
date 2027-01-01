# S218 design decisions

- Use the same canonical local plugin root and the existing single-run claim. Reading the control record would expose the stop nonce. Repeated CLI invocations would lose events between scans and create needless processes.
- Choose a fresh random 128-bit generation for each launch, with its own lock. Process IDs, paths, ports and reused host identifiers alone cannot prove liveness. Hold the witness through announced lifetime and retire under the exclusive plugin claim.
- Use a same-directory temporary file and atomic publication. Crash recovery checks the exact generation and plain entry types before acting. A subscriber never deletes residue. Notification delivery is advisory, with an initial scan and follow-up reconciliation.
- Keep the existing v2 handoff. Discovery grants the opportunity to authenticate. The v2 subscriber checks the host and run, and separately establishes any event timing or replay properties it needs.
