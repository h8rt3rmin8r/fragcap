# Local draft: one-plugin external host lifecycle

This is a sanitized planning draft for a public tracking issue. It is not a filed GitHub issue.

## Problem

The shared versioned plugin host has a package and event contract, but Fragcap's CLI needs an explicit way to install one package, validate it, start the host, expose the authenticated local consumer address, and stop the exact active run from another CLI process.

## Scope

- Copy only declared package-v1 files into the current user's canonical plugin store; keep config, lock, and volatile output outside the package root.
- Require an explicit installed host interpreter for the first local integration. Use that interpreter with `-I -m fragcap_plugins.host` for inspection, preparation, optional preflight, and serving.
- Report host-generated session/run IDs, token file path, terminal status, and cleanup status. Do not print token contents or imply a complete run without matching terminal and exit evidence.
- Relay stop through a same-user control record that matches both active IDs. Preserve the host's bounded, authenticated event stream without default bulk archives.

## Acceptance

An isolated installed host wheel and relocated synthetic package install, list, pass doctor, deliver one event to an authenticated consumer, stop an exact waiting run, refuse a stale stop and a changed package, and report complete terminal and cleanup states with no default packet/frame archive. A failed or concurrent install does not remove a different caller's files.

## Dependencies and boundaries

The shared package-v1 and v2 host contracts are prerequisites. Existing public issues #643 and #644 are relevant only if a later integration reuses their Capture or target-acquisition paths; this slice uses neither. The existing Deep Capture issue #607 remains separate. Automatic target matching, packaged host-runtime distribution, UI, plugin marketplace, and in-process Dissector implementations are future work.
