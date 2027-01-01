# S221 outcome contract

The optional `outcomes` object has `schema_version` 1. Existing outer versions remain readable. Present summaries require validation. Missing older summaries imply no new proof.

| Question | Fields |
| --- | --- |
| Launch and acquisition | `dispatch`, `acquisition` |
| Routing and transfer | `route_identity`, `route`, `transfer`, `route_evidence` |
| TLS and inspection | `client_tls`, `upstream_tls`, `ca_acceptance`, `inspection`, `connections`, `application_evidence` |
| Independent results | `correlation`, `gameplay`, `cleanup` |

Use explicit unknowns when evidence is unavailable. A mere handshake cannot establish an exchange. Record mixed results without suppressing a refusal. Human output and JSON use the same projection. Retain existing meanings for compatibility facts, proxy loss and exclusion counts.

The CLI accepts `--report-gameplay` in interactive sessions. After resource cleanup and before artifact publication the operator may answer `observed`, `not-observed` or press Enter for unknown. Input failure also leaves the answer unknown. No answer is requested on the default path or with `--authorize-stdin`. The operator statement never changes automatic facts or recovery decisions.

The debug report includes the summary only when the manifest validates and the session and summary match compatibility evidence and any available route identity. History uses its existing vocabulary. A verified direct exchange maps to bidirectional transfer, refused inspection to failed, mixed inspection to partial and lost classifications to incomplete. Neither an unconfirmed transfer nor an unidentified exchange becomes positive history.
