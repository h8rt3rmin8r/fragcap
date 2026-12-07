# Readiness and identity contract

## Capture startup

- The effective packet-API probe executes before ETW watcher, packet capture, output creation, or `session.armed`.
- `absent`, `present-but-unloadable`, and `indeterminate` return the existing structured Capture error with a specific remediation and no side effect.
- `loadable` permits the ordinary startup sequence. Doctor and Capture report the same effective API truth under the same child environment.
- Driver presence, service status, or a DLL under a different search directory cannot substitute for the effective load result.

## Doctor inventory

- Human and JSON outputs use the same authoritative native-inventory verdict, and the prelaunch recovery gate consumes the same actionable state.
- The default human history display may summarize healthy terminal rows after its presentation cap; it labels count coverage as observed only and does not invent omitted counts.
- Actionable, stale, unreadable, uncertain, or scan-limited records retain their failure or uncertainty even when healthy history exceeds the display cap.

## Passive process acquisition

- A stored target's exact path predicate remains exact. An ETW start with basename only is an unverified candidate, not an exact match.
- Candidate enrichment may open one process with literal `PROCESS_QUERY_LIMITED_INFORMATION`, query creation time and full path, verify the same PID generation across the query, and close the handle immediately.
- A candidate becomes acquired only after verified path and declared ordered ancestry agree. Wrong path, stale generation, ambiguous role, escaped ancestry, and unavailable path return named refusal reasons.
- A timeout reports failed acquisition, with captured, watching-discarded, retained, and dropped packet counts reconciled. Header-only output is not reported as successful target capture.
- Passive Capture never receives target memory, debug, synchronization, control, or termination rights through this contract.

## ETW lifetime

- Each successful `OpenTraceW` creates one close obligation.
- Consumer-thread spawn failure closes the trace handle once before returning startup error.
- Normal stop/drop drains and joins the consumer and closes once. A second stop/drop cannot close it again.

## Direct-route timing

- The exact authorization plan and runtime use one effective nominal candidate-decision deadline (currently 40 ms).
- Selected retirement grace (currently 100 ms) is separately named and never shown as candidate wait.
- Physical packet hold may differ from the nominal deadline due to queue and scheduler delay; the plan does not promise a measured upper bound.
