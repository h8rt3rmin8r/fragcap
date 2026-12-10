// SPDX-License-Identifier: Apache-2.0

//! Bounded TCP connection-origin attribution for an observed opening SYN.
//! A socket table may replace the opener with PID 0 while TCP closes. Carrying
//! the proved opener across that one observed connection is distinct from
//! claiming a fresh live socket-table answer for every closing frame.

use std::collections::HashMap;
use std::net::SocketAddr;

use crate::attribution::{Attribution, Fidelity};
use crate::flow::{FlowKey, Proto};
use crate::packet::{CapturedPacket, Timestamp};
use crate::parse::raw_transport_head;

const MAX_CONNECTIONS: usize = 8_192;
const IDLE_NANOS: i64 = 30_000_000_000;
// A peer may keep a half-close open beyond the initial FIN exchange.
const CLOSE_NANOS: i64 = IDLE_NANOS;

struct Epoch {
    syn_at: Timestamp,
    syn_sequence: u32,
    next_source_sequence: u32,
    last_source_ack: Option<u32>,
    last_peer_ack: Option<u32>,
    last_source_payload: Option<(u32, usize, [u8; 32])>,
    first_source_payload_at: Option<Timestamp>,
    last_source_fin: Option<u32>,
    source_fin_end: Option<u32>,
    peer_fin_end: Option<u32>,
    last_at: Timestamp,
    source: SocketAddr,
    owner: Option<Attribution>,
    owner_at: Option<Timestamp>,
    previous_socket_created_at: Option<Timestamp>,
    first_fin_at: Option<Timestamp>,
    closed_at: Option<Timestamp>,
    order: u64,
}

#[derive(Default)]
pub(super) struct TcpOwnerChain {
    entries: HashMap<FlowKey, Epoch>,
    next_order: u64,
}

impl TcpOwnerChain {
    /// Return true only when a packet without an owner gained one. The caller
    /// reconciles that late answer with acquisition-side attribution counters.
    pub(super) fn observe(&mut self, packet: &mut CapturedPacket) -> bool {
        let Some(flow) = packet.flow.filter(|key| key.proto == Proto::Tcp) else {
            return false;
        };
        let originally_unknown = packet.attribution.is_none();
        if flow.local.ip().is_loopback() && flow.remote.ip().is_loopback() {
            if let Some(sender) = packet
                .tcp_wire_sender
                .as_ref()
                .or(packet.tcp_sender.as_ref())
            {
                packet.attribution = Some(sender.clone());
            } else if packet
                .attribution
                .as_ref()
                .is_some_and(|owner| owner.fidelity != Fidelity::DirectRoute)
            {
                // The canonical loopback conversation can name the receiver.
                // Only wire-oriented sender proof may label this packet.
                packet.attribution = None;
            }
        }
        let Some(flags) = packet.tcp_flags else {
            return false;
        };
        let Some(bytes) = packet
            .network_offset
            .and_then(|offset| packet.data.get(offset..))
        else {
            return false;
        };
        if packet.is_truncated() || !complete_unfragmented_ip(bytes) {
            return false;
        }
        let Ok(head) = raw_transport_head(bytes) else {
            return false;
        };
        if head.transport != Proto::Tcp
            || head.tcp_flags != Some(flags)
            || !((head.source == flow.local && head.destination == flow.remote)
                || (head.source == flow.remote && head.destination == flow.local))
        {
            return false;
        }
        let Some(sequence) = bytes
            .get(head.transport_offset + 4..head.transport_offset + 8)
            .and_then(|raw| <[u8; 4]>::try_from(raw).ok())
            .map(u32::from_be_bytes)
        else {
            return false;
        };
        let tcp = &bytes[head.transport_offset..head.transport_offset + head.transport_len];
        let header_len = usize::from(tcp[12] >> 4) * 4;
        if flags & 0x02 != 0 && flags & 0x10 == 0 && tcp.len() > header_len {
            // TCP Fast Open consumes sequence space in the initial SYN. This
            // chain deliberately leaves such traffic to independent evidence.
            self.entries.remove(&flow);
            return false;
        }

        // An identical initial sequence alone does not prove a retransmission:
        // a reused tuple could choose the same ISN. Keep the epoch only when
        // the exact live sender socket proves it existed at the original SYN
        // and is newer than any preceding epoch. The first SYN need not have
        // resolved an owner for this later proof to be valid. A deferred SYN
        // captured before the first payload also cannot reset a newer epoch.
        if flags & 0x02 != 0
            && flags & 0x10 == 0
            && self.entries.get(&flow).is_none_or(|entry| {
                packet.ts > entry.syn_at
                    && (!(head.source == entry.source
                        && sequence == entry.syn_sequence
                        && ((entry.next_source_sequence == entry.syn_sequence.wrapping_add(1)
                            && entry.last_source_ack.is_none())
                            || (entry.first_fin_at.is_none()
                                && entry.closed_at.is_none()
                                && entry
                                    .first_source_payload_at
                                    .is_some_and(|first| packet.ts < first)))
                        && packet.tcp_sender.as_ref().is_some_and(|sender| {
                            sender.pid != 0
                                && sender.fidelity == Fidelity::Live
                                && sender.socket_created_at.is_some_and(|created| {
                                    created <= entry.syn_at
                                        && entry
                                            .previous_socket_created_at
                                            .is_none_or(|previous| created > previous)
                                })
                                && entry.owner.as_ref().is_none_or(|prior| {
                                    sender.pid == prior.pid
                                        && sender.socket_created_at == prior.socket_created_at
                                })
                        }))
                        || entry.first_fin_at.is_some_and(|fin| packet.ts > fin)
                        || entry.closed_at.is_some()
                        || packet.ts.nanos_since(entry.last_at) > IDLE_NANOS
                        || entry
                            .first_fin_at
                            .is_some_and(|fin| packet.ts.nanos_since(fin) > CLOSE_NANOS))
            })
        {
            // A fresh SYN on a reused tuple must not accept an unchanged
            // socket-table snapshot as proof of the new connection.
            let previous_socket_created_at = self.entries.get(&flow).map(|entry| {
                let prior_owner_creation = entry
                    .owner
                    .as_ref()
                    .and_then(|owner| owner.socket_created_at)
                    .or(entry.previous_socket_created_at);
                prior_owner_creation.map_or(entry.syn_at, |created| created.max(entry.syn_at))
            });
            if !self.entries.contains_key(&flow) && self.entries.len() == MAX_CONNECTIONS {
                if let Some(oldest) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, entry)| entry.order)
                    .map(|(key, _)| *key)
                {
                    self.entries.remove(&oldest);
                }
            }
            self.next_order = self.next_order.wrapping_add(1);
            self.entries.insert(
                flow,
                Epoch {
                    syn_at: packet.ts,
                    syn_sequence: sequence,
                    next_source_sequence: sequence.wrapping_add(1),
                    last_source_ack: None,
                    last_peer_ack: None,
                    last_source_payload: None,
                    first_source_payload_at: None,
                    last_source_fin: None,
                    source_fin_end: None,
                    peer_fin_end: None,
                    last_at: packet.ts,
                    source: head.source,
                    owner: None,
                    owner_at: None,
                    previous_socket_created_at,
                    first_fin_at: None,
                    closed_at: None,
                    order: self.next_order,
                },
            );
        }

        let Some(epoch) = self.entries.get_mut(&flow) else {
            return false; // No observed opening: no inherited owner.
        };
        let since_syn = packet.ts.nanos_since(epoch.syn_at);
        let since_last = packet.ts.nanos_since(epoch.last_at);
        let after_fin = epoch
            .first_fin_at
            .map(|at| packet.ts.nanos_since(at) > CLOSE_NANOS)
            .unwrap_or(false);
        if since_syn < 0 || since_last > IDLE_NANOS || after_fin {
            if since_last > IDLE_NANOS || after_fin {
                self.entries.remove(&flow);
            }
            return false;
        }
        let earlier_pure_ack = earlier_handshake_ack(
            epoch,
            packet.ts,
            head.source,
            flags,
            sequence,
            tcp,
            header_len,
        );
        if epoch.closed_at.is_some() {
            // Keep a bounded terminal record so a reused tuple cannot turn
            // the previous socket-table row into proof for a new SYN.
            // A captured handshake ACK can arrive from the deferred output
            // lane after close. It may use this old origin, without reopening
            // or changing the terminal epoch.
            if earlier_pure_ack {
                if let Some(origin) = epoch.owner.as_ref() {
                    let conflicting_sender = packet
                        .tcp_wire_sender
                        .as_ref()
                        .or(packet.tcp_sender.as_ref())
                        .is_some_and(|sender| {
                            sender.pid != origin.pid
                                || sender.socket_created_at != origin.socket_created_at
                        });
                    let conflicting_owner = packet.attribution.as_ref().is_some_and(|current| {
                        current.fidelity != Fidelity::DirectRoute
                            && (current.pid != origin.pid
                                || current.socket_created_at != origin.socket_created_at)
                    });
                    if !conflicting_sender && !conflicting_owner {
                        if packet.attribution.is_none() {
                            let mut inherited = origin.clone();
                            inherited.fidelity = Fidelity::ConnectionOrigin;
                            packet.attribution = Some(inherited);
                        }
                        return originally_unknown && packet.attribution.is_some();
                    }
                }
            }
            clear_stale_origin(packet, epoch.owner.as_ref());
            return false;
        }
        if head.source == epoch.source {
            // A socket-table refresh can still report the previous connection
            // after this new SYN. Do not let that stale canonical answer pass
            // the target gate while the new connection has no owner proof.
            if packet.attribution.as_ref().is_some_and(|owner| {
                owner.fidelity != Fidelity::DirectRoute
                    && epoch.previous_socket_created_at.is_some_and(|previous| {
                        owner
                            .socket_created_at
                            .is_none_or(|created| created <= previous)
                    })
            }) {
                packet.attribution = None;
            }
            if packet
                .tcp_wire_sender
                .as_ref()
                .or(packet.tcp_sender.as_ref())
                .is_some_and(|sender| {
                    epoch.owner.as_ref().is_some_and(|prior| {
                        sender.pid != prior.pid
                            || sender.socket_created_at != prior.socket_created_at
                    })
                })
            {
                if packet
                    .attribution
                    .as_ref()
                    .is_some_and(|owner| owner.fidelity == Fidelity::DirectRoute)
                {
                    self.entries.remove(&flow);
                    return false;
                }
                packet.attribution = packet
                    .tcp_wire_sender
                    .clone()
                    .or_else(|| packet.tcp_sender.clone());
                self.entries.remove(&flow);
                return originally_unknown;
            }
            let payload = &tcp[header_len..];
            let repeated_syn =
                flags & 0x02 != 0 && flags & 0x10 == 0 && sequence == epoch.syn_sequence;
            let repeated_payload = epoch.last_source_payload.as_ref().is_some_and(
                |(prior_sequence, prior_len, prior_hash)| {
                    sequence == *prior_sequence
                        && payload.len() == *prior_len
                        && blake3::hash(payload).as_bytes() == prior_hash
                },
            );
            let repeated_fin = flags & 0x01 != 0 && epoch.last_source_fin == Some(sequence);
            let in_sequence = sequence == epoch.next_source_sequence;
            // The bounded output lane can deliver a proved later data packet
            // before an earlier, owner-unresolved handshake ACK. Its capture
            // timestamp and exact pre-payload sequence boundary place that
            // pure ACK inside this epoch. It cannot advance epoch state.
            // A missed new SYN on a reused tuple normally begins at an
            // unrelated sequence. Never carry its old process label across a
            // gap. Legitimate out-of-order packets remain unknown without
            // destroying the epoch; later continuous packets can still pass.
            if !repeated_syn
                && !repeated_payload
                && !repeated_fin
                && !in_sequence
                && !earlier_pure_ack
            {
                clear_stale_origin(packet, epoch.owner.as_ref());
                return false;
            }
            if flags & 0x10 != 0 {
                let acknowledgment = u32::from_be_bytes(tcp[8..12].try_into().expect("TCP ACK"));
                let regressed = epoch
                    .last_source_ack
                    .is_some_and(|prior| acknowledgment.wrapping_sub(prior) >= 0x8000_0000);
                if regressed && !repeated_payload && !repeated_fin && !earlier_pure_ack {
                    clear_stale_origin(packet, epoch.owner.as_ref());
                    return false;
                }
                if !regressed && !earlier_pure_ack {
                    epoch.last_source_ack = Some(acknowledgment);
                }
            }
            if in_sequence && !repeated_syn {
                epoch.next_source_sequence = epoch
                    .next_source_sequence
                    .wrapping_add(payload.len() as u32)
                    .wrapping_add(u32::from(flags & 0x01 != 0));
                if !payload.is_empty() {
                    if epoch.first_source_payload_at.is_none() {
                        epoch.first_source_payload_at = Some(packet.ts);
                    }
                    epoch.last_source_payload =
                        Some((sequence, payload.len(), *blake3::hash(payload).as_bytes()));
                }
                if flags & 0x01 != 0 {
                    epoch.last_source_fin = Some(sequence);
                    epoch.source_fin_end = Some(epoch.next_source_sequence);
                }
            }
            let sender = packet.tcp_sender.as_ref().filter(|owner| {
                owner.pid != 0
                    && owner.fidelity == Fidelity::Live
                    && owner.socket_created_at.is_some_and(|created| {
                        created <= epoch.syn_at
                            && epoch
                                .previous_socket_created_at
                                .is_none_or(|previous| created > previous)
                    })
            });
            if let Some(sender) = sender {
                let disagrees = epoch.owner.as_ref().is_some_and(|prior| {
                    prior.pid != sender.pid || prior.socket_created_at != sender.socket_created_at
                });
                if disagrees {
                    self.entries.remove(&flow);
                    return false;
                }
                if epoch.owner.is_none() {
                    epoch.owner = Some(sender.clone());
                    epoch.owner_at = Some(packet.ts);
                }
                if packet.attribution.as_ref() != Some(sender) {
                    packet.attribution = Some(sender.clone());
                }
            } else if let Some(origin) = epoch.owner.as_ref() {
                if !head.source.ip().is_loopback()
                    && packet.attribution.as_ref().is_some_and(|current| {
                        current.pid != origin.pid
                            || current
                                .socket_created_at
                                .is_some_and(|created| Some(created) != origin.socket_created_at)
                    })
                {
                    // A positive non-loopback owner contradicts the carried
                    // origin. Retire it instead of overwriting the new fact.
                    self.entries.remove(&flow);
                    return false;
                }
                if epoch.owner_at.is_some_and(|at| packet.ts >= at)
                    && packet
                        .attribution
                        .as_ref()
                        .is_none_or(|current| current.fidelity != Fidelity::DirectRoute)
                {
                    let mut inherited = origin.clone();
                    inherited.fidelity = Fidelity::ConnectionOrigin;
                    packet.attribution = Some(inherited);
                }
            }
        } else {
            // The peer's frames are never stamped with the opener's owner.
            // Their ACK and FIN still establish when both directions closed.
            if flags & 0x10 != 0 {
                let acknowledgment = u32::from_be_bytes(tcp[8..12].try_into().expect("TCP ACK"));
                if epoch
                    .last_peer_ack
                    .is_none_or(|prior| acknowledgment.wrapping_sub(prior) < 0x8000_0000)
                {
                    epoch.last_peer_ack = Some(acknowledgment);
                }
            }
            if flags & 0x01 != 0 {
                epoch.peer_fin_end =
                    Some(sequence.wrapping_add((tcp.len() - header_len) as u32 + 1));
            }
        }
        if packet.ts > epoch.last_at {
            epoch.last_at = packet.ts;
        }
        if flags & 0x01 != 0 && epoch.first_fin_at.is_none() {
            epoch.first_fin_at = Some(packet.ts);
        }
        let fully_closed = epoch.source_fin_end.is_some_and(|end| {
            epoch
                .last_peer_ack
                .is_some_and(|ack| ack.wrapping_sub(end) < 0x8000_0000)
        }) && epoch.peer_fin_end.is_some_and(|end| {
            epoch
                .last_source_ack
                .is_some_and(|ack| ack.wrapping_sub(end) < 0x8000_0000)
        });
        if flags & 0x04 != 0 || fully_closed {
            // Revoke inheritance now, but keep the previous generation's
            // creation instant for a later SYN on this same tuple.
            epoch.closed_at = Some(packet.ts);
        }
        originally_unknown && packet.attribution.is_some()
    }
}

fn earlier_handshake_ack(
    epoch: &Epoch,
    at: Timestamp,
    source: SocketAddr,
    flags: u8,
    sequence: u32,
    tcp: &[u8],
    header_len: usize,
) -> bool {
    // The first post-SYN ACK uses exactly the next sequence number. Accept
    // only its known boundary before the first observed source payload; an
    // arbitrary byte within a later payload is not a sender boundary.
    if source != epoch.source
        || flags != 0x10
        || tcp.len() != header_len
        || sequence != epoch.syn_sequence.wrapping_add(1)
        || at <= epoch.syn_at
        || epoch
            .first_source_payload_at
            .is_none_or(|first| at >= first)
        || epoch.owner_at.is_none_or(|proved| at < proved)
    {
        return false;
    }
    let acknowledgment = u32::from_be_bytes(tcp[8..12].try_into().expect("TCP ACK"));
    epoch.last_source_ack.is_some_and(|prior| {
        acknowledgment == prior || acknowledgment.wrapping_sub(prior) > 0x8000_0000
    })
}

fn clear_stale_origin(packet: &mut CapturedPacket, origin: Option<&Attribution>) {
    if packet.attribution.as_ref().is_some_and(|current| {
        origin.is_some_and(|prior| {
            current.fidelity != Fidelity::DirectRoute
                && current.pid == prior.pid
                && current.process == prior.process
                && current.socket_created_at == prior.socket_created_at
        })
    }) {
        // Sequence or ACK evidence contradicts this observed epoch. A stale
        // socket-table snapshot must not continue labeling the packet as its
        // prior owner; a distinct freshly proved owner remains independent.
        packet.attribution = None;
    }
}

fn complete_unfragmented_ip(bytes: &[u8]) -> bool {
    match bytes.first().map(|first| first >> 4) {
        Some(4) if bytes.len() >= 20 => {
            let declared = usize::from(u16::from_be_bytes([bytes[2], bytes[3]]));
            let fragment = u16::from_be_bytes([bytes[6], bytes[7]]);
            (declared == 0 || declared <= bytes.len()) && fragment & 0x3fff == 0
        }
        Some(6) if bytes.len() >= 40 => {
            let declared = usize::from(u16::from_be_bytes([bytes[4], bytes[5]]));
            // IPv6 extension headers need a separate complete-fragment walk.
            // Until then, keep those packets but do not make an owner claim.
            bytes[6] == 6 && (declared == 0 || 40 + declared <= bytes.len())
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interface::InterfaceId;
    use crate::packet::{Payload, RawPacket};

    const CLIENT: u16 = 40_000;
    const PEER: u16 = 50_000;

    fn packet(at: i64, source_port: u16, flags: u8) -> CapturedPacket {
        let sequence = if flags & 0x02 != 0 && flags & 0x10 == 0 {
            at as u32
        } else {
            1_001
        };
        packet_with_sequence(at, source_port, flags, sequence)
    }

    fn packet_with_sequence(at: i64, source_port: u16, flags: u8, sequence: u32) -> CapturedPacket {
        let destination_port = if source_port == CLIENT { PEER } else { CLIENT };
        let mut bytes = [0_u8; 40];
        bytes[0] = 0x45;
        bytes[2..4].copy_from_slice(&40_u16.to_be_bytes());
        bytes[8] = 64;
        bytes[9] = 6;
        bytes[12..16].copy_from_slice(&[127, 0, 0, 1]);
        bytes[16..20].copy_from_slice(&[127, 0, 0, 1]);
        bytes[20..22].copy_from_slice(&source_port.to_be_bytes());
        bytes[22..24].copy_from_slice(&destination_port.to_be_bytes());
        bytes[24..28].copy_from_slice(&sequence.to_be_bytes());
        bytes[32] = 5 << 4;
        bytes[33] = flags;
        let raw = RawPacket::new(
            Timestamp::from_nanos(at),
            Payload::copy_from_slice(&bytes),
            40,
        );
        let mut packet = CapturedPacket::from_raw(raw, InterfaceId::new(0));
        packet.flow = Some(FlowKey::new(
            Proto::Tcp,
            SocketAddr::from(([127, 0, 0, 1], CLIENT)),
            SocketAddr::from(([127, 0, 0, 1], PEER)),
        ));
        packet.network_offset = Some(0);
        packet.tcp_flags = Some(flags);
        packet
    }

    fn owner(pid: u32, created_at: i64) -> Attribution {
        Attribution::new(pid, "target.exe", Fidelity::Live)
            .with_socket_created_at(Timestamp::from_nanos(created_at))
    }

    fn with_payload(mut packet: CapturedPacket, payload: &[u8]) -> CapturedPacket {
        let mut bytes = packet.data.to_vec();
        bytes.extend_from_slice(payload);
        let len = u16::try_from(bytes.len()).expect("short test packet");
        bytes[2..4].copy_from_slice(&len.to_be_bytes());
        packet.orig_len = u32::from(len);
        packet.data = Payload::from(bytes);
        packet
    }

    fn with_ack(mut packet: CapturedPacket, acknowledgment: u32) -> CapturedPacket {
        let mut bytes = packet.data.to_vec();
        bytes[28..32].copy_from_slice(&acknowledgment.to_be_bytes());
        packet.data = Payload::from(bytes);
        packet
    }

    fn non_loopback(mut packet: CapturedPacket) -> CapturedPacket {
        let mut bytes = packet.data.to_vec();
        bytes[12..16].copy_from_slice(&[192, 0, 2, 10]);
        bytes[16..20].copy_from_slice(&[198, 51, 100, 5]);
        packet.data = Payload::from(bytes);
        packet.flow = Some(FlowKey::new(
            Proto::Tcp,
            SocketAddr::from(([192, 0, 2, 10], CLIENT)),
            SocketAddr::from(([198, 51, 100, 5], PEER)),
        ));
        packet
    }

    #[test]
    fn carries_proven_sender_to_later_client_packets_but_not_reverse_loopback_packets() {
        let mut chain = TcpOwnerChain::default();
        let mut syn = packet(1_000, CLIENT, 0x02);
        syn.tcp_sender = Some(owner(42, 900));
        assert!(chain.observe(&mut syn));
        assert_eq!(syn.attribution.unwrap().fidelity, Fidelity::Live);

        let mut ack = packet(1_010, CLIENT, 0x10);
        assert!(chain.observe(&mut ack));
        assert_eq!(
            ack.attribution.unwrap().fidelity,
            Fidelity::ConnectionOrigin
        );

        let mut reverse_fin = packet(1_020, PEER, 0x11);
        reverse_fin.tcp_sender = Some(owner(99, 900));
        assert!(chain.observe(&mut reverse_fin));
        assert_eq!(reverse_fin.attribution.unwrap().pid, 99);

        let mut closing_ack = packet(1_030, CLIENT, 0x10);
        assert!(chain.observe(&mut closing_ack));
        assert_eq!(closing_ack.attribution.unwrap().pid, 42);
    }

    #[test]
    fn earlier_handshake_ack_delivered_after_data_or_close_keeps_old_epoch_bounded() {
        let mut chain = TcpOwnerChain::default();
        let mut syn = packet_with_sequence(1_000, CLIENT, 0x02, 4_000);
        syn.tcp_sender = Some(owner(42, 900));
        assert!(chain.observe(&mut syn));

        // The data packet reaches the output lane before an older, deferred
        // three-way handshake ACK, as observed in the native packet readback.
        let mut data = with_ack(
            with_payload(
                packet_with_sequence(1_300, CLIENT, 0x18, 4_001),
                b"21-byte-fixture-payload",
            ),
            8_001,
        );
        data.tcp_sender = Some(owner(42, 900));
        assert!(chain.observe(&mut data));
        let next_after_data = chain.entries[&syn.flow.unwrap()].next_source_sequence;

        // The peer SYN+ACK also arrived on the output lane after the data,
        // then the deferred client ACK followed it.
        let mut peer_syn_ack = with_ack(packet_with_sequence(1_050, PEER, 0x12, 8_000), 4_001);
        assert!(!chain.observe(&mut peer_syn_ack));

        let mut earlier_ack = with_ack(packet_with_sequence(1_100, CLIENT, 0x10, 4_001), 8_001);
        assert!(chain.observe(&mut earlier_ack));
        assert_eq!(
            earlier_ack.attribution.unwrap().fidelity,
            Fidelity::ConnectionOrigin
        );
        assert_eq!(
            chain.entries[&syn.flow.unwrap()].next_source_sequence,
            next_after_data
        );
        assert_eq!(
            chain.entries[&syn.flow.unwrap()].last_at,
            Timestamp::from_nanos(1_300)
        );

        let mut forward_in_time_gap =
            with_ack(packet_with_sequence(1_350, CLIENT, 0x10, 4_001), 8_001);
        assert!(!chain.observe(&mut forward_in_time_gap));
        assert!(forward_in_time_gap.attribution.is_none());

        let mut impossible_ack = with_ack(packet_with_sequence(1_200, CLIENT, 0x10, 4_001), 8_002);
        assert!(!chain.observe(&mut impossible_ack));
        assert!(impossible_ack.attribution.is_none());

        let mut wrong_sequence = with_ack(packet_with_sequence(1_200, CLIENT, 0x10, 3_999), 8_001);
        assert!(!chain.observe(&mut wrong_sequence));
        assert!(wrong_sequence.attribution.is_none());

        let mut interior_payload_byte =
            with_ack(packet_with_sequence(1_200, CLIENT, 0x10, 4_002), 8_001);
        assert!(!chain.observe(&mut interior_payload_byte));
        assert!(interior_payload_byte.attribution.is_none());

        let mut fin = with_ack(
            packet_with_sequence(1_400, CLIENT, 0x11, next_after_data),
            8_001,
        );
        assert!(chain.observe(&mut fin));
        assert_eq!(
            fin.attribution.unwrap().fidelity,
            Fidelity::ConnectionOrigin
        );

        let mut peer_ack = with_ack(
            packet_with_sequence(1_450, PEER, 0x10, 8_001),
            next_after_data + 1,
        );
        assert!(!chain.observe(&mut peer_ack));
        let mut peer_fin = with_ack(
            packet_with_sequence(1_500, PEER, 0x11, 8_001),
            next_after_data + 1,
        );
        assert!(!chain.observe(&mut peer_fin));
        let mut final_ack = with_ack(
            packet_with_sequence(1_600, CLIENT, 0x10, next_after_data + 1),
            8_002,
        );
        assert!(chain.observe(&mut final_ack));
        let closed_at = chain.entries[&syn.flow.unwrap()].closed_at;
        assert!(closed_at.is_some());

        let mut delayed_after_close =
            with_ack(packet_with_sequence(1_100, CLIENT, 0x10, 4_001), 8_001);
        assert!(chain.observe(&mut delayed_after_close));
        assert_eq!(
            delayed_after_close.attribution.unwrap().fidelity,
            Fidelity::ConnectionOrigin
        );
        assert_eq!(chain.entries[&syn.flow.unwrap()].closed_at, closed_at);
        assert_eq!(
            chain.entries[&syn.flow.unwrap()].last_at,
            Timestamp::from_nanos(1_600)
        );

        let mut stale_reuse = packet_with_sequence(1_700, CLIENT, 0x02, 4_000);
        stale_reuse.tcp_sender = Some(owner(42, 900));
        assert!(!chain.observe(&mut stale_reuse));
        assert!(stale_reuse.attribution.is_none());
    }

    #[test]
    fn unproved_loopback_opening_and_followup_do_not_inherit_the_peers_owner() {
        let mut chain = TcpOwnerChain::default();
        let mut syn = packet(1_000, CLIENT, 0x02);
        syn.attribution = Some(owner(99, 900));
        assert!(!chain.observe(&mut syn));
        assert!(syn.attribution.is_none());

        let mut ack = packet_with_sequence(1_010, CLIENT, 0x10, 1_001);
        ack.attribution = Some(owner(99, 900));
        assert!(!chain.observe(&mut ack));
        assert!(ack.attribution.is_none());
    }

    #[test]
    fn reverse_loopback_canonical_target_is_cleared_even_without_an_epoch() {
        let mut chain = TcpOwnerChain::default();
        let mut reverse = packet_with_sequence(1_000, PEER, 0x10, 5_000);
        reverse.attribution = Some(owner(42, 900));
        assert!(!chain.observe(&mut reverse));
        assert!(reverse.attribution.is_none());

        let mut syn = packet_with_sequence(1_010, CLIENT, 0x02, 1_000);
        syn.tcp_sender = Some(owner(42, 900));
        assert!(chain.observe(&mut syn));
        let mut reverse = with_ack(packet_with_sequence(1_020, PEER, 0x10, 5_001), 1_001);
        reverse.attribution = Some(owner(42, 900));
        assert!(!chain.observe(&mut reverse));
        assert!(reverse.attribution.is_none());
    }

    #[test]
    fn source_first_fin_keeps_owner_through_final_ack_then_retires_epoch() {
        let mut chain = TcpOwnerChain::default();
        let mut syn = packet_with_sequence(1_000, CLIENT, 0x02, 1_000);
        syn.tcp_sender = Some(owner(42, 900));
        assert!(chain.observe(&mut syn));

        let mut first_fin = with_ack(packet_with_sequence(1_010, CLIENT, 0x11, 1_001), 5_000);
        assert!(chain.observe(&mut first_fin));
        assert_eq!(
            first_fin.attribution.unwrap().fidelity,
            Fidelity::ConnectionOrigin
        );

        let mut peer_ack = with_ack(packet_with_sequence(1_020, PEER, 0x10, 5_000), 1_002);
        assert!(!chain.observe(&mut peer_ack));
        let mut peer_fin = with_ack(packet_with_sequence(1_030, PEER, 0x11, 5_000), 1_002);
        assert!(!chain.observe(&mut peer_fin));

        let mut final_ack = with_ack(packet_with_sequence(1_040, CLIENT, 0x10, 1_002), 5_001);
        assert!(chain.observe(&mut final_ack));
        assert_eq!(final_ack.attribution.unwrap().pid, 42);
        let mut after_close = with_ack(packet_with_sequence(1_050, CLIENT, 0x10, 1_002), 5_001);
        assert!(!chain.observe(&mut after_close));
        assert!(after_close.attribution.is_none());
        let mut duplicate_fin = with_ack(packet_with_sequence(1_060, CLIENT, 0x11, 1_001), 5_001);
        assert!(!chain.observe(&mut duplicate_fin));
        assert!(duplicate_fin.attribution.is_none());
        let mut stale_reused_syn = packet_with_sequence(1_070, CLIENT, 0x02, 1_000);
        stale_reused_syn.tcp_sender = Some(owner(42, 900));
        stale_reused_syn.attribution = Some(owner(42, 900));
        assert!(!chain.observe(&mut stale_reused_syn));
        assert!(stale_reused_syn.attribution.is_none());
        let mut stale_tail = packet_with_sequence(1_080, CLIENT, 0x10, 1_001);
        stale_tail.tcp_sender = Some(owner(42, 900));
        assert!(!chain.observe(&mut stale_tail));
        assert!(stale_tail.attribution.is_none());
    }

    #[test]
    fn peer_first_fin_retires_only_after_both_close_sides_are_acked() {
        let mut chain = TcpOwnerChain::default();
        let mut syn = packet_with_sequence(1_000, CLIENT, 0x02, 1_000);
        syn.tcp_sender = Some(owner(42, 900));
        assert!(chain.observe(&mut syn));

        let mut peer_fin = with_ack(packet_with_sequence(1_010, PEER, 0x11, 5_000), 1_001);
        assert!(!chain.observe(&mut peer_fin));
        let mut source_ack = with_ack(packet_with_sequence(1_020, CLIENT, 0x10, 1_001), 5_001);
        assert!(chain.observe(&mut source_ack));

        let mut source_fin = with_ack(packet_with_sequence(1_030, CLIENT, 0x11, 1_001), 5_001);
        assert!(chain.observe(&mut source_fin));
        assert_eq!(
            source_fin.attribution.unwrap().fidelity,
            Fidelity::ConnectionOrigin
        );
        let mut peer_ack = with_ack(packet_with_sequence(1_040, PEER, 0x10, 5_001), 1_002);
        assert!(!chain.observe(&mut peer_ack));

        let mut after_close = with_ack(packet_with_sequence(1_050, CLIENT, 0x10, 1_002), 5_001);
        assert!(!chain.observe(&mut after_close));
        assert!(after_close.attribution.is_none());
    }

    #[test]
    fn one_sided_fin_does_not_retire_a_live_half_close() {
        let mut chain = TcpOwnerChain::default();
        let mut syn = packet_with_sequence(1_000, CLIENT, 0x02, 1_000);
        syn.tcp_sender = Some(owner(42, 900));
        assert!(chain.observe(&mut syn));
        let mut source_fin = with_ack(packet_with_sequence(1_010, CLIENT, 0x11, 1_001), 5_000);
        assert!(chain.observe(&mut source_fin));
        let mut peer_ack = with_ack(packet_with_sequence(1_020, PEER, 0x10, 5_000), 1_002);
        assert!(!chain.observe(&mut peer_ack));
        let mut later_source_ack =
            with_ack(packet_with_sequence(2_000, CLIENT, 0x10, 1_002), 5_000);
        assert!(chain.observe(&mut later_source_ack));
        assert_eq!(later_source_ack.attribution.unwrap().pid, 42);
    }

    #[test]
    fn missing_opening_and_new_syn_do_not_reuse_an_old_owner() {
        let mut chain = TcpOwnerChain::default();
        let mut unobserved = packet(900, CLIENT, 0x10);
        unobserved.tcp_sender = Some(owner(42, 800));
        assert!(!chain.observe(&mut unobserved));

        let mut syn = packet(1_000, CLIENT, 0x02);
        syn.tcp_sender = Some(owner(42, 950));
        assert!(chain.observe(&mut syn));
        let mut close = packet(1_010, CLIENT, 0x11);
        assert!(chain.observe(&mut close));

        let mut reused_syn = packet(2_000, CLIENT, 0x02);
        reused_syn.tcp_sender = Some(owner(42, 950)); // Stale prior socket-table snapshot.
        assert!(!chain.observe(&mut reused_syn));
        let mut reused_ack = packet_with_sequence(2_010, CLIENT, 0x10, 2_001);
        reused_ack.tcp_sender = Some(owner(42, 950));
        assert!(!chain.observe(&mut reused_ack));
        assert!(reused_ack.attribution.is_none());

        let mut new_socket = packet_with_sequence(2_020, CLIENT, 0x10, 2_001);
        new_socket.tcp_sender = Some(owner(99, 1_990));
        assert!(chain.observe(&mut new_socket));
        assert_eq!(new_socket.attribution.unwrap().pid, 99);
    }

    #[test]
    fn repeated_syn_preserves_owner_and_canonical_loopback_peer_does_not_conflict() {
        let mut chain = TcpOwnerChain::default();
        let mut syn = packet(1_000, CLIENT, 0x02);
        syn.tcp_sender = Some(owner(42, 950));
        // The canonical conversation answer can prefer the loopback peer.
        syn.attribution = Some(owner(99, 900));
        assert!(!chain.observe(&mut syn));
        assert_eq!(syn.attribution.unwrap().pid, 42);

        let mut repeated = packet_with_sequence(1_010, CLIENT, 0x02, 1_000);
        repeated.tcp_sender = Some(owner(42, 950));
        assert!(chain.observe(&mut repeated));
        assert_eq!(repeated.attribution.unwrap().pid, 42);

        let mut peer_labeled = packet(1_020, CLIENT, 0x10);
        peer_labeled.attribution = Some(owner(99, 900));
        assert!(!chain.observe(&mut peer_labeled));
        assert_eq!(peer_labeled.attribution.unwrap().pid, 42);
        let mut tail = packet(1_030, CLIENT, 0x10);
        assert!(chain.observe(&mut tail));
        assert_eq!(tail.attribution.unwrap().pid, 42);
    }

    #[test]
    fn sequence_and_ack_continuity_refuse_a_missed_new_opening_without_losing_retransmits() {
        let mut chain = TcpOwnerChain::default();
        let mut syn = packet(1_000, CLIENT, 0x02);
        syn.tcp_sender = Some(owner(42, 950));
        assert!(chain.observe(&mut syn));

        let mut pure_ack = with_ack(packet(1_010, CLIENT, 0x10), 2_001);
        assert!(chain.observe(&mut pure_ack));
        let mut data = with_payload(with_ack(packet(1_020, CLIENT, 0x18), 2_001), b"abc");
        assert!(chain.observe(&mut data));
        let mut retransmit = with_payload(
            with_ack(packet_with_sequence(1_030, CLIENT, 0x18, 1_001), 2_001),
            b"abc",
        );
        assert!(chain.observe(&mut retransmit));

        // The new connection's SYN was missed. Its unrelated sequence cannot
        // acquire the old owner's label just because the 4-tuple is the same.
        let mut new_connection = with_ack(
            packet_with_sequence(1_040, CLIENT, 0x10, 5_000_000),
            9_000_000,
        );
        assert!(!chain.observe(&mut new_connection));
        assert!(new_connection.attribution.is_none());

        // An out-of-order or missing segment did not destroy the valid epoch.
        let mut contiguous = with_ack(packet_with_sequence(1_050, CLIENT, 0x10, 1_004), 2_002);
        assert!(chain.observe(&mut contiguous));
        let mut old_ack = with_ack(packet_with_sequence(1_060, CLIENT, 0x10, 1_004), 2_001);
        assert!(!chain.observe(&mut old_ack));
        assert!(old_ack.attribution.is_none());
    }

    #[test]
    fn incompatible_sequence_and_ack_clear_only_the_stale_origin_label() {
        let mut chain = TcpOwnerChain::default();
        let mut syn = non_loopback(packet(1_000, CLIENT, 0x02));
        syn.tcp_sender = Some(owner(42, 950));
        assert!(chain.observe(&mut syn));

        let mut valid = non_loopback(with_ack(packet(1_010, CLIENT, 0x10), 2_001));
        assert!(chain.observe(&mut valid));

        let mut missed_new_syn = non_loopback(with_ack(
            packet_with_sequence(1_020, CLIENT, 0x10, 5_000_000),
            9_000_000,
        ));
        missed_new_syn.attribution = Some(owner(42, 950));
        assert!(!chain.observe(&mut missed_new_syn));
        assert!(missed_new_syn.attribution.is_none());

        let mut regressed_ack = non_loopback(with_ack(packet(1_030, CLIENT, 0x10), 2_000));
        regressed_ack.attribution = Some(owner(42, 950));
        assert!(!chain.observe(&mut regressed_ack));
        assert!(regressed_ack.attribution.is_none());

        let mut independent_owner = non_loopback(with_ack(
            packet_with_sequence(1_040, CLIENT, 0x10, 5_000_000),
            9_000_000,
        ));
        independent_owner.attribution = Some(owner(99, 1_035));
        assert!(!chain.observe(&mut independent_owner));
        assert_eq!(independent_owner.attribution.unwrap().pid, 99);
    }

    #[test]
    fn same_isn_without_current_socket_proof_resets_the_epoch_even_before_expiry() {
        let mut chain = TcpOwnerChain::default();
        let mut syn = packet(1_000, CLIENT, 0x02);
        syn.tcp_sender = Some(owner(42, 950));
        assert!(chain.observe(&mut syn));

        let mut reused_syn = packet_with_sequence(1_100, CLIENT, 0x02, 1_000);
        assert!(!chain.observe(&mut reused_syn));
        let mut closing_ack = packet_with_sequence(1_110, CLIENT, 0x10, 1_001);
        assert!(!chain.observe(&mut closing_ack));
        assert!(closing_ack.attribution.is_none());
    }

    #[test]
    fn deferred_same_socket_syn_before_payload_does_not_reset_progressed_epoch() {
        let mut chain = TcpOwnerChain::default();
        let mut syn = packet_with_sequence(1_000, CLIENT, 0x02, 1_000);
        syn.tcp_sender = Some(owner(42, 900));
        assert!(chain.observe(&mut syn));

        let mut data = with_payload(
            with_ack(packet_with_sequence(1_300, CLIENT, 0x18, 1_001), 5_001),
            b"abc",
        );
        assert!(chain.observe(&mut data));

        let mut deferred_retransmit = packet_with_sequence(1_100, CLIENT, 0x02, 1_000);
        deferred_retransmit.tcp_sender = Some(owner(42, 900));
        assert!(chain.observe(&mut deferred_retransmit));
        assert_eq!(
            chain.entries[&syn.flow.unwrap()].syn_at,
            Timestamp::from_nanos(1_000)
        );
        assert_eq!(
            chain.entries[&syn.flow.unwrap()].next_source_sequence,
            1_004
        );
        assert_eq!(
            chain.entries[&syn.flow.unwrap()].last_at,
            Timestamp::from_nanos(1_300)
        );

        let mut delayed_ack = with_ack(packet_with_sequence(1_200, CLIENT, 0x10, 1_001), 5_001);
        assert!(chain.observe(&mut delayed_ack));
        assert_eq!(delayed_ack.attribution.unwrap().pid, 42);

        let mut later_data = with_payload(
            with_ack(packet_with_sequence(1_400, CLIENT, 0x18, 1_004), 5_001),
            b"def",
        );
        assert!(chain.observe(&mut later_data));
        assert_eq!(later_data.attribution.unwrap().pid, 42);

        // The same ISN and an old live row are insufficient for a SYN that
        // was captured after payload progress. That can be tuple reuse.
        let mut reused_syn = packet_with_sequence(1_500, CLIENT, 0x02, 1_000);
        reused_syn.tcp_sender = Some(owner(42, 900));
        reused_syn.attribution = Some(owner(42, 900));
        assert!(!chain.observe(&mut reused_syn));
        assert!(reused_syn.attribution.is_none());
    }

    #[test]
    fn same_isn_after_source_progress_is_reuse_even_with_old_live_socket_proof() {
        let mut chain = TcpOwnerChain::default();
        let mut syn = packet_with_sequence(1_000, CLIENT, 0x02, 1_000);
        syn.tcp_sender = Some(owner(42, 900));
        assert!(chain.observe(&mut syn));
        let mut data = with_payload(
            with_ack(packet_with_sequence(1_010, CLIENT, 0x18, 1_001), 5_001),
            b"abc",
        );
        assert!(chain.observe(&mut data));

        let mut reused_syn = packet_with_sequence(1_020, CLIENT, 0x02, 1_000);
        reused_syn.tcp_sender = Some(owner(42, 900));
        reused_syn.attribution = Some(owner(42, 900));
        assert!(!chain.observe(&mut reused_syn));
        assert!(reused_syn.attribution.is_none());
        let mut reused_tail = packet_with_sequence(1_030, CLIENT, 0x10, 1_001);
        reused_tail.tcp_sender = Some(owner(42, 900));
        assert!(!chain.observe(&mut reused_tail));
        assert!(reused_tail.attribution.is_none());
    }

    #[test]
    fn syn_after_fin_resets_even_with_same_isn_and_stale_live_socket_row() {
        let mut chain = TcpOwnerChain::default();
        let mut first_syn = packet(1_000, CLIENT, 0x02);
        first_syn.tcp_sender = Some(owner(42, 950));
        assert!(chain.observe(&mut first_syn));
        let mut first_fin = packet(1_010, CLIENT, 0x11);
        assert!(chain.observe(&mut first_fin));

        let mut reused_syn = packet_with_sequence(1_020, CLIENT, 0x02, 1_000);
        reused_syn.tcp_sender = Some(owner(42, 950));
        reused_syn.attribution = Some(owner(42, 950));
        assert!(!chain.observe(&mut reused_syn));
        assert!(reused_syn.attribution.is_none());
        let mut reused_ack = packet_with_sequence(1_030, CLIENT, 0x10, 1_001);
        reused_ack.tcp_sender = Some(owner(42, 950));
        reused_ack.attribution = Some(owner(42, 950));
        assert!(!chain.observe(&mut reused_ack));
        assert!(reused_ack.attribution.is_none());
    }

    #[test]
    fn tcp_fast_open_syn_payload_does_not_seed_an_inherited_owner() {
        let mut chain = TcpOwnerChain::default();
        let mut syn = with_payload(packet(1_000, CLIENT, 0x02), b"hello");
        syn.tcp_sender = Some(owner(42, 950));
        assert!(!chain.observe(&mut syn));
        let mut tail = packet_with_sequence(1_010, CLIENT, 0x10, 1_006);
        assert!(!chain.observe(&mut tail));
        assert!(tail.attribution.is_none());
    }

    #[test]
    fn unproved_prior_syn_still_rejects_stale_socket_on_reused_tuple() {
        let mut chain = TcpOwnerChain::default();
        let mut first_syn = packet(1_000, CLIENT, 0x02);
        assert!(!chain.observe(&mut first_syn));

        let mut reused_syn = packet(2_000, CLIENT, 0x02);
        reused_syn.tcp_sender = Some(owner(42, 900));
        reused_syn.attribution = Some(Attribution::new(42, "target.exe", Fidelity::Retained));
        assert!(!chain.observe(&mut reused_syn));
        assert!(reused_syn.attribution.is_none());
        let mut close = packet_with_sequence(2_010, CLIENT, 0x11, 2_001);
        close.attribution = Some(Attribution::new(42, "target.exe", Fidelity::Retained));
        assert!(!chain.observe(&mut close));
        assert!(close.attribution.is_none());
    }

    #[test]
    fn unproved_first_syn_accepts_later_same_socket_retransmission_proof() {
        let mut chain = TcpOwnerChain::default();
        let mut syn = packet(1_000, CLIENT, 0x02);
        assert!(!chain.observe(&mut syn));
        let mut repeated = packet_with_sequence(1_010, CLIENT, 0x02, 1_000);
        repeated.tcp_sender = Some(owner(42, 950));
        assert!(chain.observe(&mut repeated));
        let mut close = packet_with_sequence(1_020, CLIENT, 0x11, 1_001);
        assert!(chain.observe(&mut close));
        assert_eq!(
            close.attribution.unwrap().fidelity,
            Fidelity::ConnectionOrigin
        );
    }

    #[test]
    fn loopback_opening_without_sender_proof_clears_peer_biased_owner() {
        let mut chain = TcpOwnerChain::default();
        let mut syn = packet(1_000, CLIENT, 0x02);
        syn.attribution = Some(owner(99, 900));
        assert!(!chain.observe(&mut syn));
        assert!(syn.attribution.is_none());
    }

    #[test]
    fn unrelated_loopback_wire_sender_labels_only_its_own_packets() {
        let mut chain = TcpOwnerChain::default();
        let unrelated = Attribution::new(99, "other.exe", Fidelity::Live)
            .with_socket_created_at(Timestamp::from_nanos(900));
        let mut syn = packet(1_000, CLIENT, 0x02);
        syn.attribution = Some(owner(42, 900)); // Canonical flow names the receiver.
        syn.tcp_wire_sender = Some(unrelated.clone());
        assert!(!chain.observe(&mut syn));
        assert_eq!(syn.attribution, Some(unrelated.clone()));
        assert!(chain.entries[&syn.flow.unwrap()].owner.is_none());

        let mut ack = packet(1_010, CLIENT, 0x10);
        ack.attribution = Some(owner(42, 900));
        ack.tcp_wire_sender = Some(unrelated.clone());
        assert!(!chain.observe(&mut ack));
        assert_eq!(ack.attribution, Some(unrelated));
        assert!(chain.entries[&syn.flow.unwrap()].owner.is_none());

        let peer = Attribution::new(88, "peer.exe", Fidelity::Live)
            .with_socket_created_at(Timestamp::from_nanos(900));
        let mut reverse = packet(1_020, PEER, 0x10);
        reverse.attribution = Some(owner(42, 900));
        reverse.tcp_wire_sender = Some(peer.clone());
        assert!(!chain.observe(&mut reverse));
        assert_eq!(reverse.attribution, Some(peer));
    }

    #[test]
    fn later_bound_sender_can_seed_an_unowned_opening() {
        let mut chain = TcpOwnerChain::default();
        let target = owner(42, 900);
        let mut syn = packet(1_000, CLIENT, 0x02);
        syn.tcp_wire_sender = Some(target.clone());
        assert!(chain.observe(&mut syn));
        assert!(chain.entries[&syn.flow.unwrap()].owner.is_none());

        let mut ack = packet(1_010, CLIENT, 0x10);
        ack.tcp_wire_sender = Some(target.clone());
        ack.tcp_sender = Some(target);
        assert!(chain.observe(&mut ack));
        assert_eq!(
            chain.entries[&syn.flow.unwrap()]
                .owner
                .as_ref()
                .unwrap()
                .pid,
            42
        );

        let mut close = packet(1_020, CLIENT, 0x11);
        assert!(chain.observe(&mut close));
        assert_eq!(
            close.attribution.unwrap().fidelity,
            Fidelity::ConnectionOrigin
        );
    }

    #[test]
    fn unrelated_wire_sender_retires_a_conflicting_target_origin() {
        let mut chain = TcpOwnerChain::default();
        let mut syn = packet(1_000, CLIENT, 0x02);
        syn.tcp_sender = Some(owner(42, 900));
        assert!(chain.observe(&mut syn));

        let unrelated = Attribution::new(99, "other.exe", Fidelity::Live)
            .with_socket_created_at(Timestamp::from_nanos(905));
        let mut conflict = packet(1_010, CLIENT, 0x10);
        conflict.attribution = Some(owner(42, 900));
        conflict.tcp_wire_sender = Some(unrelated.clone());
        assert!(!chain.observe(&mut conflict));
        assert_eq!(conflict.attribution, Some(unrelated));
        assert!(!chain.entries.contains_key(&syn.flow.unwrap()));

        let mut tail = packet(1_020, CLIENT, 0x11);
        assert!(!chain.observe(&mut tail));
        assert!(tail.attribution.is_none());
    }

    #[test]
    fn conflicting_non_loopback_owner_retires_inherited_origin() {
        let mut chain = TcpOwnerChain::default();
        let mut syn = non_loopback(packet(1_000, CLIENT, 0x02));
        syn.tcp_sender = Some(owner(42, 950));
        assert!(chain.observe(&mut syn));
        let mut conflict = non_loopback(packet(1_010, CLIENT, 0x10));
        conflict.attribution = Some(owner(99, 960));
        assert!(!chain.observe(&mut conflict));
        assert_eq!(conflict.attribution.unwrap().pid, 99);
        let mut tail = non_loopback(packet(1_020, CLIENT, 0x11));
        assert!(!chain.observe(&mut tail));
        assert!(tail.attribution.is_none());
    }

    #[test]
    fn truncated_and_fragmented_openings_cannot_seed_an_epoch() {
        let mut chain = TcpOwnerChain::default();
        let mut truncated = packet(1_000, CLIENT, 0x02);
        truncated.orig_len = 60;
        truncated.tcp_sender = Some(owner(42, 950));
        assert!(!chain.observe(&mut truncated));

        let mut fragmented = packet(1_010, CLIENT, 0x02);
        let mut bytes = fragmented.data.to_vec();
        bytes[6..8].copy_from_slice(&0x2000_u16.to_be_bytes());
        fragmented.data = Payload::from(bytes);
        fragmented.tcp_sender = Some(owner(42, 950));
        assert!(!chain.observe(&mut fragmented));

        let mut tail = packet_with_sequence(1_020, CLIENT, 0x10, 1_011);
        assert!(!chain.observe(&mut tail));
        assert!(tail.attribution.is_none());
    }

    #[test]
    fn same_sender_conflict_retires_epoch_and_late_proof_can_seed_it() {
        let mut chain = TcpOwnerChain::default();
        let mut syn = packet(1_000, CLIENT, 0x02);
        assert!(!chain.observe(&mut syn));
        let mut proved = packet(1_010, CLIENT, 0x10);
        proved.tcp_sender = Some(owner(42, 950));
        assert!(chain.observe(&mut proved));
        let mut other = packet(1_020, CLIENT, 0x10);
        other.tcp_sender = Some(owner(99, 960));
        other.attribution = Some(owner(42, 950));
        assert!(!chain.observe(&mut other));
        assert_eq!(other.attribution.unwrap().pid, 99);
        let mut tail = packet(1_030, CLIENT, 0x11);
        assert!(!chain.observe(&mut tail));
        assert!(tail.attribution.is_none());
    }

    #[test]
    fn opening_without_proof_can_seed_later_then_carry_to_close() {
        let mut chain = TcpOwnerChain::default();
        let mut syn = packet(1_000, CLIENT, 0x02);
        assert!(!chain.observe(&mut syn));
        let mut later_proof = packet(1_010, CLIENT, 0x10);
        later_proof.tcp_sender = Some(owner(42, 950));
        assert!(chain.observe(&mut later_proof));
        let mut fin = packet(1_020, CLIENT, 0x11);
        assert!(chain.observe(&mut fin));
        assert_eq!(
            fin.attribution.unwrap().fidelity,
            Fidelity::ConnectionOrigin
        );
    }

    #[test]
    fn tcp_origin_expires_and_udp_cannot_inherit() {
        let mut chain = TcpOwnerChain::default();
        let mut syn = packet(1_000, CLIENT, 0x02);
        syn.tcp_sender = Some(owner(42, 950));
        assert!(chain.observe(&mut syn));
        let mut late = packet(31_000_001_001, CLIENT, 0x10);
        assert!(!chain.observe(&mut late));
        assert!(late.attribution.is_none());

        let mut udp = packet(31_000_001_002, CLIENT, 0x10);
        udp.flow = udp
            .flow
            .map(|flow| FlowKey::new(Proto::Udp, flow.local, flow.remote));
        assert!(!chain.observe(&mut udp));
        assert!(udp.attribution.is_none());
    }

    #[test]
    fn long_half_close_survives_then_same_sequence_syn_starts_a_new_epoch() {
        let mut chain = TcpOwnerChain::default();
        let mut syn = packet(1_000, CLIENT, 0x02);
        syn.tcp_sender = Some(owner(42, 950));
        assert!(chain.observe(&mut syn));
        let mut fin = packet(1_010, CLIENT, 0x11);
        assert!(chain.observe(&mut fin));
        let mut late_ack = packet_with_sequence(3_000_001_010, CLIENT, 0x10, 1_002);
        assert!(chain.observe(&mut late_ack));
        assert_eq!(late_ack.attribution.unwrap().pid, 42);

        let mut same_isn_new_syn = packet_with_sequence(31_000_001_011, CLIENT, 0x02, 1_000);
        same_isn_new_syn.tcp_sender = Some(owner(99, 31_000_001_000));
        assert!(chain.observe(&mut same_isn_new_syn));
        assert_eq!(same_isn_new_syn.attribution.unwrap().pid, 99);
    }
}
