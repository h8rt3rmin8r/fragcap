# Decisions for S219

## Evidence before dates

Recompute graph identity and inspect upstream archives, source changes, advisory records and actual feature selection. Package counts alone miss feature changes. Use the date of this review, never backdate or extend a cadence to suppress an alert.

## Three critical dependencies

Keep an exact pin when its compatibility and advisory review support it. An unrelated patch, a new feature, or an upstream provider migration needs separate justification. The decision for each version belongs in [review evidence](review-evidence.md).

## Windows scope

The existing lookup follows the record's own graph name. A reviewer could accidentally replace both name and digest with the Linux pair. Require the Windows all-feature name and measured digest together, then review selected release differences separately. A schema change or new scanner would duplicate existing inputs.

## Tool-only exception

Compare both published locks before choosing an upgrade. Prefer removal if the precise yanked package disappears. If it remains, keep the original creation date, one exact tuple and a 30-day review horizon. Examine other lock findings at the selected invocation and preserve independent hosted audit and package checks.
