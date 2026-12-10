// SPDX-License-Identifier: Apache-2.0

//! A fixed admitted sequence exposes the managed queue's burst limit. The
//! deliberate sink hold is causal and measured, not inferred from drops alone.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fragcap::{BindingPublisher, CaptureScope, RoleBindingInterval, SessionConfig, SessionGate};
use fragcap_core::attribution::{Attribution, Fidelity};
use fragcap_core::error::{AttrError, SinkError, SourceError};
use fragcap_core::filter::FilterProgram;
use fragcap_core::flow::{Endpoint, FlowKey};
use fragcap_core::interface::InterfaceId;
use fragcap_core::link::LinkType;
use fragcap_core::packet::{CapturedPacket, Payload, RawPacket, Timestamp};
use fragcap_core::parse::InterfaceAddrs;
use fragcap_core::pipeline::{
    Pipeline, PipelineConfig, QueueSnapshot, SourceBinding, StageTimingSnapshot,
};
use fragcap_core::stats::{CaptureStats, SourceStats};
use fragcap_core::traits::{FlowAttributor, PacketSource, Sink, WriteGate};

const PACKETS: u32 = 1_500;
const PAYLOAD_BYTES: usize = 1_000;
const MANAGED_PENDING_BUDGET: usize = 33_423_618;

fn frame(id: u32) -> Vec<u8> {
    let udp_len = (8 + PAYLOAD_BYTES) as u16;
    let ip_len = 20 + udp_len;
    let mut bytes = vec![0_u8; 14 + 20 + 8 + PAYLOAD_BYTES];
    bytes[12..14].copy_from_slice(&0x0800_u16.to_be_bytes());
    bytes[14] = 0x45;
    bytes[16..18].copy_from_slice(&ip_len.to_be_bytes());
    bytes[22] = 64;
    bytes[23] = 17;
    bytes[26..30].copy_from_slice(&[192, 0, 2, 10]);
    bytes[30..34].copy_from_slice(&[198, 51, 100, 5]);
    bytes[34..36].copy_from_slice(&40001_u16.to_be_bytes());
    bytes[36..38].copy_from_slice(&5055_u16.to_be_bytes());
    bytes[38..40].copy_from_slice(&udp_len.to_be_bytes());
    bytes[42..46].copy_from_slice(&id.to_be_bytes());
    bytes
}

struct BurstSource {
    next: u32,
    release_after_first: Receiver<()>,
    exhausted: Option<Sender<()>>,
}

impl PacketSource for BurstSource {
    fn next_packet(&mut self, _timeout: Duration) -> Result<Option<RawPacket>, SourceError> {
        if self.next == 1 {
            self.release_after_first
                .recv_timeout(Duration::from_secs(2))
                .expect("the sink receives the first packet before the burst");
        }
        if self.next == PACKETS {
            if let Some(exhausted) = self.exhausted.take() {
                exhausted.send(()).expect("the held sink is present");
            }
            return Err(SourceError::Closed);
        }
        let id = self.next;
        self.next += 1;
        let bytes = frame(id);
        Ok(Some(RawPacket::new(
            Timestamp::from_nanos(i64::from(id)),
            Payload::from(bytes),
            (14 + 20 + 8 + PAYLOAD_BYTES) as u32,
        )))
    }

    fn set_filter(&mut self, _filter: &FilterProgram) -> Result<(), SourceError> {
        Ok(())
    }

    fn stats(&self) -> SourceStats {
        SourceStats {
            received: u64::from(self.next),
            ..SourceStats::default()
        }
    }

    fn link_type(&self) -> LinkType {
        LinkType::ETHERNET
    }
}

struct FixedOwners;

impl FlowAttributor for FixedOwners {
    fn resolve(&self, _key: &FlowKey, at: Timestamp) -> Option<Attribution> {
        let (pid, image) = if at.as_nanos() == i64::from(PACKETS - 1) {
            (202, "unrelated.exe")
        } else {
            (101, "client.exe")
        };
        Some(Attribution::new(pid, image, Fidelity::Live))
    }

    fn refresh(&self) -> Result<(), AttrError> {
        Ok(())
    }

    fn active_endpoints(&self) -> Vec<Endpoint> {
        Vec::new()
    }
}

struct HeldSink {
    release_source: Option<Sender<()>>,
    source_exhausted: Receiver<()>,
    ids: Arc<Mutex<Vec<u32>>>,
}

impl Sink for HeldSink {
    fn write(&mut self, packet: &CapturedPacket) -> Result<(), SinkError> {
        if let Some(release) = self.release_source.take() {
            release
                .send(())
                .expect("the source is waiting for first write");
            self.source_exhausted
                .recv_timeout(Duration::from_secs(2))
                .expect("the source finishes its fixed burst");
        }
        let marker = u32::from_be_bytes(packet.data[42..46].try_into().expect("marker"));
        self.ids.lock().expect("sink mutex").push(marker);
        Ok(())
    }

    fn flush(&mut self) -> Result<(), SinkError> {
        Ok(())
    }

    fn finish(self: Box<Self>, _stats: &CaptureStats) -> Result<(), SinkError> {
        Ok(())
    }
}

fn paired_run(
    capacity: usize,
    budget: Option<usize>,
) -> (CaptureStats, StageTimingSnapshot, QueueSnapshot, Vec<u32>) {
    let (release_tx, release_rx) = mpsc::channel();
    let (exhausted_tx, exhausted_rx) = mpsc::channel();
    let ids = Arc::new(Mutex::new(Vec::new()));
    let publisher = BindingPublisher::default();
    let (tee_tx, tee_rx) = mpsc::channel();
    let (gate, gate_handle) = SessionGate::new_managed_scoped(
        &SessionConfig {
            scope: CaptureScope::Target,
            ..SessionConfig::default()
        },
        tee_tx,
        publisher.clone(),
        Some(vec!["client".to_string()]),
    );
    gate_handle.open_from(Timestamp::from_nanos(0));
    publisher.publish_exact(vec![RoleBindingInterval {
        pid: 101,
        started: Some(Timestamp::from_nanos(0)),
        exited: Some(Timestamp::from_nanos(i64::from(PACKETS))),
        role: Some("client".into()),
        stage: None,
    }]);
    let mut pipeline = Pipeline::new(
        vec![SourceBinding::new(
            InterfaceId::default(),
            Box::new(BurstSource {
                next: 0,
                release_after_first: release_rx,
                exhausted: Some(exhausted_tx),
            }),
            InterfaceAddrs::new([IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10))]),
        )],
        Box::new(FixedOwners),
        PipelineConfig {
            capacity,
            ..PipelineConfig::default()
        },
    )
    .expect("valid fixed-sequence pipeline");
    if let Some(bytes) = budget {
        pipeline.set_pending_payload_budget(bytes);
    }
    pipeline.set_write_gate(Arc::new(gate) as Arc<dyn WriteGate>);
    pipeline.add_sink(Box::new(HeldSink {
        release_source: Some(release_tx),
        source_exhausted: exhausted_rx,
        ids: Arc::clone(&ids),
    }));
    let live = pipeline.live_stats();
    let report = pipeline.run();
    assert!(report.is_clean());
    assert_eq!(report.stats.gate_dropped, 1);
    assert_eq!(report.stats.packets_attributed, u64::from(PACKETS));
    assert_eq!(gate_handle.admitted(), tee_rx.try_iter().count() as u64);
    let received = Arc::try_unwrap(ids)
        .expect("sink released")
        .into_inner()
        .expect("sink mutex");
    (
        report.stats,
        live.stage_timing(),
        live.queue_snapshot(),
        received,
    )
}

#[test]
fn three_identical_bursts_show_sink_hold_and_candidate_absorption() {
    for _ in 0..3 {
        let (baseline, baseline_stages, baseline_queue, baseline_ids) = paired_run(511, None);
        let (candidate, candidate_stages, candidate_queue, candidate_ids) =
            paired_run(1_024, Some(MANAGED_PENDING_BUDGET));
        assert_eq!(baseline.packets_captured, u64::from(PACKETS));
        assert_eq!(candidate.packets_captured, u64::from(PACKETS));
        assert!(baseline.buffer_dropped > 0);
        assert!(candidate.buffer_dropped <= baseline.buffer_dropped / 2);
        assert_eq!(baseline_queue.evicted, baseline.buffer_dropped);
        assert_eq!(candidate_queue.evicted, candidate.buffer_dropped);
        assert_eq!(baseline_queue.high_water_packets, 511);
        assert_eq!(candidate_queue.high_water_packets, 1_024);
        assert!(candidate_queue.high_water_payload_bytes <= MANAGED_PENDING_BUDGET);
        assert_eq!(baseline_ids.first(), Some(&0));
        assert_eq!(baseline_ids.last(), Some(&(PACKETS - 2)));
        assert!(baseline_ids.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(candidate_ids.first(), Some(&0));
        assert_eq!(candidate_ids.last(), Some(&(PACKETS - 2)));
        assert!(candidate_ids.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(
            baseline_ids.len() as u64 + baseline.buffer_dropped + baseline.gate_dropped,
            u64::from(PACKETS)
        );
        assert_eq!(
            candidate_ids.len() as u64 + candidate.buffer_dropped + candidate.gate_dropped,
            u64::from(PACKETS)
        );
        assert!(baseline_stages.sink_ns > baseline_stages.gate_ns);
        assert!(candidate_stages.sink_ns > candidate_stages.gate_ns);
        eprintln!(
            "managed pair: baseline drops={} peak={} sink_ns={} gate_ns={}; candidate drops={} peak={} bytes={} sink_ns={} gate_ns={}",
            baseline.buffer_dropped,
            baseline_queue.high_water_packets,
            baseline_stages.sink_ns,
            baseline_stages.gate_ns,
            candidate.buffer_dropped,
            candidate_queue.high_water_packets,
            candidate_queue.high_water_payload_bytes,
            candidate_stages.sink_ns,
            candidate_stages.gate_ns,
        );
    }
}
