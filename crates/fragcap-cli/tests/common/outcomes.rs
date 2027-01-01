// SPDX-License-Identifier: Apache-2.0

//! Agreement checks shared by portable controlled sessions and the Windows journeys.

use fragcap::targets::CompatibilityFact;
use serde_json::Value;

pub fn assert_session(terminal: &Value, manifest: &Value, compatibility: &Value) {
    assert_eq!(terminal["event"], "deep_capture.complete");
    assert!(terminal["session_id"]
        .as_str()
        .is_some_and(|id| !id.is_empty()));
    let outcomes = &terminal["outcomes"];
    assert_eq!(outcomes["schema_version"], 1);
    for artifact in [manifest, compatibility] {
        assert_eq!(artifact["session_id"], terminal["session_id"]);
        assert_eq!(&artifact["outcomes"], outcomes);
    }
    assert_eq!(outcomes["route_identity"], compatibility["route_identity"]);
    assert_eq!(
        outcomes["route_identity"],
        manifest["proxy"]["route_identity"]
    );
    assert_eq!(outcomes["cleanup"], terminal["cleanup_status"]);
    assert_eq!(outcomes["cleanup"], manifest["cleanup"]["status"]);
    assert_eq!(outcomes["gameplay"], "unknown");
}

/// These fixtures use fresh targets. Skipped writes cannot turn into stored evidence.
pub fn assert_facts(compatibility: &Value, facts: &[CompatibilityFact]) {
    let mut written: Vec<_> = compatibility["fact_writes"]
        .as_array()
        .expect("fact write results")
        .iter()
        .filter(|write| write["status"] == "performed")
        .map(|write| {
            (
                write["key"].as_str().unwrap(),
                write["value"].as_str().unwrap(),
                write["protocol"].as_str().unwrap(),
            )
        })
        .collect();
    let mut stored: Vec<_> = facts
        .iter()
        .map(|fact| {
            assert_eq!(
                compatibility["route_identity"],
                fact.route_identity.unwrap().as_str()
            );
            assert_eq!(
                compatibility["inspection"]["effective_scope"],
                fact.effective_scope.unwrap().as_str()
            );
            (
                fact.key.as_str(),
                fact.value.as_str(),
                fact.protocol.unwrap().as_str(),
            )
        })
        .collect();
    written.sort_unstable();
    stored.sort_unstable();
    assert_eq!(written, stored);
}
