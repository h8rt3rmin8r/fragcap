// SPDX-License-Identifier: Apache-2.0

//! The join, and the value it reads.
//!
//! Specification section 11.1 makes attribution a two-stage lookup: endpoint to
//! process identifier through the socket table, and process identifier to image
//! name and role through the process tree. This module is stage one plus the
//! naming half of stage two; roles arrive with slice S12.
//!
//! Everything here is a pure function of a value. An [`AttributionIndex`] holds
//! a socket table, the names resolved for the identifiers in it, and the
//! retention map of specification section 11.4, and answers questions about a
//! flow at an instant. It performs no I/O, takes no lock, and reads no clock.
//!
//! # Why the order is spelled out
//!
//! More than one table entry can match one flow: a wildcard bind and a specific
//! bind on the same port, or two sockets that held the same port at different
//! times. "Prefer the more exact match" reads as settled and is not. An
//! implementation that iterates the platform's rows and takes the first hit
//! produces an answer that depends on row order, and therefore changes between
//! runs over identical traffic. [`MatchRank`] and the tiebreaks below make the
//! order total within one owner's rows. They cannot turn competing process
//! identifiers into proof of ownership; such a lookup remains unattributed.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use arc_swap::ArcSwap;
use fragcap_core::attribution::{Attribution, Fidelity};
use fragcap_core::flow::{AttributionKey, Endpoint, FlowKey, OwnedEndpoint, Proto};
use fragcap_core::packet::Timestamp;

use crate::table::{SocketTable, SocketTableEntry};

/// How exactly a table entry matched a flow, most exact first.
///
/// The variants are ordered, and the derived `Ord` is load-bearing: a smaller
/// rank is a better match. They are mutually exclusive by construction, because
/// [`rank_of`] tests them in order and the first that holds fixes the answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchRank {
    /// TCP, local and remote both equal. The table carried both endpoints and
    /// both agreed, which is as certain as this join gets.
    BothEndpoints,
    /// The local address and port matched exactly.
    ExactLocal,
    /// The entry is bound to a wildcard address of the same family, on the
    /// port the flow used. Specification section 8.4: the table reports the
    /// bind address rather than the address a datagram arrived on.
    WildcardBind,
    /// An IPv6 wildcard bind against an IPv4 local endpoint. A dual-stack
    /// socket, which `AttributionKey::local_matches_bind` names slice S10 as
    /// the owner of.
    DualStack,
}

/// The rank at which `entry` matches `key`, or `None` if it does not.
///
/// The wildcard and dual-stack allowances are UDP only. A TCP entry carries
/// both endpoints, so an exact local match is available and a looser rule would
/// only add false positives; `AttributionKey` already encodes that, and this
/// function does not widen it.
pub fn socket_match_rank(entry: &SocketTableEntry, key: &FlowKey) -> Option<MatchRank> {
    if entry.proto != key.proto {
        return None;
    }
    let akey = key.attribution_key();
    match akey {
        AttributionKey::Pair(local, remote) => {
            // TCP. Both endpoints or nothing.
            if entry.local == local && entry.remote == Some(remote) {
                Some(MatchRank::BothEndpoints)
            } else {
                None
            }
        }
        AttributionKey::Local(local) => {
            // UDP. The local endpoint alone, and never against a remote.
            if entry.local == local {
                return Some(MatchRank::ExactLocal);
            }
            if entry.local.port() != local.port() {
                return None;
            }
            match (entry.local.ip(), local.ip()) {
                (IpAddr::V4(bind), IpAddr::V4(_)) if bind.is_unspecified() => {
                    Some(MatchRank::WildcardBind)
                }
                (IpAddr::V6(bind), IpAddr::V6(_)) if bind.is_unspecified() => {
                    Some(MatchRank::WildcardBind)
                }
                // The dual-stack case. An IPv6 wildcard bind accepts IPv4
                // traffic, and the table reports the bind rather than the
                // address the datagram arrived on.
                //
                // Appendix D found no focal title relying on this, which makes
                // the rule unexercised by them rather than wrong. Refusing it
                // would make a whole class of sockets silently unattributable,
                // and a silent unattributable class is worse than a rare
                // imprecise match that ranks below every exact one.
                (IpAddr::V6(bind), IpAddr::V4(_)) if bind.is_unspecified() => {
                    Some(MatchRank::DualStack)
                }
                _ => None,
            }
        }
    }
}

/// A table entry that matched, with its rank.
#[derive(Clone, Copy, Debug)]
struct Candidate<'a> {
    entry: &'a SocketTableEntry,
    rank: MatchRank,
}

/// A socket-table answer must distinguish no match from competing owners.
/// Falling through to retained ownership after a live conflict would turn an
/// observed ambiguity into a confident but potentially wrong attribution.
enum OwnerLookup<T> {
    Missing,
    Unique(T),
    Ambiguous,
}

/// Why one immutable socket-table snapshot did or did not identify an owner.
/// This is an opt-in diagnostic classification, never an attribution authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerResolutionCause {
    ResolvedLive,
    ResolvedRetained,
    NoMatchingRow,
    CreatedAfterPacket,
    RetentionExpired,
    NoEligibleRow,
    PidZeroUnproven,
    LiveCrossOwner,
    LiveRetainedCrossOwner,
    RetainedCrossOwner,
    RetainedUdpUnproven,
}

impl OwnerResolutionCause {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ResolvedLive => "resolved_live",
            Self::ResolvedRetained => "resolved_retained",
            Self::NoMatchingRow => "no_matching_row",
            Self::CreatedAfterPacket => "created_after_packet",
            Self::RetentionExpired => "retention_expired",
            Self::NoEligibleRow => "no_eligible_row",
            Self::PidZeroUnproven => "pid_zero_unproven",
            Self::LiveCrossOwner => "live_cross_owner",
            Self::LiveRetainedCrossOwner => "live_retained_cross_owner",
            Self::RetainedCrossOwner => "retained_cross_owner",
            Self::RetainedUdpUnproven => "retained_udp_unproven",
        }
    }
}

/// An attribution for an observed identifier, named if a name was known.
///
/// A free function rather than a method, because the retained path takes its
/// name from the retained record and the live path takes it from the current
/// name map, and neither should be able to reach the other's source by
/// accident.
fn attribution(
    pid: u32,
    name: Option<Arc<str>>,
    fidelity: Fidelity,
    created: Option<Timestamp>,
) -> Attribution {
    match name {
        Some(name) => Attribution {
            pid,
            process: name,
            role: None,
            stage: None,
            fidelity,
            socket_created_at: created,
        },
        // No name was resolved. The attribution is produced anyway, carrying
        // the identifier, because the identifier is what was observed.
        // Constitution P-9 and requirement FR-032: reporting nothing here would
        // discard an observation because a convenience could not be supplied.
        None => Attribution {
            socket_created_at: created,
            ..Attribution::new(pid, "", fidelity)
        },
    }
}

/// The total order over candidates. Smaller is better.
///
/// Three terms, applied in order:
///
/// 1. The rank. A more exact match always wins.
/// 2. The creation instant, latest first, with `None` last. It selects the
///    best row among one owner's eligible sockets. It does not resolve two
///    different owners that could both have sent the packet.
/// 3. The process identifier, ascending. This decides nothing meaningful and
///    exists only so the order is total rather than dependent on the order the
///    platform reported its rows in. A caller must reject eligible cross-owner
///    candidates instead of presenting this tiebreak as ownership proof.
fn better(a: &Candidate<'_>, b: &Candidate<'_>) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match a.rank.cmp(&b.rank) {
        Ordering::Equal => {}
        other => return other,
    }
    // Latest creation first; `None` sorts after every `Some`.
    let by_created = match (a.entry.created, b.entry.created) {
        (Some(x), Some(y)) => y.as_nanos().cmp(&x.as_nanos()),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    };
    match by_created {
        Ordering::Equal => {}
        other => return other,
    }
    match a.entry.pid.cmp(&b.entry.pid) {
        // Both arbitrary, and both here only so the order is total. The remote
        // is the last discriminator two otherwise identical rows can have, and
        // it matters because retained candidates are iterated from a hash map:
        // an order that merely happens to be total in practice would leave the
        // answer dependent on hash iteration order in the case where it is not.
        Ordering::Equal => a.entry.remote.cmp(&b.entry.remote),
        other => other,
    }
}

/// The identity of one socket, for retention purposes.
///
/// Not the endpoint. An endpoint is a protocol, an address, and a port, and
/// several sockets can occupy one: a server holds a row per client on a single
/// local port, and a reused port is two sockets in sequence. Keying retention
/// by endpoint would keep exactly one of them, chosen by whichever row the
/// platform happened to report last, and lose the rest.
///
/// The remote participates so that concurrent TCP connections on one local port
/// are distinct. The owner participates so that a port reused by a different
/// process is two records rather than one overwriting the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RetainedKey {
    pub proto: Proto,
    pub local: SocketAddr,
    pub remote: Option<SocketAddr>,
    pub pid: u32,
}

impl RetainedKey {
    pub fn of(entry: &SocketTableEntry) -> Self {
        RetainedKey {
            proto: entry.proto,
            local: entry.local,
            remote: entry.remote,
            pid: entry.pid,
        }
    }
}

/// A socket that has left the table but is still resolvable.
///
/// Specification section 11.4. Retention exists because capture and socket
/// table observation are not synchronized: a connection closing produces final
/// packets processed after the socket has gone, and discarding attribution at
/// that instant would leave the tail of every connection unattributed.
///
/// Carries the whole table row rather than a summary of it. That is what lets
/// retention resolve by exactly the rules the live path uses, including the
/// wildcard and dual-stack allowances: a socket bound to `0.0.0.0:30000` is
/// retained under that bind, and a packet on `192.0.2.10:30000` has to reach it
/// through the same matcher that reached it while the socket was live.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetainedEntry {
    /// The row as the table last reported it.
    pub entry: SocketTableEntry,
    /// When this socket was last observed *present* in a table.
    ///
    /// Not the instant of the refresh that noticed it gone. Those differ by up
    /// to one interval, and measuring from the later one would make a thirty
    /// second window silently thirty-one seconds. A retained answer carries a
    /// marked risk of being wrong, and quietly widening the window that
    /// produces them widens that risk without saying so.
    pub last_seen: Timestamp,
    /// The image name as it was known while the socket was live.
    ///
    /// Captured rather than looked up later, and this is load-bearing twice
    /// over. A process that has exited is no longer in an enumeration, so a
    /// later lookup would find nothing and the retained attribution would lose
    /// a name it once had. Worse, the platform reuses process identifiers, so a
    /// later lookup could find a *different* process and attach its name to
    /// this connection, which is a confidently wrong report of the kind
    /// constitution P-9 exists to prevent.
    pub name: Option<Arc<str>>,
}

impl RetainedEntry {
    pub fn key(&self) -> RetainedKey {
        RetainedKey::of(&self.entry)
    }
}

/// Sockets that have left the table, with their last known owner and name.
pub type RetentionMap = HashMap<RetainedKey, RetainedEntry>;

/// The published value a lookup reads.
///
/// Everything an answer can contain is in here before the lookup begins: the
/// table, the names, and the retention map. That is requirement SC-015, and it
/// is what makes specification section 11.6's promise, that attribution lookup
/// never blocks packet acquisition, true rather than aspirational.
#[derive(Clone, Debug, Default)]
pub struct AttributionIndex {
    table: SocketTable,
    names: HashMap<u32, Arc<str>>,
    retained: RetentionMap,
    retention: i64,
}

impl AttributionIndex {
    pub fn new(
        table: SocketTable,
        names: HashMap<u32, Arc<str>>,
        retained: RetentionMap,
        retention_nanos: i64,
    ) -> Self {
        AttributionIndex {
            table,
            names,
            retained,
            retention: retention_nanos,
        }
    }

    pub fn table(&self) -> &SocketTable {
        &self.table
    }

    pub fn retained(&self) -> &RetentionMap {
        &self.retained
    }

    /// Who owned this flow at `at`, if it can be determined.
    ///
    /// `at` is the packet's own instant and never the present moment.
    /// Specification section 11.4 is explicit that the question is always who
    /// owned this flow *then*.
    pub fn resolve(&self, key: &FlowKey, at: Timestamp) -> Option<Attribution> {
        // The current table is stronger evidence than retention, but neither
        // a newer creation time nor live status identifies the sender when
        // eligible rows from different owners can describe this packet.
        match self.best_live(key, at) {
            OwnerLookup::Ambiguous => None,
            OwnerLookup::Unique(entry) => {
                // A retained row may still have owned a packet timestamped
                // before the refresh that observed its disappearance. A newer
                // live row is not proof that the older owner had already
                // closed at this packet's instant.
                let competing_retained = self.retained.values().any(|r| {
                    r.entry.pid != entry.pid
                        && self.within_retention(r, at)
                        && Self::existed_by(r.entry.created, at)
                        && socket_match_rank(&r.entry, key).is_some()
                });
                if competing_retained || entry.pid == 0 {
                    // The OS can expose a closing socket under PID 0. That
                    // row is real evidence of the tuple, but PID 0 is not a
                    // proven process owner. Keep it in the index so it still
                    // blocks an unjustified retained-owner promotion.
                    None
                } else {
                    let name = self.names.get(&entry.pid).cloned();
                    Some(attribution(entry.pid, name, Fidelity::Live, entry.created))
                }
            }
            OwnerLookup::Missing => {
                // The retained answer takes its name from the record rather
                // than from the current name map, because the process may be
                // gone and its identifier may already belong to another one.
                match self.best_retained(key, at) {
                    // A UDP table row proves a bind only while it is live.
                    // After close, another process can reuse the same local
                    // endpoint and send a datagram between table snapshots.
                    // UDP has no connection event to prove which generation
                    // sent this packet, even when the remote peer matches.
                    OwnerLookup::Unique(r) if r.entry.pid != 0 && key.proto != Proto::Udp => {
                        Some(attribution(
                            r.entry.pid,
                            r.name.clone(),
                            Fidelity::Retained,
                            r.entry.created,
                        ))
                    }
                    OwnerLookup::Unique(_) => None,
                    OwnerLookup::Missing | OwnerLookup::Ambiguous => None,
                }
            }
        }
    }

    /// Explain a resolution from this exact published value. Call only from a
    /// bounded opt-in trace: the normal packet path must not repeat the join.
    pub fn resolution_cause(
        &self,
        key: &FlowKey,
        at: Timestamp,
        resolved: Option<&Attribution>,
    ) -> OwnerResolutionCause {
        if let Some(owner) = resolved {
            return match owner.fidelity {
                Fidelity::Live => OwnerResolutionCause::ResolvedLive,
                Fidelity::Retained => OwnerResolutionCause::ResolvedRetained,
                _ => OwnerResolutionCause::NoEligibleRow,
            };
        }
        match self.best_live(key, at) {
            OwnerLookup::Ambiguous => return OwnerResolutionCause::LiveCrossOwner,
            OwnerLookup::Unique(entry) => {
                if self.retained.values().any(|retained| {
                    retained.entry.pid != entry.pid
                        && self.within_retention(retained, at)
                        && Self::existed_by(retained.entry.created, at)
                        && socket_match_rank(&retained.entry, key).is_some()
                }) {
                    return OwnerResolutionCause::LiveRetainedCrossOwner;
                }
                if entry.pid == 0 {
                    return OwnerResolutionCause::PidZeroUnproven;
                }
                // A successful unique live row cannot yield `None`; keep an
                // explicit diagnostic if the caller ever violates that contract.
                return OwnerResolutionCause::NoEligibleRow;
            }
            OwnerLookup::Missing => {}
        }
        match self.best_retained(key, at) {
            OwnerLookup::Ambiguous => return OwnerResolutionCause::RetainedCrossOwner,
            OwnerLookup::Unique(r) if r.entry.pid == 0 => {
                return OwnerResolutionCause::PidZeroUnproven;
            }
            OwnerLookup::Unique(_) if key.proto == Proto::Udp => {
                return OwnerResolutionCause::RetainedUdpUnproven;
            }
            OwnerLookup::Unique(_) => return OwnerResolutionCause::NoEligibleRow,
            OwnerLookup::Missing => {}
        }
        if !self.carries(key) {
            return OwnerResolutionCause::NoMatchingRow;
        }
        if self.table.entries().iter().any(|entry| {
            socket_match_rank(entry, key).is_some() && !Self::existed_by(entry.created, at)
        }) || self.retained.values().any(|retained| {
            socket_match_rank(&retained.entry, key).is_some()
                && !Self::existed_by(retained.entry.created, at)
        }) {
            return OwnerResolutionCause::CreatedAfterPacket;
        }
        if self.retained.values().any(|retained| {
            socket_match_rank(&retained.entry, key).is_some()
                && !self.within_retention(retained, at)
        }) {
            return OwnerResolutionCause::RetentionExpired;
        }
        OwnerResolutionCause::NoEligibleRow
    }

    /// Whether the index carries any socket, live or retained, that this flow
    /// could match.
    ///
    /// Requirement FR-014: an unresolved lookup on an endpoint the index does
    /// not carry is what triggers a refresh, and a lookup on an endpoint the
    /// index does carry is a flow that is simply not attributable, which
    /// triggers nothing.
    ///
    /// Asked through the same matcher both resolution paths use, so a wildcard
    /// bind counts as carrying the flows it would answer for.
    pub fn carries(&self, key: &FlowKey) -> bool {
        self.table
            .entries()
            .iter()
            .any(|e| socket_match_rank(e, key).is_some())
            || self
                .retained
                .values()
                .any(|r| socket_match_rank(&r.entry, key).is_some())
    }

    /// Every endpoint believed active at `at`: those in the table, plus those
    /// still inside the retention window. Requirement FR-023.
    ///
    /// Sorted, because the retained half is iterated from a hash map and a
    /// report whose order changes between runs over identical state is a report
    /// that cannot be diffed.
    pub fn endpoints(&self, at: Timestamp) -> Vec<Endpoint> {
        let mut out: Vec<Endpoint> = self.table.entries().iter().map(|e| e.endpoint()).collect();
        for r in self.retained.values() {
            let endpoint = r.entry.endpoint();
            if self.within_retention(r, at) && !out.contains(&endpoint) {
                out.push(endpoint);
            }
        }
        out.sort_by_key(|e| (e.proto, e.addr));
        out
    }

    /// Every active endpoint at `at`, each paired with the process identifier
    /// that owns it. Slice 015.
    ///
    /// Mirrors [`Self::endpoints`] but keeps the owning identifier the plain
    /// endpoint list drops, so the phase-two narrowing of specification section
    /// 12.2 can restrict the filter to endpoints belonging to profiled
    /// processes. The owner is the table entry's or retained record's `pid`,
    /// which for UDP is the owning module the socket table reports (specification
    /// appendix D), the only identifier a wildcard-bound datagram socket can be
    /// joined by. PID 0 remains an observed row but projects as unknown owner.
    pub fn endpoints_owned(&self, at: Timestamp) -> Vec<OwnedEndpoint> {
        let mut out: Vec<OwnedEndpoint> = self
            .table
            .entries()
            .iter()
            .map(|e| OwnedEndpoint::new(e.endpoint(), (e.pid != 0).then_some(e.pid)))
            .collect();
        for r in self.retained.values() {
            if !self.within_retention(r, at) {
                continue;
            }
            // Deduplicate on the whole (endpoint, owner) pair, not the endpoint
            // alone. A socket retained under one owner and a live socket that has
            // reused the same local endpoint under a different owner are distinct
            // candidates and both must survive: if a profiled connection is
            // retained on a port an unprofiled process now holds, collapsing by
            // endpoint would keep only the live unprofiled owner, the profiled
            // owner would be filtered out of the narrowed set, and late packets
            // from the retained connection would leave the filter with no
            // filter_gaps recorded, because the endpoint left the wanted set
            // rather than being briefly excluded from it. Found in review of pull
            // request 24. The profile filter (RoleStampingAttributor) keeps the
            // profiled owner and deduplicates the endpoints that survive.
            let owned = OwnedEndpoint::new(
                r.entry.endpoint(),
                (r.entry.pid != 0).then_some(r.entry.pid),
            );
            if !out.contains(&owned) {
                out.push(owned);
            }
        }
        out.sort_by_key(|o| (o.endpoint.proto, o.endpoint.addr, o.owner));
        out
    }

    fn best_live(&self, key: &FlowKey, at: Timestamp) -> OwnerLookup<&SocketTableEntry> {
        let mut best: Option<Candidate<'_>> = None;
        let mut owner = None;
        let mut ambiguous = false;
        for entry in self.table.entries() {
            if !Self::existed_by(entry.created, at) {
                continue;
            }
            let Some(rank) = socket_match_rank(entry, key) else {
                continue;
            };
            if owner.is_some_and(|pid| pid != entry.pid) {
                ambiguous = true;
            }
            owner = Some(entry.pid);
            let candidate = Candidate { entry, rank };
            if best
                .as_ref()
                .is_none_or(|current| better(&candidate, current).is_lt())
            {
                best = Some(candidate);
            }
        }
        if ambiguous {
            OwnerLookup::Ambiguous
        } else {
            best.map_or(OwnerLookup::Missing, |candidate| {
                OwnerLookup::Unique(candidate.entry)
            })
        }
    }

    /// The best retained socket for this flow, provided all eligible rows
    /// identify one owner.
    ///
    /// This deliberately mirrors [`Self::best_live`] rather than implementing a
    /// simpler lookup, and the review of pull request 13 is why. The first
    /// version keyed retention by endpoint and looked up the packet's own local
    /// address, which quietly did two wrong things. A socket bound to a
    /// wildcard address was retained under the wildcard and looked up under the
    /// concrete address, so every flow that resolved through the section 8.4
    /// wildcard allowance while live became unattributable the instant the
    /// socket closed, which is the whole class of UDP game sockets. And a local
    /// endpoint held by more than one socket kept only whichever row the
    /// platform reported last, so the tails of the others were lost and the
    /// creation-time ordering that FR-008a establishes did not survive into
    /// retention at all.
    ///
    /// Retention differs from the live table in two ways: the answer is marked
    /// `Retained`, and an entry past its grace period is not a candidate.
    fn best_retained(&self, key: &FlowKey, at: Timestamp) -> OwnerLookup<&RetainedEntry> {
        let mut best: Option<(&RetainedEntry, MatchRank)> = None;
        let mut owner = None;
        let mut ambiguous = false;
        for r in self.retained.values() {
            if !self.within_retention(r, at) || !Self::existed_by(r.entry.created, at) {
                continue;
            }
            let rank = match socket_match_rank(&r.entry, key) {
                Some(rank) => rank,
                None => continue,
            };
            let candidate = Candidate {
                entry: &r.entry,
                rank,
            };
            if owner.is_some_and(|pid| pid != r.entry.pid) {
                ambiguous = true;
            }
            owner = Some(r.entry.pid);
            let replace = match best {
                None => true,
                Some((current, current_rank)) => {
                    let incumbent = Candidate {
                        entry: &current.entry,
                        rank: current_rank,
                    };
                    better(&candidate, &incumbent) == std::cmp::Ordering::Less
                }
            };
            if replace {
                best = Some((r, rank));
            }
        }
        if ambiguous {
            OwnerLookup::Ambiguous
        } else {
            best.map_or(OwnerLookup::Missing, |(r, _)| OwnerLookup::Unique(r))
        }
    }

    fn within_retention(&self, r: &RetainedEntry, at: Timestamp) -> bool {
        let elapsed = at.nanos_since(r.last_seen);
        // A packet from before the endpoint was last seen is inside the window
        // trivially: the endpoint was present then. Only elapsed time past the
        // grace period expires it.
        elapsed < self.retention
    }

    /// Whether a socket that reports `created` could have existed at `at`.
    ///
    /// Requirement FR-009. A socket created after the packet cannot have owned
    /// it, and rejecting it is the only mechanism available that tells the
    /// previous owner of a reused port from the current one. An entry with no
    /// reported creation instant is not excluded: absence of evidence is not
    /// evidence, and excluding it would unattribute every socket on a platform
    /// that reports no creation time at all.
    fn existed_by(created: Option<Timestamp>, at: Timestamp) -> bool {
        match created {
            Some(c) => c.as_nanos() <= at.as_nanos(),
            None => true,
        }
    }
}

/// The section 11.6 publication cell.
///
/// The control thread builds a new index on each refresh and publishes it
/// atomically; any number of capture threads read the current one without
/// locking. That is the whole of specification section 11.6, and it is why this
/// is a separate type rather than a private field of the attributor: a test
/// that demonstrates concurrent resolution across a publication has to publish
/// from one thread while others read, which a `&mut self` method on a shared
/// object cannot express. Slice S13's control thread needs the same seam.
#[derive(Debug, Default)]
pub struct PublishedIndex(ArcSwap<AttributionIndex>);

impl PublishedIndex {
    pub fn new(index: AttributionIndex) -> Self {
        PublishedIndex(ArcSwap::from_pointee(index))
    }

    /// The current index. Wait-free: an atomic load, no lock taken and none
    /// waited on.
    ///
    /// The returned handle stays valid across a subsequent [`Self::publish`],
    /// so a lookup in progress is unaffected by one.
    pub fn load(&self) -> Arc<AttributionIndex> {
        self.0.load_full()
    }

    /// Replace the index as a whole. A reader sees either the whole old index
    /// or the whole new one, never a mixture.
    pub fn publish(&self, index: AttributionIndex) {
        self.0.store(Arc::new(index));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::SocketTableEntry;

    fn addr(s: &str) -> SocketAddr {
        s.parse().expect("test address must parse")
    }

    fn tcp_key() -> FlowKey {
        FlowKey::new(
            Proto::Tcp,
            addr("192.0.2.10:51000"),
            addr("198.51.100.5:443"),
        )
    }

    fn udp_key() -> FlowKey {
        FlowKey::new(
            Proto::Udp,
            addr("192.0.2.10:30000"),
            addr("198.51.100.5:5055"),
        )
    }

    fn at(n: i64) -> Timestamp {
        Timestamp::from_nanos(n)
    }

    fn names(pairs: &[(u32, &str)]) -> HashMap<u32, Arc<str>> {
        pairs.iter().map(|(p, n)| (*p, Arc::from(*n))).collect()
    }

    /// An index over declared entries, with a thirty second retention and no
    /// retained endpoints.
    fn index(entries: Vec<SocketTableEntry>, named: &[(u32, &str)]) -> AttributionIndex {
        AttributionIndex::new(
            SocketTable::new(at(0), entries),
            names(named),
            RetentionMap::new(),
            30_000_000_000,
        )
    }

    // --- FR-005, FR-006: the per-protocol match rules -------------------

    #[test]
    fn tcp_matches_on_both_endpoints() {
        let i = index(
            vec![SocketTableEntry::tcp(
                addr("192.0.2.10:51000"),
                addr("198.51.100.5:443"),
                42,
            )],
            &[(42, "eso64.exe")],
        );
        let a = i.resolve(&tcp_key(), at(100)).expect("the entry matches");
        assert_eq!(a.pid, 42);
        assert_eq!(&*a.process, "eso64.exe");
        assert_eq!(a.fidelity, Fidelity::Live);
    }

    #[test]
    fn tcp_does_not_match_on_the_local_endpoint_alone() {
        // A different peer on the same local port is a different flow.
        let i = index(
            vec![SocketTableEntry::tcp(
                addr("192.0.2.10:51000"),
                addr("203.0.113.9:443"),
                42,
            )],
            &[],
        );
        assert_eq!(i.resolve(&tcp_key(), at(100)), None);
    }

    #[test]
    fn udp_matches_on_the_local_endpoint_alone() {
        let i = index(
            vec![SocketTableEntry::udp(addr("192.0.2.10:30000"), 43)],
            &[(43, "game.exe")],
        );
        assert_eq!(i.resolve(&udp_key(), at(100)).expect("matches").pid, 43);
    }

    #[test]
    fn udp_never_matches_against_a_remote() {
        // The same local endpoint, any peer at all. If a remote ever entered
        // the UDP comparison this would start failing for some peers.
        let i = index(
            vec![SocketTableEntry::udp(addr("192.0.2.10:30000"), 43)],
            &[],
        );
        for peer in ["198.51.100.5:5055", "203.0.113.9:1", "192.0.2.99:65535"] {
            let key = FlowKey::new(Proto::Udp, addr("192.0.2.10:30000"), addr(peer));
            assert!(i.resolve(&key, at(100)).is_some(), "peer {peer}");
        }
    }

    #[test]
    fn a_flow_never_matches_an_entry_of_the_other_protocol() {
        let i = index(
            vec![SocketTableEntry::udp(addr("192.0.2.10:51000"), 43)],
            &[],
        );
        assert_eq!(
            i.resolve(&tcp_key(), at(100)),
            None,
            "the protocol participates in the match"
        );
    }

    // --- FR-007: wildcard and dual-stack --------------------------------

    #[test]
    fn a_udp_wildcard_bind_matches_a_specific_local_address() {
        let i = index(vec![SocketTableEntry::udp(addr("0.0.0.0:30000"), 9)], &[]);
        assert_eq!(i.resolve(&udp_key(), at(100)).expect("matches").pid, 9);
    }

    #[test]
    fn a_wildcard_bind_still_requires_the_port_to_match() {
        let i = index(vec![SocketTableEntry::udp(addr("0.0.0.0:30001"), 9)], &[]);
        assert_eq!(i.resolve(&udp_key(), at(100)), None);
    }

    #[test]
    fn an_ipv6_wildcard_bind_matches_an_ipv6_local_endpoint() {
        let i = index(vec![SocketTableEntry::udp(addr("[::]:30000"), 9)], &[]);
        let key = FlowKey::new(
            Proto::Udp,
            addr("[2001:db8::10]:30000"),
            addr("[2001:db8::5]:5055"),
        );
        assert_eq!(i.resolve(&key, at(100)).expect("matches").pid, 9);
    }

    // The case `AttributionKey::local_matches_bind` names slice S10 as owner of.
    #[test]
    fn a_dual_stack_bind_matches_ipv4_traffic() {
        let i = index(vec![SocketTableEntry::udp(addr("[::]:30000"), 9)], &[]);
        assert_eq!(
            i.resolve(&udp_key(), at(100))
                .expect("dual stack matches")
                .pid,
            9
        );
    }

    #[test]
    fn a_specific_bind_beats_a_dual_stack_bind_for_one_owner() {
        let i = index(
            vec![
                SocketTableEntry::udp(addr("[::]:30000"), 7),
                SocketTableEntry::udp(addr("192.0.2.10:30000"), 7),
            ],
            &[],
        );
        assert_eq!(
            i.resolve(&udp_key(), at(100)).expect("matches").pid,
            7,
            "the exact local match outranks the dual-stack allowance"
        );
    }

    #[test]
    fn competing_specific_and_dual_stack_owners_cannot_be_resolved_from_udp_table() {
        let i = index(
            vec![
                SocketTableEntry::udp(addr("[::]:30000"), 9),
                SocketTableEntry::udp(addr("192.0.2.10:30000"), 7),
            ],
            &[],
        );
        assert_eq!(i.resolve(&udp_key(), at(100)), None);
    }

    #[test]
    fn a_tcp_entry_does_not_take_the_wildcard_allowance() {
        let i = index(
            vec![SocketTableEntry::tcp(
                addr("0.0.0.0:51000"),
                addr("198.51.100.5:443"),
                9,
            )],
            &[],
        );
        assert_eq!(
            i.resolve(&tcp_key(), at(100)),
            None,
            "TCP carries both endpoints, so a looser rule would only add false positives"
        );
    }

    // --- FR-009: the creation instant filter -----------------------------

    #[test]
    fn a_socket_created_after_the_packet_does_not_match_it() {
        for proto in [Proto::Tcp, Proto::Udp] {
            let entry = match proto {
                Proto::Tcp => {
                    SocketTableEntry::tcp(addr("192.0.2.10:51000"), addr("198.51.100.5:443"), 1)
                }
                Proto::Udp => SocketTableEntry::udp(addr("192.0.2.10:30000"), 1),
            }
            .created_at(at(500));
            let key = match proto {
                Proto::Tcp => tcp_key(),
                Proto::Udp => udp_key(),
            };
            let i = index(vec![entry], &[]);
            assert!(i.resolve(&key, at(600)).is_some(), "{proto:?} after");
            assert_eq!(i.resolve(&key, at(400)), None, "{proto:?} before");
            assert!(
                i.resolve(&key, at(500)).is_some(),
                "{proto:?} at the instant of creation"
            );
        }
    }

    #[test]
    fn an_entry_with_no_creation_instant_still_matches() {
        // Absence of evidence is not evidence. Excluding these would
        // unattribute every socket on a platform that reports no creation time.
        let i = index(
            vec![SocketTableEntry::udp(addr("192.0.2.10:30000"), 1)],
            &[],
        );
        assert!(i.resolve(&udp_key(), at(0)).is_some());
        assert!(i.resolve(&udp_key(), at(i64::MAX)).is_some());
    }

    // --- FR-008, FR-008a, FR-008b: ordering without false ownership ------

    #[test]
    fn creation_filters_future_sockets_but_not_competing_owners() {
        // Three sockets may have held this UDP endpoint. Creation timestamps
        // exclude future rows, but do not prove when an older row closed.
        let i = index(
            vec![
                SocketTableEntry::udp(addr("192.0.2.10:30000"), 1).created_at(at(100)),
                SocketTableEntry::udp(addr("192.0.2.10:30000"), 2).created_at(at(200)),
                SocketTableEntry::udp(addr("192.0.2.10:30000"), 3).created_at(at(300)),
            ],
            &[],
        );
        assert_eq!(i.resolve(&udp_key(), at(250)), None);
        assert_eq!(i.resolve(&udp_key(), at(350)), None);
        assert_eq!(i.resolve(&udp_key(), at(150)).expect("matches").pid, 1);
    }

    #[test]
    fn an_entry_with_a_creation_instant_outranks_one_without_for_the_same_owner() {
        let i = index(
            vec![
                SocketTableEntry::udp(addr("192.0.2.10:30000"), 5),
                SocketTableEntry::udp(addr("192.0.2.10:30000"), 5).created_at(at(10)),
            ],
            &[],
        );
        let answer = i.resolve(&udp_key(), at(100)).expect("matches");
        assert_eq!(answer.pid, 5);
        assert_eq!(answer.socket_created_at, Some(at(10)));
    }

    // SC-014. The test a first-hit matcher fails.
    #[test]
    fn permuting_the_table_changes_no_answer() {
        let entries = vec![
            SocketTableEntry::udp(addr("[::]:30000"), 40),
            SocketTableEntry::udp(addr("0.0.0.0:30000"), 30),
            SocketTableEntry::udp(addr("192.0.2.10:30000"), 20).created_at(at(50)),
            SocketTableEntry::udp(addr("192.0.2.10:30000"), 10).created_at(at(50)),
            SocketTableEntry::udp(addr("192.0.2.10:30000"), 25).created_at(at(60)),
        ];
        // Every rotation, and the reverse of each, which covers enough
        // orderings to catch any rule that depends on position.
        let expected = index(entries.clone(), &[]).resolve(&udp_key(), at(100));
        assert_eq!(expected, None, "competing owners remain unattributed");

        for rotation in 0..entries.len() {
            let mut permuted = entries.clone();
            permuted.rotate_left(rotation);
            assert_eq!(
                index(permuted.clone(), &[]).resolve(&udp_key(), at(100)),
                expected.clone(),
                "rotation {rotation}"
            );
            permuted.reverse();
            assert_eq!(
                index(permuted, &[]).resolve(&udp_key(), at(100)),
                expected.clone(),
                "reversed rotation {rotation}"
            );
        }
    }

    #[test]
    fn a_residual_cross_owner_tie_remains_unattributed() {
        // Two entries indistinguishable under every meaningful rule. The
        // lower PID is a stable ordering key, not proof it sent the datagram.
        let i = index(
            vec![
                SocketTableEntry::udp(addr("192.0.2.10:30000"), 77).created_at(at(10)),
                SocketTableEntry::udp(addr("192.0.2.10:30000"), 12).created_at(at(10)),
            ],
            &[],
        );
        assert_eq!(i.resolve(&udp_key(), at(100)), None);
    }

    #[test]
    fn simultaneous_udp_owners_remain_unattributed_despite_unequal_creation_times() {
        let i = index(
            vec![
                SocketTableEntry::udp(addr("192.0.2.10:30000"), 77).created_at(at(10)),
                SocketTableEntry::udp(addr("192.0.2.10:30000"), 12).created_at(at(20)),
            ],
            &[(77, "unrelated.exe"), (12, "target.exe")],
        );
        assert_eq!(i.resolve(&udp_key(), at(15)).map(|a| a.pid), Some(77));
        assert_eq!(i.resolve(&udp_key(), at(25)), None);
    }

    // --- FR-032: an attribution with no name -----------------------------

    #[test]
    fn an_unnamed_process_still_produces_an_attribution() {
        let i = index(
            vec![SocketTableEntry::udp(addr("192.0.2.10:30000"), 4242)],
            &[],
        );
        let a = i.resolve(&udp_key(), at(100)).expect("matches");
        assert_eq!(a.pid, 4242, "the identifier is what was observed");
        assert_eq!(&*a.process, "");
        assert_eq!(a.fidelity, Fidelity::Live);
    }

    #[test]
    fn an_attribution_carries_no_role_or_stage_in_this_slice() {
        let i = index(
            vec![SocketTableEntry::udp(addr("192.0.2.10:30000"), 1)],
            &[(1, "g.exe")],
        );
        let a = i.resolve(&udp_key(), at(100)).expect("matches");
        assert!(a.role.is_none(), "roles arrive with S12");
        assert!(a.stage.is_none(), "stages arrive with S12");
    }

    // --- FR-018 through FR-022: retention and fidelity -------------------

    /// A retained record for one table row, last seen at `last_seen`.
    fn retained(entry: SocketTableEntry, last_seen: i64, name: Option<&str>) -> RetainedEntry {
        RetainedEntry {
            entry,
            last_seen: at(last_seen),
            name: name.map(Arc::from),
        }
    }

    /// An index holding only retained records, with a thirty nanosecond window.
    fn retained_index(entries: Vec<RetainedEntry>) -> AttributionIndex {
        let mut map = RetentionMap::new();
        for r in entries {
            map.insert(r.key(), r);
        }
        AttributionIndex::new(SocketTable::empty(at(0)), HashMap::new(), map, 30)
    }

    #[test]
    fn a_retained_tcp_endpoint_resolves_and_is_marked_retained() {
        let i = retained_index(vec![retained(
            SocketTableEntry::tcp(addr("192.0.2.10:51000"), addr("198.51.100.5:443"), 5)
                .created_at(at(15)),
            100,
            Some("g.exe"),
        )]);
        let a = i.resolve(&tcp_key(), at(110)).expect("inside the window");
        assert_eq!(a.pid, 5);
        assert_eq!(&*a.process, "g.exe");
        assert_eq!(a.socket_created_at, Some(at(15)));
        assert_eq!(
            a.fidelity,
            Fidelity::Retained,
            "a retained answer must be visibly retained"
        );
    }

    #[test]
    fn a_retained_endpoint_expires() {
        let i = retained_index(vec![retained(
            SocketTableEntry::tcp(addr("192.0.2.10:51000"), addr("198.51.100.5:443"), 5),
            100,
            None,
        )]);
        assert!(i.resolve(&tcp_key(), at(129)).is_some(), "just inside");
        assert_eq!(i.resolve(&tcp_key(), at(130)), None, "at the boundary");
        assert_eq!(i.resolve(&tcp_key(), at(500)), None, "well past");
    }

    #[test]
    fn retained_udp_owner_remains_unproven_after_competing_owner_expires() {
        let i = retained_index(vec![
            retained(
                SocketTableEntry::udp(addr("192.0.2.10:30000"), 12).created_at(at(20)),
                100,
                Some("target.exe"),
            ),
            retained(
                SocketTableEntry::udp(addr("192.0.2.10:30000"), 77).created_at(at(10)),
                90,
                Some("unrelated.exe"),
            ),
        ]);
        assert_eq!(i.resolve(&udp_key(), at(110)), None);
        assert_eq!(i.resolve(&udp_key(), at(120)), None);
        assert_eq!(
            i.resolution_cause(&udp_key(), at(120), None),
            OwnerResolutionCause::RetainedUdpUnproven
        );
    }

    #[test]
    fn retained_udp_port_reused_between_snapshots_cannot_claim_old_owner() {
        // The target's socket closed after the last table snapshot. An
        // unrelated process then bound the same local endpoint and sent a
        // datagram before the next snapshot. The UDP table has no peer or
        // connection generation proof to distinguish those two packets.
        let old_target = retained(
            SocketTableEntry::udp(addr("[::1]:58274"), 12).created_at(at(20)),
            100,
            Some("target.exe"),
        );
        let reused_tuple = FlowKey::new(Proto::Udp, addr("[::1]:58274"), addr("[::1]:65535"));
        let i = retained_index(vec![old_target]);
        assert_eq!(i.resolve(&reused_tuple, at(110)), None);
        assert_eq!(
            i.resolution_cause(&reused_tuple, at(110), None),
            OwnerResolutionCause::RetainedUdpUnproven
        );
        assert!(
            i.carries(&reused_tuple),
            "the retained row remains diagnostic evidence"
        );

        let live_target = index(
            vec![SocketTableEntry::udp(addr("[::1]:58274"), 12).created_at(at(20))],
            &[(12, "target.exe")],
        );
        assert_eq!(
            live_target.resolve(&reused_tuple, at(90)).map(|a| a.pid),
            Some(12)
        );
    }

    #[test]
    fn duplicate_rows_for_one_owner_still_choose_the_best_socket_evidence() {
        let i = index(
            vec![
                SocketTableEntry::udp(addr("0.0.0.0:30000"), 12).created_at(at(10)),
                SocketTableEntry::udp(addr("192.0.2.10:30000"), 12).created_at(at(20)),
            ],
            &[],
        );
        let owner = i.resolve(&udp_key(), at(25)).expect("one owner");
        assert_eq!(owner.pid, 12);
        assert_eq!(owner.socket_created_at, Some(at(20)));
    }

    #[test]
    fn a_live_entry_cannot_displace_a_competing_retained_owner_without_close_proof() {
        let old = retained(
            SocketTableEntry::udp(addr("192.0.2.10:30000"), 5),
            100,
            Some("old.exe"),
        );
        let mut map = RetentionMap::new();
        map.insert(old.key(), old);
        let i = AttributionIndex::new(
            SocketTable::new(
                at(110),
                vec![SocketTableEntry::udp(addr("192.0.2.10:30000"), 6)],
            ),
            names(&[(5, "old.exe"), (6, "new.exe")]),
            map,
            30_000_000_000,
        );
        assert_eq!(i.resolve(&udp_key(), at(110)), None);
    }

    #[test]
    fn pid_zero_rows_remain_competing_evidence_without_becoming_process_owners() {
        let target = retained(
            SocketTableEntry::tcp(addr("192.0.2.10:51000"), addr("198.51.100.5:443"), 42),
            100,
            Some("target.exe"),
        );
        let mut map = RetentionMap::new();
        map.insert(target.key(), target);
        let zero_row = SocketTableEntry::tcp(addr("192.0.2.10:51000"), addr("198.51.100.5:443"), 0);
        let zero_retained = retained(zero_row, 109, None);
        map.insert(zero_retained.key(), zero_retained);
        let with_retained = AttributionIndex::new(
            SocketTable::new(at(109), vec![zero_row]),
            HashMap::new(),
            map,
            30,
        );
        let flow = tcp_key();
        assert_eq!(with_retained.resolve(&flow, at(110)), None);
        assert_eq!(
            with_retained.resolution_cause(&flow, at(110), None),
            OwnerResolutionCause::LiveRetainedCrossOwner
        );

        let without_retained = index(vec![zero_row], &[]);
        let observed = without_retained.resolve(&flow, at(110));
        assert_eq!(observed, None);
        assert_eq!(
            without_retained.resolution_cause(&flow, at(110), observed.as_ref()),
            OwnerResolutionCause::PidZeroUnproven
        );
        assert!(without_retained
            .endpoints_owned(at(110))
            .iter()
            .any(|entry| entry.owner.is_none()));

        let retained_zero = retained(zero_row, 100, None);
        let mut zero_map = RetentionMap::new();
        zero_map.insert(retained_zero.key(), retained_zero);
        let only_retained_zero = AttributionIndex::new(
            SocketTable::new(at(109), vec![]),
            HashMap::new(),
            zero_map.clone(),
            30,
        );
        assert_eq!(only_retained_zero.resolve(&flow, at(110)), None);
        assert_eq!(
            only_retained_zero.resolution_cause(&flow, at(110), None),
            OwnerResolutionCause::PidZeroUnproven
        );
        assert!(only_retained_zero
            .endpoints_owned(at(110))
            .iter()
            .any(|entry| entry.owner.is_none()));

        let live_target_with_retained_zero = AttributionIndex::new(
            SocketTable::new(
                at(109),
                vec![SocketTableEntry::tcp(
                    addr("192.0.2.10:51000"),
                    addr("198.51.100.5:443"),
                    42,
                )],
            ),
            HashMap::new(),
            zero_map,
            30,
        );
        assert_eq!(live_target_with_retained_zero.resolve(&flow, at(110)), None);
        assert_eq!(
            live_target_with_retained_zero.resolution_cause(&flow, at(110), None),
            OwnerResolutionCause::LiveRetainedCrossOwner
        );
        let no_row = index(vec![], &[]);
        assert_eq!(no_row.resolve(&flow, at(110)), None);
        assert_eq!(
            no_row.resolution_cause(&flow, at(110), None),
            OwnerResolutionCause::NoMatchingRow
        );
    }

    #[test]
    fn pid_zero_live_row_keeps_retained_target_owner_unresolved() {
        let flow = tcp_key();
        let target = retained(
            SocketTableEntry::tcp(addr("192.0.2.10:51000"), addr("198.51.100.5:443"), 42)
                .created_at(at(100)),
            105,
            Some("target.exe"),
        );
        let mut map = RetentionMap::new();
        map.insert(target.key(), target);
        let zero_row = SocketTableEntry::tcp(addr("192.0.2.10:51000"), addr("198.51.100.5:443"), 0);
        let index = AttributionIndex::new(
            SocketTable::new(at(109), vec![zero_row]),
            HashMap::new(),
            map,
            30,
        );
        assert_eq!(index.resolve(&flow, at(110)), None);
    }

    #[test]
    fn reversed_live_loopback_peer_cannot_own_a_retained_tcp_client_flow() {
        // Both ends are on this host. The parser's canonical flow uses the
        // lower client port as local, even for packets sent by the peer. A
        // live peer row has the opposite local/remote pair and cannot replace
        // the retained client's exact TCP answer during close.
        let client = addr("127.0.0.1:30000");
        let peer = addr("127.0.0.1:65535");
        let key = FlowKey::new(Proto::Tcp, client, peer);
        let old = retained(
            SocketTableEntry::tcp(client, peer, 5),
            100,
            Some("client.exe"),
        );
        let mut retained = RetentionMap::new();
        retained.insert(old.key(), old);
        let with_client = AttributionIndex::new(
            SocketTable::new(at(110), vec![SocketTableEntry::tcp(peer, client, 6)]),
            names(&[(5, "client.exe"), (6, "peer.exe")]),
            retained,
            30,
        );
        let owner = with_client.resolve(&key, at(110)).expect("retained client");
        assert_eq!(owner.pid, 5);
        assert_eq!(owner.fidelity, Fidelity::Retained);

        let without_client = AttributionIndex::new(
            SocketTable::new(at(110), vec![SocketTableEntry::tcp(peer, client, 6)]),
            names(&[(6, "peer.exe")]),
            RetentionMap::new(),
            30,
        );
        assert_eq!(without_client.resolve(&key, at(110)), None);
    }

    #[test]
    fn a_retained_tcp_entry_still_has_to_agree_on_the_remote() {
        let i = retained_index(vec![retained(
            SocketTableEntry::tcp(addr("192.0.2.10:51000"), addr("203.0.113.9:443"), 5),
            100,
            None,
        )]);
        assert_eq!(
            i.resolve(&tcp_key(), at(110)),
            None,
            "a retained entry must not answer more broadly than the live path would"
        );
    }

    #[test]
    fn a_retained_socket_created_after_the_packet_still_does_not_match() {
        let i = retained_index(vec![retained(
            SocketTableEntry::tcp(addr("192.0.2.10:51000"), addr("198.51.100.5:443"), 5)
                .created_at(at(200)),
            210,
            None,
        )]);
        assert_eq!(i.resolve(&tcp_key(), at(150)), None);
        assert!(i.resolve(&tcp_key(), at(215)).is_some());
    }

    // --- Review of pull request 13: retention resolves like the live path ---

    // A retained wildcard bind still describes a concrete local address, but
    // cannot prove who sent a later UDP datagram after the bind has closed.
    #[test]
    fn a_retained_wildcard_bind_remains_visible_without_claiming_udp_owner() {
        for bind in ["0.0.0.0:30000", "[::]:30000"] {
            let i = retained_index(vec![retained(
                SocketTableEntry::udp(addr(bind), 9),
                100,
                Some("g.exe"),
            )]);
            assert_eq!(i.resolve(&udp_key(), at(110)), None, "{bind}");
            assert!(i.carries(&udp_key()), "{bind}");
        }
    }

    // The live and retained paths agree that competing owners cannot be
    // resolved from the available socket-table evidence.
    #[test]
    fn retention_preserves_a_live_cross_owner_ambiguity() {
        let entries = vec![
            SocketTableEntry::udp(addr("[::]:30000"), 40),
            SocketTableEntry::udp(addr("0.0.0.0:30000"), 30),
            SocketTableEntry::udp(addr("192.0.2.10:30000"), 20).created_at(at(50)),
            SocketTableEntry::udp(addr("192.0.2.10:30000"), 25).created_at(at(60)),
        ];
        let live = index(entries.clone(), &[]).resolve(&udp_key(), at(100));
        let retained_answer = retained_index(
            entries
                .iter()
                .map(|e| retained(*e, 99, None))
                .collect::<Vec<_>>(),
        )
        .resolve(&udp_key(), at(100));

        assert_eq!(live, None);
        assert_eq!(retained_answer, None);
    }

    // Several sockets on one local endpoint. A server holds a row per client on
    // a single port, and keying retention by endpoint kept whichever the
    // platform reported last, losing every other connection's tail.
    #[test]
    fn concurrent_connections_on_one_local_port_are_retained_separately() {
        let local = addr("192.0.2.10:443");
        let peers = ["198.51.100.5:51000", "198.51.100.6:51001", "203.0.113.9:9"];
        let i = retained_index(
            peers
                .iter()
                .enumerate()
                .map(|(n, peer)| {
                    retained(
                        SocketTableEntry::tcp(local, addr(peer), 100 + n as u32),
                        100,
                        None,
                    )
                })
                .collect(),
        );

        for (n, peer) in peers.iter().enumerate() {
            let key = FlowKey::new(Proto::Tcp, local, addr(peer));
            let a = i
                .resolve(&key, at(110))
                .unwrap_or_else(|| panic!("the tail of the connection to {peer} must resolve"));
            assert_eq!(a.pid, 100 + n as u32, "{peer}");
        }
    }

    // A name known while the socket was live survives into retention, and is
    // not replaced by whatever the identifier belongs to afterwards.
    #[test]
    fn a_retained_record_keeps_the_name_it_was_captured_with() {
        let mut map = RetentionMap::new();
        let r = retained(
            SocketTableEntry::tcp(addr("192.0.2.10:51000"), addr("198.51.100.5:443"), 5),
            100,
            Some("the-game.exe"),
        );
        map.insert(r.key(), r);
        // The name map now says identifier 5 is something else entirely, which
        // is what an enumeration reports after the platform reuses it.
        let i = AttributionIndex::new(
            SocketTable::empty(at(0)),
            names(&[(5, "some-other-process.exe")]),
            map,
            30,
        );
        let a = i.resolve(&tcp_key(), at(110)).expect("retained");
        assert_eq!(
            &*a.process, "the-game.exe",
            "a recycled identifier must not rename a closed connection"
        );
    }

    #[test]
    fn a_retained_record_with_no_captured_name_still_attributes() {
        let i = retained_index(vec![retained(
            SocketTableEntry::tcp(addr("192.0.2.10:51000"), addr("198.51.100.5:443"), 4242),
            100,
            None,
        )]);
        let a = i.resolve(&tcp_key(), at(110)).expect("retained");
        assert_eq!(a.pid, 4242, "the identifier is what was observed");
        assert_eq!(&*a.process, "");
    }

    #[test]
    fn carries_sees_a_retained_wildcard_bind() {
        let i = retained_index(vec![retained(
            SocketTableEntry::udp(addr("0.0.0.0:30000"), 9),
            100,
            None,
        )]);
        assert!(
            i.carries(&udp_key()),
            "a retained wildcard bind covers this flow, so it is not an unseen endpoint"
        );
    }

    // --- FR-023, FR-014 --------------------------------------------------

    #[test]
    fn endpoints_reports_current_plus_retained() {
        let mut map = RetentionMap::new();
        let r = retained(
            SocketTableEntry::tcp_listening(addr("192.0.2.99:1234"), 5),
            100,
            None,
        );
        map.insert(r.key(), r);
        let i = AttributionIndex::new(
            SocketTable::new(
                at(100),
                vec![SocketTableEntry::udp(addr("192.0.2.10:30000"), 6)],
            ),
            HashMap::new(),
            map,
            30,
        );
        let got = i.endpoints(at(110));
        assert_eq!(got.len(), 2);
        assert!(got.contains(&Endpoint::new(addr("192.0.2.10:30000"), Proto::Udp)));
        assert!(got.contains(&Endpoint::new(addr("192.0.2.99:1234"), Proto::Tcp)));

        assert_eq!(
            i.endpoints(at(500)).len(),
            1,
            "an expired retained endpoint is no longer active"
        );
    }

    // Slice 015. endpoints_owned reports the same endpoints as endpoints, each
    // carrying the owning identifier the plain list drops, over table, retained,
    // and a wildcard UDP bind.
    #[test]
    fn endpoints_owned_pairs_each_endpoint_with_its_owner() {
        let mut map = RetentionMap::new();
        let r = retained(
            SocketTableEntry::tcp_listening(addr("192.0.2.99:1234"), 5),
            100,
            None,
        );
        map.insert(r.key(), r);
        let i = AttributionIndex::new(
            SocketTable::new(
                at(100),
                vec![
                    SocketTableEntry::udp(addr("0.0.0.0:30000"), 6),
                    SocketTableEntry::udp(addr("192.0.2.10:40000"), 7),
                ],
            ),
            HashMap::new(),
            map,
            30,
        );
        let owned = i.endpoints_owned(at(110));
        assert_eq!(owned.len(), 3, "two table entries plus one retained");
        // The plain and owned lists agree on the endpoint set.
        let plain = i.endpoints(at(110));
        assert_eq!(owned.len(), plain.len());
        for o in &owned {
            assert!(plain.contains(&o.endpoint));
        }
        // Owners are the entry pids, including the wildcard UDP bind (owned by
        // its module, the only identifier it can be joined by).
        let owner_of = |addr_s: &str, proto| {
            owned
                .iter()
                .find(|o| o.endpoint == Endpoint::new(addr(addr_s), proto))
                .and_then(|o| o.owner)
        };
        assert_eq!(owner_of("0.0.0.0:30000", Proto::Udp), Some(6));
        assert_eq!(owner_of("192.0.2.10:40000", Proto::Udp), Some(7));
        assert_eq!(owner_of("192.0.2.99:1234", Proto::Tcp), Some(5));
    }

    // Review of pull request 24. A socket retained under one owner and a live
    // socket that reused the same local endpoint under a different owner are
    // distinct candidates, and both must survive endpoints_owned. Collapsing by
    // endpoint would keep only the live owner, so a profiled connection retained
    // on a port an unprofiled process now holds would be filtered out of the
    // narrowed set and lose its late packets.
    #[test]
    fn endpoints_owned_keeps_both_owners_when_a_live_entry_reuses_a_retained_endpoint() {
        let mut map = RetentionMap::new();
        // Retained, owned by pid 7 (the profiled connection, in this scenario).
        let r = retained(
            SocketTableEntry::udp(addr("192.0.2.10:30000"), 7),
            100,
            None,
        );
        map.insert(r.key(), r);
        // Live, the same local endpoint reused by pid 9.
        let i = AttributionIndex::new(
            SocketTable::new(
                at(100),
                vec![SocketTableEntry::udp(addr("192.0.2.10:30000"), 9)],
            ),
            HashMap::new(),
            map,
            30_000_000_000,
        );

        let ep = Endpoint::new(addr("192.0.2.10:30000"), Proto::Udp);
        let owners: Vec<Option<u32>> = i
            .endpoints_owned(at(110))
            .into_iter()
            .filter(|o| o.endpoint == ep)
            .map(|o| o.owner)
            .collect();
        assert!(owners.contains(&Some(9)), "the live reusing owner");
        assert!(
            owners.contains(&Some(7)),
            "the retained owner is not masked by the live reuse"
        );
    }

    #[test]
    fn carries_distinguishes_an_unseen_endpoint_from_an_unattributable_flow() {
        let i = index(
            vec![SocketTableEntry::udp(addr("192.0.2.10:30000"), 1).created_at(at(500))],
            &[],
        );
        // The endpoint is in the table, so a lookup that fails on the creation
        // filter is not an unseen endpoint and must trigger nothing.
        assert!(i.carries(&udp_key()));
        assert_eq!(i.resolve(&udp_key(), at(100)), None);

        let other = FlowKey::new(Proto::Udp, addr("192.0.2.10:40000"), addr("198.51.100.5:1"));
        assert!(!i.carries(&other), "nothing in the index covers this one");
    }

    #[test]
    fn an_empty_index_resolves_nothing_and_errors_at_nothing() {
        let i = AttributionIndex::default();
        assert_eq!(i.resolve(&udp_key(), at(100)), None);
        assert_eq!(i.resolve(&tcp_key(), at(100)), None);
        assert!(i.endpoints(at(100)).is_empty());
        assert!(!i.carries(&udp_key()));
    }

    #[test]
    fn a_retention_of_zero_makes_an_absent_endpoint_immediately_unresolvable() {
        let mut map = RetentionMap::new();
        let r = retained(
            SocketTableEntry::udp(addr("192.0.2.10:30000"), 5),
            100,
            None,
        );
        map.insert(r.key(), r);
        let i = AttributionIndex::new(SocketTable::empty(at(0)), HashMap::new(), map, 0);
        assert_eq!(i.resolve(&udp_key(), at(100)), None);
        assert_eq!(i.resolve(&udp_key(), at(101)), None);
    }

    // --- FR-027, FR-028: publication -------------------------------------

    #[test]
    fn a_loaded_index_survives_a_later_publication() {
        let published = PublishedIndex::new(index(
            vec![SocketTableEntry::udp(addr("192.0.2.10:30000"), 1)],
            &[],
        ));
        let held = published.load();
        published.publish(index(
            vec![SocketTableEntry::udp(addr("192.0.2.10:30000"), 2)],
            &[],
        ));

        assert_eq!(
            held.resolve(&udp_key(), at(100)).expect("matches").pid,
            1,
            "a lookup in progress is unaffected by a publication"
        );
        assert_eq!(
            published
                .load()
                .resolve(&udp_key(), at(100))
                .expect("matches")
                .pid,
            2
        );
    }

    // SC-006. Readers resolving while a publisher alternates between two
    // indices whose answers are distinct.
    //
    // The assertion is a property that holds for every interleaving rather than
    // a specific one, and every thread runs a fixed bounded count rather than
    // until a flag flips. Both matter. The plan's risk note named this test as
    // the one that could be flaky, and the first version was: readers looped
    // "while not stopped", the publisher finished all two thousand publishes
    // before a reader thread was scheduled, and the reader observed nothing and
    // failed an assertion about having observed something. The fix is not to
    // relax the assertion but to remove the race from the harness. If the
    // threads happen not to overlap on some run, the test proves less that run
    // and never claims more.
    #[test]
    fn concurrent_resolution_across_a_publication_yields_only_whole_indices() {
        use std::thread;

        let published = Arc::new(PublishedIndex::new(index(
            vec![SocketTableEntry::udp(addr("192.0.2.10:30000"), 1)],
            &[(1, "one.exe")],
        )));

        let readers: Vec<_> = (0..3)
            .map(|_| {
                let published = Arc::clone(&published);
                thread::spawn(move || {
                    for _ in 0..20_000 {
                        let a = published
                            .load()
                            .resolve(&udp_key(), at(100))
                            .expect("one of the two always matches");
                        // The property: identifier and name always agree,
                        // which they can only do if the whole index was
                        // observed. A torn read would pair one with the other.
                        let consistent = (a.pid == 1 && &*a.process == "one.exe")
                            || (a.pid == 2 && &*a.process == "two.exe");
                        assert!(consistent, "observed a mixture: {a:?}");
                    }
                })
            })
            .collect();

        for i in 0..20_000u32 {
            let pid = if i % 2 == 0 { 1 } else { 2 };
            let name = if pid == 1 { "one.exe" } else { "two.exe" };
            published.publish(index(
                vec![SocketTableEntry::udp(addr("192.0.2.10:30000"), pid)],
                &[(pid, name)],
            ));
        }

        for r in readers {
            r.join().expect("a reader finishes");
        }
    }
}
