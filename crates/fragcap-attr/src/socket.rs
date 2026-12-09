// SPDX-License-Identifier: Apache-2.0

//! The production [`FlowAttributor`]. Specification section 11.
//!
//! This is the first attributor in the project that can be wrong, and the shape
//! of the type follows from that.
//!
//! [`SocketTableAttributor::refresh`] does everything expensive and everything
//! fallible: it reads a table, ages the retention map against it, resolves image
//! names for the identifiers the table reported, builds an immutable index, and
//! publishes it. [`SocketTableAttributor::resolve`] does one atomic load and a
//! bounded scan over a value, and calls into no operating system interface at
//! all.
//!
//! That division is specification section 11.6, and the reason it is worth the
//! ceremony is section 11.2's measurement: a snapshot through the table
//! interface costs one to three milliseconds, and through the object-model
//! projection of the same data it costs 1400 to 2000. An implementation that
//! put either on the acquisition path would be visible as a periodic stall in
//! packet capture, and the second would make polling look unworkable when it is
//! not.
//!
//! # What this slice does not know
//!
//! Stage two of the section 11.1 lookup is the process tree, which is slice
//! S11. This attributor resolves the process identifier from the table and
//! takes the image name from [`ProcessNamer`], so S11 replaces a default rather
//! than restructures an attributor. Role and stage stay absent; S12 fills them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fragcap_core::attribution::Attribution;
use fragcap_core::error::AttrError;
use fragcap_core::flow::{Endpoint, FlowKey, OwnedEndpoint};
use fragcap_core::packet::Timestamp;
use fragcap_core::traits::FlowAttributor;

use crate::index::{AttributionIndex, PublishedIndex, RetainedEntry, RetainedKey, RetentionMap};
use crate::owner_trace::OwnerTrace;
use crate::resolver::PublishedResolver;
use crate::schedule::RefreshSchedule;
use crate::seam::{Clock, ProcessNamer, SocketTableSource};

/// The cadence and retention settings of specification sections 11.2 and 11.4.
///
/// Plain values on this struct and not keys in a game profile. `fragcap-profile`
/// accepts a closed set of five capture keys and refuses unknown ones, and it
/// refuses them deliberately: a key with no consumer is a key whose behavior is
/// untested and whose meaning is set by whoever first reads it. S14 owns adding
/// keys when it owns a command line that can set them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttributorConfig {
    /// How often the socket table is re-read. Section 11.2.
    pub interval: Duration,
    /// How long an endpoint stays resolvable after leaving the table.
    /// Section 11.4.
    pub retention: Duration,
    /// The floor between two unseen-endpoint refresh requests. Section 11.2.
    pub trigger_limit: Duration,
}

impl Default for AttributorConfig {
    fn default() -> Self {
        AttributorConfig {
            interval: Duration::from_secs(1),
            retention: Duration::from_secs(30),
            trigger_limit: Duration::from_millis(200),
        }
    }
}

impl AttributorConfig {
    /// Periodic ownership discovery for ordinary target Capture with broad IP
    /// driver admission. The 75 ms interval gives a 200 ms socket multiple
    /// table-read opportunities even when an unrelated endpoint has consumed
    /// the existing 200 ms unseen-packet trigger. The control-thread poll and
    /// platform read time still require a native bounded-load qualification.
    /// Replay and managed Deep Capture keep the original one-second default.
    pub fn short_flow_capture() -> Self {
        Self {
            interval: Duration::from_millis(75),
            ..Self::default()
        }
    }
}

/// Attribution against the operating system socket table.
///
/// Construction takes every seam explicitly and defaults none of them. That is
/// the same argument [`Attribution::new`] makes about fidelity: a default is an
/// inference, and an attributor that silently defaulted its clock to the system
/// clock would let a test that meant to control time pass while measuring
/// nothing.
pub struct SocketTableAttributor {
    /// The refresh-only state, behind interior mutability so `refresh` can take
    /// `&self` and be driven through the shared `Arc` the capture threads
    /// resolve against (slice 015). Only the control thread's `refresh` touches
    /// it; the lock-free `resolve`, `wants_refresh`, and endpoint paths read
    /// only `published`, `schedule`, and `clock`, so the section 11.6 promise
    /// that attribution lookup never blocks packet acquisition is preserved:
    /// this lock is never taken on the resolve path.
    refresh_state: Mutex<RefreshState>,
    clock: Arc<dyn Clock>,
    config: AttributorConfig,
    published: Arc<PublishedIndex>,
    schedule: Arc<RefreshSchedule>,
    owner_trace: Option<Arc<OwnerTrace>>,
}

/// The state `refresh` mutates: the table source, the process namer, and the
/// retention map carried between refreshes. Grouped behind one [`Mutex`] because
/// all three are touched only by `refresh` and only by the single control thread
/// that drives it.
struct RefreshState {
    source: Box<dyn SocketTableSource>,
    namer: Box<dyn ProcessNamer>,
    /// The retention map carried between refreshes. Owned by the refreshing
    /// side; the published index gets a copy.
    retained: RetentionMap,
}

impl SocketTableAttributor {
    pub fn new(
        source: Box<dyn SocketTableSource>,
        namer: Box<dyn ProcessNamer>,
        clock: Arc<dyn Clock>,
        config: AttributorConfig,
    ) -> Self {
        let retention = nanos(config.retention);
        let schedule = Arc::new(RefreshSchedule::new());
        SocketTableAttributor {
            refresh_state: Mutex::new(RefreshState {
                source,
                namer,
                retained: RetentionMap::new(),
            }),
            clock,
            config,
            published: Arc::new(PublishedIndex::new(AttributionIndex::new(
                crate::table::SocketTable::default(),
                HashMap::new(),
                RetentionMap::new(),
                retention,
            ))),
            schedule,
            owner_trace: None,
        }
    }

    /// Arm a one-port diagnostic before sharing the attributor with capture
    /// threads. Normal sessions have no trace allocation or packet-path work.
    pub fn attach_owner_trace(&mut self, trace: Arc<OwnerTrace>) {
        self.owner_trace = Some(trace);
    }

    /// The publication cell. Shareable, and the seam slice S13's control thread
    /// attaches to.
    pub fn published(&self) -> Arc<PublishedIndex> {
        Arc::clone(&self.published)
    }

    /// The refresh cadence and its triggers. Shareable, because the
    /// unseen-endpoint trigger is recorded on a capture thread.
    pub fn schedule(&self) -> Arc<RefreshSchedule> {
        Arc::clone(&self.schedule)
    }

    pub fn config(&self) -> &AttributorConfig {
        &self.config
    }

    /// A read-only resolver over this attributor's shared publication.
    ///
    /// The read side of the section 11.6 split. The returned
    /// [`PublishedResolver`] shares this attributor's publication cell, its
    /// refresh schedule, and its clock, so a refresh on this attributor is
    /// visible to the resolver and an unseen-endpoint lookup on the resolver
    /// records a request this attributor's owner acts on. It is what the capture
    /// pipeline resolves against while a control thread keeps the mutable
    /// attributor and refreshes it.
    pub fn resolver(&self) -> PublishedResolver {
        PublishedResolver::new(
            Arc::clone(&self.published),
            Arc::clone(&self.schedule),
            Arc::clone(&self.clock),
            self.config.trigger_limit,
        )
    }

    /// Ask for a refresh because a process matching a profile stage started.
    ///
    /// Not rate limited, per section 11.2. Slice S11 calls this when it has
    /// process events to call it with; until then it exists so that the
    /// trigger is implemented and tested rather than described.
    pub fn note_matched_process_start(&self) {
        self.schedule.request_immediate();
    }
}

impl FlowAttributor for SocketTableAttributor {
    /// Who owned this flow at the instant the packet was observed.
    ///
    /// One atomic load and a bounded scan over an immutable value. This path
    /// reads no socket table, enumerates no process, and opens no handle, which
    /// is requirement FR-017 and what makes section 11.6's promise real.
    ///
    /// It does read the injected clock, and only when the lookup failed on an
    /// endpoint the index does not carry, to rate limit the refresh request
    /// that failure triggers. The limit bounds how often fragcap reads the
    /// platform's table, which is a wall-clock cost, so it cannot be measured
    /// in capture time.
    fn resolve(&self, key: &FlowKey, at: Timestamp) -> Option<Attribution> {
        let index = self.published.load();
        let result = index.resolve(key, at);
        if let Some(trace) = &self.owner_trace {
            trace.record_resolution(&index, key, at, result.as_ref());
        }
        if let Some(a) = result {
            return Some(a);
        }
        // Unresolved. Section 11.2: an unattributed packet on a previously
        // unseen endpoint triggers a snapshot, rate limited. An endpoint the
        // index already carries is not unseen, and a flow fragcap will never
        // attribute must not be able to drive the table read rate.
        if !index.carries(key) {
            self.schedule
                .request_triggered_for(self.clock.now(), self.config.trigger_limit, key);
        }
        None
    }

    /// Re-read the table and publish a new index.
    ///
    /// On failure the previously published index stays exactly as it was.
    /// Replacing a good snapshot with an empty one on a transient failure would
    /// silently unattribute every packet after it, which is the configuration
    /// side of the loss constitution principle P-4 forbids: every packet lost,
    /// none counted.
    fn refresh(&self) -> Result<(), AttrError> {
        // The single control thread holds this for the duration of a refresh.
        // The resolve path never takes it, so a refresh never blocks a lookup
        // (section 11.6).
        let mut state = self.refresh_state.lock().expect("refresh state lock");
        let table = state.source.read()?;
        let taken_at = table.taken_at();
        let retention = nanos(self.config.retention);

        // Names for the identifiers this table reports, and only those.
        //
        // Retained records are deliberately not re-queried. Their process may
        // have exited, in which case an enumeration returns nothing and a name
        // once known would be lost; or the platform may have reused the
        // identifier, in which case an enumeration returns a different
        // process's name and attaching it here would report a connection as
        // belonging to something that never opened it. Each record keeps the
        // name it was captured with instead. Found by review of pull request
        // 13.
        let mut pids: Vec<u32> = table.entries().iter().map(|e| e.pid).collect();
        pids.sort_unstable();
        pids.dedup();
        let names = state.namer.names(&pids);

        // Age the retention map against the new table, before adding to it, so
        // that a socket present in both is refreshed rather than expired.
        state
            .retained
            .retain(|_, r| taken_at.nanos_since(r.last_seen) < retention);

        // Every row the table reports is present now, so it either enters the
        // retention map or has its last-seen instant renewed. Renewing rather
        // than removing is what makes FR-018a's origin correct: the grace
        // period runs from the last instant the socket was observed present,
        // not from the refresh that first noticed it gone.
        for entry in table.entries() {
            let key = RetainedKey::of(entry);
            // A name resolved now wins; failing that, whatever this socket was
            // already known by is kept rather than dropped.
            let name = names
                .get(&entry.pid)
                .cloned()
                .or_else(|| state.retained.get(&key).and_then(|r| r.name.clone()));
            state.retained.insert(
                key,
                RetainedEntry {
                    entry: *entry,
                    last_seen: taken_at,
                    name,
                },
            );
        }

        // Marked before the index is published, not after, and the order is
        // load-bearing. Publishing first opens a window in which a capture
        // thread reads the new index, finds an endpoint it still does not
        // carry, and records a request that this call would then erase; because
        // recording it also consumed the rate-limit window, nothing could
        // re-arm the request for the next two hundred milliseconds and a
        // short-lived flow would stay unattributed until the next periodic
        // refresh. Marking first can instead leave a request that this
        // publication happens to satisfy, which costs one extra table read.
        // An extra read is cheap; a missed one loses attribution. Found by
        // review of pull request 13.
        self.schedule.mark_refreshed(self.clock.now());
        let index = AttributionIndex::new(table, names, state.retained.clone(), retention);
        if let Some(trace) = &self.owner_trace {
            trace.record_refresh(&index);
        }
        self.published.publish(index);
        Ok(())
    }

    /// Whether a refresh is due by the interval, or has been requested by
    /// either trigger. Specification section 11.2.
    ///
    /// Reads only the schedule and the clock, never the refresh-state lock, so
    /// the control thread can ask this cheaply between polls. Slice 015 promotes
    /// it to the trait so the pipeline control thread can gate `refresh` without
    /// this crate's schedule type crossing into `fragcap-core`.
    fn wants_refresh(&self) -> bool {
        let now = self.clock.now();
        self.schedule.is_due(now, self.config.interval) || self.schedule.is_requested()
    }

    /// Every endpoint believed active, including the retention window.
    ///
    /// Answered against the clock's instant, because the trait method carries
    /// none and because this is the one question here that is genuinely about
    /// now. `resolve` is always a question about then, and conflating the two
    /// is what specification section 11.4 warns against.
    fn active_endpoints(&self) -> Vec<Endpoint> {
        self.published.load().endpoints(self.clock.now())
    }

    /// The same active endpoints, each carrying the owning process identifier
    /// the plain list drops, so the section 12.2 narrowing can restrict the
    /// filter to profiled processes. Slice 015. Reads the published index only,
    /// so it stays off the refresh lock.
    fn active_endpoints_owned(&self) -> Vec<OwnedEndpoint> {
        self.published.load().endpoints_owned(self.clock.now())
    }
}

impl std::fmt::Debug for SocketTableAttributor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The seams are trait objects and none of them is `Debug`. Report the
        // configuration and the size of what is published, which is what a
        // reader of a debug line actually wants.
        let index = self.published.load();
        f.debug_struct("SocketTableAttributor")
            .field("config", &self.config)
            .field("table_entries", &index.table().len())
            .field("retained", &index.retained().len())
            .finish_non_exhaustive()
    }
}

/// A `Duration` as nanoseconds, saturating. A retention window longer than 292
/// years is the same as forever, and both are a configuration error rather than
/// something to panic over.
fn nanos(d: Duration) -> i64 {
    i64::try_from(d.as_nanos()).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seam::{DeclaredNames, DeclaredTable, TestClock};
    use crate::table::{SocketTable, SocketTableEntry};
    use fragcap_core::attribution::Fidelity;
    use fragcap_core::flow::Proto;
    use std::net::SocketAddr;

    fn addr(s: &str) -> SocketAddr {
        s.parse().expect("test address must parse")
    }

    fn at(n: i64) -> Timestamp {
        Timestamp::from_nanos(n)
    }

    fn udp_key() -> FlowKey {
        FlowKey::new(
            Proto::Udp,
            addr("192.0.2.10:30000"),
            addr("198.51.100.5:5055"),
        )
    }

    fn tcp_key() -> FlowKey {
        FlowKey::new(
            Proto::Tcp,
            addr("192.0.2.10:30000"),
            addr("198.51.100.5:5055"),
        )
    }

    fn one_entry(at_nanos: i64, pid: u32) -> SocketTable {
        SocketTable::new(
            at(at_nanos),
            vec![SocketTableEntry::udp(addr("192.0.2.10:30000"), pid)],
        )
    }

    fn one_tcp_entry(at_nanos: i64, pid: u32) -> SocketTable {
        SocketTable::new(
            at(at_nanos),
            vec![SocketTableEntry::tcp(
                addr("192.0.2.10:30000"),
                addr("198.51.100.5:5055"),
                pid,
            )],
        )
    }

    struct Fixture {
        attributor: SocketTableAttributor,
        clock: Arc<TestClock>,
    }

    /// Knows a name once, then forgets it. What an enumeration does when the
    /// process it named has exited.
    struct ForgetfulNamer {
        pid: u32,
        name: &'static str,
        asked: bool,
    }

    impl ForgetfulNamer {
        fn knowing(pid: u32, name: &'static str) -> Self {
            ForgetfulNamer {
                pid,
                name,
                asked: false,
            }
        }
    }

    impl crate::seam::ProcessNamer for ForgetfulNamer {
        fn names(&mut self, pids: &[u32]) -> HashMap<u32, Arc<str>> {
            let mut out = HashMap::new();
            if !self.asked && pids.contains(&self.pid) {
                out.insert(self.pid, Arc::from(self.name));
            }
            self.asked = true;
            out
        }
    }

    /// Reports one name, then a different one for the same identifier. What an
    /// enumeration does after the platform reuses a process identifier.
    struct RenamingNamer {
        pid: u32,
        first: &'static str,
        second: &'static str,
        asked: bool,
    }

    impl RenamingNamer {
        fn new(pid: u32, first: &'static str, second: &'static str) -> Self {
            RenamingNamer {
                pid,
                first,
                second,
                asked: false,
            }
        }
    }

    impl crate::seam::ProcessNamer for RenamingNamer {
        fn names(&mut self, pids: &[u32]) -> HashMap<u32, Arc<str>> {
            let name = if self.asked { self.second } else { self.first };
            self.asked = true;
            let mut out = HashMap::new();
            if pids.contains(&self.pid) {
                out.insert(self.pid, Arc::from(name));
            }
            out
        }
    }

    fn fixture(tables: Vec<Result<SocketTable, AttrError>>, named: &[(u32, &str)]) -> Fixture {
        let clock = Arc::new(TestClock::at(at(0)));
        let mut names = DeclaredNames::new();
        for (pid, name) in named {
            names = names.with(*pid, name);
        }
        Fixture {
            attributor: SocketTableAttributor::new(
                Box::new(DeclaredTable::sequence(tables)),
                Box::new(names),
                Arc::clone(&clock) as Arc<dyn Clock>,
                AttributorConfig::default(),
            ),
            clock,
        }
    }

    #[test]
    fn the_defaults_are_the_specification_values() {
        let c = AttributorConfig::default();
        assert_eq!(c.interval, Duration::from_secs(1));
        assert_eq!(c.retention, Duration::from_secs(30));
        assert_eq!(c.trigger_limit, Duration::from_millis(200));
    }

    #[test]
    fn short_flow_refresh_does_not_record_per_flow_trace_without_opt_in() {
        let attributor = SocketTableAttributor::new(
            Box::new(DeclaredTable::sequence(vec![Ok(SocketTable::empty(at(0)))])),
            Box::new(DeclaredNames::new()),
            Arc::new(TestClock::at(at(0))) as Arc<dyn Clock>,
            AttributorConfig::short_flow_capture(),
        );
        attributor.refresh().unwrap();
        assert_eq!(attributor.resolve(&udp_key(), at(0)), None);
        assert!(attributor.schedule().is_requested());
        let trace = attributor.schedule().drain_trigger_trace();
        assert!(trace.observations.is_empty());
        assert_eq!(trace.omitted, 0);
    }

    #[test]
    fn short_flow_capture_refreshes_while_unseen_trigger_is_saturated() {
        let config = AttributorConfig::short_flow_capture();
        let clock = Arc::new(TestClock::at(at(0)));
        let target_table = SocketTable::new(
            at(100_000_000),
            vec![SocketTableEntry::udp(addr("192.0.2.10:30000"), 4242).created_at(at(26_000_000))],
        );
        let attributor = SocketTableAttributor::new(
            Box::new(DeclaredTable::sequence(vec![
                Ok(SocketTable::empty(at(0))),
                Ok(SocketTable::empty(at(25_000_000))),
                Ok(target_table),
            ])),
            Box::new(DeclaredNames::new().with(4242, "target.exe")),
            Arc::clone(&clock) as Arc<dyn Clock>,
            config,
        );
        // Per-flow timing diagnostics are opt-in; the short-flow refresh
        // policy itself is independent of whether this trace is retained.
        attributor.schedule().enable_trigger_trace();
        attributor.refresh().unwrap();

        let unrelated = FlowKey::new(
            Proto::Udp,
            addr("192.0.2.20:40000"),
            addr("198.51.100.5:5055"),
        );
        attributor.resolve(&unrelated, at(0));
        assert!(attributor.wants_refresh());
        clock.set(at(25_000_000));
        attributor.refresh().unwrap();

        clock.set(at(26_000_000));
        assert_eq!(attributor.resolve(&udp_key(), at(26_000_000)), None);
        assert!(
            !attributor.schedule().is_requested(),
            "the target cannot use the unrelated flow's 200 ms trigger window"
        );
        let trace = attributor.schedule().drain_trigger_trace();
        assert_eq!(trace.omitted, 0);
        assert_eq!(trace.observations.len(), 2);
        assert_eq!(trace.observations[0].flow, unrelated);
        assert!(trace.observations[0].accepted);
        assert_eq!(trace.observations[1].flow, udp_key());
        assert!(!trace.observations[1].accepted);
        assert_eq!(
            trace.observations[1].requested_at.as_nanos()
                - trace.observations[0].requested_at.as_nanos(),
            26_000_000,
        );
        clock.set(at(99_000_000));
        assert!(!attributor.wants_refresh());
        clock.set(at(100_000_000));
        assert!(
            attributor.wants_refresh(),
            "periodic refresh must rescue a 200 ms target socket independently of the trigger"
        );
        attributor.refresh().unwrap();
        let owner = attributor
            .resolve(&udp_key(), at(26_000_000))
            .expect("the in-window packet acquires its exact owner");
        assert_eq!(owner.pid, 4242);
    }

    #[test]
    fn an_unrefreshed_attributor_resolves_nothing_rather_than_panicking() {
        let f = fixture(vec![Ok(one_entry(0, 1))], &[]);
        assert_eq!(f.attributor.resolve(&udp_key(), at(100)), None);
        assert!(f.attributor.active_endpoints().is_empty());
        assert!(
            f.attributor
                .schedule()
                .drain_trigger_trace()
                .observations
                .is_empty(),
            "other capture modes do not retain per-flow diagnostics"
        );
    }

    #[test]
    fn a_refresh_publishes_an_index_that_resolves() {
        let f = fixture(vec![Ok(one_entry(0, 4242))], &[(4242, "eso64.exe")]);
        f.attributor.refresh().expect("the declared table reads");
        let a = f.attributor.resolve(&udp_key(), at(100)).expect("resolves");
        assert_eq!(a.pid, 4242);
        assert_eq!(&*a.process, "eso64.exe");
        assert_eq!(a.fidelity, Fidelity::Live);
        assert!(a.role.is_none());
        assert!(a.stage.is_none());
    }

    // SC-002 and the FR-018a origin, in one test over one endpoint's whole
    // life. Three separate tests could each pass while the transitions between
    // them were wrong.
    #[test]
    fn one_endpoint_goes_live_then_retained_then_gone() {
        let f = fixture(
            vec![
                Ok(one_tcp_entry(1_000, 5)),
                Ok(SocketTable::empty(at(2_000_000_000))),
            ],
            &[(5, "g.exe")],
        );

        f.attributor.refresh().expect("the first table reads");
        let live = f.attributor.resolve(&tcp_key(), at(1_000)).expect("live");
        assert_eq!(live.fidelity, Fidelity::Live);
        assert_eq!(live.pid, 5);

        f.clock.set(at(2_000_000_000));
        f.attributor.refresh().expect("the second table reads");

        // The endpoint was last seen at 1000 ns. The window is thirty seconds
        // from there, not from the refresh at two seconds that noticed it gone.
        let retained = f
            .attributor
            .resolve(&tcp_key(), at(5_000_000_000))
            .expect("inside the window");
        assert_eq!(retained.fidelity, Fidelity::Retained);
        assert_eq!(retained.pid, 5);
        assert_eq!(&*retained.process, "g.exe", "the name survives retention");

        assert_eq!(
            f.attributor.resolve(&tcp_key(), at(31_000_000_000)),
            None,
            "thirty seconds after it was last seen, not after it was noticed gone"
        );
    }

    // SC-003. Port reuse inside the retention window.
    #[test]
    fn a_reused_port_remains_unattributed_until_competing_retention_expires() {
        let f = fixture(
            vec![Ok(one_entry(1_000, 5)), Ok(one_entry(2_000, 6))],
            &[(5, "old.exe"), (6, "new.exe")],
        );
        f.attributor.refresh().expect("first");
        f.clock.set(at(2_000));
        f.attributor.refresh().expect("second");

        assert_eq!(f.attributor.resolve(&udp_key(), at(2_500)), None);
        let a = f
            .attributor
            .resolve(&udp_key(), at(30_000_001_001))
            .expect("old retention has expired");
        assert_eq!(a.pid, 6);
        assert_eq!(a.fidelity, Fidelity::Live);
    }

    // FR-022. Retention does not grow without bound.
    #[test]
    fn entries_past_the_grace_period_are_discarded_on_refresh() {
        let f = fixture(
            vec![
                Ok(one_entry(0, 1)),
                Ok(SocketTable::empty(at(1_000_000_000))),
                Ok(SocketTable::empty(at(60_000_000_000))),
            ],
            &[],
        );
        f.attributor.refresh().expect("first");
        f.attributor.refresh().expect("second");
        assert_eq!(
            f.attributor.published().load().retained().len(),
            1,
            "still inside the window"
        );
        f.attributor.refresh().expect("third");
        assert_eq!(
            f.attributor.published().load().retained().len(),
            0,
            "past the window, and dropped rather than accumulated"
        );
    }

    // FR-030 and SC-008. A failed read leaves the published index alone.
    #[test]
    fn a_failed_refresh_leaves_the_previous_index_resolving_exactly_as_before() {
        let f = fixture(
            vec![
                Ok(one_entry(0, 7)),
                Err(AttrError::RefreshFailed {
                    detail: "declared".to_string(),
                }),
            ],
            &[(7, "g.exe")],
        );
        f.attributor.refresh().expect("the first read succeeds");
        let before = f.attributor.resolve(&udp_key(), at(100));
        assert!(before.is_some());

        let e = f
            .attributor
            .refresh()
            .expect_err("the second read fails as declared");
        assert!(e.is_transient());

        assert_eq!(
            f.attributor.resolve(&udp_key(), at(100)),
            before,
            "a transient failure must not silently unattribute everything after it"
        );
    }

    // Checklist CHK021. The first-refresh failure, where there is no previous
    // index to keep.
    #[test]
    fn a_failure_on_the_first_refresh_leaves_an_empty_index_rather_than_a_panic() {
        let clock = Arc::new(TestClock::at(at(0)));
        let a = SocketTableAttributor::new(
            Box::new(DeclaredTable::always_failing("no platform")),
            Box::new(DeclaredNames::new()),
            clock as Arc<dyn Clock>,
            AttributorConfig::default(),
        );
        assert!(a.refresh().is_err());
        assert_eq!(a.resolve(&udp_key(), at(100)), None);
        assert!(a.active_endpoints().is_empty());
    }

    // FR-014, FR-015, FR-017. The trigger arrives through the lookup path.
    #[test]
    fn an_unresolved_lookup_on_an_unseen_endpoint_requests_a_refresh() {
        let f = fixture(vec![Ok(SocketTable::empty(at(0)))], &[]);
        f.attributor.refresh().expect("reads");
        let schedule = f.attributor.schedule();
        assert!(!schedule.take_request(), "nothing requested yet");

        assert_eq!(f.attributor.resolve(&udp_key(), at(100)), None);
        assert!(schedule.take_request(), "the unseen endpoint triggered one");
    }

    #[test]
    fn a_burst_of_unresolved_lookups_requests_one_refresh() {
        let f = fixture(vec![Ok(SocketTable::empty(at(0)))], &[]);
        f.attributor.refresh().expect("reads");
        let schedule = f.attributor.schedule();
        schedule.take_request();

        // The clock does not move, so every request after the first is inside
        // the two hundred millisecond limit.
        for _ in 0..1_000 {
            f.attributor.resolve(&udp_key(), at(100));
        }
        assert!(schedule.take_request());
        assert!(!schedule.take_request(), "exactly one request was recorded");
    }

    #[test]
    fn a_lookup_on_a_carried_endpoint_triggers_nothing() {
        // The endpoint is in the table but the socket postdates the packet, so
        // the lookup fails. That is not an unseen endpoint and must not drive
        // the table read rate.
        let table = SocketTable::new(
            at(0),
            vec![SocketTableEntry::udp(addr("192.0.2.10:30000"), 1).created_at(at(500))],
        );
        let f = fixture(vec![Ok(table)], &[]);
        f.attributor.refresh().expect("reads");
        let schedule = f.attributor.schedule();
        schedule.take_request();

        assert_eq!(f.attributor.resolve(&udp_key(), at(100)), None);
        assert!(!schedule.take_request());
    }

    // FR-013, FR-016.
    #[test]
    fn a_matched_process_start_requests_a_refresh_regardless_of_the_limit() {
        let f = fixture(vec![Ok(SocketTable::empty(at(0)))], &[]);
        f.attributor.refresh().expect("reads");
        let schedule = f.attributor.schedule();

        f.attributor.resolve(&udp_key(), at(100));
        assert!(schedule.take_request());

        // Inside the limit now.
        f.attributor.resolve(&udp_key(), at(100));
        assert!(!schedule.take_request());

        f.attributor.note_matched_process_start();
        assert!(schedule.take_request());
    }

    // FR-011, FR-012 through the attributor rather than the schedule.
    #[test]
    fn the_interval_governs_wants_refresh() {
        let f = fixture(vec![Ok(one_entry(0, 1))], &[]);
        assert!(f.attributor.wants_refresh(), "nothing read yet");
        f.attributor.refresh().expect("reads");
        assert!(!f.attributor.wants_refresh());

        f.clock.advance(999_999_999);
        assert!(!f.attributor.wants_refresh());
        f.clock.advance(1);
        assert!(f.attributor.wants_refresh(), "one second has elapsed");
    }

    // FR-023.
    #[test]
    fn active_endpoints_reports_current_plus_retained() {
        let f = fixture(
            vec![Ok(one_entry(0, 1)), Ok(SocketTable::empty(at(1_000)))],
            &[],
        );
        f.attributor.refresh().expect("first");
        assert_eq!(f.attributor.active_endpoints().len(), 1);

        f.clock.set(at(1_000));
        f.attributor.refresh().expect("second");
        assert_eq!(
            f.attributor.active_endpoints().len(),
            1,
            "gone from the table, still inside the retention window"
        );

        f.clock.set(at(60_000_000_000));
        assert!(
            f.attributor.active_endpoints().is_empty(),
            "past the window"
        );
    }

    // FR-024, FR-025. An unresolved lookup is not an error and drops nothing.
    #[test]
    fn an_unresolved_lookup_is_not_an_error() {
        let f = fixture(vec![Ok(SocketTable::empty(at(0)))], &[]);
        f.attributor.refresh().expect("reads");
        assert_eq!(
            f.attributor.resolve(&udp_key(), at(100)),
            None,
            "attempted and unresolved, which P-4 says is retained and marked"
        );
    }

    // The whole thing through the trait object, which is how the pipeline holds
    // it. If any of this needed an inherent method, the pipeline could not
    // reach it.
    #[test]
    fn the_whole_sequence_is_drivable_through_the_seam_alone() {
        let f = fixture(
            vec![
                Ok(one_tcp_entry(1_000, 5)),
                Ok(SocketTable::empty(at(2_000))),
            ],
            &[(5, "g.exe")],
        );
        // A shared reference now suffices: slice 015 made `refresh` take
        // `&self`, so the whole sequence is drivable through `&dyn` exactly as
        // the pipeline drives it through `Arc<dyn FlowAttributor>`.
        let seam: &dyn FlowAttributor = &f.attributor;

        seam.refresh().expect("first");
        assert_eq!(
            seam.resolve(&tcp_key(), at(1_000)).expect("live").fidelity,
            Fidelity::Live
        );
        seam.refresh().expect("second");
        assert_eq!(
            seam.resolve(&tcp_key(), at(2_000))
                .expect("retained")
                .fidelity,
            Fidelity::Retained
        );
        assert_eq!(seam.active_endpoints().len(), 1);
    }

    // --- Review of pull request 13 ---------------------------------------

    // A process that exits keeps the name it was known by while it held the
    // socket. The first version re-queried every retained identifier on each
    // refresh, so a name was lost the moment the process was gone from the
    // enumeration, and the tail of every connection went out unnamed.
    #[test]
    fn a_name_survives_the_process_that_owned_the_socket() {
        let clock = Arc::new(TestClock::at(at(0)));
        let attributor = SocketTableAttributor::new(
            Box::new(DeclaredTable::sequence(vec![
                Ok(one_tcp_entry(1_000, 5)),
                Ok(SocketTable::empty(at(2_000))),
            ])),
            // The namer knows the process on the first refresh and forgets it
            // afterwards, which is what an enumeration does once it exits.
            Box::new(ForgetfulNamer::knowing(5, "the-game.exe")),
            Arc::clone(&clock) as Arc<dyn Clock>,
            AttributorConfig::default(),
        );

        attributor.refresh().expect("first");
        assert_eq!(
            &*attributor
                .resolve(&tcp_key(), at(1_000))
                .expect("live")
                .process,
            "the-game.exe"
        );

        clock.set(at(2_000));
        attributor.refresh().expect("second");

        let a = attributor.resolve(&tcp_key(), at(2_000)).expect("retained");
        assert_eq!(a.fidelity, Fidelity::Retained);
        assert_eq!(
            &*a.process, "the-game.exe",
            "the name was known while the socket was live and must not be lost with the process"
        );
    }

    // The platform reuses process identifiers. A retained connection must not
    // acquire the name of whatever now holds its old identifier.
    #[test]
    fn a_recycled_identifier_does_not_rename_a_closed_connection() {
        let clock = Arc::new(TestClock::at(at(0)));
        let attributor = SocketTableAttributor::new(
            Box::new(DeclaredTable::sequence(vec![
                Ok(one_tcp_entry(1_000, 5)),
                Ok(SocketTable::empty(at(2_000))),
            ])),
            Box::new(RenamingNamer::new(5, "the-game.exe", "something-else.exe")),
            Arc::clone(&clock) as Arc<dyn Clock>,
            AttributorConfig::default(),
        );

        attributor.refresh().expect("first");
        clock.set(at(2_000));
        attributor.refresh().expect("second");

        assert_eq!(
            &*attributor
                .resolve(&tcp_key(), at(2_000))
                .expect("retained")
                .process,
            "the-game.exe",
            "the identifier now belongs to another process; the connection does not"
        );
    }

    // A request recorded against the newly published index must survive the
    // refresh that published it. The first version published and then marked
    // refreshed, which erased any request made in between, and because
    // recording one also consumes the rate-limit window nothing could re-arm it
    // for two hundred milliseconds.
    #[test]
    fn a_request_made_after_publication_survives_the_refresh() {
        let f = fixture(vec![Ok(SocketTable::empty(at(0)))], &[]);
        let schedule = f.attributor.schedule();

        f.attributor.refresh().expect("reads");
        schedule.take_request();

        // A capture thread reads the index this refresh published, finds an
        // endpoint it does not carry, and asks for another.
        f.clock.set(at(1_000_000_000));
        f.attributor.resolve(&udp_key(), at(100));
        assert!(schedule.is_requested(), "the lookup recorded a request");

        // Whoever drives the cadence has not acted on it yet. It must still be
        // there.
        assert!(
            schedule.take_request(),
            "a request made against the published index must not be erased by the \
             refresh that published it"
        );
    }

    #[test]
    fn the_attributor_is_send_and_sync_behind_a_pointer() {
        fn assert_send_sync<T: Send + Sync + ?Sized>() {}
        assert_send_sync::<SocketTableAttributor>();

        let f = fixture(vec![Ok(one_entry(0, 1))], &[]);
        let boxed: Box<dyn FlowAttributor> = Box::new(f.attributor);
        let shared: Arc<dyn FlowAttributor> = Arc::from(boxed);
        let _second = Arc::clone(&shared);
    }

    // SC-006 through the attributor: many threads resolving one shared
    // attributor while its index is republished underneath them.
    #[test]
    fn several_threads_resolve_one_attributor_while_it_is_republished() {
        use std::thread;

        let clock = Arc::new(TestClock::at(at(0)));
        let attributor = SocketTableAttributor::new(
            Box::new(DeclaredTable::once(one_entry(0, 1))),
            Box::new(DeclaredNames::from([(1, "one.exe")])),
            Arc::clone(&clock) as Arc<dyn Clock>,
            AttributorConfig::default(),
        );
        attributor.refresh().expect("reads");
        let published = attributor.published();

        let shared: Arc<dyn FlowAttributor> =
            Arc::from(Box::new(attributor) as Box<dyn FlowAttributor>);

        let readers: Vec<_> = (0..3)
            .map(|_| {
                let shared = Arc::clone(&shared);
                thread::spawn(move || {
                    for _ in 0..5_000 {
                        if let Some(a) = shared.resolve(&udp_key(), at(100)) {
                            assert!(
                                (a.pid == 1 && &*a.process == "one.exe")
                                    || (a.pid == 2 && &*a.process == "two.exe"),
                                "observed a mixture: {a:?}"
                            );
                        }
                    }
                })
            })
            .collect();

        for i in 0..2_000u32 {
            let pid = if i % 2 == 0 { 1 } else { 2 };
            let name = if pid == 1 { "one.exe" } else { "two.exe" };
            let mut names = HashMap::new();
            names.insert(pid, Arc::from(name));
            published.publish(AttributionIndex::new(
                one_entry(0, pid),
                names,
                RetentionMap::new(),
                30_000_000_000,
            ));
        }

        for r in readers {
            r.join().expect("a reader finishes");
        }
    }

    // Slice 015, SC-003. `refresh` is driven through the shared
    // `Arc<dyn FlowAttributor>` the capture threads resolve through, exactly as
    // the pipeline control thread drives it, and the resolve path is never
    // blocked by it: several readers resolve while one thread refreshes the same
    // shared attributor. The pre-015 arrangement could not express this at all,
    // because a `&mut self` refresh cannot be called through a shared pointer.
    #[test]
    fn refresh_through_a_shared_arc_does_not_block_concurrent_resolves() {
        use std::thread;

        let clock = Arc::new(TestClock::at(at(0)));
        let attributor = SocketTableAttributor::new(
            // `once` repeats its table on every read, so the refresher can drive
            // many refreshes through the shared pointer.
            Box::new(DeclaredTable::once(one_entry(0, 1))),
            Box::new(DeclaredNames::from([(1, "one.exe")])),
            Arc::clone(&clock) as Arc<dyn Clock>,
            AttributorConfig::default(),
        );
        let shared: Arc<dyn FlowAttributor> =
            Arc::from(Box::new(attributor) as Box<dyn FlowAttributor>);

        let refresher = {
            let shared = Arc::clone(&shared);
            thread::spawn(move || {
                for _ in 0..2_000 {
                    // Through the shared trait object, taking no lock the readers
                    // contend for on the resolve path.
                    let _ = shared.refresh();
                }
            })
        };

        let readers: Vec<_> = (0..3)
            .map(|_| {
                let shared = Arc::clone(&shared);
                thread::spawn(move || {
                    for _ in 0..5_000 {
                        // Either the pre-refresh empty index or a refreshed one;
                        // both are whole, and no resolve blocks behind a refresh.
                        if let Some(a) = shared.resolve(&udp_key(), at(100)) {
                            assert_eq!(a.pid, 1);
                            assert_eq!(&*a.process, "one.exe");
                        }
                    }
                })
            })
            .collect();

        refresher.join().expect("the refresher finishes");
        for r in readers {
            r.join().expect("a reader finishes");
        }

        // After refreshing through the shared pointer, the declared entry
        // resolves: the refresh reached the same publication the readers read.
        assert_eq!(
            shared
                .resolve(&udp_key(), at(100))
                .expect("resolves after a refresh through the shared pointer")
                .pid,
            1
        );
    }
}
