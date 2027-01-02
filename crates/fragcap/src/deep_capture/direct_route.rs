// SPDX-License-Identifier: Apache-2.0

//! Exact original-flow ownership and one-use bridge receipts.

use std::{
    collections::{BTreeMap, VecDeque},
    net::SocketAddr,
};

use fragcap_core::Proto;

use super::{CaptureProcessEvidence, ConnectionInception};

const MAX_CLOCK_ERROR_NS: u64 = 5_000_000;
const MAX_ANCHOR_AGE_SECONDS: i128 = 10;

/// Bounded conversion between WinDivert's QPC timestamp and process-event
/// Unix time. Packet/event ordering itself stays in QPC units.
#[derive(Clone, Copy, Debug)]
pub struct QpcAnchor {
    qpc_midpoint: i64,
    unix_ns: i64,
    frequency: i64,
    error_ns: u64,
}

impl QpcAnchor {
    pub fn from_bracket(
        before_qpc: i64,
        after_qpc: i64,
        unix_ns: i64,
        frequency: i64,
    ) -> Option<Self> {
        if before_qpc < 0 || after_qpc < before_qpc || unix_ns < 0 || frequency <= 0 {
            return None;
        }
        let width = i128::from(after_qpc - before_qpc);
        let width_ns = width.checked_mul(1_000_000_000)? / i128::from(frequency);
        let error_ns = u64::try_from(width_ns / 2 + 100_000).ok()?;
        if error_ns > MAX_CLOCK_ERROR_NS {
            return None;
        }
        Some(Self {
            qpc_midpoint: before_qpc + (after_qpc - before_qpc) / 2,
            unix_ns,
            frequency,
            error_ns,
        })
    }

    pub fn convert(self, qpc: i64) -> Option<(i64, u64)> {
        let delta = i128::from(qpc) - i128::from(self.qpc_midpoint);
        if delta.abs() > i128::from(self.frequency) * MAX_ANCHOR_AGE_SECONDS {
            return None;
        }
        let delta_ns = delta.checked_mul(1_000_000_000)? / i128::from(self.frequency);
        let unix_ns = i64::try_from(i128::from(self.unix_ns) + delta_ns).ok()?;
        (unix_ns >= 0).then_some((unix_ns, self.error_ns))
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct DirectTuple {
    pub transport: Proto,
    pub local: SocketAddr,
    pub remote: SocketAddr,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SocketEventKind {
    Open,
    Close,
}

#[derive(Clone, Copy, Debug)]
pub struct DirectSocketEvent {
    pub tuple: DirectTuple,
    pub endpoint_id: u64,
    pub pid: u32,
    pub at_qpc: i64,
    pub at_unix_ns: i64,
    pub clock_error_ns: u64,
    pub kind: SocketEventKind,
}

/// Identity of one observed socket generation. Endpoint IDs and ports can be
/// reused, so neither one identifies a selected route without the OPEN time.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct SocketEpoch {
    pub tuple: DirectTuple,
    pub endpoint_id: u64,
    pub pid: u32,
    pub open_qpc: i64,
}

impl SocketEpoch {
    pub fn from_open(event: DirectSocketEvent) -> Self {
        debug_assert_eq!(event.kind, SocketEventKind::Open);
        Self {
            tuple: event.tuple,
            endpoint_id: event.endpoint_id,
            pid: event.pid,
            open_qpc: event.at_qpc,
        }
    }

    #[cfg(all(windows, feature = "direct-route"))]
    pub fn contains_packet(self, packet_qpc: i64) -> bool {
        self.open_qpc > 0 && packet_qpc > self.open_qpc
    }

    #[cfg(all(windows, feature = "direct-route"))]
    pub fn matches_event(self, event: DirectSocketEvent) -> bool {
        event.tuple == self.tuple
            && event.endpoint_id == self.endpoint_id
            && event.pid == self.pid
            && event.at_qpc > self.open_qpc
    }
}

#[derive(Clone, Copy, Debug)]
pub struct DirectPacketHead {
    pub tuple: DirectTuple,
    pub at_qpc: i64,
    pub at_unix_ns: i64,
    pub clock_error_ns: u64,
    pub initial: bool,
    pub packet_digest: Option<[u8; 32]>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct OriginalFlow {
    pub tuple: DirectTuple,
    pub first_packet_at_ns: i64,
    pub first_packet_clock_error_ns: u64,
    pub endpoint_id: u64,
    pub pid: u32,
    pub process_instance_id: String,
    pub process_image: String,
    pub process_role: String,
    pub first_packet_digest: Option<[u8; 32]>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DirectAdmission {
    Selected(OriginalFlow),
    Bypassed(&'static str),
    Ambiguous(&'static str),
    Unavailable(&'static str),
}

pub fn select_direct_flow(
    evidence: &CaptureProcessEvidence,
    events: &[DirectSocketEvent],
    packet: DirectPacketHead,
) -> DirectAdmission {
    let event = match exact_socket_event(events, packet) {
        Ok(event) => event,
        Err(rejection) => return rejection.into(),
    };
    if event.clock_error_ns > MAX_CLOCK_ERROR_NS
        || packet.clock_error_ns > MAX_CLOCK_ERROR_NS
        || event.at_unix_ns < 0
        || packet.at_unix_ns < 0
        || i128::from(event.at_unix_ns) - i128::from(packet.at_unix_ns)
            > i128::from(event.clock_error_ns) + i128::from(packet.clock_error_ns)
    {
        return DirectAdmission::Unavailable("socket-clock-uncertain");
    }
    if !packet.initial {
        return DirectAdmission::Bypassed("initial-packet-missed");
    }
    if evidence.shutdown_scope.len() == 1
        && evidence.launch_identity.as_ref().is_some_and(|identity| {
            evidence.launch_pid == Some(identity.pid)
                && std::fs::canonicalize(&identity.path)
                    .ok()
                    .zip(std::fs::canonicalize(&evidence.shutdown_scope[0]).ok())
                    .is_some_and(|(actual, expected)| {
                        actual
                            .to_string_lossy()
                            .eq_ignore_ascii_case(&expected.to_string_lossy())
                    })
                && event.pid != identity.pid
        })
    {
        return DirectAdmission::Bypassed("owner-not-final-client");
    }
    #[cfg(windows)]
    if let Some(flow) = managed_direct_root_flow(evidence, event, packet) {
        return DirectAdmission::Selected(flow);
    }
    let inception = ConnectionInception {
        state: "exact",
        reason: "windivert-socket-event",
        pid: Some(event.pid),
        socket_created_at_ns: Some(event.at_unix_ns),
    };
    let observed_at_ns = packet.at_unix_ns.max(event.at_unix_ns) as u64;
    let owner = super::native::bind_inception_process(evidence, inception, observed_at_ns);
    if owner.reason == "socket-owner-managed-ancestry-unproven" {
        return DirectAdmission::Bypassed("owner-not-final-client");
    }
    if owner.state != "exact" {
        return DirectAdmission::Unavailable("process-generation-unproven");
    }
    let direct_root_target = owner.role.as_deref() == Some("target")
        && evidence.launch_pid == Some(event.pid)
        && evidence.shutdown_scope.len() == 1;
    if owner.role.as_deref() != Some("client") && !direct_root_target {
        return DirectAdmission::Bypassed("owner-not-final-client");
    }
    let Some(process_instance_id) = owner.process_instance_id else {
        return DirectAdmission::Unavailable("process-instance-missing");
    };
    let Some(process_image) = owner.process_image else {
        return DirectAdmission::Unavailable("process-image-missing");
    };
    DirectAdmission::Selected(OriginalFlow {
        tuple: packet.tuple,
        first_packet_at_ns: packet.at_unix_ns,
        first_packet_clock_error_ns: packet.clock_error_ns,
        endpoint_id: event.endpoint_id,
        pid: event.pid,
        process_instance_id,
        process_image,
        process_role: if direct_root_target {
            "target"
        } else {
            "client"
        }
        .into(),
        first_packet_digest: packet.packet_digest,
    })
}

#[cfg(windows)]
fn managed_direct_root_flow(
    evidence: &CaptureProcessEvidence,
    event: DirectSocketEvent,
    packet: DirectPacketHead,
) -> Option<OriginalFlow> {
    // The managed root's query-only process object is a generation receipt
    // available before ETW delivers its start event. This path applies only
    // to a single exact direct target, never a publisher or platform root.
    if evidence.events_unretained != 0
        || evidence.unparseable_events != 0
        || evidence.watcher_ended
        || evidence.watcher_report.as_ref()?.lost_anything()
        || (evidence.shutdown_scope.len() != 1 && !evidence.direct_alternate_used)
    {
        return None;
    }
    let identity = evidence.launch_identity.as_ref()?;
    if evidence.launch_pid != Some(event.pid) || identity.pid != event.pid {
        return None;
    }
    let operator = crate::managed_shutdown::ProcessIdentity::current().ok()?;
    if !identity.same_user_session(&operator) {
        return None;
    }
    // A direct alternate keeps the declared platform and publisher paths in
    // the shutdown scope. Its exact created client is the terminal path.
    let expected_path = if evidence.direct_alternate_used {
        evidence.shutdown_scope.last()?
    } else {
        &evidence.shutdown_scope[0]
    };
    let expected = std::fs::canonicalize(expected_path).ok()?;
    let actual = std::fs::canonicalize(&identity.path).ok()?;
    if !expected
        .to_string_lossy()
        .eq_ignore_ascii_case(&actual.to_string_lossy())
    {
        return None;
    }
    let created = identity.created_unix_nanos();
    let earliest = i128::from(evidence.launch_earliest_at?.as_nanos());
    let latest = i128::from(evidence.launch_at?.as_nanos());
    if created < earliest.saturating_sub(1_000_000_000)
        || created > latest.saturating_add(1_000_000_000)
        || created > i128::from(event.at_unix_ns) + i128::from(event.clock_error_ns)
        || created > i128::from(packet.at_unix_ns) + i128::from(packet.clock_error_ns)
        || identity.exited().ok()?
    {
        return None;
    }
    let image = actual.file_name()?.to_str()?.to_owned();
    Some(OriginalFlow {
        tuple: packet.tuple,
        first_packet_at_ns: packet.at_unix_ns,
        first_packet_clock_error_ns: packet.clock_error_ns,
        endpoint_id: event.endpoint_id,
        pid: event.pid,
        process_instance_id: format!("process-{}-{created}", event.pid),
        process_image: image,
        process_role: if evidence.direct_alternate_used {
            "client"
        } else {
            "target"
        }
        .into(),
        first_packet_digest: packet.packet_digest,
    })
}

enum SocketEventRejection {
    Bypassed(&'static str),
    Ambiguous(&'static str),
    Unavailable(&'static str),
}

impl From<SocketEventRejection> for DirectAdmission {
    fn from(value: SocketEventRejection) -> Self {
        match value {
            SocketEventRejection::Bypassed(reason) => Self::Bypassed(reason),
            SocketEventRejection::Ambiguous(reason) => Self::Ambiguous(reason),
            SocketEventRejection::Unavailable(reason) => Self::Unavailable(reason),
        }
    }
}

fn exact_socket_event(
    events: &[DirectSocketEvent],
    packet: DirectPacketHead,
) -> Result<DirectSocketEvent, SocketEventRejection> {
    let matching: Vec<_> = events
        .iter()
        .filter(|event| event.tuple == packet.tuple)
        .collect();
    if matching.is_empty() {
        return Err(SocketEventRejection::Unavailable("socket-event-missing"));
    }
    let eligible: Vec<_> = matching
        .iter()
        .copied()
        .filter(|event| {
            event.at_qpc <= packet.at_qpc
                && event.kind == SocketEventKind::Open
                && !matching.iter().any(|other| {
                    other.kind == SocketEventKind::Close
                        && other.endpoint_id == event.endpoint_id
                        && other.at_qpc >= event.at_qpc
                        && other.at_qpc <= packet.at_qpc
                })
        })
        .collect();
    if eligible.is_empty() {
        return Err(SocketEventRejection::Bypassed(
            "first-packet-before-owner-event",
        ));
    }
    if eligible.len() != 1 {
        return Err(SocketEventRejection::Ambiguous("competing-socket-events"));
    }
    Ok(*eligible[0])
}

/// One held first packet. The payload remains opaque until exact selection;
/// a bypass returns these original bytes for unmodified reinjection.
pub struct PendingCandidate<A> {
    pub head: DirectPacketHead,
    pub packet: Vec<u8>,
    pub address: A,
    deadline_ns: u64,
    #[cfg(all(windows, feature = "direct-route"))]
    received_ns: u64,
}

pub enum CandidateDecision<A> {
    Selected {
        flow: Box<OriginalFlow>,
        #[cfg(all(windows, feature = "direct-route"))]
        epoch: SocketEpoch,
        packet: Vec<u8>,
        address: A,
        #[cfg(all(windows, feature = "direct-route"))]
        received_ns: u64,
    },
    PassThrough {
        reason: &'static str,
        packet: Vec<u8>,
        address: A,
        #[cfg(all(windows, feature = "direct-route"))]
        received_ns: u64,
    },
}

pub struct CandidateBuffer<A> {
    pending: VecDeque<PendingCandidate<A>>,
    max_packets: usize,
    max_bytes: usize,
    held_bytes: usize,
    held_udp_packets: usize,
    held_udp_bytes: usize,
    held_udp_by_tuple: BTreeMap<DirectTuple, usize>,
    wait_ns: u64,
}

const MAX_PENDING_UDP_PER_TUPLE: usize = 8;

impl<A> CandidateBuffer<A> {
    pub fn new(max_packets: usize, max_bytes: usize, wait_ns: u64) -> Option<Self> {
        if max_packets == 0
            || max_packets > 256
            || max_bytes == 0
            || max_bytes > 4 * 1024 * 1024
            || wait_ns == 0
            || wait_ns > 1_000_000_000
        {
            return None;
        }
        Some(Self {
            pending: VecDeque::with_capacity(max_packets),
            max_packets,
            max_bytes,
            held_bytes: 0,
            held_udp_packets: 0,
            held_udp_bytes: 0,
            held_udp_by_tuple: BTreeMap::new(),
            wait_ns,
        })
    }

    pub fn enqueue(
        &mut self,
        head: DirectPacketHead,
        packet: Vec<u8>,
        address: A,
        now_ns: u64,
    ) -> Result<(), Box<PendingCandidate<A>>> {
        let candidate = PendingCandidate {
            head,
            deadline_ns: now_ns.saturating_add(self.wait_ns),
            #[cfg(all(windows, feature = "direct-route"))]
            received_ns: now_ns,
            packet,
            address,
        };
        // Unknown-owner UDP can arrive in a burst from a few pre-existing
        // sockets. Reserve one eighth of this finite buffer for initial TCP
        // SYNs and bound each pending UDP tuple without inspecting payloads.
        // Tiny test buffers have no reserve, preserving their exact capacity.
        let udp = candidate.head.tuple.transport == Proto::Udp;
        let udp_packet_limit = self.max_packets - self.max_packets / 8;
        let udp_byte_limit = self.max_bytes
            - if self.max_packets >= 8 {
                self.max_bytes / 8
            } else {
                0
            };
        if candidate.packet.is_empty()
            || candidate.packet.len() > 65_535
            || self.pending.len() >= self.max_packets
            || self
                .held_bytes
                .checked_add(candidate.packet.len())
                .is_none_or(|total| total > self.max_bytes)
            || (udp
                && (self.held_udp_packets >= udp_packet_limit
                    || self
                        .held_udp_bytes
                        .checked_add(candidate.packet.len())
                        .is_none_or(|total| total > udp_byte_limit)
                    || self
                        .held_udp_by_tuple
                        .get(&candidate.head.tuple)
                        .copied()
                        .unwrap_or(0)
                        >= MAX_PENDING_UDP_PER_TUPLE))
        {
            return Err(Box::new(candidate));
        }
        self.held_bytes += candidate.packet.len();
        if udp {
            self.held_udp_packets += 1;
            self.held_udp_bytes += candidate.packet.len();
            *self
                .held_udp_by_tuple
                .entry(candidate.head.tuple)
                .or_default() += 1;
        }
        self.pending.push_back(candidate);
        Ok(())
    }

    fn release(&mut self, candidate: &PendingCandidate<A>) {
        self.held_bytes -= candidate.packet.len();
        if candidate.head.tuple.transport == Proto::Udp {
            self.held_udp_packets -= 1;
            self.held_udp_bytes -= candidate.packet.len();
            let count = self
                .held_udp_by_tuple
                .get_mut(&candidate.head.tuple)
                .expect("pending UDP candidate has tuple count");
            *count -= 1;
            if *count == 0 {
                self.held_udp_by_tuple.remove(&candidate.head.tuple);
            }
        }
    }

    pub fn resolve(
        &mut self,
        evidence: Option<&CaptureProcessEvidence>,
        events: &[DirectSocketEvent],
        now_ns: u64,
        helper_pid: u32,
    ) -> Vec<CandidateDecision<A>> {
        self.resolve_inner(evidence, events, now_ns, helper_pid, false)
    }

    /// A new packet cannot change any older candidate's proof. Resolve only
    /// that packet until socket or process evidence changes.
    pub fn resolve_newest(
        &mut self,
        evidence: Option<&CaptureProcessEvidence>,
        events: &[DirectSocketEvent],
        now_ns: u64,
        helper_pid: u32,
    ) -> Vec<CandidateDecision<A>> {
        self.resolve_inner(evidence, events, now_ns, helper_pid, true)
    }

    fn resolve_inner(
        &mut self,
        evidence: Option<&CaptureProcessEvidence>,
        events: &[DirectSocketEvent],
        now_ns: u64,
        helper_pid: u32,
        newest_only: bool,
    ) -> Vec<CandidateDecision<A>> {
        enum Status {
            Wait,
            Selected(Box<OriginalFlow>, SocketEpoch),
            Pass(&'static str),
        }
        let count = if newest_only {
            usize::from(!self.pending.is_empty())
        } else {
            self.pending.len()
        };
        if count == 0 {
            return Vec::new();
        }
        let mut resolved = Vec::new();
        // A candidate must only inspect events for its own tuple. Under busy
        // traffic, scanning the full socket-event history once per held SYN
        // can delay unrelated packets beyond their candidate deadline.
        let by_tuple = if count > 1 {
            let mut index = BTreeMap::<DirectTuple, Vec<DirectSocketEvent>>::new();
            for event in events {
                index.entry(event.tuple).or_default().push(*event);
            }
            Some(index)
        } else {
            None
        };
        for _ in 0..count {
            let candidate = if newest_only {
                self.pending.pop_back()
            } else {
                self.pending.pop_front()
            }
            .expect("fixed pending length");
            // The worker may receive the socket event and process proof on the
            // same iteration that the deadline becomes due. Resolve that
            // already available proof before deciding that it was absent.
            let matching_events = by_tuple.as_ref().map_or(events, |index| {
                index
                    .get(&candidate.head.tuple)
                    .map_or(&[][..], Vec::as_slice)
            });
            let exact_event = exact_socket_event(matching_events, candidate.head);
            let decision = match &exact_event {
                Ok(event) if event.pid == helper_pid => {
                    Some(DirectAdmission::Bypassed("helper-self-excluded"))
                }
                _ => evidence
                    .map(|evidence| select_direct_flow(evidence, matching_events, candidate.head)),
            };
            let status = match decision {
                Some(DirectAdmission::Selected(flow)) => {
                    let epoch = exact_event
                        .ok()
                        .map(SocketEpoch::from_open)
                        .expect("selected flow has exact socket event");
                    Status::Selected(Box::new(flow), epoch)
                }
                Some(DirectAdmission::Bypassed(reason) | DirectAdmission::Ambiguous(reason)) => {
                    Status::Pass(reason)
                }
                Some(DirectAdmission::Unavailable(
                    "socket-event-missing" | "process-generation-unproven",
                ))
                | None => Status::Wait,
                Some(DirectAdmission::Unavailable(reason)) => Status::Pass(reason),
            };
            let status = if matches!(status, Status::Wait) && now_ns >= candidate.deadline_ns {
                Status::Pass("candidate-wait-expired")
            } else {
                status
            };
            match status {
                Status::Wait => self.pending.push_back(candidate),
                Status::Selected(flow, epoch) => {
                    #[cfg(not(all(windows, feature = "direct-route")))]
                    let _ = epoch;
                    self.release(&candidate);
                    resolved.push(CandidateDecision::Selected {
                        flow,
                        #[cfg(all(windows, feature = "direct-route"))]
                        epoch,
                        packet: candidate.packet,
                        address: candidate.address,
                        #[cfg(all(windows, feature = "direct-route"))]
                        received_ns: candidate.received_ns,
                    });
                }
                Status::Pass(reason) => {
                    self.release(&candidate);
                    resolved.push(CandidateDecision::PassThrough {
                        reason,
                        packet: candidate.packet,
                        address: candidate.address,
                        #[cfg(all(windows, feature = "direct-route"))]
                        received_ns: candidate.received_ns,
                    });
                }
            }
        }
        resolved
    }

    pub fn drain(&mut self) -> Vec<CandidateDecision<A>> {
        self.held_bytes = 0;
        self.held_udp_packets = 0;
        self.held_udp_bytes = 0;
        self.held_udp_by_tuple.clear();
        self.pending
            .drain(..)
            .map(|candidate| CandidateDecision::PassThrough {
                reason: "route-stopped",
                packet: candidate.packet,
                address: candidate.address,
                #[cfg(all(windows, feature = "direct-route"))]
                received_ns: candidate.received_ns,
            })
            .collect()
    }

    /// When neither socket nor process evidence changed, only deadlines can
    /// change a pending candidate's outcome. Enqueue order is deadline order.
    pub fn expire_due(&mut self, now_ns: u64) -> Vec<CandidateDecision<A>> {
        let mut expired = Vec::new();
        while self
            .pending
            .front()
            .is_some_and(|candidate| now_ns >= candidate.deadline_ns)
        {
            let candidate = self.pending.pop_front().expect("due front");
            self.release(&candidate);
            expired.push(CandidateDecision::PassThrough {
                reason: "candidate-wait-expired",
                packet: candidate.packet,
                address: candidate.address,
                #[cfg(all(windows, feature = "direct-route"))]
                received_ns: candidate.received_ns,
            });
        }
        expired
    }

    pub fn len(&self) -> usize {
        self.pending.len()
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub struct RouteReceiptId([u8; 32]);

impl std::fmt::Debug for RouteReceiptId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RouteReceiptId([redacted])")
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReceiptError {
    Full,
    Duplicate,
    TupleInUse,
    Entropy,
    Unknown,
    Expired,
    Mismatch,
    Replayed,
    HelperAlreadyBound,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PacketDisposition {
    Reinjected,
    Consumed,
    Lost,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DirectPacketAccounting {
    pub received: u64,
    pub reinjected: u64,
    pub consumed: u64,
    pub lost: u64,
    pub in_flight: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccountingError {
    CounterOverflow,
    NoPacketInFlight,
    UnfinishedPackets,
}

impl DirectPacketAccounting {
    pub fn receive(&mut self) -> Result<(), AccountingError> {
        let received = self
            .received
            .checked_add(1)
            .ok_or(AccountingError::CounterOverflow)?;
        let in_flight = self
            .in_flight
            .checked_add(1)
            .ok_or(AccountingError::CounterOverflow)?;
        self.received = received;
        self.in_flight = in_flight;
        Ok(())
    }

    pub fn finish(&mut self, disposition: PacketDisposition) -> Result<(), AccountingError> {
        if self.in_flight == 0 {
            return Err(AccountingError::NoPacketInFlight);
        }
        let count = match disposition {
            PacketDisposition::Reinjected => &mut self.reinjected,
            PacketDisposition::Consumed => &mut self.consumed,
            PacketDisposition::Lost => &mut self.lost,
        };
        *count = count
            .checked_add(1)
            .ok_or(AccountingError::CounterOverflow)?;
        self.in_flight -= 1;
        Ok(())
    }

    /// After both route workers have ended, queued delivered packets that
    /// never reached a terminal action are explicit fatal-path losses.
    pub fn lose_unfinished(&mut self) -> Result<u64, AccountingError> {
        let unfinished = self.in_flight;
        self.lost = self
            .lost
            .checked_add(unfinished)
            .ok_or(AccountingError::CounterOverflow)?;
        self.in_flight = 0;
        Ok(unfinished)
    }

    pub fn release(&self) -> Result<(), AccountingError> {
        let settled = self
            .reinjected
            .checked_add(self.consumed)
            .and_then(|sum| sum.checked_add(self.lost))
            .ok_or(AccountingError::CounterOverflow)?;
        if self.in_flight == 0 && self.received == settled {
            Ok(())
        } else {
            Err(AccountingError::UnfinishedPackets)
        }
    }
}

struct ReceiptRecord {
    flow: OriginalFlow,
    expires_at: u64,
    helper_connection_id: Option<u64>,
    #[cfg(all(windows, feature = "direct-route"))]
    live: std::sync::Arc<()>,
}

/// Proof that the route worker issued this exact flow before SOCKS setup.
/// Only the session ledger holds a strong reference. Retiring the receipt
/// (or dropping its ledger) revokes inspection without erasing history.
#[cfg(all(windows, feature = "direct-route"))]
#[derive(Clone, Debug)]
pub(super) struct InspectionReceipt {
    flow: OriginalFlow,
    session_id: String,
    live: std::sync::Weak<()>,
    deadline: std::time::Instant,
}

#[cfg(all(windows, feature = "direct-route"))]
impl InspectionReceipt {
    pub(super) fn flow(&self) -> &OriginalFlow {
        &self.flow
    }

    pub(super) fn live(&self, expected_session: Option<&str>) -> bool {
        self.live.strong_count() != 0
            && std::time::Instant::now() <= self.deadline
            && expected_session.is_none_or(|session| session == self.session_id)
    }

    pub(super) fn same_issue(&self, other: &Self) -> bool {
        self.live.strong_count() != 0 && self.live.ptr_eq(&other.live)
    }

    #[cfg(test)]
    pub(super) fn unissued(flow: OriginalFlow) -> Self {
        Self {
            flow,
            session_id: String::new(),
            live: std::sync::Weak::new(),
            deadline: std::time::Instant::now(),
        }
    }
}

pub struct DirectReceiptLedger {
    session_id: String,
    capacity: usize,
    receipts: BTreeMap<[u8; 32], ReceiptRecord>,
}

impl DirectReceiptLedger {
    pub fn new(session_id: String, capacity: usize) -> Self {
        Self {
            session_id,
            capacity,
            receipts: BTreeMap::new(),
        }
    }

    pub fn issue(
        &mut self,
        flow: OriginalFlow,
        expires_at: u64,
    ) -> Result<RouteReceiptId, ReceiptError> {
        if self.receipts.values().any(|record| record.flow == flow) {
            return Err(ReceiptError::Duplicate);
        }
        if self
            .receipts
            .values()
            .any(|record| record.flow.tuple == flow.tuple)
        {
            return Err(ReceiptError::TupleInUse);
        }
        if self.receipts.len() >= self.capacity {
            return Err(ReceiptError::Full);
        }
        let mut bytes = [0; 32];
        for _ in 0..3 {
            getrandom::fill(&mut bytes).map_err(|_| ReceiptError::Entropy)?;
            if let std::collections::btree_map::Entry::Vacant(entry) = self.receipts.entry(bytes) {
                entry.insert(ReceiptRecord {
                    flow,
                    expires_at,
                    helper_connection_id: None,
                    #[cfg(all(windows, feature = "direct-route"))]
                    live: std::sync::Arc::new(()),
                });
                return Ok(RouteReceiptId(bytes));
            }
        }
        Err(ReceiptError::Entropy)
    }

    #[cfg(all(windows, feature = "direct-route"))]
    pub(super) fn issue_for_inspection(
        &mut self,
        flow: OriginalFlow,
        started: std::time::Instant,
        expires_at: u64,
    ) -> Result<(RouteReceiptId, InspectionReceipt), ReceiptError> {
        let deadline = started
            .checked_add(std::time::Duration::from_nanos(expires_at))
            .ok_or(ReceiptError::Expired)?;
        let id = self.issue(flow, expires_at)?;
        let record = &self.receipts[&id.0];
        Ok((
            id,
            InspectionReceipt {
                flow: record.flow.clone(),
                session_id: self.session_id.clone(),
                live: std::sync::Arc::downgrade(&record.live),
                deadline,
            },
        ))
    }

    pub fn consume(
        &mut self,
        id: RouteReceiptId,
        session_id: &str,
        tuple: DirectTuple,
        helper_connection_id: u64,
        now: u64,
    ) -> Result<&OriginalFlow, ReceiptError> {
        if session_id != self.session_id {
            return Err(ReceiptError::Mismatch);
        }
        let record = self.receipts.get(&id.0).ok_or(ReceiptError::Unknown)?;
        if record.flow.tuple != tuple {
            return Err(ReceiptError::Mismatch);
        }
        if record.expires_at < now {
            return Err(ReceiptError::Expired);
        }
        if record.helper_connection_id.is_some() {
            return Err(ReceiptError::Replayed);
        }
        if self
            .receipts
            .values()
            .any(|record| record.helper_connection_id == Some(helper_connection_id))
        {
            return Err(ReceiptError::HelperAlreadyBound);
        }
        let record = self.receipts.get_mut(&id.0).ok_or(ReceiptError::Unknown)?;
        record.helper_connection_id = Some(helper_connection_id);
        Ok(&record.flow)
    }

    pub fn retire(&mut self, id: RouteReceiptId) -> Result<OriginalFlow, ReceiptError> {
        self.receipts
            .remove(&id.0)
            .map(|record| record.flow)
            .ok_or(ReceiptError::Unknown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deep_capture::{StageTransition, StageTransitionKind};
    use fragcap_core::{ProcessEvent, Timestamp, WatcherReport};

    #[test]
    fn qpc_conversion_bounds_sample_error_and_age() {
        let anchor =
            QpcAnchor::from_bracket(1_000_000, 1_000_100, 1_700_000_000, 10_000_000).unwrap();
        assert_eq!(anchor.convert(1_010_050), Some((1_701_000_000, 105_000)));
        assert_eq!(anchor.convert(101_000_051), None);
        assert!(QpcAnchor::from_bracket(0, 100_000, 1_700_000_000, 10_000_000).is_none());
        assert!(QpcAnchor::from_bracket(100, 99, 1_700_000_000, 10_000_000).is_none());
    }

    fn tuple(port: u16) -> DirectTuple {
        DirectTuple {
            transport: Proto::Tcp,
            local: SocketAddr::from(([127, 0, 0, 1], port)),
            remote: SocketAddr::from(([127, 0, 0, 1], 23000)),
        }
    }

    fn evidence() -> CaptureProcessEvidence {
        CaptureProcessEvidence {
            events: vec![
                ProcessEvent::started(10, 1, "platform.exe", "", Timestamp::from_nanos(1000)),
                ProcessEvent::started(11, 10, "publisher.exe", "", Timestamp::from_nanos(1100)),
                ProcessEvent::started(12, 11, "client.exe", "", Timestamp::from_nanos(1200)),
                // The unrelated process deliberately shares the final client's
                // image name. Only causal managed ancestry may select it.
                ProcessEvent::started(13, 1, "client.exe", "", Timestamp::from_nanos(1210)),
            ],
            launch_pid: Some(10),
            launch_at: Some(Timestamp::from_nanos(1000)),
            stage_transitions: vec![StageTransition {
                kind: StageTransitionKind::Matched,
                pid: 12,
                role: "client".into(),
                stage: None,
                at: Timestamp::from_nanos(1220),
            }],
            watcher_report: Some(WatcherReport::default()),
            ..Default::default()
        }
    }

    fn event(pid: u32, port: u16) -> DirectSocketEvent {
        DirectSocketEvent {
            tuple: tuple(port),
            endpoint_id: 99,
            pid,
            at_qpc: 100,
            at_unix_ns: 1250,
            clock_error_ns: 1000,
            kind: SocketEventKind::Open,
        }
    }

    fn packet(port: u16) -> DirectPacketHead {
        DirectPacketHead {
            tuple: tuple(port),
            at_qpc: 101,
            at_unix_ns: 1300,
            clock_error_ns: 1,
            initial: true,
            packet_digest: Some([7; 32]),
        }
    }

    #[test]
    fn candidate_wait_uses_available_proof_before_expiry() {
        let mut buffer = CandidateBuffer::new(2, 128, 100_000_000).unwrap();
        buffer
            .enqueue(packet(40000), b"first".to_vec(), 7u32, 0)
            .ok()
            .expect("first candidate admitted");
        assert!(buffer
            .resolve(Some(&evidence()), &[], 50_000_000, 99)
            .is_empty());
        assert_eq!(buffer.len(), 1);
        let decisions = buffer.resolve(Some(&evidence()), &[event(12, 40000)], 100_000_000, 99);
        assert_eq!(decisions.len(), 1);
        let CandidateDecision::Selected {
            flow,
            packet: selected_packet,
            address,
            ..
        } = &decisions[0]
        else {
            panic!("available exact client proof must win at the deadline")
        };
        assert_eq!(flow.pid, 12);
        assert_eq!(selected_packet, b"first");
        assert_eq!(*address, 7);
        assert_eq!(buffer.len(), 0);

        buffer
            .enqueue(packet(40000), b"late".to_vec(), 8, 0)
            .ok()
            .expect("second candidate admitted");
        let decisions = buffer.resolve(Some(&evidence()), &[], 100_000_000, 99);
        assert!(matches!(
            &decisions[0],
            CandidateDecision::PassThrough {
                reason: "candidate-wait-expired",
                packet,
                address: 8,
                ..
            } if packet == b"late"
        ));
    }

    #[test]
    fn idle_candidate_deadlines_reinject_once_in_enqueue_order() {
        let mut buffer = CandidateBuffer::new(3, 128, 100).unwrap();
        assert!(buffer.enqueue(packet(40000), vec![1], 1u32, 0).is_ok());
        assert!(buffer.enqueue(packet(40001), vec![2], 2u32, 50).is_ok());
        assert!(buffer.expire_due(99).is_empty());
        let first = buffer.expire_due(100);
        assert!(matches!(
            &first[..],
            [CandidateDecision::PassThrough {
                reason: "candidate-wait-expired",
                packet,
                address: 1,
                ..
            }] if packet == &[1]
        ));
        assert_eq!(buffer.len(), 1);
        assert!(buffer.expire_due(149).is_empty());
        let second = buffer.expire_due(150);
        assert!(matches!(
            &second[..],
            [CandidateDecision::PassThrough {
                reason: "candidate-wait-expired",
                packet,
                address: 2,
                ..
            }] if packet == &[2]
        ));
        assert!(buffer.drain().is_empty());
    }

    #[test]
    fn new_candidate_only_checks_its_own_proof_and_preserves_older_deadline() {
        let mut buffer = CandidateBuffer::new(3, 128, 100).unwrap();
        assert!(buffer.enqueue(packet(40000), vec![1], 1u32, 0).is_ok());
        assert!(buffer.enqueue(packet(40001), vec![2], 2u32, 50).is_ok());
        assert!(buffer.resolve_newest(None, &[], 50, 99).is_empty());
        assert_eq!(buffer.len(), 2);
        let expired = buffer.expire_due(100);
        assert!(matches!(
            &expired[..],
            [CandidateDecision::PassThrough {
                packet,
                address: 1,
                ..
            }] if packet == &[1]
        ));
        assert_eq!(buffer.len(), 1);
        assert!(buffer.resolve_newest(None, &[], 149, 99).is_empty());
        assert_eq!(buffer.len(), 1);
        assert_eq!(buffer.expire_due(150).len(), 1);
    }

    #[test]
    fn unrelated_candidate_returns_original_packet_and_capacity_is_finite() {
        let mut buffer = CandidateBuffer::new(1, 8, 100_000_000).unwrap();
        buffer
            .enqueue(packet(40000), b"opaque".to_vec(), 1u32, 0)
            .ok()
            .expect("opaque candidate admitted");
        let overflow = buffer
            .enqueue(packet(40001), b"other".to_vec(), 2, 0)
            .expect_err("bounded candidate queue");
        assert_eq!(overflow.packet, b"other");
        assert_eq!(overflow.address, 2);
        let decisions = buffer.resolve(Some(&evidence()), &[event(13, 40000)], 100, 99);
        assert!(matches!(
            &decisions[0],
            CandidateDecision::PassThrough {
                reason: "owner-not-final-client",
                packet,
                address: 1,
                ..
            } if packet == b"opaque"
        ));
        buffer
            .enqueue(packet(40001), b"stop".to_vec(), 3, 100)
            .ok()
            .expect("stop candidate admitted");
        let drained = buffer.drain();
        assert!(matches!(
            &drained[0],
            CandidateDecision::PassThrough {
                reason: "route-stopped",
                packet,
                address: 3,
                ..
            } if packet == b"stop"
        ));
        assert_eq!(buffer.len(), 0);
    }

    #[test]
    fn repeated_udp_exclusions_require_one_unambiguous_socket_epoch() {
        use crate::deep_capture::{BypassDecisionOutcome, BypassPolicy};

        let mut open = event(12, 40000);
        open.tuple.transport = Proto::Udp;
        let rule = open.tuple.remote.to_string();
        let policy = BypassPolicy::parse(
            "127.0.0.1:8080".parse().unwrap(),
            std::slice::from_ref(&rule),
        )
        .unwrap();
        let mut buffer = CandidateBuffer::new(1, 128, 100).unwrap();
        let mut head = packet(40000);
        head.tuple = open.tuple;
        for ordinal in 1..=3 {
            let now = u64::from(ordinal) * 100;
            assert!(buffer.enqueue(head, vec![ordinal], (), now).is_ok());
            let decisions = buffer.resolve_newest(Some(&evidence()), &[open], now + 1, 99);
            let [CandidateDecision::Selected { flow, packet, .. }] = decisions.as_slice() else {
                panic!("datagram {ordinal} must retain exact client ownership");
            };
            assert_eq!(packet.as_slice(), [ordinal]);
            assert_eq!((flow.pid, flow.endpoint_id), (open.pid, open.endpoint_id));
            let decision = policy.decide_socket(flow.tuple.remote);
            assert_eq!(decision.outcome, BypassDecisionOutcome::Bypassed);
            assert_eq!(decision.matching_rule.as_ref(), Some(&rule));
            head.at_qpc += 2;
            head.at_unix_ns += 100;
        }

        // A second OPEN overlaps even when the PID and endpoint ID are reused.
        let overlap = DirectSocketEvent {
            at_qpc: head.at_qpc - 1,
            at_unix_ns: head.at_unix_ns - 50,
            ..open
        };
        assert!(buffer.enqueue(head, vec![4], (), 400).is_ok());
        let decisions = buffer.resolve_newest(Some(&evidence()), &[open, overlap], 401, 99);
        assert!(matches!(
            decisions.as_slice(),
            [CandidateDecision::PassThrough {
                reason: "competing-socket-events",
                packet,
                ..
            }] if packet.as_slice() == [4]
        ));
    }

    #[test]
    fn udp_burst_leaves_candidate_space_for_a_target_tcp_syn() {
        let mut buffer = CandidateBuffer::new(64, 4096, 100).unwrap();
        for offset in 0..7 {
            let mut udp = packet(40000 + offset);
            udp.tuple.transport = Proto::Udp;
            for _ in 0..MAX_PENDING_UDP_PER_TUPLE {
                assert!(buffer.enqueue(udp, vec![1; 16], 1u32, 0).is_ok());
            }
        }
        assert_eq!(buffer.len(), 56);
        let mut extra_udp = packet(45000);
        extra_udp.tuple.transport = Proto::Udp;
        let overflow = buffer.enqueue(extra_udp, vec![2; 16], 2, 0).unwrap_err();
        assert_eq!(overflow.packet, vec![2; 16]);
        assert_eq!(overflow.address, 2);
        assert_eq!(buffer.len(), 56);

        assert!(buffer.enqueue(packet(50000), vec![3; 16], 3, 0).is_ok());
        let selected = buffer.resolve_newest(Some(&evidence()), &[event(12, 50000)], 1, 99);
        assert!(matches!(
            &selected[..],
            [CandidateDecision::Selected { packet, address: 3, .. }] if packet == &vec![3; 16]
        ));
        let expired = buffer.expire_due(100);
        assert_eq!(expired.len(), 56);
        assert!(expired.iter().all(|decision| matches!(
            decision,
            CandidateDecision::PassThrough {
                reason: "candidate-wait-expired",
                ..
            }
        )));
        assert_eq!(buffer.len(), 0);
        assert_eq!(buffer.held_bytes, 0);
        assert_eq!(buffer.held_udp_packets, 0);
        assert_eq!(buffer.held_udp_bytes, 0);
        assert!(buffer.held_udp_by_tuple.is_empty());
    }

    #[test]
    fn repeated_udp_tuple_is_bounded_and_reopens_after_expiry() {
        let mut buffer = CandidateBuffer::new(64, 4096, 100).unwrap();
        let mut udp = packet(40000);
        udp.tuple.transport = Proto::Udp;
        for _ in 0..MAX_PENDING_UDP_PER_TUPLE {
            assert!(buffer.enqueue(udp, vec![4; 16], 1u32, 0).is_ok());
        }
        let rejected = buffer.enqueue(udp, vec![5; 16], 2, 0).unwrap_err();
        assert_eq!(rejected.packet, vec![5; 16]);
        assert_eq!(rejected.address, 2);
        assert_eq!(buffer.expire_due(100).len(), MAX_PENDING_UDP_PER_TUPLE);
        assert!(buffer.enqueue(udp, vec![6; 16], 3, 101).is_ok());
        assert_eq!(buffer.drain().len(), 1);
        assert_eq!(buffer.held_bytes, 0);
        assert_eq!(buffer.held_udp_packets, 0);
        assert!(buffer.held_udp_by_tuple.is_empty());
    }

    #[test]
    fn udp_byte_reserve_returns_exact_rejected_packet_and_conserves_bounds() {
        let mut buffer = CandidateBuffer::new(64, 1024, 100).unwrap();
        for offset in 0..7 {
            let mut udp = packet(40000 + offset);
            udp.tuple.transport = Proto::Udp;
            assert!(buffer.enqueue(udp, vec![7; 128], offset, 0).is_ok());
        }
        let mut extra_udp = packet(45000);
        extra_udp.tuple.transport = Proto::Udp;
        let rejected = buffer.enqueue(extra_udp, vec![8; 128], 8, 0).unwrap_err();
        assert_eq!(rejected.packet, vec![8; 128]);
        assert_eq!(rejected.address, 8);
        assert_eq!(buffer.held_bytes, 7 * 128);
        assert_eq!(buffer.held_udp_bytes, 7 * 128);
        assert!(buffer.enqueue(packet(50000), vec![9; 64], 9, 0).is_ok());
        let returned = buffer.drain();
        assert_eq!(returned.len(), 8);
        assert_eq!(
            returned
                .iter()
                .map(|decision| match decision {
                    CandidateDecision::PassThrough { packet, .. } => packet.len(),
                    CandidateDecision::Selected { .. } => panic!("drain passes original packets"),
                })
                .sum::<usize>(),
            7 * 128 + 64
        );
        assert_eq!(buffer.held_bytes, 0);
        assert_eq!(buffer.held_udp_packets, 0);
        assert_eq!(buffer.held_udp_bytes, 0);
        assert!(buffer.held_udp_by_tuple.is_empty());
    }

    #[test]
    fn direct_root_selection_carries_target_role() {
        let mut direct = evidence();
        direct.launch_pid = Some(12);
        direct.shutdown_scope = vec![std::path::PathBuf::from("client.exe")];
        direct.stage_transitions[0].role = "target".into();
        assert!(matches!(
            select_direct_flow(&direct, &[event(12, 40000)], packet(40000)),
            DirectAdmission::Selected(OriginalFlow { process_role, .. }) if process_role == "target"
        ));
    }

    #[test]
    fn proven_helper_packet_passes_without_process_evidence_or_wait() {
        let mut buffer = CandidateBuffer::new(1, 128, 100_000_000).unwrap();
        buffer
            .enqueue(packet(40000), b"opaque".to_vec(), 7u32, 0)
            .ok()
            .expect("helper candidate admitted");
        let decisions = buffer.resolve(None, &[event(99, 40000)], 1_000_000, 99);
        assert!(matches!(
            &decisions[0],
            CandidateDecision::PassThrough {
                reason: "helper-self-excluded",
                packet,
                address: 7,
                ..
            } if packet == b"opaque"
        ));
        assert_eq!(buffer.len(), 0);

        let mut buffer = CandidateBuffer::new(1, 128, 100_000_000).unwrap();
        buffer
            .enqueue(packet(40000), b"unknown".to_vec(), 8u32, 0)
            .ok()
            .expect("unknown candidate admitted");
        let mut future = event(99, 40000);
        future.at_qpc = 102;
        assert!(buffer.resolve(None, &[future], 1_000_000, 99).is_empty());
        assert_eq!(buffer.len(), 1);
    }

    #[test]
    fn final_client_requires_exact_generation_and_initial_packet() {
        let exact = select_direct_flow(&evidence(), &[event(12, 40000)], packet(40000));
        let DirectAdmission::Selected(flow) = exact else {
            panic!("expected selected flow")
        };
        assert_eq!(flow.pid, 12);
        assert_eq!(flow.endpoint_id, 99);
        assert_eq!(flow.tuple, tuple(40000));
        assert!(matches!(
            select_direct_flow(&evidence(), &[event(13, 40000)], packet(40000)),
            DirectAdmission::Bypassed("owner-not-final-client")
        ));
        assert!(matches!(
            select_direct_flow(
                &evidence(),
                &[event(12, 40000)],
                DirectPacketHead {
                    initial: false,
                    ..packet(40000)
                }
            ),
            DirectAdmission::Bypassed("initial-packet-missed")
        ));
    }

    #[cfg(windows)]
    #[test]
    fn exact_managed_direct_root_receipt_selects_before_etw_arrives() {
        let identity = crate::managed_shutdown::ProcessIdentity::current().unwrap();
        let created = i64::try_from(identity.created_unix_nanos()).unwrap();
        let now = created + 1_000_000;
        let proof = CaptureProcessEvidence {
            launch_pid: Some(identity.pid),
            launch_earliest_at: Some(Timestamp::from_nanos(created - 1_000_000)),
            launch_at: Some(Timestamp::from_nanos(now)),
            launch_identity: Some(identity.clone()),
            shutdown_scope: vec![identity.path.clone()],
            watcher_report: Some(WatcherReport::default()),
            ..Default::default()
        };
        let mut socket = event(identity.pid, 40000);
        socket.at_unix_ns = now;
        let mut first = packet(40000);
        first.at_unix_ns = now + 1_000_000;
        assert!(matches!(
            select_direct_flow(&proof, &[socket], first),
            DirectAdmission::Selected(_)
        ));
        socket.pid = identity.pid.wrapping_add(1);
        assert!(matches!(
            select_direct_flow(&proof, &[socket], first),
            DirectAdmission::Bypassed("owner-not-final-client")
        ));
        let mut alternate = proof.clone();
        alternate.direct_alternate_used = true;
        alternate
            .shutdown_scope
            .insert(0, identity.path.with_file_name("Steam.exe"));
        socket.pid = identity.pid;
        assert!(matches!(
            select_direct_flow(&alternate, &[socket], first),
            DirectAdmission::Selected(_)
        ));
    }

    #[test]
    fn same_destination_unrelated_and_raced_events_never_select() {
        assert!(matches!(
            select_direct_flow(&evidence(), &[event(12, 40000)], packet(40001)),
            DirectAdmission::Unavailable("socket-event-missing")
        ));
        let mut late = event(12, 40000);
        late.at_qpc = 102;
        assert!(matches!(
            select_direct_flow(&evidence(), &[late], packet(40000)),
            DirectAdmission::Bypassed("first-packet-before-owner-event")
        ));
        assert!(matches!(
            select_direct_flow(
                &evidence(),
                &[event(12, 40000), event(13, 40000)],
                packet(40000)
            ),
            DirectAdmission::Ambiguous("competing-socket-events")
        ));
    }

    #[test]
    fn closed_endpoint_cannot_own_reused_tuple() {
        let old = event(13, 40000);
        let mut close = old;
        close.kind = SocketEventKind::Close;
        close.at_qpc = 100;
        let mut fresh = event(12, 40000);
        fresh.endpoint_id = 100;
        fresh.at_qpc = 101;
        let mut first = packet(40000);
        first.at_qpc = 102;
        assert!(matches!(
            select_direct_flow(&evidence(), &[old, close, fresh], first),
            DirectAdmission::Selected(OriginalFlow {
                endpoint_id: 100,
                pid: 12,
                process_role,
                ..
            }) if process_role == "client"
        ));
        assert!(matches!(
            select_direct_flow(&evidence(), &[old, close], first),
            DirectAdmission::Bypassed("first-packet-before-owner-event")
        ));
    }

    #[test]
    fn reused_pid_and_uncertain_packet_clock_never_select() {
        let mut reused = evidence();
        reused.events.push(ProcessEvent::Exited {
            pid: 12,
            at: Timestamp::from_nanos(1270),
        });
        reused.events.push(ProcessEvent::started(
            12,
            1,
            "unrelated.exe",
            "",
            Timestamp::from_nanos(1280),
        ));
        assert!(matches!(
            select_direct_flow(&reused, &[event(12, 40000)], packet(40000)),
            DirectAdmission::Unavailable("process-generation-unproven")
        ));
        let uncertain = DirectPacketHead {
            clock_error_ns: MAX_CLOCK_ERROR_NS + 1,
            ..packet(40000)
        };
        assert!(matches!(
            select_direct_flow(&evidence(), &[event(12, 40000)], uncertain),
            DirectAdmission::Unavailable("socket-clock-uncertain")
        ));
    }

    #[test]
    fn receipt_is_session_and_tuple_bound_and_one_use() {
        let DirectAdmission::Selected(flow) =
            select_direct_flow(&evidence(), &[event(12, 40000)], packet(40000))
        else {
            panic!("expected selected flow")
        };
        let mut ledger = DirectReceiptLedger::new("session-a".into(), 2);
        let id = ledger.issue(flow.clone(), 500).unwrap();
        assert_eq!(
            ledger.issue(flow.clone(), 500),
            Err(ReceiptError::Duplicate)
        );
        assert!(matches!(
            ledger.consume(id, "session-b", flow.tuple, 3, 100),
            Err(ReceiptError::Mismatch)
        ));
        assert!(matches!(
            ledger.consume(id, "session-a", tuple(40001), 3, 100),
            Err(ReceiptError::Mismatch)
        ));
        assert_eq!(
            ledger.consume(id, "session-a", flow.tuple, 3, 100),
            Ok(&flow)
        );
        assert!(matches!(
            ledger.consume(id, "session-a", flow.tuple, 4, 101),
            Err(ReceiptError::Replayed)
        ));
    }

    #[test]
    fn receipts_cannot_bind_competing_generations_or_one_helper_twice() {
        let DirectAdmission::Selected(flow) =
            select_direct_flow(&evidence(), &[event(12, 40000)], packet(40000))
        else {
            panic!("expected selected flow")
        };
        let mut ledger = DirectReceiptLedger::new("session-a".into(), 3);
        let first = ledger.issue(flow.clone(), 500).unwrap();
        let mut reused = flow.clone();
        reused.endpoint_id += 1;
        reused.process_instance_id.push_str("-reused");
        assert_eq!(
            ledger.issue(reused.clone(), 500),
            Err(ReceiptError::TupleInUse)
        );
        let second_flow = OriginalFlow {
            tuple: tuple(40001),
            ..flow.clone()
        };
        let second = ledger.issue(second_flow.clone(), 500).unwrap();
        assert_eq!(
            ledger.consume(first, "session-a", flow.tuple, 7, 100),
            Ok(&flow)
        );
        assert!(matches!(
            ledger.consume(second, "session-a", second_flow.tuple, 7, 100),
            Err(ReceiptError::HelperAlreadyBound)
        ));
        ledger.retire(first).unwrap();
        assert!(ledger.issue(reused, 500).is_ok());
    }

    #[test]
    fn every_received_packet_has_one_exclusive_terminal_disposition() {
        let mut counts = DirectPacketAccounting::default();
        for _ in 0..3 {
            counts.receive().unwrap();
        }
        assert_eq!(counts.release(), Err(AccountingError::UnfinishedPackets));
        counts.finish(PacketDisposition::Reinjected).unwrap();
        counts.finish(PacketDisposition::Consumed).unwrap();
        counts.finish(PacketDisposition::Lost).unwrap();
        assert_eq!(
            counts.finish(PacketDisposition::Lost),
            Err(AccountingError::NoPacketInFlight)
        );
        assert_eq!(counts.release(), Ok(()));
        assert_eq!(
            counts.received,
            counts.reinjected + counts.consumed + counts.lost
        );
        counts.receive().unwrap();
        counts.receive().unwrap();
        assert_eq!(counts.lose_unfinished(), Ok(2));
        assert_eq!(counts.lost, 3);
        assert_eq!(counts.release(), Ok(()));
    }

    #[test]
    fn versioned_driver_free_oracle_has_no_skipped_outcomes() {
        let oracle: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../integration/direct-route-matrix-v1.json"
        ))
        .unwrap();
        assert_eq!(oracle["schema_version"], 1);
        let rows = oracle["required_rows"].as_array().unwrap();
        let mut seen = std::collections::BTreeSet::new();
        let mut checked = 0;
        for row in rows {
            let id = row["id"].as_str().unwrap();
            assert!(seen.insert(id), "duplicate direct route row: {id}");
            if row["tier"] != "driver-free" {
                continue;
            }
            checked += 1;
            let result = match id {
                "exact-chain-tcp" => {
                    select_direct_flow(&evidence(), &[event(12, 40000)], packet(40000))
                }
                "unrelated-same-destination" => {
                    select_direct_flow(&evidence(), &[event(13, 40000)], packet(40000))
                }
                "launcher-proxy-coexistence" => {
                    select_direct_flow(&evidence(), &[event(10, 40000)], packet(40000))
                }
                "pid-reuse" => {
                    let mut reused = evidence();
                    reused.events.push(ProcessEvent::Exited {
                        pid: 12,
                        at: Timestamp::from_nanos(1270),
                    });
                    reused.events.push(ProcessEvent::started(
                        12,
                        1,
                        "unrelated.exe",
                        "",
                        Timestamp::from_nanos(1280),
                    ));
                    select_direct_flow(&reused, &[event(12, 40000)], packet(40000))
                }
                "port-reuse" => {
                    let mut competing = event(13, 40000);
                    competing.endpoint_id = 100;
                    select_direct_flow(&evidence(), &[event(12, 40000), competing], packet(40000))
                }
                "late-event" => {
                    let mut late = event(12, 40000);
                    late.at_qpc = 102;
                    select_direct_flow(&evidence(), &[late], packet(40000))
                }
                "missing-event" => select_direct_flow(&evidence(), &[], packet(40000)),
                "uncertain-clock" => select_direct_flow(
                    &evidence(),
                    &[event(12, 40000)],
                    DirectPacketHead {
                        clock_error_ns: MAX_CLOCK_ERROR_NS + 1,
                        ..packet(40000)
                    },
                ),
                "receipt-replay" => {
                    let DirectAdmission::Selected(flow) =
                        select_direct_flow(&evidence(), &[event(12, 40000)], packet(40000))
                    else {
                        panic!("oracle setup must select")
                    };
                    let mut ledger = DirectReceiptLedger::new("oracle-session".into(), 1);
                    let receipt = ledger.issue(flow.clone(), 500).unwrap();
                    ledger
                        .consume(receipt, "oracle-session", flow.tuple, 7, 100)
                        .unwrap();
                    assert_eq!(
                        ledger.consume(receipt, "oracle-session", flow.tuple, 8, 101),
                        Err(ReceiptError::Replayed)
                    );
                    continue_if_expected(row, "replayed", id);
                    continue;
                }
                "queue-saturation" => {
                    let mut counts = DirectPacketAccounting::default();
                    counts.receive().unwrap();
                    counts.finish(PacketDisposition::Lost).unwrap();
                    counts.release().unwrap();
                    assert_eq!(counts.lost, 1);
                    continue_if_expected(row, "lost-accounted", id);
                    continue;
                }
                _ => panic!("unhandled driver-free direct route row: {id}"),
            };
            let actual = match result {
                DirectAdmission::Selected(_) => "selected",
                DirectAdmission::Bypassed(_) => "bypassed",
                DirectAdmission::Ambiguous(_) => "ambiguous",
                DirectAdmission::Unavailable(_) => "unavailable",
            };
            continue_if_expected(row, actual, id);
        }
        assert_eq!(checked, 10);
        assert_eq!(seen.len(), rows.len());
    }

    fn continue_if_expected(row: &serde_json::Value, actual: &str, id: &str) {
        assert_eq!(
            row["expected"].as_str().unwrap(),
            actual,
            "direct route row: {id}"
        );
    }
}
