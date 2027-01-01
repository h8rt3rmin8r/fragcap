<!-- spec-impact: 8.7, 28 -->
**2026-12-31** A separate versioned descriptor and generation-specific file lock identify each ready run. A subscriber can detect a dead owner even if its file survived a crash. The stop mailbox stays private to the supervisor and its exact-run stop command. A successful connection alone makes no claim about event freshness.
