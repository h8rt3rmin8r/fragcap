# fragcap master target schema

This directory holds the published copies of fragcap's JSON Schemas
(JSON Schema Draft 2020-12). `target-schema.v1.json` governs target documents.
`deep-capture-manifest.v2.json` governs the native Deep Capture bundle index,
including artifact authority, sensitivity, finalization, completeness, loss,
correlation, and explicit omissions. Each published schema is byte-identical to
its embedded copy; drift fails a workspace test.
`deep-capture-classification.v1.json` publishes the additive classification
object carried by application records, compatibility evidence, and CLI events.
It keeps traffic family, detection state, inspectability, and stable reason as
separate axes. Semantic combinations are validated by the facade because JSON
Schema alone cannot express the complete evidence matrix clearly.
Committed complete, partial, crash-prefix, and legacy examples live under
`examples/` and are parsed by the same versioned reader used for bundles.
Manifest version 2 also distinguishes `proxy-lifecycle`,
`cleanup-lifecycle`, `cleanup-summary`, and `resource-journal`; the summary is a
derived projection whose authority source is `cleanup-lifecycle`.
Current writers add a `proxy.inspection` projection containing requested and
effective inspection scope, middleware handling, policy identity, and
recommendation provenance. These additive fields describe the authorized
session decision. They do not convert a relay, listener acceptance, packet-only
fallback, or incomplete owner correlation into positive game inspection.

Current source (S221) adds optional `outcomes` version 1 to manifest version 2. The same session summary appears in `compatibility.json` and `deep_capture.complete`. Read dispatch, acquisition, route, direct transfer, TLS, inspection, correlation, gameplay and cleanup independently. A legacy bundle may lack the summary. An absent summary supplies no evidence. See [Capture outcomes](../../site/content/docs/reference/output-formats.mdx#capture-outcomes).

Target-store schema versions are separate. Version 14 added scope dimensions to facts and historical calibration checkpoints. S207 retired public calibration and widened route identity in version 16. S209 added bounded attempt history in version 17. Old rows stay readable and never gate an ordinary first capture.

Emit the embedded target schema with `fragcap schema print`, and validate target documents with `fragcap schema validate <file>`. These commands do not select the manifest or application contract. Native manifest specimens are validated by the same `ManifestDocument` reader used for bundles through the `published_examples_match_the_versioned_reader` workspace test. Application streams and HAR projections use dedicated product readers and projection checks, not target schema validation.

The schema governs every machine-readable targeting and attribution artifact.
Validation is structural only: the semantic invariants of profile loading
(acyclic `descends_from`, at most one terminal stage, role reachability, no
ambiguous image match) are enforced by the profile-load path, not by the schema.

## Top-level envelope

Every document is a JSON object with these keys.

| Key | Type | Required | Meaning |
| --- | --- | --- | --- |
| `schema` | integer | yes | Schema version. Currently `1`. |
| `kind` | enum | yes | `profile`, `package`, `hint`, or `export`. Selects the variant. |
| `fidelity` | enum | yes | `authored`, `verified`, `heuristic-unverified`, `observed`. Ordered trust tier. |
| `notes` | string | no | Human context carried as data, not a comment. |
| `provenance` | object | conditional | Required for `hint` and `export`. |
| `game` | object | conditional | Required for `profile` and `package`. |
| `capture` | object | no | Capture defaults. |
| `stage` | array | conditional | Required (non-empty) for `profile` and `package`. |
| `records` | array | no | Export envelope only: a batch of loose records. |

Unknown keys are refused at every level.

## Variants (by `kind`)

- **`profile` / `package`** (strict): require `game` (with `id` and `name`) and a
  non-empty `stage` array. `package` is a hand-authored or community-submitted
  profile at the highest precedence; structurally identical to `profile`.
- **`hint`** (loose): a heuristic guess. May omit fields a profile requires, but
  must carry `fidelity` and `provenance`.
- **`export`** (loose): the JSON projection of hint-database rows. Requires
  `provenance`; may carry a `records` array of loose records, each with its own
  `fidelity` and `provenance`.

## Objects

### `game`

| Key | Type | Required | Notes |
| --- | --- | --- | --- |
| `id` | string | strict only | Slug `^[a-z0-9_-]+$`. |
| `name` | string | strict only | Non-empty display name. |
| `platform` | string | no | For managed launch, for example `steam`. |
| `app_id` | string | no | Platform application id, kept as a string. |

### `capture`

`mode` (`file`/`stream`/`ring`), `duration` (string), `roles` (array of string),
`loopback` (boolean), `payload` (boolean). All optional.

### `stage`

| Key | Type | Required | Notes |
| --- | --- | --- | --- |
| `role` | string | yes | Non-empty; unique within the document (checked at profile load). |
| `lifecycle` | enum | yes | `transient`, `session`, or `service`. |
| `terminal` | boolean | no | At most one per document (checked at profile load). |
| `match` | object | yes | At least one predicate. |

### `match`

At least one of `exe` (glob), `path_contains`, `path_regex`, `cmdline_contains`,
`descends_from` (all strings). An empty `match` is refused.

### `provenance`

`source` (non-empty string, required) and `seeded_at` (string, optional).

## Fidelity tiers

`authored` > `verified` > `heuristic-unverified` > `observed`. The resolver reads
this ordering; the instrument never fabricates a tier (constitution P-9).
