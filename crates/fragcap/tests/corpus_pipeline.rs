// SPDX-License-Identifier: Apache-2.0

//! The corpus, through the real pipeline, compared against the committed
//! goldens.
//!
//! Slice S08. Everything before this file proves the pipeline behaves under
//! stubs. This proves it produces the same bytes the hand-written loop
//! produced, which is the check that the composition changed nothing it was
//! not supposed to. Slices S03, S04, S06, S07, and S08 meet here.
//!
//! It lives in the facade because the facade is the only crate that
//! legitimately depends on `fragcap-capture`, `fragcap-attr`, and
//! `fragcap-sink` at once. Putting it in any of those would mean a
//! dev-dependency on a sibling, which is the edge constitution P-3 exists to
//! prevent and which `cargo xtask deps` does not catch, because it ignores
//! dev-dependencies by design.
//!
//! # What this found
//!
//! One golden changed, and the change is the point of the exercise rather than
//! a nuisance. `malformed.jsonl` claimed `"unattributed":5` for five packets
//! that produced no flow key. Attribution was never attempted on any of them,
//! which `AttributionState` has distinguished from attempted-and-unresolved
//! since S02 precisely because the two mean different things to an operator.
//! The writer was faithful; the loop feeding it was not. Recorded in the S08
//! changelog decisions fragment.

mod common;

use std::fs;

use common::{goldens_dir, render_via_pipeline, CORPUS};
use fragcap::{EndReason, InterfaceDeclaration, LinkType, PcapngWriter};
use fragcap_core::interface::InterfaceId;
use fragcap_core::packet::{CapturedPacket, Payload, RawPacket, Timestamp};
use fragcap_core::traits::Sink;

/// The default capacity, which no fixture comes close to filling. The goldens
/// therefore test the composition rather than the eviction policy, which is
/// what the pipeline unit tests are for.
const ROOMY: usize = 65_536;

fn golden(name: &str, ext: &str) -> Vec<u8> {
    let path = goldens_dir().join(format!("{name}.{ext}"));
    fs::read(&path).unwrap_or_else(|e| panic!("golden {} must exist: {e}", path.display()))
}

/// Report the first byte at which two outputs disagree.
fn first_difference(want: &[u8], got: &[u8]) -> Option<String> {
    let common_len = want.len().min(got.len());
    for i in 0..common_len {
        if want[i] != got[i] {
            let from = i.saturating_sub(8);
            let to = (i + 8).min(common_len);
            return Some(format!(
                "first difference at byte {i}: golden {:#04x}, pipeline {:#04x}\n  \
                 golden   [{from}..{to}]: {:02x?}\n  pipeline [{from}..{to}]: {:02x?}",
                want[i],
                got[i],
                &want[from..to],
                &got[from..to]
            ));
        }
    }
    if want.len() != got.len() {
        return Some(format!(
            "lengths differ: golden {} bytes, pipeline {} bytes",
            want.len(),
            got.len()
        ));
    }
    None
}

fn assert_matches_golden(name: &str, ext: &str, produced: &[u8]) {
    let want = golden(name, ext);
    if let Some(detail) = first_difference(&want, produced) {
        panic!(
            "{name}.{ext}: the pipeline produced different bytes from the committed \
             golden.\n{detail}\n\nDo not regenerate to turn this green. A golden that \
             needs changing is the finding: it means driving the writers from the \
             pipeline differs from the loop the golden came from, and the difference \
             is what to explain."
        );
    }
}

// T070, SC-001.
#[test]
fn every_fixture_reproduces_its_pcapng_golden_through_the_pipeline() {
    for (name, _) in CORPUS {
        let run = render_via_pipeline(name, ROOMY);
        assert_matches_golden(name, "fcapng", &run.pcapng);
    }
}

// T071, SC-001.
#[test]
fn every_fixture_reproduces_its_json_golden_through_the_pipeline() {
    for (name, _) in CORPUS {
        let run = render_via_pipeline(name, ROOMY);
        assert_matches_golden(name, "jsonl", &run.jsonl);
    }
}

// T072. US1 scenario 4: one pass, two outputs.
#[test]
fn one_pipeline_carrying_both_writers_produces_both_outputs_in_one_pass() {
    let run = render_via_pipeline("tcp-session", ROOMY);
    assert!(!run.pcapng.is_empty(), "the pcapng sink wrote");
    assert!(!run.jsonl.is_empty(), "the JSON sink wrote");
    assert_matches_golden("tcp-session", "fcapng", &run.pcapng);
    assert_matches_golden("tcp-session", "jsonl", &run.jsonl);
    assert_eq!(run.report.stats.packets_captured, 6);
    assert_eq!(run.report.ended, EndReason::SourceClosed);
    assert!(run.report.is_clean());
}

// Slice S059. The dominant-holder tally rides in the pipeline report: over the
// tcp-session fixture, whose flow is owned by game.exe throughout, the tally names
// game.exe with a count equal to the attributed packets, and the dominant holder is
// game.exe. The goldens above are byte-identical whether or not the tally is
// present, which is what keeps it out of every written surface (P-9).
#[test]
fn the_dominant_holder_tally_rides_in_the_pipeline_report() {
    let run = render_via_pipeline("tcp-session", ROOMY);
    let stats = &run.report.stats;
    assert_eq!(
        stats.holder_tally.get("game.exe").copied(),
        Some(stats.packets_attributed),
        "every admitted attributed packet tallies its socket-holding image"
    );
    assert_eq!(
        stats.dominant_holder().as_deref(),
        Some("game.exe"),
        "the single owner is the dominant observed holder"
    );
    // The tally is additive: a fixture that reproduces its goldens byte for byte
    // carries the tally without leaking it into either writer.
    assert_matches_golden("tcp-session", "fcapng", &run.pcapng);
    assert_matches_golden("tcp-session", "jsonl", &run.jsonl);
}

// Slice S059 (PR #159 review, Codex). The tally counts only packets the write gate
// admits. A gate that rejects every packet leaves the tally empty even though every
// flow resolves to a holder, so pre-acquisition and post-stop traffic the gate
// withholds from the output never votes for a promotion. The gate withholds from
// every sink, so the output files carry no packet records either.
#[test]
fn the_holder_tally_counts_only_gate_admitted_packets() {
    use fragcap::core::CapturedPacket;
    use fragcap::{AttributionScript, ScriptedAttributor, WriteGate};
    use std::sync::Arc;

    struct RejectAll;
    impl WriteGate for RejectAll {
        fn admit(&self, _packet: &CapturedPacket) -> bool {
            false
        }
    }

    let script = AttributionScript::load(common::fixtures_dir().join("tcp-session.script"))
        .expect("the script loads");
    let run = common::render_via_pipeline_with(
        "tcp-session",
        ROOMY,
        Box::new(ScriptedAttributor::new(script)),
        Some(Arc::new(RejectAll) as Arc<dyn WriteGate>),
    );
    let stats = &run.report.stats;
    assert_eq!(
        stats.gate_dropped, stats.packets_captured,
        "the gate rejected every captured packet"
    );
    assert!(
        stats.holder_tally.is_empty(),
        "a gate-rejected packet does not vote for a holder"
    );
    assert_eq!(stats.dominant_holder(), None, "no holder is observed");
}

// S217 T017. The same unresolved packet must reach both file formats with no
// invented target identity. A third sink's refusal is counted independently
// of the gate admission and the two successful file writes.
#[test]
fn unknown_owner_fans_out_without_target_identity_or_hidden_sink_loss() {
    use fragcap::{SessionConfig, SessionGate};
    use fragcap_core::attribution::{Attribution, Fidelity};
    use fragcap_core::error::{AttrError, SinkError};
    use fragcap_core::flow::{Endpoint, FlowKey};
    use fragcap_core::stats::CaptureStats;
    use fragcap_core::traits::{FlowAttributor, WriteGate};
    use std::sync::Arc;

    struct Owners {
        unknown_at: Timestamp,
        unrelated_at: Timestamp,
    }

    impl FlowAttributor for Owners {
        fn resolve(&self, _key: &FlowKey, at: Timestamp) -> Option<Attribution> {
            if at == self.unknown_at {
                None
            } else if at == self.unrelated_at {
                Some(Attribution::new(99, "other.exe", Fidelity::Live))
            } else {
                Some(Attribution::new(42, "target.exe", Fidelity::Live).with_role("target"))
            }
        }

        fn refresh(&self) -> Result<(), AttrError> {
            Ok(())
        }

        fn active_endpoints(&self) -> Vec<Endpoint> {
            Vec::new()
        }
    }

    struct RefuseUnknown;

    impl Sink for RefuseUnknown {
        fn write(&mut self, packet: &CapturedPacket) -> Result<(), SinkError> {
            if packet.attribution.is_none() {
                Err(SinkError::Full)
            } else {
                Ok(())
            }
        }

        fn flush(&mut self) -> Result<(), SinkError> {
            Ok(())
        }

        fn finish(self: Box<Self>, _stats: &CaptureStats) -> Result<(), SinkError> {
            Ok(())
        }
    }

    let (packets, _) = common::replay("tcp-session");
    assert_eq!(packets.len(), 6);
    let unknown_at = packets[1].ts;
    let unrelated_at = packets[2].ts;
    let (tx, _rx) = std::sync::mpsc::channel();
    let (gate, handle) = SessionGate::new_capture_with_pending(&SessionConfig::default(), tx);
    handle.open_from(packets[0].ts);
    handle.close_at(Timestamp::from_nanos(packets[5].ts.as_nanos() + 1));
    let run = common::render_via_pipeline_with_extra_sink(
        "tcp-session",
        ROOMY,
        Box::new(Owners {
            unknown_at,
            unrelated_at,
        }),
        Some(Arc::new(gate) as Arc<dyn WriteGate>),
        Some(Box::new(RefuseUnknown)),
    );

    assert_eq!(run.report.stats.packets_captured, 6);
    assert_eq!(run.report.stats.gate_dropped, 1, "proven unrelated owner");
    assert_eq!(
        run.report.stats.sink_dropped, 1,
        "one sink refused one admitted packet"
    );
    assert_eq!(handle.scope_discarded(), 1);
    assert_eq!(handle.scope_unresolved_admitted(), 1);
    assert_eq!(handle.admitted(), 5);
    assert!(run.report.sink_failures.is_empty());

    let json = String::from_utf8(run.jsonl).unwrap();
    let rows: Vec<serde_json::Value> = json
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let packets: Vec<_> = rows
        .iter()
        .filter(|row| row.get("attr").is_some())
        .collect();
    assert_eq!(packets.len(), 5);
    let unknown: Vec<_> = packets.iter().filter(|row| row["attr"] == "none").collect();
    assert_eq!(unknown.len(), 1);
    for key in ["pid", "proc", "role", "stage"] {
        assert!(unknown[0].get(key).is_none(), "{key} must remain absent");
    }
    assert!(packets.iter().all(|row| row["pid"] != 99));
    let trailer = rows.last().unwrap();
    assert_eq!(trailer["scope_unresolved_admitted"], 1);
    assert_eq!(trailer["sink_dropped"], 1);
    assert_eq!(trailer["coverage_state"], "limited-unresolved-ownership");

    let contains = |needle: &[u8]| run.pcapng.windows(needle.len()).any(|part| part == needle);
    let occurrences = |needle: &[u8]| {
        run.pcapng
            .windows(needle.len())
            .filter(|part| *part == needle)
            .count()
    };
    assert_eq!(occurrences(b"attr=none"), 1);
    assert!(!contains(b"pid=99"));
    assert!(contains(b"scope_unresolved_admitted=1"));
    assert!(contains(b"sink_dropped=1"));
}

#[test]
fn unrelated_loopback_senders_do_not_consume_target_capture_volume() {
    use fragcap::{
        RoleBindingInterval, RoleStampingAttributor, SessionConfig, SessionGate, StageId,
    };
    use fragcap_core::error::{AttrError, SinkError};
    use fragcap_core::flow::{Endpoint, FlowKey};
    use fragcap_core::pipeline::SourceBinding;
    use fragcap_core::stats::CaptureStats;
    use fragcap_core::traits::{FlowAttributor, WriteGate};
    use fragcap_core::{Attribution, Fidelity, InterfaceAddrs, Pipeline, PipelineConfig};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    struct LoopbackOwners(Timestamp);
    impl FlowAttributor for LoopbackOwners {
        fn resolve(&self, key: &FlowKey, _at: Timestamp) -> Option<Attribution> {
            let (pid, image) = match key.local.port() {
                51_000 => (9, "sender.exe"),
                8_080 => (10, "receiver.exe"),
                _ => return None,
            };
            Some(Attribution::new(pid, image, Fidelity::Live).with_socket_created_at(self.0))
        }

        fn refresh(&self) -> Result<(), AttrError> {
            Ok(())
        }

        fn active_endpoints(&self) -> Vec<Endpoint> {
            Vec::new()
        }
    }

    struct CountWrites(Arc<AtomicUsize>);
    impl Sink for CountWrites {
        fn write(&mut self, _packet: &CapturedPacket) -> Result<(), SinkError> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }

        fn flush(&mut self) -> Result<(), SinkError> {
            Ok(())
        }

        fn finish(self: Box<Self>, _stats: &CaptureStats) -> Result<(), SinkError> {
            Ok(())
        }
    }

    let (packets, _) = common::replay("loopback");
    assert_eq!(packets.len(), 4);
    let first = packets[0].ts;
    let last = packets[3].ts;
    let created = Timestamp::from_nanos(first.as_nanos() - 1);
    let stamper = RoleStampingAttributor::new(Arc::new(LoopbackOwners(created)));
    // The target is bound, but neither live owner of this conversation is it.
    stamper.publisher().publish_exact(vec![RoleBindingInterval {
        pid: 42,
        started: Some(created),
        exited: None,
        role: Some("target".into()),
        stage: Some(StageId::new("target")),
    }]);
    let (tx, _rx) = std::sync::mpsc::channel();
    let (gate, handle) = SessionGate::new_capture_with_pending(
        &SessionConfig {
            packet_bound: Some(1),
            ..SessionConfig::default()
        },
        tx,
    );
    handle.open_from(first);
    handle.close_at(Timestamp::from_nanos(last.as_nanos() + 1));

    let source = fragcap::ReplaySource::open(common::fixtures_dir().join("loopback.pcap"))
        .expect("committed loopback fixture");
    let mut pipeline = Pipeline::new(
        vec![SourceBinding::new(
            InterfaceId::default(),
            Box::new(source),
            InterfaceAddrs::new(common::corpus_addrs("loopback")),
        )],
        Box::new(stamper.clone()),
        PipelineConfig {
            capacity: ROOMY,
            ..PipelineConfig::default()
        },
    )
    .expect("one replay source and finite capacity");
    let sender_attempts = Arc::new(AtomicUsize::new(0));
    let observed_attempts = Arc::clone(&sender_attempts);
    pipeline.set_tcp_sender_attributor(Arc::new(move |packet| {
        observed_attempts.fetch_add(1, Ordering::Relaxed);
        stamper.resolve_tcp_sender_evidence(packet)
    }));
    pipeline.set_write_gate(Arc::new(gate) as Arc<dyn WriteGate>);
    let written = Arc::new(AtomicUsize::new(0));
    pipeline.add_sink(Box::new(CountWrites(Arc::clone(&written))));
    let report = pipeline.run();

    assert_eq!(report.stats.packets_captured, 4);
    assert_eq!(report.stats.gate_dropped, 4);
    assert_eq!(handle.scope_discarded(), 4);
    assert_eq!(handle.scope_unresolved_admitted(), 0);
    assert_eq!(handle.admitted(), 0);
    assert!(
        !handle.bound_hit(),
        "unrelated traffic cannot use the target bound"
    );
    assert!(
        sender_attempts.load(Ordering::Relaxed) > packets.len(),
        "wire-only owners must receive a bounded binding retry before exclusion"
    );
    assert_eq!(written.load(Ordering::Relaxed), 0);
}

#[test]
fn first_loopback_syn_waits_for_target_binding_then_seeds_its_close_tail() {
    use fragcap::{
        RoleBindingInterval, RoleStampingAttributor, SessionConfig, SessionGate, StageId,
    };
    use fragcap_core::error::{AttrError, SinkError, SourceError};
    use fragcap_core::filter::FilterProgram;
    use fragcap_core::flow::{Endpoint, FlowKey};
    use fragcap_core::pipeline::{SourceBinding, TcpSenderEvidence};
    use fragcap_core::stats::{CaptureStats, SourceStats};
    use fragcap_core::traits::{FlowAttributor, PacketSource, WriteGate};
    use fragcap_core::{Attribution, Fidelity, InterfaceAddrs, Pipeline, PipelineConfig};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    struct LoopbackOwners(Timestamp);
    impl FlowAttributor for LoopbackOwners {
        fn resolve(&self, key: &FlowKey, _at: Timestamp) -> Option<Attribution> {
            let (pid, image) = match key.local.port() {
                51_000 => (42, "target.exe"),
                8_080 => (99, "peer.exe"),
                _ => return None,
            };
            Some(Attribution::new(pid, image, Fidelity::Live).with_socket_created_at(self.0))
        }

        fn refresh(&self) -> Result<(), AttrError> {
            Ok(())
        }

        fn active_endpoints(&self) -> Vec<Endpoint> {
            Vec::new()
        }
    }

    struct StagedSource {
        opening: Option<RawPacket>,
        closing: Option<RawPacket>,
        first_written: Arc<AtomicBool>,
        delivered: u64,
    }
    impl PacketSource for StagedSource {
        fn next_packet(&mut self, timeout: Duration) -> Result<Option<RawPacket>, SourceError> {
            if let Some(opening) = self.opening.take() {
                self.delivered += 1;
                return Ok(Some(opening));
            }
            if self.closing.is_some() && !self.first_written.load(Ordering::Acquire) {
                std::thread::sleep(timeout.min(Duration::from_millis(5)));
                return Ok(None);
            }
            if let Some(closing) = self.closing.take() {
                self.delivered += 1;
                return Ok(Some(closing));
            }
            Err(SourceError::Closed)
        }

        fn set_filter(&mut self, _filter: &FilterProgram) -> Result<(), SourceError> {
            Ok(())
        }

        fn stats(&self) -> SourceStats {
            SourceStats {
                received: self.delivered,
                ..SourceStats::default()
            }
        }

        fn link_type(&self) -> LinkType {
            LinkType::RAW
        }
    }

    struct RecordAndRelease(Arc<Mutex<Vec<CapturedPacket>>>, Arc<AtomicBool>);
    impl Sink for RecordAndRelease {
        fn write(&mut self, packet: &CapturedPacket) -> Result<(), SinkError> {
            let mut written = self.0.lock().unwrap();
            written.push(packet.clone());
            if written.len() == 1 {
                self.1.store(true, Ordering::Release);
            }
            Ok(())
        }

        fn flush(&mut self) -> Result<(), SinkError> {
            Ok(())
        }

        fn finish(self: Box<Self>, _stats: &CaptureStats) -> Result<(), SinkError> {
            Ok(())
        }
    }

    let raw = |at: i64, flags: u8, sequence: u32| {
        let mut bytes = [0_u8; 40];
        bytes[0] = 0x45;
        bytes[2..4].copy_from_slice(&40_u16.to_be_bytes());
        bytes[8] = 64;
        bytes[9] = 6;
        bytes[12..20].copy_from_slice(&[127, 0, 0, 1, 127, 0, 0, 1]);
        bytes[20..22].copy_from_slice(&51_000_u16.to_be_bytes());
        bytes[22..24].copy_from_slice(&8_080_u16.to_be_bytes());
        bytes[24..28].copy_from_slice(&sequence.to_be_bytes());
        bytes[32] = 5 << 4;
        bytes[33] = flags;
        RawPacket::new(Timestamp::from_nanos(at), Payload::from(bytes.to_vec()), 40)
    };
    let first = Timestamp::from_nanos(1_000);
    let created = Timestamp::from_nanos(900);
    let stamper = RoleStampingAttributor::new(Arc::new(LoopbackOwners(created)));
    let publisher = stamper.publisher();
    let (tx, _rx) = std::sync::mpsc::channel();
    let (gate, handle) = SessionGate::new_capture_with_pending(&SessionConfig::default(), tx);
    handle.open_from(first);
    handle.close_at(Timestamp::from_nanos(1_020));

    let first_written = Arc::new(AtomicBool::new(false));
    let source = StagedSource {
        opening: Some(raw(1_000, 0x02, 1_000)),
        closing: Some(raw(1_010, 0x11, 1_001)),
        first_written: Arc::clone(&first_written),
        delivered: 0,
    };
    let mut pipeline = Pipeline::new(
        vec![SourceBinding::new(
            InterfaceId::default(),
            Box::new(source),
            InterfaceAddrs::new(["127.0.0.1".parse().unwrap()]),
        )],
        Box::new(stamper.clone()),
        PipelineConfig {
            capacity: ROOMY,
            ..PipelineConfig::default()
        },
    )
    .unwrap();
    let syn_lookups = Arc::new(AtomicUsize::new(0));
    let observed_lookups = Arc::clone(&syn_lookups);
    let wire_only_seen = Arc::new(AtomicBool::new(false));
    let observed_wire_only = Arc::clone(&wire_only_seen);
    let bound_seen = Arc::new(AtomicBool::new(false));
    let observed_bound = Arc::clone(&bound_seen);
    pipeline.set_tcp_sender_attributor(Arc::new(move |packet| {
        if packet.ts != first {
            // The second packet must obtain its owner from the observed SYN.
            return None;
        }
        let lookup = observed_lookups.fetch_add(1, Ordering::AcqRel);
        if lookup == 1 {
            publisher.publish_exact(vec![RoleBindingInterval {
                pid: 42,
                started: Some(Timestamp::from_nanos(800)),
                exited: None,
                role: Some("target".into()),
                stage: Some(StageId::new("target")),
            }]);
        }
        let evidence = stamper.resolve_tcp_sender_evidence(packet);
        if lookup == 0 && matches!(evidence, Some(TcpSenderEvidence::WireOnly(_))) {
            observed_wire_only.store(true, Ordering::Release);
        }
        if lookup >= 1 && matches!(evidence, Some(TcpSenderEvidence::Bound(_))) {
            observed_bound.store(true, Ordering::Release);
        }
        evidence
    }));
    pipeline.set_write_gate(Arc::new(gate) as Arc<dyn WriteGate>);
    let written = Arc::new(Mutex::new(Vec::new()));
    pipeline.add_sink(Box::new(RecordAndRelease(
        Arc::clone(&written),
        Arc::clone(&first_written),
    )));
    let report = pipeline.run();

    assert!(wire_only_seen.load(Ordering::Acquire));
    assert!(bound_seen.load(Ordering::Acquire));
    assert!(syn_lookups.load(Ordering::Acquire) >= 2);
    assert_eq!(report.stats.packets_captured, 2);
    assert_eq!(report.stats.gate_dropped, 0);
    assert_eq!(handle.scope_unresolved_admitted(), 0);
    assert_eq!(handle.admitted(), 2);
    let written = written.lock().unwrap();
    assert_eq!(written.len(), 2);
    assert_eq!(written[0].attribution.as_ref().unwrap().pid, 42);
    assert_eq!(written[0].tcp_sender.as_ref().unwrap().pid, 42);
    assert_eq!(written[1].attribution.as_ref().unwrap().pid, 42);
    assert_eq!(
        written[1].attribution.as_ref().unwrap().fidelity,
        Fidelity::ConnectionOrigin
    );
}

// S197: one real packet pipeline and both output files see the whole managed
// chain, including the unprofiled helper after client observation has ended.
#[cfg(feature = "deep-capture")]
#[test]
fn managed_chain_writes_launch_client_and_release_packets_in_one_run() {
    use fragcap::{
        BindingPublisher, CaptureScope, RoleBindingInterval, SessionConfig, SessionGate,
    };
    use fragcap_core::{Attribution, Fidelity, FlowAttributor, FlowKey, Timestamp, WriteGate};
    use std::collections::BTreeMap;
    use std::sync::Arc;

    struct TimedOwners(BTreeMap<i64, (u32, &'static str)>);
    impl FlowAttributor for TimedOwners {
        fn resolve(&self, _key: &FlowKey, at: Timestamp) -> Option<Attribution> {
            let (pid, image) = self.0.get(&at.as_nanos())?;
            Some(Attribution::new(*pid, *image, Fidelity::Live))
        }

        fn refresh(&self) -> Result<(), fragcap_core::AttrError> {
            Ok(())
        }

        fn active_endpoints(&self) -> Vec<fragcap_core::Endpoint> {
            Vec::new()
        }
    }

    let (packets, _) = common::replay("tcp-session");
    assert_eq!(packets.len(), 6);
    let times: Vec<i64> = packets.iter().map(|packet| packet.ts.as_nanos()).collect();
    assert!(times.windows(2).all(|pair| pair[0] < pair[1]));
    let owners = BTreeMap::from([
        (times[0], (101, "launcher.exe")),
        (times[1], (101, "launcher.exe")),
        (times[2], (102, "client.exe")),
        (times[3], (102, "client.exe")),
        (times[4], (103, "updater.exe")),
        (times[5], (103, "updater.exe")),
    ]);
    let publisher = BindingPublisher::default();
    let (tx, rx) = std::sync::mpsc::channel();
    let (gate, handle) = SessionGate::new_managed(
        &SessionConfig {
            scope: CaptureScope::Target,
            ..SessionConfig::default()
        },
        tx,
        publisher.clone(),
    );
    handle.open_from(Timestamp::from_nanos(times[0]));
    handle.close_at(Timestamp::from_nanos(times[5] + 1));
    publisher.publish_exact(vec![
        RoleBindingInterval {
            pid: 101,
            started: Some(Timestamp::from_nanos(times[0])),
            exited: Some(Timestamp::from_nanos(times[2])),
            role: None,
            stage: None,
        },
        RoleBindingInterval {
            pid: 102,
            started: Some(Timestamp::from_nanos(times[2])),
            exited: Some(Timestamp::from_nanos(times[4])),
            role: Some("client".into()),
            stage: None,
        },
        RoleBindingInterval {
            pid: 103,
            started: Some(Timestamp::from_nanos(times[4])),
            exited: None,
            role: None,
            stage: None,
        },
    ]);
    let run = common::render_via_pipeline_with(
        "tcp-session",
        ROOMY,
        Box::new(TimedOwners(owners)),
        Some(Arc::new(gate) as Arc<dyn WriteGate>),
    );
    assert_eq!(run.report.stats.packets_captured, 6);
    assert_eq!(run.report.stats.gate_dropped, 0);
    assert_eq!(run.report.stats.packets_attributed, 6);
    assert_eq!(handle.admitted(), 6);
    assert_eq!(rx.try_iter().count(), 6);
    assert!(!run.pcapng.is_empty());
    let json = String::from_utf8(run.jsonl).unwrap();
    assert_eq!(
        json.lines()
            .filter(|line| line.contains("\"pid\":"))
            .count(),
        6
    );
    for pid in [101, 102, 103] {
        assert!(
            json.contains(&format!("\"pid\":{pid}")),
            "missing {pid} in packet file"
        );
    }
}

#[cfg(feature = "deep-capture")]
#[test]
fn delayed_loopback_binding_reorients_the_writer_held_packet() {
    use fragcap::{
        BindingPublisher, RoleBindingInterval, RoleStampingAttributor, SessionConfig, SessionGate,
    };
    use fragcap_core::{
        Attribution, Endpoint, Fidelity, FlowAttributor, FlowKey, Timestamp, WriteGate,
    };
    use std::sync::Arc;

    struct LoopbackOwners(FlowKey);
    impl FlowAttributor for LoopbackOwners {
        fn resolve(&self, key: &FlowKey, _at: Timestamp) -> Option<Attribution> {
            let (pid, image) = if key.local == self.0.local {
                (9000, "fragcap.exe")
            } else {
                (4242, "client.exe")
            };
            Some(Attribution::new(pid, image, Fidelity::Live))
        }

        fn refresh(&self) -> Result<(), fragcap_core::AttrError> {
            Ok(())
        }

        fn active_endpoints(&self) -> Vec<Endpoint> {
            Vec::new()
        }
    }

    let (packets, _) = common::replay("loopback");
    let canonical = packets[0].flow.expect("loopback fixture has a flow");
    let first = packets.iter().map(|packet| packet.ts).min().unwrap();
    let last = packets.iter().map(|packet| packet.ts).max().unwrap();
    let stamper = RoleStampingAttributor::new(Arc::new(LoopbackOwners(canonical)));
    let publisher: BindingPublisher = stamper.publisher();
    assert_eq!(stamper.resolve(&canonical, first).unwrap().pid, 9000);
    let (tx, _rx) = std::sync::mpsc::channel();
    let (gate, handle) = SessionGate::new_managed(&SessionConfig::default(), tx, publisher.clone());
    handle.open_from(first);
    handle.close_at(Timestamp::from_nanos(last.as_nanos() + 1));
    let publish = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(5));
        publisher.publish_exact(vec![RoleBindingInterval {
            pid: 7777,
            started: Some(first),
            exited: None,
            role: None,
            stage: None,
        }]);
        std::thread::sleep(std::time::Duration::from_millis(5));
        publisher.publish_exact(vec![RoleBindingInterval {
            pid: 4242,
            started: Some(first),
            exited: None,
            role: Some("client".into()),
            stage: None,
        }]);
    });
    let run = common::render_via_pipeline_with(
        "loopback",
        ROOMY,
        Box::new(stamper),
        Some(Arc::new(gate) as Arc<dyn WriteGate>),
    );
    publish.join().unwrap();
    assert_eq!(run.report.stats.gate_dropped, 0);
    assert_eq!(handle.admitted(), packets.len() as u64);
    let json = String::from_utf8(run.jsonl).unwrap();
    assert!(json.contains("\"pid\":4242"));
    assert!(!json.contains("\"pid\":9000"));
}

// T073, SC-009.
#[test]
fn two_runs_over_one_fixture_produce_identical_bytes() {
    let a = render_via_pipeline("udp-gameplay", ROOMY);
    let b = render_via_pipeline("udp-gameplay", ROOMY);
    assert_eq!(
        a.pcapng, b.pcapng,
        "a golden against a varying input is not a test"
    );
    assert_eq!(a.jsonl, b.jsonl);
    assert_eq!(a.report.stats, b.report.stats);
}

// T074. FR-039. P-4 through the whole stack: nothing parseable, nothing lost.
#[test]
fn the_malformed_fixture_is_written_whole_and_attributed_nowhere() {
    let run = render_via_pipeline("malformed", ROOMY);
    let stats = &run.report.stats;

    assert_eq!(stats.packets_captured, 5);
    assert_eq!(
        stats.packets_attributed, 0,
        "nothing here parses to a flow key"
    );
    assert_eq!(
        stats.packets_unattributed, 0,
        "never attempted is not attempted and failed, and this is the assertion \
         that caught the S07 golden"
    );
    assert!(stats.parse.rejected_anything(), "the parser said why");
    assert_eq!(
        stats.fragcap_dropped(),
        0,
        "a parse rejection is not a discard"
    );
    assert!(!stats.lost_anything());

    // And all five reached the output. Counting the packet lines in the JSON
    // stream is the strongest available check that P-4's retention held all the
    // way to a file.
    let lines = String::from_utf8(run.jsonl.clone()).expect("the stream is UTF-8");
    let packet_lines = lines.lines().filter(|l| !l.contains("\"type\":")).count();
    assert_eq!(
        packet_lines, 5,
        "every unparseable packet was still written"
    );
}

// T075. FR-037, FR-040. Lengths survive, and nothing is joined or repaired.
#[test]
fn fragments_cross_the_pipeline_unjoined_and_lengths_survive() {
    let run = render_via_pipeline("fragmented", ROOMY);
    assert_eq!(run.report.stats.packets_captured, 3);
    assert_eq!(
        run.report.stats.packets_attributed, 3,
        "the later fragments resolve from what the first one said"
    );

    // Three records out, not one. Reassembly would have collapsed these, and
    // P-9 forbids it during capture.
    let lines = String::from_utf8(run.jsonl.clone()).expect("the stream is UTF-8");
    let packets: Vec<&str> = lines.lines().filter(|l| !l.contains("\"type\":")).collect();
    assert_eq!(packets.len(), 3);
    for line in &packets {
        // Both lengths present and equal: these fixtures are not truncated, and
        // a pipeline that had rewritten either would show it here.
        assert!(line.contains("\"len\":"), "captured length survived");
        assert!(line.contains("\"orig_len\":"), "wire length survived");
    }
}

// T076, FR-022. The conservation identity, over the whole corpus.
#[test]
fn the_conservation_identity_holds_across_the_corpus() {
    for (name, _) in CORPUS {
        let run = render_via_pipeline(name, ROOMY);
        let stats = &run.report.stats;
        assert_eq!(
            stats.buffer_dropped, 0,
            "{name}: the default buffer is far larger than any fixture"
        );
        assert_eq!(stats.sink_dropped, 0, "{name}: no sink refused anything");
        assert_eq!(
            stats.source().received,
            stats.packets_captured,
            "{name}: every frame the backend delivered was accepted"
        );
        assert!(
            stats.packets_attributed + stats.packets_unattributed <= stats.packets_captured,
            "{name}: a packet cannot be in two attribution states"
        );
        assert!(!stats.lost_anything(), "{name}: nothing was lost");
        assert!(
            run.report.sink_failures.is_empty(),
            "{name}: no sink failed"
        );
    }
}

// The three attribution states, each produced by some fixture. Without this,
// a pipeline that never advanced `packets_unattributed` would pass every other
// test in this file, because no corpus fixture happens to exercise it alone.
#[test]
fn the_corpus_exercises_more_than_one_attribution_state() {
    let mut any_resolved = false;
    let mut any_not_attempted = false;
    for (name, _) in CORPUS {
        let run = render_via_pipeline(name, ROOMY);
        let s = &run.report.stats;
        any_resolved |= s.packets_attributed > 0;
        any_not_attempted |= s.packets_attributed + s.packets_unattributed < s.packets_captured;
    }
    assert!(any_resolved, "no fixture resolved anything");
    assert!(
        any_not_attempted,
        "no fixture produced a packet with no flow key, so the distinction the \
         malformed golden got wrong would be untested"
    );
}

// T031. FR-031, FR-032. S08 asserted here that a second interface was refused,
// with a comment saying S09 lifts it. This is that lift, written as the same
// kind of assertion so the replacement is visible in the diff rather than the
// old test simply disappearing.
#[test]
fn a_writer_driven_by_the_pipeline_now_accepts_a_second_interface() {
    let mut writer = PcapngWriter::new(Vec::new()).expect("in-memory write cannot fail");
    for name in ["first", "second"] {
        writer
            .declare_interface(&InterfaceDeclaration::new(LinkType::ETHERNET, 65_535, name))
            .unwrap_or_else(|e| panic!("interface {name} must be accepted: {e}"));
    }
    assert_eq!(writer.interface_count(), 2);
}

// The narrower rule that replaced the blanket refusal. Section 13.3 settles the
// `iface` key from the interface count, and a written block cannot be revised,
// so the count has to be final before the first packet.
#[test]
fn an_interface_declared_after_a_packet_is_still_refused() {
    let mut writer = PcapngWriter::new(Vec::new()).expect("in-memory write cannot fail");
    writer
        .declare_interface(&InterfaceDeclaration::new(
            LinkType::ETHERNET,
            65_535,
            "first",
        ))
        .expect("the first interface is accepted");

    let packet = CapturedPacket::from_raw(
        RawPacket::new(Timestamp::from_nanos(0), Payload::new(), 0),
        InterfaceId::default(),
    );
    writer.write(&packet).expect("interface 0 is declared");

    assert!(
        writer
            .declare_interface(&InterfaceDeclaration::new(
                LinkType::ETHERNET,
                65_535,
                "second",
            ))
            .is_err(),
        "packets already written could not gain an iface key they now need"
    );
}
