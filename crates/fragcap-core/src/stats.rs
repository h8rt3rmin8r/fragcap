// SPDX-License-Identifier: Apache-2.0

//! Counters.
//!
//! Constitution P-4 is the reason this module has the shape it does: every
//! discarded packet is counted in a named counter and surfaced, and adding a
//! discard path without a counter is a defect rather than an oversight.
//!
//! Two rules follow, and both are structural rather than documented.
//!
//! One counter per cause, named as specification section 12.4 names them. A
//! single `dropped` field would satisfy the letter of P-4 and defeat its
//! purpose, because the remedy differs by cause: kernel drops mean an
//! undersized driver buffer, buffer drops mean the shared queue overflowed,
//! and sink drops mean a slow consumer downstream of fragcap.
//!
//! No stored totals. Every aggregate is a method over the named counters, so a
//! total cannot drift from its parts.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::interface::InterfaceId;
use crate::parse::ParseReject;

/// One counter per way header parsing declined to produce a flow key, plus the
/// two outcomes that are not declines but still need saying.
///
/// Separate from [`CaptureStats`] and held by it, for the same reason
/// [`SourceStats`] is: three vocabularies flattened into one struct is three
/// vocabularies a reader has to disentangle.
///
/// The twelve rejection counters correspond one to one with
/// [`ParseReject`]'s variants, and that enumeration is closed so the
/// correspondence cannot silently gain a hole. The separation between them is
/// drawn where the remedy differs, which is what constitution P-4 is for: a
/// short header means raise the snapshot length, a malformed header means a
/// broken sender or a parser defect, an unsupported encapsulation means
/// unexpected traffic, an unsupported link type means an unexpected backend.
///
/// There is deliberately no counter for a successful parse. The count of flow
/// keys produced is the captured count less [`ParseStats::rejected`], and this
/// module's rule against stored totals applies to it as much as to the rest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParseStats {
    /// The link type is not one this build parses.
    pub unsupported_link_type: u64,
    /// An Ethernet frame whose type is neither IPv4 nor IPv6, VLAN tags
    /// included.
    pub unsupported_ether_type: u64,
    /// A loopback frame whose address family value is unrecognized in either
    /// byte order.
    pub unsupported_address_family: u64,
    /// A raw IP frame whose version nibble is neither 4 nor 6.
    pub unsupported_ip_version: u64,
    /// A network header whose own fields contradict each other.
    pub malformed_network_header: u64,
    /// An IPv6 extension header chain longer than the bound, or one whose
    /// declared length would not advance the walk.
    pub extension_chain_too_long: u64,
    /// An IPv6 chain terminating in the no-next-header value, meaning a
    /// well-formed packet that legitimately carries no transport.
    pub no_next_header: u64,
    /// A transport protocol that is neither TCP nor UDP, encrypted payloads
    /// included.
    pub unsupported_transport: u64,
    /// A transport header whose own fields contradict each other.
    pub malformed_transport_header: u64,
    /// The captured bytes ended before a field the parser needed. The usual
    /// cause is a snapshot length, which is the operator's own choice.
    pub short_header: u64,
    /// A non-initial fragment whose first fragment was never recorded.
    pub unmatched_fragment: u64,
    /// Neither endpoint is on the capturing host, so there is no endpoint to
    /// put in the flow key's local position. Specification section 8.4 defines
    /// that position as the endpoint on the capturing host, so inventing one
    /// would be a false statement rather than an approximation.
    pub no_local_endpoint: u64,

    /// Both endpoints are on the capturing host, so section 12.6's rule
    /// returns both answers. A flow key was produced and the direction was
    /// left undetermined, to be resolved from the attributed process's
    /// endpoint in a later slice. Not a rejection.
    pub direction_ambiguous: u64,
    /// The fragment identity table dropped an entry to admit a newer one. Not
    /// a rejection, though it may cause an `unmatched_fragment` later.
    pub fragment_evicted: u64,
}

impl ParseStats {
    /// Everything that ended without a flow key. Computed from the twelve
    /// named counters, never stored, so it cannot drift from them.
    ///
    /// Excludes `direction_ambiguous`, which accompanies a successful parse,
    /// and `fragment_evicted`, which is a table event rather than an outcome.
    pub fn rejected(&self) -> u64 {
        self.counters()[..12]
            .iter()
            .fold(0, |a, b| a.saturating_add(*b))
    }

    /// Whether any frame failed to yield a flow key.
    pub fn rejected_anything(&self) -> bool {
        self.rejected() > 0
    }

    /// Increment the counter for one rejection cause, and only that one.
    pub(crate) fn record_reject(&mut self, reject: ParseReject) {
        let slot = match reject {
            ParseReject::UnsupportedLinkType => &mut self.unsupported_link_type,
            ParseReject::UnsupportedEtherType => &mut self.unsupported_ether_type,
            ParseReject::UnsupportedAddressFamily => &mut self.unsupported_address_family,
            ParseReject::UnsupportedIpVersion => &mut self.unsupported_ip_version,
            ParseReject::MalformedNetworkHeader => &mut self.malformed_network_header,
            ParseReject::ExtensionChainTooLong => &mut self.extension_chain_too_long,
            ParseReject::NoNextHeader => &mut self.no_next_header,
            ParseReject::UnsupportedTransport => &mut self.unsupported_transport,
            ParseReject::MalformedTransportHeader => &mut self.malformed_transport_header,
            ParseReject::ShortHeader => &mut self.short_header,
            ParseReject::UnmatchedFragment => &mut self.unmatched_fragment,
            ParseReject::NoLocalEndpoint => &mut self.no_local_endpoint,
        };
        *slot = slot.saturating_add(1);
    }

    /// Fold another parser's counters into these, for a run whose capture
    /// threads each own a parser.
    pub fn absorb(&mut self, other: ParseStats) {
        let mut fields: [&mut u64; 14] = [
            &mut self.unsupported_link_type,
            &mut self.unsupported_ether_type,
            &mut self.unsupported_address_family,
            &mut self.unsupported_ip_version,
            &mut self.malformed_network_header,
            &mut self.extension_chain_too_long,
            &mut self.no_next_header,
            &mut self.unsupported_transport,
            &mut self.malformed_transport_header,
            &mut self.short_header,
            &mut self.unmatched_fragment,
            &mut self.no_local_endpoint,
            &mut self.direction_ambiguous,
            &mut self.fragment_evicted,
        ];
        for (slot, value) in fields.iter_mut().zip(other.counters()) {
            **slot = slot.saturating_add(value);
        }
    }

    /// Every counter in a fixed order, the twelve rejections first.
    ///
    /// Exists so a test can diff the whole set and assert that exactly one
    /// counter moved. Asserting only that the expected counter advanced would
    /// pass a parser that advances three.
    pub(crate) fn counters(&self) -> [u64; 14] {
        [
            self.unsupported_link_type,
            self.unsupported_ether_type,
            self.unsupported_address_family,
            self.unsupported_ip_version,
            self.malformed_network_header,
            self.extension_chain_too_long,
            self.no_next_header,
            self.unsupported_transport,
            self.malformed_transport_header,
            self.short_header,
            self.unmatched_fragment,
            self.no_local_endpoint,
            self.direction_ambiguous,
            self.fragment_evicted,
        ]
    }
}

/// What a capture backend reports about itself.
///
/// These are another component's observations, which fragcap relays rather than
/// owns. They are kept in their own type so that fragcap's accounting is never
/// folded into them: doing so would alter what that component said, which
/// constitution P-9 forbids just as much as altering a packet would.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SourceStats {
    /// Frames the backend saw.
    pub received: u64,
    /// Frames the capture driver dropped before fragcap, per specification
    /// section 12.4. Indicates an undersized driver buffer.
    pub kernel_dropped: u64,
    /// Frames the interface dropped before the driver saw them.
    pub interface_dropped: u64,
}

impl SourceStats {
    /// Everything lost before fragcap could see it. Computed, not stored.
    pub fn total_dropped(&self) -> u64 {
        self.kernel_dropped.saturating_add(self.interface_dropped)
    }
}

/// What fragcap's own pipeline counted.
///
/// Holds the backend's report by value rather than merging its fields, so an
/// operator can tell where loss happened and therefore what to change.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CaptureStats {
    /// Packets fragcap accepted from the source.
    pub packets_captured: u64,
    /// Captured packets that resolved to a process, including a bounded
    /// output-lane retry that obtained ownership after acquisition.
    pub packets_attributed: u64,
    /// Captured packets with a flow key whose final attribution did not
    /// resolve. This classification is independent of later gate or sink
    /// decisions; a packet without a flow key advances neither counter.
    pub packets_unattributed: u64,
    /// Dropped by fragcap's bounded buffer, per specification section 12.4.
    /// Indicates queue overflow, not which output stage was saturated.
    pub buffer_dropped: u64,
    /// Dropped by a sink that could not accept, per specification section 12.4.
    /// Indicates a slow consumer downstream of fragcap.
    pub sink_dropped: u64,
    /// Withheld from every sink by a [`WriteGate`](crate::traits::WriteGate)
    /// before the fan-out, per specification section 12.4. A term of the
    /// conservation identity, distinct from the two loss counters because the
    /// cause and the remedy differ: a gate drop is a packet the operator's own
    /// configuration placed outside the capture window or beyond a `--max-packets`
    /// or `--max-bytes` bound, which is intended rather than loss to be remedied.
    /// Zero on any run with no gate attached. Populated by the output loop in
    /// slice 017.
    pub gate_dropped: u64,
    /// Filter gaps, per specification section 12.3: occurrences of an endpoint
    /// active in the attribution map while a narrowed kernel filter that did not
    /// admit it was installed, from the endpoint appearing until the reinstall
    /// that admitted it.
    ///
    /// A count of occurrences, not of packets: a packet the kernel filter
    /// excludes is never delivered to fragcap, so a packet count would be
    /// fabricated, which P-9 forbids. Distinct from the three drop counters and
    /// not part of the conservation identity, because it counts no packet fragcap
    /// observed and then discarded. Populated by the filter manager in slice S13
    /// and surfaced in the section 13 summary.
    pub filter_gaps: u64,
    /// Each capture backend's own report, unaltered, one entry per interface.
    ///
    /// Per-interface rather than capture-wide because each handle has its own
    /// driver buffer, so `kernel_dropped` was always a per-interface quantity;
    /// there was simply never a second interface to reveal it. Folding them
    /// would tell an operator that a driver buffer is undersized without saying
    /// which, and choosing the remedy is the entire reason constitution P-4
    /// separates counters by cause.
    ///
    /// The capture-wide view is [`CaptureStats::source`], a method rather than
    /// a field, so it cannot drift from the entries it sums. That follows this
    /// module's standing rule against stored totals.
    ///
    /// **A recorded deviation**, found while planning slice S09 rather than
    /// before it. Promoted to specification section 29.
    pub sources: Vec<(InterfaceId, SourceStats)>,
    /// What header parsing concluded, per slice S03.
    ///
    /// No field of this contributes to any drop total. A packet that produced
    /// no flow key is retained and marked, per P-4, and reporting it as loss
    /// would be a P-9 problem rather than only an arithmetic one.
    pub parse: ParseStats,
    /// Per socket-holding process image, the count of admitted packets in this
    /// run (slice S059).
    ///
    /// The dominant image is the observed socket-holder a launch-and-observe
    /// capture promotes an unresolved target to. The image already exists on
    /// every [`Attribution`](crate::attribution::Attribution); this is the only
    /// place it is aggregated.
    ///
    /// Populated by the output loop, past the write gate. Counting there rather
    /// than at the attribution site is deliberate: a packet the gate rejects
    /// (pre-acquisition or post-stop traffic on the run-from-arm live path, or
    /// traffic beyond a volume bound) never reaches the output and must not vote
    /// for a holder (PR #159 review, Codex). On the live path the kernel filter is
    /// attribution is available; packets admitted without a holder do not
    /// contribute. Offline, the scripted attributor resolves only its declared
    /// flows.
    ///
    /// An ordered map, not a hash map, on purpose: the dominant-image choice
    /// must be a total order so a two-way tie resolves the same image on every
    /// run over identical traffic, the same discipline the socket-table join of
    /// S10 required. Keyed by the same shared image string the attribution
    /// holds, so an increment is a refcount bump rather than an allocation.
    ///
    /// Additive: this contributes to no drop total, no conservation term, no
    /// writer output, and no completion summary. The output loop sees every
    /// admitted packet from every interface, so it is already capture-wide and is
    /// not folded per capture thread. Nothing downstream that a golden observes
    /// reads it.
    pub holder_tally: BTreeMap<Arc<str>, u64>,
}

impl CaptureStats {
    /// Available backend reports summed into one, for the capture-wide view.
    ///
    /// Computed, never stored, so it cannot disagree with the per-interface
    /// entries. Each backend reports `u32` counts which widen to `u64` here
    /// before summing, so a long capture across several busy interfaces cannot
    /// total to a number smaller than one of its parts. If a selected
    /// interface has no measured report, this is only a partial sum; callers
    /// presenting a complete run total must first check
    /// [`Self::source_stats_complete`].
    pub fn source(&self) -> SourceStats {
        self.sources
            .iter()
            .fold(SourceStats::default(), |acc, (_, s)| SourceStats {
                received: acc.received.saturating_add(s.received),
                kernel_dropped: acc.kernel_dropped.saturating_add(s.kernel_dropped),
                interface_dropped: acc.interface_dropped.saturating_add(s.interface_dropped),
            })
    }

    /// One interface's report, for an operator deciding which driver buffer to
    /// enlarge.
    pub fn source_for(&self, id: InterfaceId) -> Option<SourceStats> {
        self.sources.iter().find(|(i, _)| *i == id).map(|(_, s)| *s)
    }

    /// Whether every selected interface has a measured backend report.
    /// An absent row means unavailable, never measured zero.
    pub fn source_stats_complete(&self, expected: &[InterfaceId]) -> bool {
        expected.iter().all(|id| self.source_for(*id).is_some())
    }

    /// Record a backend's report against its interface, replacing any earlier
    /// one. The backend's counts are cumulative from the start of its run, so
    /// the latest report supersedes rather than adds to the previous.
    pub fn set_source(&mut self, id: InterfaceId, stats: SourceStats) {
        match self.sources.iter_mut().find(|(i, _)| *i == id) {
            Some((_, slot)) => *slot = stats,
            None => self.sources.push((id, stats)),
        }
    }

    /// Fold another capture thread's counters into these.
    ///
    /// Every counter here is a count of events, so several capture threads'
    /// counts add. `buffer_dropped`, `sink_dropped`, and `gate_dropped` are
    /// deliberately not touched: the buffer, the sinks, and the write gate are
    /// capture-wide, the output side owns all three counters, and adding them per
    /// thread would multiply one eviction by the number of interfaces running.
    pub fn absorb(&mut self, other: CaptureStats) {
        self.packets_captured = self.packets_captured.saturating_add(other.packets_captured);
        self.packets_attributed = self
            .packets_attributed
            .saturating_add(other.packets_attributed);
        self.packets_unattributed = self
            .packets_unattributed
            .saturating_add(other.packets_unattributed);
        self.filter_gaps = self.filter_gaps.saturating_add(other.filter_gaps);
        self.parse.absorb(other.parse);
        for (id, stats) in other.sources {
            self.set_source(id, stats);
        }
        // `holder_tally` is deliberately not folded here. It is populated once by
        // the output loop, which already sees every admitted packet from every
        // interface, so a per-capture-thread fold would double count it (slice
        // S059).
    }

    /// The image the run attributed the most packets to, the observed
    /// socket-holder a launch-and-observe capture promotes to (slice S059).
    ///
    /// `None` when nothing was attributed. A two-way tie resolves to the
    /// earlier key in the ordered tally, so the choice is total and identical
    /// across runs over the same traffic (P-9: no coin flip).
    pub fn dominant_holder(&self) -> Option<Arc<str>> {
        self.holder_tally
            .iter()
            // `max_by_key` returns the last maximal element; iterating reversed
            // makes that the first key in order, so ties break to the earliest
            // image name deterministically.
            .rev()
            .max_by_key(|(_, count)| **count)
            .map(|(image, _)| Arc::clone(image))
    }

    /// What fragcap itself discarded. Computed, not stored.
    pub fn fragcap_dropped(&self) -> u64 {
        self.buffer_dropped.saturating_add(self.sink_dropped)
    }

    /// Everything lost anywhere, by fragcap or before it. Computed, not stored,
    /// so it cannot disagree with the named counters it sums.
    pub fn total_dropped(&self) -> u64 {
        self.fragcap_dropped()
            .saturating_add(self.source().total_dropped())
    }

    /// Whether anything was lost at all. The question an operator asks first.
    pub fn lost_anything(&self) -> bool {
        self.total_dropped() > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> CaptureStats {
        CaptureStats {
            packets_captured: 184_229,
            packets_attributed: 183_901,
            packets_unattributed: 328,
            buffer_dropped: 5,
            sink_dropped: 2,
            gate_dropped: 9,
            filter_gaps: 2,
            sources: vec![(
                InterfaceId::default(),
                SourceStats {
                    received: 184_240,
                    kernel_dropped: 11,
                    interface_dropped: 3,
                },
            )],
            parse: ParseStats {
                short_header: 4,
                unsupported_transport: 12,
                no_local_endpoint: 1,
                direction_ambiguous: 6,
                ..ParseStats::default()
            },
            holder_tally: BTreeMap::new(),
        }
    }

    // V-6. An individual cause is assertable on its own, which is the property
    // P-4 actually needs. A single aggregate would pass a total assertion and
    // still leave an operator unable to choose a remedy.
    #[test]
    fn each_discard_cause_is_assertable_alone() {
        let s = sample();
        assert_eq!(s.buffer_dropped, 5);
        assert_eq!(s.sink_dropped, 2);
        assert_eq!(s.source().kernel_dropped, 11);
        assert_eq!(s.source().interface_dropped, 3);
    }

    #[test]
    fn totals_are_computed_from_the_named_counters() {
        let s = sample();
        assert_eq!(s.fragcap_dropped(), 7);
        assert_eq!(s.source().total_dropped(), 14);
        assert_eq!(s.total_dropped(), 21);
    }

    #[test]
    fn changing_one_cause_changes_the_total() {
        // The assertion that a stored total would fail: it would not move.
        let mut s = sample();
        let before = s.total_dropped();
        s.sink_dropped += 100;
        assert_eq!(s.total_dropped(), before + 100);
    }

    #[test]
    fn backend_counts_are_not_folded_into_fragcap_counts() {
        let s = sample();
        assert_ne!(
            s.fragcap_dropped(),
            s.total_dropped(),
            "fragcap's own drops must exclude the backend's"
        );
        assert_eq!(s.source().received, 184_240);
    }

    #[test]
    fn a_clean_capture_reports_no_loss() {
        assert!(!CaptureStats::default().lost_anything());
    }

    // Slice 017, FR-002 / P-4. A gate drop is an intended discard (a packet the
    // operator's configuration placed outside the window or beyond a bound), so
    // it is a term of the conservation identity but not of the loss an operator
    // acts on. It must not reach `fragcap_dropped`, `total_dropped`, or
    // `lost_anything`, which separate a slow sink and an undersized driver buffer
    // from a configuration choice.
    #[test]
    fn a_gate_drop_is_not_counted_as_loss() {
        let s = CaptureStats {
            packets_captured: 10,
            gate_dropped: 4,
            ..CaptureStats::default()
        };
        assert_eq!(s.fragcap_dropped(), 0, "a gate drop is not fragcap loss");
        assert_eq!(s.total_dropped(), 0, "a gate drop is not overall loss");
        assert!(!s.lost_anything(), "a gate drop alone is not loss");
    }

    #[test]
    fn any_single_cause_makes_the_capture_lossy() {
        for set in [
            |s: &mut CaptureStats| s.buffer_dropped = 1,
            |s: &mut CaptureStats| s.sink_dropped = 1,
            |s: &mut CaptureStats| {
                s.set_source(
                    InterfaceId::default(),
                    SourceStats {
                        kernel_dropped: 1,
                        ..SourceStats::default()
                    },
                )
            },
            |s: &mut CaptureStats| {
                s.set_source(
                    InterfaceId::default(),
                    SourceStats {
                        interface_dropped: 1,
                        ..SourceStats::default()
                    },
                )
            },
        ] {
            let mut s = CaptureStats::default();
            set(&mut s);
            assert!(s.lost_anything(), "each cause alone must register as loss");
        }
    }

    // FR-036 and SC-008. No parse outcome is a drop, so no parse counter may
    // reach either drop total. Asserted at the type level, before any parser
    // exists to get it wrong.
    // T015, FR-029. The capture-wide view is a sum of its parts and cannot
    // drift from them, and one interface's report is readable on its own, which
    // is what lets an operator tell which driver buffer is undersized.
    #[test]
    fn the_capture_wide_source_view_is_the_sum_of_its_interfaces() {
        let mut s = CaptureStats::default();
        s.set_source(
            InterfaceId::new(0),
            SourceStats {
                received: 100,
                kernel_dropped: 7,
                interface_dropped: 1,
            },
        );
        s.set_source(
            InterfaceId::new(1),
            SourceStats {
                received: 50,
                kernel_dropped: 2,
                interface_dropped: 0,
            },
        );
        assert_eq!(s.source().received, 150);
        assert_eq!(s.source().kernel_dropped, 9);
        assert_eq!(s.source().interface_dropped, 1);
    }

    #[test]
    fn one_interfaces_report_is_readable_on_its_own() {
        let mut s = CaptureStats::default();
        s.set_source(
            InterfaceId::new(0),
            SourceStats {
                kernel_dropped: 7,
                ..SourceStats::default()
            },
        );
        s.set_source(InterfaceId::new(1), SourceStats::default());
        assert_eq!(s.source_for(InterfaceId::new(0)).unwrap().kernel_dropped, 7);
        assert_eq!(s.source_for(InterfaceId::new(1)).unwrap().kernel_dropped, 0);
        assert_eq!(s.source_for(InterfaceId::new(9)), None);
    }

    #[test]
    fn missing_source_row_is_unavailable_even_when_other_interfaces_report_zero() {
        let mut s = CaptureStats::default();
        s.set_source(InterfaceId::new(0), SourceStats::default());
        let expected = [InterfaceId::new(0), InterfaceId::new(1)];
        assert!(!s.source_stats_complete(&expected));
        assert_eq!(s.source().kernel_dropped, 0, "partial known sum only");
        s.set_source(InterfaceId::new(1), SourceStats::default());
        assert!(s.source_stats_complete(&expected));
    }

    #[test]
    fn changing_one_interfaces_report_changes_the_capture_wide_view() {
        // The assertion a stored total would fail: it would not move.
        let mut s = CaptureStats::default();
        s.set_source(InterfaceId::new(0), SourceStats::default());
        let before = s.source().kernel_dropped;
        s.set_source(
            InterfaceId::new(0),
            SourceStats {
                kernel_dropped: 12,
                ..SourceStats::default()
            },
        );
        assert_eq!(s.source().kernel_dropped, before + 12);
    }

    // SC-007. The backend's counts and fragcap's own must stay separable, so
    // that an operator can tell an undersized driver buffer from a slow sink.
    #[test]
    fn a_driver_count_never_reaches_a_fragcap_counter() {
        let mut s = CaptureStats::default();
        s.set_source(
            InterfaceId::new(0),
            SourceStats {
                received: 900,
                kernel_dropped: 40,
                interface_dropped: 5,
            },
        );
        assert_eq!(s.fragcap_dropped(), 0, "no driver count is fragcap's own");
        assert_eq!(s.total_dropped(), 45);

        s.buffer_dropped = 3;
        assert_eq!(s.fragcap_dropped(), 3);
        assert_eq!(
            s.source().kernel_dropped,
            40,
            "a fragcap counter must not alter what the backend reported"
        );
    }

    #[test]
    fn no_parse_counter_contributes_to_any_drop_total() {
        let mut s = CaptureStats::default();
        for i in 0..s.parse.counters().len() {
            let mut p = ParseStats::default();
            // Advance one counter at a time by writing through the same field
            // order `counters` reports, so a field added without being wired
            // in here shows up as a mismatch below rather than passing.
            set_nth(&mut p, i);
            s.parse = p;
            assert_eq!(
                s.fragcap_dropped(),
                0,
                "parse counter {i} reached fragcap's drop total"
            );
            assert_eq!(
                s.total_dropped(),
                0,
                "parse counter {i} reached the overall drop total"
            );
            assert!(!s.lost_anything(), "a parse outcome is not loss");
        }
    }

    fn set_nth(p: &mut ParseStats, n: usize) {
        let fields: [&mut u64; 14] = [
            &mut p.unsupported_link_type,
            &mut p.unsupported_ether_type,
            &mut p.unsupported_address_family,
            &mut p.unsupported_ip_version,
            &mut p.malformed_network_header,
            &mut p.extension_chain_too_long,
            &mut p.no_next_header,
            &mut p.unsupported_transport,
            &mut p.malformed_transport_header,
            &mut p.short_header,
            &mut p.unmatched_fragment,
            &mut p.no_local_endpoint,
            &mut p.direction_ambiguous,
            &mut p.fragment_evicted,
        ];
        *fields[n] = 1;
    }

    #[test]
    fn the_parse_total_counts_rejections_and_nothing_else() {
        let mut p = ParseStats {
            short_header: 3,
            no_local_endpoint: 2,
            ..ParseStats::default()
        };
        assert_eq!(p.rejected(), 5);
        assert!(p.rejected_anything());

        // Neither of these ended without a flow key, so neither is a
        // rejection, and folding them in would overstate the failure rate.
        p.direction_ambiguous = 100;
        p.fragment_evicted = 100;
        assert_eq!(p.rejected(), 5);
    }

    #[test]
    fn an_ambiguous_direction_alone_is_not_a_rejection() {
        let p = ParseStats {
            direction_ambiguous: 9,
            ..ParseStats::default()
        };
        assert_eq!(p.rejected(), 0);
        assert!(!p.rejected_anything());
    }

    #[test]
    fn every_reject_variant_maps_to_a_distinct_counter() {
        // The correspondence P-4 depends on. If two variants ever shared a
        // slot, one cause would be invisible.
        use crate::parse::ParseReject::*;
        let variants = [
            UnsupportedLinkType,
            UnsupportedEtherType,
            UnsupportedAddressFamily,
            UnsupportedIpVersion,
            MalformedNetworkHeader,
            ExtensionChainTooLong,
            NoNextHeader,
            UnsupportedTransport,
            MalformedTransportHeader,
            ShortHeader,
            UnmatchedFragment,
            NoLocalEndpoint,
        ];
        for (i, variant) in variants.into_iter().enumerate() {
            let mut p = ParseStats::default();
            p.record_reject(variant);
            let moved: Vec<usize> = p
                .counters()
                .iter()
                .enumerate()
                .filter(|(_, c)| **c != 0)
                .map(|(n, _)| n)
                .collect();
            assert_eq!(
                moved,
                vec![i],
                "{} moved counters {moved:?}, expected only {i}",
                variant.as_str()
            );
            assert_eq!(p.rejected(), 1);
        }
    }

    // Slice S059, PR #159 review. The tally is owned by the output loop, which
    // sees every admitted packet from every interface, so `absorb` (the per-
    // capture-thread fold) must not touch it: folding it per thread would double
    // count. A capture thread's stats carry an empty tally, and absorbing them
    // leaves the output-owned tally untouched.
    #[test]
    fn absorb_does_not_fold_the_holder_tally() {
        let mut a = CaptureStats::default();
        a.holder_tally.insert(Arc::from("game.exe"), 3);
        let mut b = CaptureStats::default();
        // A per-thread stats value never carries a tally in practice; even if it
        // did, absorb must not merge it.
        b.holder_tally.insert(Arc::from("game.exe"), 4);
        a.absorb(b);
        assert_eq!(
            a.holder_tally.get("game.exe"),
            Some(&3),
            "absorb leaves the holder tally untouched"
        );
    }

    // Slice S059, FR-005. The tally is additive: it reaches no drop total and
    // no loss verdict, so adding to it cannot make a clean capture look lossy.
    #[test]
    fn the_holder_tally_is_never_counted_as_loss() {
        let mut s = CaptureStats {
            packets_captured: 10,
            packets_attributed: 10,
            ..CaptureStats::default()
        };
        s.holder_tally.insert(Arc::from("game.exe"), 10);
        assert_eq!(s.fragcap_dropped(), 0, "the tally is not fragcap loss");
        assert_eq!(s.total_dropped(), 0, "the tally is not overall loss");
        assert!(!s.lost_anything(), "an attributed run is not lossy");
    }

    // Slice S059. The dominant image is the greatest count, and a two-way tie
    // resolves deterministically to the earlier key so promotion is never a
    // coin flip (P-9).
    #[test]
    fn the_dominant_holder_is_the_greatest_count_with_a_total_tiebreak() {
        assert_eq!(CaptureStats::default().dominant_holder(), None);

        let mut clear = CaptureStats::default();
        clear.holder_tally.insert(Arc::from("game.exe"), 20);
        clear.holder_tally.insert(Arc::from("launcher.exe"), 5);
        assert_eq!(clear.dominant_holder().as_deref(), Some("game.exe"));

        // A tie between "aaa" and "zzz" resolves to the earlier ordered key on
        // every run, whichever order they were inserted.
        let mut tie = CaptureStats::default();
        tie.holder_tally.insert(Arc::from("zzz.exe"), 9);
        tie.holder_tally.insert(Arc::from("aaa.exe"), 9);
        assert_eq!(tie.dominant_holder().as_deref(), Some("aaa.exe"));
    }

    // Slice S059. The tally participates in equality, so two runs with a
    // different observed holder are not equal (which a golden diff relies on
    // being false-positive-free elsewhere, but here proves the field is live).
    #[test]
    fn the_holder_tally_participates_in_equality() {
        let mut a = CaptureStats::default();
        a.holder_tally.insert(Arc::from("game.exe"), 1);
        let b = CaptureStats::default();
        assert_ne!(a, b);
        let mut c = CaptureStats::default();
        c.holder_tally.insert(Arc::from("game.exe"), 1);
        assert_eq!(a, c);
    }

    #[test]
    fn unattributed_packets_are_counted_not_dropped() {
        // P-4: unattributed packets are retained and marked. They appear in
        // their own counter and in none of the drop counters.
        let s = sample();
        assert_eq!(s.packets_unattributed, 328);
        assert_eq!(
            s.packets_attributed + s.packets_unattributed,
            s.packets_captured
        );
    }
}
