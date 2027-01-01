# Existing review records

| Record | Identity | Currency and evidence |
| --- | --- | --- |
| Critical dependency (three entries) | Name, exact version, declared defaults and resolved features | Existing owner and 30-day interval from the actual UTC review. Compare checksum, sources and Rust floor. |
| Windows unsafe review | `windows-all` and its measured digest | Source assessment with owner, review date, inclusive expiry and scope. |
| Generator exception | `S130-TOOL-001`, rule, exact package, tool and version | Preserve creation date and owner. Require reason, removal condition and inclusive expiry. |

An unverified record cannot be renewed. A changed graph requires its own assessment. A removed dependency makes its exception obsolete.
