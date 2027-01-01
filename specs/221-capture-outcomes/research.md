# S221 decisions

The existing CLI uses protocol candidates as a success signal and packet presence as partial transfer. Neither proves inspection or client transfer. The earlier session already separates finalization and evidence completeness. Retain that distinction.

A matched game process, a selected route, client bytes, a TLS negotiation, acceptance of the local authority, decrypted unknown content and an inspected application exchange answer different questions. Reuse exact observations instead of deriving one verdict from the strongest protocol.

The parent [#607](https://github.com/h8rt3rmin8r/fragcap/issues/607) records both successful gameplay with partial packet history and successful TLS legs followed by no request. Synthetic cases can model both without using private traffic.

Current documentation still includes a version-one Rust example, a calibration prerequisite and a launch-chain default. Validate the correction against both current code and released v0.11.2. Keep final platform and scope-specific TLS qualification with #610 and #613.
