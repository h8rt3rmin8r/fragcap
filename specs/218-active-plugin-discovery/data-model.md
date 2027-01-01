# S218 discovery data model

A plugin installation has one local directory. A supervisor claims the existing control directory, recovers obsolete listings, starts its host and validates READY. A fresh generation binds that immutable readiness to a single witness. Publish the complete descriptor atomically, then keep the witness until retirement. Failed startup rolls back the owned entries. Process death releases the witness in the OS, making a leftover descriptor stale even before recovery.

A consumer can be waiting, validating, connected or retrying. It never owns the supervisor. A changed generation invalidates a prior observation. The filesystem carries no cursor, packet data or authorization to stop. The host supplies authenticated events.
