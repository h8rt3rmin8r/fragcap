// SPDX-License-Identifier: Apache-2.0

//! Capture filter programs and the admission strategy of specification sections
//! 12.2 and 12.3.
//!
//! A [`FilterProgram`] is the compiled artifact handed to a
//! [`crate::traits::PacketSource`]. Slice S09 installs the bootstrap program
//! (`ip or ip6`) at open; this module adds phase two (narrowing a program down to
//! the endpoints belonging to profiled processes) and phase three (recompiling
//! and reinstalling as that set changes, debounced and rate limited).
//!
//! Two things stay true here, and both are load-bearing.
//!
//! **The kernel filter is only an admission boundary.** Specification section
//! 12.3 makes userspace attribution the authority on what is retained. A stale
//! narrowed filter can exclude packets before userspace sees them; gap counts
//! cover only endpoints known to the manager, never unseen short connections.
//! Ordinary target Capture can therefore keep broad IP admission. Nothing here
//! needs a live handle, and every decision is pure over supplied values.
//!
//! **A compiled filter is text to core.** [`FilterProgram::narrowed`] builds a
//! libpcap expression, but `fragcap-core` treats the result as an opaque string;
//! only `fragcap-capture` compiles it onto an npcap handle. That is what keeps
//! this module inside constitution P-2.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use crate::flow::{Endpoint, Proto};

/// A capture filter to be installed on a [`crate::traits::PacketSource`].
///
/// The expression is in the backend's own syntax (libpcap, for the npcap
/// backend). A default program selects everything, which is the state a capture
/// starts in before narrowing; [`FilterProgram::narrowed`] compiles a program
/// admitting exactly a set of endpoints.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct FilterProgram {
    expression: String,
}

impl FilterProgram {
    pub fn new(expression: impl Into<String>) -> Self {
        FilterProgram {
            expression: expression.into(),
        }
    }

    /// Compile a program admitting exactly `endpoints`, as the OR of one clause
    /// per endpoint constraining protocol, host, and port. Spans IPv4 and IPv6:
    /// libpcap's `host` matches the address family of the literal, and each
    /// endpoint carries its own. The endpoints are sorted and deduplicated, so
    /// the expression is a pure function of the set and two equal sets compile
    /// byte for byte alike, which is what lets the filter manager tell whether a
    /// program actually changed.
    ///
    /// An empty set yields an empty program ([`FilterProgram::is_empty`]); the
    /// filter manager never installs one, because narrowing to nothing would
    /// admit nothing while attribution still wants the retained tail.
    ///
    /// The result admits the target's traffic plus whatever shares its ports,
    /// which specification section 12.2 accepts on purpose: over-admission is
    /// cleaned up by userspace attribution (section 12.3), not tightened here.
    pub fn narrowed(endpoints: &[Endpoint]) -> Self {
        let ordered: BTreeSet<Endpoint> = endpoints.iter().copied().collect();
        let expression = ordered
            .into_iter()
            .map(clause)
            .collect::<Vec<_>>()
            .join(" or ");
        FilterProgram { expression }
    }

    /// The filter expression, in the backend's own syntax.
    pub fn expression(&self) -> &str {
        &self.expression
    }

    /// Whether this program selects everything, which is the state a capture
    /// starts in before narrowing, and also what a narrowing over an empty
    /// endpoint set produces.
    pub fn is_empty(&self) -> bool {
        self.expression.is_empty()
    }
}

/// One endpoint's libpcap clause: protocol, host, and port.
///
/// A wildcard bind (`0.0.0.0` or `::`) is the address a UDP game socket is
/// commonly reported under: the socket table returns the raw bind while
/// attribution matches packets seen on concrete interface addresses to it
/// (specification section 8.4). A `host 0.0.0.0` clause would match no real
/// packet, so the narrowed filter would silently exclude the socket's entire
/// traffic and, being the first narrowing, record no gap. So a wildcard bind
/// drops the host constraint and admits by protocol and port alone. The extra
/// traffic that admits is over-admission, which userspace attribution cleans up
/// (section 12.3), the same trade the port-sharing case already makes.
fn clause(endpoint: Endpoint) -> String {
    let proto = match endpoint.proto {
        Proto::Tcp => "tcp",
        Proto::Udp => "udp",
    };
    let ip = endpoint.addr.ip();
    let port = endpoint.addr.port();
    if ip.is_unspecified() {
        format!("({proto} and port {port})")
    } else {
        format!("({proto} and host {ip} and port {port})")
    }
}

/// The maintenance timings of specification section 12.2.
///
/// Plain values, not keys in a game profile: like `fragcap-attr`'s
/// `AttributorConfig`, these carry section constants that a test overrides but an
/// operator does not set here. S14 owns the command line that could expose them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FilterConfig {
    /// The wanted endpoint set must be stable this long before a reinstall.
    /// Section 12.2: recompilation is debounced by two seconds, because endpoint
    /// sets churn during connection establishment.
    pub debounce: Duration,
    /// The floor between two reinstalls on one handle. Section 12.2: one
    /// reinstallation per five seconds per handle, because installing a filter
    /// briefly interrupts capture on that handle.
    pub min_reinstall_interval: Duration,
}

impl FilterConfig {
    /// The section 12.2 constants.
    pub const PRODUCTION: FilterConfig = FilterConfig {
        debounce: Duration::from_secs(2),
        min_reinstall_interval: Duration::from_secs(5),
    };
}

impl Default for FilterConfig {
    fn default() -> Self {
        FilterConfig::PRODUCTION
    }
}

/// Driver admission policy for one capture handle.
///
/// A handle starts with the `ip or ip6` bootstrap filter installed by the live
/// source. `BroadIp` retains that effective filter for the whole handle life;
/// userspace attribution still decides which packets reach target output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FilterAdmissionMode {
    /// Narrow to observed socket endpoints after the normal debounce.
    #[default]
    SnapshotNarrowed,
    /// Keep the bootstrap IP filter so new ports cannot be prefiltered away.
    BroadIp,
}

/// One program to install on one handle, returned by [`FilterManager::poll`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Install {
    /// The handle index, matching the capture thread order the manager was built
    /// with.
    pub handle: usize,
    /// The program to install.
    pub program: FilterProgram,
}

/// What one handle currently has installed, as far as the manager knows.
enum Installed {
    /// The bootstrap program from slice S09. Admits all IP traffic, so narrowing
    /// away from it excludes only unwanted traffic and opens no gap.
    Bootstrap,
    /// A narrowed program admitting exactly this endpoint set.
    Narrowed(BTreeSet<Endpoint>),
}

struct HandleState {
    /// Immutable after the first poll; a broad handle never issues a narrowed
    /// program and cannot accrue a known-endpoint filter gap.
    admission: FilterAdmissionMode,
    /// Exact session infrastructure that survives dynamic endpoint changes.
    fixed: BTreeSet<Endpoint>,
    installed: Installed,
    last_install: Option<Instant>,
    /// Wanted endpoints the installed program excludes and that a gap has already
    /// been counted for, so a gap that spans several polls is counted once and an
    /// endpoint that closes before a reinstall is still counted once.
    gapped: BTreeSet<Endpoint>,
    /// A handle whose capture thread has ended. It installs nothing more and
    /// accrues no more gaps, so a dead interface cannot fabricate future loss.
    retired: bool,
    /// A program issued to the capture thread and not yet acknowledged. While it
    /// is set, `poll` issues no new install for this handle, so at most one
    /// install is in flight at a time and a bare acknowledgement refers to exactly
    /// this program. It becomes `installed` on a success acknowledgement and is
    /// dropped on a failure one, so `installed` always reflects the program the
    /// handle actually holds rather than one the backend may have rejected.
    pending: Option<BTreeSet<Endpoint>>,
}

/// The phase-two and phase-three policy of specification section 12.2, as a pure
/// decision over a wanted endpoint set and a supplied instant.
///
/// It opens nothing, installs nothing, and reads no clock of its own: the control
/// thread drives it, supplies the instant, and performs the installs it returns.
/// That is what makes the whole strategy testable with synthetic instants and no
/// capture driver.
pub struct FilterManager {
    config: FilterConfig,
    handles: Vec<HandleState>,
    /// The last wanted set observed, and when it last changed. The debounce is
    /// measured from that change, so a set that keeps churning never settles and
    /// never installs, which is the coalescing section 12.2 asks for.
    last_wanted: Option<BTreeSet<Endpoint>>,
    changed_at: Option<Instant>,
    gaps: u64,
}

impl FilterManager {
    /// Select the driver's admission policy before the first poll.
    ///
    /// The live source has already installed broad IP at open. Switching after
    /// a narrowed install would require a new backend acknowledgement, so this
    /// setup-only method refuses that unsafe transition.
    pub fn set_admission_mode(&mut self, handle: usize, mode: FilterAdmissionMode) {
        assert!(
            self.last_wanted.is_none(),
            "filter admission mode must be set before the first poll"
        );
        if let Some(state) = self.handles.get_mut(handle) {
            state.admission = mode;
        }
    }

    /// Configure endpoints preserved by every narrowed program on this handle.
    /// Set before the first poll. Ordinary handles keep an empty fixed set.
    pub fn set_fixed_endpoints(&mut self, handle: usize, endpoints: &[Endpoint]) {
        if let Some(state) = self.handles.get_mut(handle) {
            state.fixed = endpoints.iter().copied().collect();
        }
    }

    /// A manager for `handle_count` handles (one per capture thread), all
    /// starting in bootstrap.
    pub fn new(handle_count: usize, config: FilterConfig) -> Self {
        let handles = (0..handle_count)
            .map(|_| HandleState {
                admission: FilterAdmissionMode::default(),
                fixed: BTreeSet::new(),
                installed: Installed::Bootstrap,
                last_install: None,
                gapped: BTreeSet::new(),
                retired: false,
                pending: None,
            })
            .collect();
        FilterManager {
            config,
            handles,
            last_wanted: None,
            changed_at: None,
            gaps: 0,
        }
    }

    /// Feed the current wanted endpoint set and the current instant. Returns the
    /// programs to install now.
    ///
    /// The rules, all from specification section 12.2:
    ///
    /// - Debounce: nothing is returned until the wanted set has been unchanged
    ///   for `config.debounce`. Every change resets the timer, so churn
    ///   coalesces.
    /// - Rate limit: a handle is reinstalled at most once per
    ///   `config.min_reinstall_interval`; an otherwise-due reinstall is deferred
    ///   to a later `poll`, never dropped.
    /// - Never empty: a handle with no dynamic endpoints keeps its prior narrowed
    ///   program, including any fixed session endpoints and closing tails. Fixed
    ///   endpoints can narrow bootstrap even when the dynamic set is empty.
    /// - Idempotence: a handle already narrowed to exactly the wanted set is left
    ///   alone.
    ///
    /// Gap accounting (section 12.3) runs every poll, independent of the install
    /// decision: a gap begins the instant a wanted endpoint is excluded by the
    /// program actually installed on a handle, and is counted then. So an
    /// endpoint excluded during the debounce or rate-limit window, or one that
    /// closes again before any reinstall, or one still excluded when capture
    /// ends, is counted; it is counted once per episode, not again at the
    /// reinstall that finally admits it. Bootstrap admits all IP traffic, so
    /// nothing is excluded under it and a bootstrap-to-first-narrowing transition
    /// opens no gap. The count is of gap occurrences, endpoints briefly excluded,
    /// never a fabricated count of the packets the kernel dropped, which fragcap
    /// never observed (P-9).
    pub fn poll(&mut self, wanted: &[Endpoint], now: Instant) -> Vec<Install> {
        let wanted: BTreeSet<Endpoint> = wanted.iter().copied().collect();

        // Debounce: reset the settle timer whenever the wanted set changes.
        if self.last_wanted.as_ref() != Some(&wanted) {
            self.last_wanted = Some(wanted.clone());
            self.changed_at = Some(now);
        }

        // Account gaps against what is actually installed now, before deciding
        // any reinstall. A gap is counted the first poll an endpoint is excluded,
        // whether or not an install follows.
        let mut new_gaps = 0u64;
        for handle in self.handles.iter_mut() {
            if handle.retired || handle.admission == FilterAdmissionMode::BroadIp {
                continue;
            }
            let excluded: BTreeSet<Endpoint> = match &handle.installed {
                Installed::Bootstrap => BTreeSet::new(),
                Installed::Narrowed(installed) => wanted
                    .union(&handle.fixed)
                    .filter(|endpoint| !installed.contains(endpoint))
                    .copied()
                    .collect(),
            };
            new_gaps += excluded.difference(&handle.gapped).count() as u64;
            handle.gapped = excluded;
        }
        self.gaps = self.gaps.saturating_add(new_gaps);

        let settled = match self.changed_at {
            Some(t) => now.saturating_duration_since(t) >= self.config.debounce,
            None => false,
        };
        if !settled {
            return Vec::new();
        }

        let mut installs = Vec::new();
        for (idx, handle) in self.handles.iter_mut().enumerate() {
            if handle.retired || handle.admission == FilterAdmissionMode::BroadIp {
                continue;
            }
            // Preserve retained closing tails when the active set becomes empty.
            // Every previous narrowed program already includes the fixed set.
            if wanted.is_empty() && matches!(handle.installed, Installed::Narrowed(_)) {
                continue;
            }
            let wanted: BTreeSet<Endpoint> = wanted.union(&handle.fixed).copied().collect();
            // Keep the prior program when both dynamic and fixed sets are empty.
            if wanted.is_empty() {
                continue;
            }
            // Already narrowed to exactly this set: nothing to do.
            if let Installed::Narrowed(current) = &handle.installed {
                if *current == wanted {
                    continue;
                }
            }
            // One install in flight per handle: a program is already issued and
            // awaiting acknowledgement, so issue no new one until it resolves.
            // This is what makes a bare acknowledgement unambiguous.
            if handle.pending.is_some() {
                continue;
            }
            // Rate limit: defer to a later poll rather than reinstall too soon.
            // last_install is set when an install is issued (below), so this also
            // spaces the retries of a rejected install rather than reissuing it
            // every poll.
            if let Some(t) = handle.last_install {
                if now.saturating_duration_since(t) < self.config.min_reinstall_interval {
                    continue;
                }
            }
            // Issue the install, but do not commit it: `installed` and the gap set
            // are updated only when the capture thread acknowledges the install
            // succeeded (see `acknowledge`), so a program the backend rejects is
            // never recorded as installed. `last_install` is set now so a retry is
            // rate limited.
            handle.pending = Some(wanted.clone());
            handle.last_install = Some(now);
            let ordered: Vec<Endpoint> = wanted.iter().copied().collect();
            installs.push(Install {
                handle: idx,
                program: FilterProgram::narrowed(&ordered),
            });
        }
        installs
    }

    /// Record the result of the install [`poll`](Self::poll) issued for `handle`.
    ///
    /// The capture thread, the only thread that may touch the handle, reports
    /// whether its `set_filter` call succeeded. On success the pending program
    /// becomes the installed one and the endpoints it admits leave the handle's
    /// gap set. On failure the pending program is dropped and the handle keeps its
    /// prior program, its timing, and its gap set, so the next eligible poll
    /// retries: a rejected maintenance install is never treated as installed,
    /// which is the divergence this closes. A rejecting handle is not retired,
    /// because correctness never depends on the filter being fresh (section 12.3)
    /// and it is still capturing on its prior program; retirement stays reserved
    /// for a handle whose capture thread has ended.
    ///
    /// An acknowledgement for a handle with no pending install (a stale or
    /// duplicate acknowledgement) is ignored.
    pub fn acknowledge(&mut self, handle: usize, installed_ok: bool) {
        let Some(h) = self.handles.get_mut(handle) else {
            return;
        };
        let Some(pending) = h.pending.take() else {
            return;
        };
        if installed_ok {
            // The install took effect. Drop from the gap set only the endpoints
            // the newly installed program admits; endpoints it still excludes stay
            // recorded so a continuous gap episode is counted once, not again on
            // the next poll. Clearing the whole set would be wrong when the wanted
            // set grew while this install was pending: the pending program was
            // compiled for the earlier set and does not admit the endpoints added
            // since, whose gaps were already counted and must not be recounted
            // (found in review of pull request 25).
            h.gapped.retain(|e| !pending.contains(e));
            h.installed = Installed::Narrowed(pending);
        }
        // On failure the prior program, its timing, and its gap set are left
        // exactly as they were, so the gap accounting keeps measuring against what
        // the handle actually holds and the next poll reissues.
    }

    /// The running total of filter gaps, for the capture statistics.
    pub fn filter_gaps(&self) -> u64 {
        self.gaps
    }

    /// Retire a handle whose capture thread has ended. It installs nothing more
    /// and accrues no more gaps.
    ///
    /// The control thread calls this when it can no longer reach a capture
    /// thread, so a handle that is gone cannot fabricate future gaps for
    /// endpoints its frozen program would nominally exclude, and the manager does
    /// not keep asking a dead thread to reinstall.
    pub fn retire(&mut self, handle: usize) {
        if let Some(h) = self.handles.get_mut(handle) {
            h.retired = true;
            h.gapped.clear();
            // A handle whose capture thread has ended has no install in flight to
            // wait on; drop any pending one so nothing is left awaiting an
            // acknowledgement that will never come.
            h.pending = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;

    fn ep(addr: &str, proto: Proto) -> Endpoint {
        Endpoint::new(addr.parse::<SocketAddr>().expect("address parses"), proto)
    }

    #[test]
    fn an_expression_round_trips() {
        let f = FilterProgram::new("tcp port 443");
        assert_eq!(f.expression(), "tcp port 443");
        assert!(!f.is_empty());
    }

    #[test]
    fn the_default_selects_everything() {
        assert!(FilterProgram::default().is_empty());
    }

    #[test]
    fn a_single_endpoint_compiles_to_its_clause() {
        let f = FilterProgram::narrowed(&[ep("198.51.100.5:443", Proto::Tcp)]);
        assert_eq!(f.expression(), "(tcp and host 198.51.100.5 and port 443)");
    }

    #[test]
    fn an_endpoint_set_spans_both_address_families() {
        let f = FilterProgram::narrowed(&[
            ep("198.51.100.5:443", Proto::Tcp),
            ep("[2001:db8::1]:5055", Proto::Udp),
        ]);
        assert!(
            f.expression().contains("host 198.51.100.5 and port 443"),
            "the v4 clause is present: {}",
            f.expression()
        );
        assert!(
            f.expression().contains("host 2001:db8::1 and port 5055"),
            "the v6 clause is present: {}",
            f.expression()
        );
        assert!(f.expression().contains(" or "), "clauses are ORed");
    }

    #[test]
    fn compilation_is_deterministic_under_reorder_and_duplication() {
        let a = ep("198.51.100.5:443", Proto::Tcp);
        let b = ep("203.0.113.9:5055", Proto::Udp);
        let one = FilterProgram::narrowed(&[a, b]);
        let two = FilterProgram::narrowed(&[b, a, a, b]);
        assert_eq!(one, two, "order and duplicates do not change the program");
    }

    #[test]
    fn a_wildcard_bind_drops_the_host_constraint() {
        // `host 0.0.0.0` or `host ::` matches no real packet, so a wildcard bind
        // admits by protocol and port alone rather than excluding all its traffic.
        let v4 = FilterProgram::narrowed(&[ep("0.0.0.0:30000", Proto::Udp)]);
        assert_eq!(v4.expression(), "(udp and port 30000)");
        let v6 = FilterProgram::narrowed(&[ep("[::]:30000", Proto::Udp)]);
        assert_eq!(v6.expression(), "(udp and port 30000)");
    }

    #[test]
    fn an_empty_set_compiles_to_an_empty_program() {
        assert!(FilterProgram::narrowed(&[]).is_empty());
    }

    // --------------------------------------------------------------
    // FilterManager: the phase-three policy over synthetic instants.
    // --------------------------------------------------------------

    fn cfg(debounce_ms: u64, rate_ms: u64) -> FilterConfig {
        FilterConfig {
            debounce: Duration::from_millis(debounce_ms),
            min_reinstall_interval: Duration::from_millis(rate_ms),
        }
    }

    #[test]
    fn fixed_listener_survives_churn_and_empty_sets_on_its_handle_only() {
        for listener in [
            ep("127.0.0.1:41000", Proto::Tcp),
            ep("[::1]:41000", Proto::Tcp),
        ] {
            let mut manager = FilterManager::new(2, cfg(0, 0));
            manager.set_fixed_endpoints(1, &[listener]);
            let start = Instant::now();
            let client = ep("127.0.0.1:51000", Proto::Tcp);
            let installs = manager.poll(&[client], start);
            assert_eq!(installs.len(), 2);
            assert_eq!(installs[0].program, FilterProgram::narrowed(&[client]));
            assert_eq!(
                installs[1].program,
                FilterProgram::narrowed(&[client, listener])
            );
            for install in installs {
                manager.acknowledge(install.handle, true);
            }
            let changed = ep("127.0.0.1:51001", Proto::Tcp);
            let installs = manager.poll(&[changed], start + Duration::from_secs(1));
            assert_eq!(
                installs[1].program,
                FilterProgram::narrowed(&[changed, listener])
            );
            for install in installs {
                manager.acknowledge(install.handle, true);
            }
            let installs = manager.poll(&[], start + Duration::from_secs(2));
            assert!(
                installs.is_empty(),
                "empty sets preserve prior closing tails and the fixed listener"
            );
        }
    }

    #[test]
    fn fixed_listener_install_refusal_retries_under_existing_rate_limit() {
        let listener = ep("127.0.0.1:41000", Proto::Tcp);
        let mut manager = FilterManager::new(1, cfg(0, 5000));
        manager.set_fixed_endpoints(0, &[listener]);
        let start = Instant::now();
        assert_eq!(manager.poll(&[], start).len(), 1);
        manager.acknowledge(0, false);
        assert!(manager.poll(&[], start + Duration::from_secs(4)).is_empty());
        let retry = manager.poll(&[], start + Duration::from_secs(5));
        assert_eq!(retry.len(), 1);
        assert_eq!(retry[0].program, FilterProgram::narrowed(&[listener]));
        manager.acknowledge(0, true);
        assert!(manager
            .poll(&[], start + Duration::from_secs(10))
            .is_empty());
        assert_eq!(manager.filter_gaps(), 0);
    }

    #[test]
    fn production_config_carries_the_section_12_2_constants() {
        assert_eq!(FilterConfig::PRODUCTION.debounce, Duration::from_secs(2));
        assert_eq!(
            FilterConfig::PRODUCTION.min_reinstall_interval,
            Duration::from_secs(5)
        );
        assert_eq!(FilterConfig::default(), FilterConfig::PRODUCTION);
    }

    #[test]
    fn ordinary_target_capture_keeps_broad_admission_for_new_ports() {
        let mut manager = FilterManager::new(1, cfg(0, 0));
        manager.set_admission_mode(0, FilterAdmissionMode::BroadIp);
        let start = Instant::now();
        let first = ep("192.0.2.10:40000", Proto::Tcp);
        let later = ep("192.0.2.10:40001", Proto::Tcp);

        assert!(
            manager.poll(&[first], start).is_empty(),
            "ordinary target capture must not narrow away a future port"
        );
        assert!(
            manager
                .poll(&[first, later], start + Duration::from_millis(50))
                .is_empty(),
            "a short new flow must remain inside the driver admission scope"
        );
        assert_eq!(manager.filter_gaps(), 0);
    }

    #[test]
    fn broad_admission_is_per_handle_and_never_masks_a_narrow_handle_gap() {
        let mut manager = FilterManager::new(2, cfg(0, 0));
        manager.set_admission_mode(0, FilterAdmissionMode::BroadIp);
        let start = Instant::now();
        let first = ep("192.0.2.10:40000", Proto::Udp);
        let later = ep("192.0.2.10:40001", Proto::Udp);

        let installs = manager.poll(&[first], start);
        assert_eq!(installs.len(), 1);
        assert_eq!(installs[0].handle, 1);
        manager.acknowledge(1, true);
        let installs = manager.poll(&[first, later], start + Duration::from_millis(50));
        assert_eq!(installs.len(), 1);
        assert_eq!(installs[0].handle, 1);
        assert_eq!(manager.filter_gaps(), 1, "only the narrow handle has a gap");
    }

    #[test]
    fn debounce_holds_an_install_until_the_set_settles() {
        let mut mgr = FilterManager::new(1, cfg(2000, 0));
        let t0 = Instant::now();
        let want = [ep("198.51.100.5:443", Proto::Tcp)];

        assert!(mgr.poll(&want, t0).is_empty(), "held during the window");
        assert!(
            mgr.poll(&want, t0 + Duration::from_millis(1999)).is_empty(),
            "still held one millisecond short"
        );
        let installs = mgr.poll(&want, t0 + Duration::from_millis(2000));
        assert_eq!(installs.len(), 1, "installed once settled");
        assert_eq!(installs[0].handle, 0);
        assert!(!installs[0].program.is_empty());
    }

    #[test]
    fn a_change_resets_the_debounce_timer() {
        let mut mgr = FilterManager::new(1, cfg(2000, 0));
        let t0 = Instant::now();
        let first = [ep("198.51.100.5:443", Proto::Tcp)];
        let second = [
            ep("198.51.100.5:443", Proto::Tcp),
            ep("203.0.113.9:5055", Proto::Udp),
        ];

        assert!(mgr.poll(&first, t0).is_empty());
        // The set changes at t0+1s; the timer resets, so t0+2s is only one second
        // of stability and installs nothing.
        assert!(mgr
            .poll(&second, t0 + Duration::from_millis(1000))
            .is_empty());
        assert!(mgr
            .poll(&second, t0 + Duration::from_millis(2000))
            .is_empty());
        // Settled two seconds after the change.
        let installs = mgr.poll(&second, t0 + Duration::from_millis(3000));
        assert_eq!(installs.len(), 1);
    }

    #[test]
    fn the_rate_limit_defers_a_reinstall_per_handle() {
        let mut mgr = FilterManager::new(1, cfg(0, 5000));
        let t0 = Instant::now();
        let first = [ep("198.51.100.5:443", Proto::Tcp)];
        let second = [
            ep("198.51.100.5:443", Proto::Tcp),
            ep("203.0.113.9:5055", Proto::Udp),
        ];

        assert_eq!(mgr.poll(&first, t0).len(), 1, "first install");
        mgr.acknowledge(0, true);
        // A new endpoint four seconds later is deferred by the five-second limit.
        assert!(
            mgr.poll(&second, t0 + Duration::from_millis(4000))
                .is_empty(),
            "deferred, not dropped"
        );
        // And installed once the interval passes.
        let installs = mgr.poll(&second, t0 + Duration::from_millis(5000));
        assert_eq!(installs.len(), 1, "reinstalled after the interval");
    }

    #[test]
    fn an_unchanged_set_is_not_reinstalled() {
        let mut mgr = FilterManager::new(1, cfg(0, 0));
        let t0 = Instant::now();
        let want = [ep("198.51.100.5:443", Proto::Tcp)];
        assert_eq!(mgr.poll(&want, t0).len(), 1, "first install");
        mgr.acknowledge(0, true);
        assert!(
            mgr.poll(&want, t0 + Duration::from_millis(10)).is_empty(),
            "idempotent: no reinstall when nothing changed"
        );
    }

    #[test]
    fn an_empty_set_installs_nothing_and_keeps_the_prior_program() {
        let mut mgr = FilterManager::new(1, cfg(0, 0));
        let t0 = Instant::now();
        let want = [ep("198.51.100.5:443", Proto::Tcp)];
        assert_eq!(mgr.poll(&want, t0).len(), 1);
        mgr.acknowledge(0, true);
        // The set empties; nothing is installed, the handle keeps its narrowed
        // program, and no gap is charged.
        assert!(mgr.poll(&[], t0 + Duration::from_millis(10)).is_empty());
        assert_eq!(mgr.filter_gaps(), 0);
        // The prior narrowed program is still what is installed: re-offering it
        // reinstalls nothing.
        assert!(mgr.poll(&want, t0 + Duration::from_millis(20)).is_empty());
    }

    #[test]
    fn the_first_narrowing_records_no_gap() {
        let mut mgr = FilterManager::new(1, cfg(0, 0));
        let t0 = Instant::now();
        let want = [ep("198.51.100.5:443", Proto::Tcp)];
        assert_eq!(mgr.poll(&want, t0).len(), 1);
        assert_eq!(
            mgr.filter_gaps(),
            0,
            "bootstrap admitted everything, so narrowing from it opens no gap"
        );
    }

    #[test]
    fn a_later_added_endpoint_records_a_gap() {
        let mut mgr = FilterManager::new(1, cfg(0, 0));
        let t0 = Instant::now();
        let first = [ep("198.51.100.5:443", Proto::Tcp)];
        let second = [
            ep("198.51.100.5:443", Proto::Tcp),
            ep("203.0.113.9:5055", Proto::Udp),
        ];
        let third = [
            ep("198.51.100.5:443", Proto::Tcp),
            ep("203.0.113.9:5055", Proto::Udp),
            ep("[2001:db8::1]:80", Proto::Tcp),
        ];
        assert_eq!(mgr.poll(&first, t0).len(), 1);
        mgr.acknowledge(0, true);
        assert_eq!(mgr.filter_gaps(), 0);
        assert_eq!(mgr.poll(&second, t0 + Duration::from_millis(10)).len(), 1);
        mgr.acknowledge(0, true);
        assert_eq!(mgr.filter_gaps(), 1, "one endpoint newly admitted");
        assert_eq!(mgr.poll(&third, t0 + Duration::from_millis(20)).len(), 1);
        mgr.acknowledge(0, true);
        assert_eq!(mgr.filter_gaps(), 2, "a second endpoint newly admitted");
    }

    #[test]
    fn each_handle_narrows_and_is_rate_limited_independently() {
        let mut mgr = FilterManager::new(3, cfg(0, 0));
        let t0 = Instant::now();
        let want = [ep("198.51.100.5:443", Proto::Tcp)];
        let installs = mgr.poll(&want, t0);
        assert_eq!(installs.len(), 3, "one install per handle");
        let handles: BTreeSet<usize> = installs.iter().map(|i| i.handle).collect();
        assert_eq!(handles, BTreeSet::from([0, 1, 2]));
    }

    #[test]
    fn a_gap_is_counted_when_it_begins_even_if_no_reinstall_follows() {
        // Zero debounce so the first narrowing installs; a long rate limit so the
        // handle stays on that program while a new endpoint comes and goes.
        let mut mgr = FilterManager::new(1, cfg(0, 60_000));
        let t0 = Instant::now();
        let a = [ep("198.51.100.5:443", Proto::Tcp)];
        let ab = [
            ep("198.51.100.5:443", Proto::Tcp),
            ep("203.0.113.9:5055", Proto::Udp),
        ];

        assert_eq!(mgr.poll(&a, t0).len(), 1, "narrow to A");
        mgr.acknowledge(0, true);
        assert_eq!(mgr.filter_gaps(), 0);

        // B appears while A's program is installed and the rate limit blocks a
        // reinstall: the gap is counted the moment B is excluded, not at a
        // reinstall that never comes.
        assert!(mgr.poll(&ab, t0 + Duration::from_millis(100)).is_empty());
        assert_eq!(mgr.filter_gaps(), 1, "B's gap counted when it began");

        // B disappears again before any reinstall. It is not double counted, and
        // it was recorded even though B was never installed.
        assert!(mgr.poll(&a, t0 + Duration::from_millis(200)).is_empty());
        assert_eq!(mgr.filter_gaps(), 1);
    }

    #[test]
    fn a_retired_handle_accrues_no_more_gaps_or_installs() {
        let mut mgr = FilterManager::new(1, cfg(0, 0));
        let t0 = Instant::now();
        let a = [ep("198.51.100.5:443", Proto::Tcp)];
        let ab = [
            ep("198.51.100.5:443", Proto::Tcp),
            ep("203.0.113.9:5055", Proto::Udp),
        ];
        assert_eq!(mgr.poll(&a, t0).len(), 1);
        mgr.retire(0);
        // However the wanted set grows, a retired handle installs nothing and
        // charges no gap: a dead interface cannot fabricate loss.
        assert!(mgr.poll(&ab, t0 + Duration::from_millis(10)).is_empty());
        assert_eq!(mgr.filter_gaps(), 0);
    }

    // --------------------------------------------------------------
    // Slice 016: install acknowledgement (issue #20).
    // --------------------------------------------------------------

    // SC-001. A rejected install is not recorded as installed, and the manager
    // retries it rather than treating it as done.
    #[test]
    fn a_rejected_install_is_not_recorded_and_is_retried() {
        let mut mgr = FilterManager::new(1, cfg(0, 0));
        let t0 = Instant::now();
        let want = [ep("198.51.100.5:443", Proto::Tcp)];

        assert_eq!(mgr.poll(&want, t0).len(), 1, "issued");
        // The capture thread rejects it. The manager must not record it.
        mgr.acknowledge(0, false);
        // The very next poll re-issues the same program (rate limit is zero here),
        // rather than believing it is already installed.
        let retry = mgr.poll(&want, t0 + Duration::from_millis(1));
        assert_eq!(
            retry.len(),
            1,
            "the rejected install is retried, not skipped"
        );
        assert_eq!(retry[0].program, FilterProgram::narrowed(&want));
        // Once it is confirmed, it is recorded and no longer reissued.
        mgr.acknowledge(0, true);
        assert!(
            mgr.poll(&want, t0 + Duration::from_millis(2)).is_empty(),
            "a confirmed install is idempotent"
        );
    }

    // SC-001, FR-006. A handle that keeps rejecting retries on the rate-limit
    // interval, not once per poll.
    #[test]
    fn a_persistently_rejecting_handle_retries_on_the_rate_limit() {
        let mut mgr = FilterManager::new(1, cfg(0, 5000));
        let t0 = Instant::now();
        let want = [ep("198.51.100.5:443", Proto::Tcp)];

        assert_eq!(mgr.poll(&want, t0).len(), 1, "first attempt");
        mgr.acknowledge(0, false);
        // One second later is inside the five-second window: no retry yet.
        assert!(
            mgr.poll(&want, t0 + Duration::from_millis(1000)).is_empty(),
            "the retry is rate limited, not attempted every poll"
        );
        // After the interval it retries.
        assert_eq!(
            mgr.poll(&want, t0 + Duration::from_millis(5000)).len(),
            1,
            "retried once the rate-limit interval elapsed"
        );
    }

    // SC-002. A confirmed install commits and clears the handle's gap set, so a
    // gap opened against the prior program does not survive a successful reinstall.
    #[test]
    fn a_confirmed_install_commits_and_clears_the_gap_set() {
        let mut mgr = FilterManager::new(1, cfg(0, 0));
        let t0 = Instant::now();
        let a = [ep("198.51.100.5:443", Proto::Tcp)];
        let ab = [
            ep("198.51.100.5:443", Proto::Tcp),
            ep("203.0.113.9:5055", Proto::Udp),
        ];

        assert_eq!(mgr.poll(&a, t0).len(), 1);
        mgr.acknowledge(0, true);
        // B is added: a gap opens against the installed A program.
        assert_eq!(mgr.poll(&ab, t0 + Duration::from_millis(10)).len(), 1);
        assert_eq!(
            mgr.filter_gaps(),
            1,
            "B is excluded by the installed A program"
        );
        // Confirming the AB install clears the gap set; the program now admits B.
        mgr.acknowledge(0, true);
        assert!(mgr.poll(&ab, t0 + Duration::from_millis(20)).is_empty());
        assert_eq!(mgr.filter_gaps(), 1, "no new gap once AB is installed");
    }

    // Review of pull request 25. When the wanted set grows while an install is
    // pending, a success acknowledgement must clear only the endpoints the newly
    // installed program admits, not the whole gap set, or an endpoint that stays
    // excluded across the install has its continuous gap counted twice.
    #[test]
    fn a_confirmed_install_does_not_recount_an_endpoint_it_still_excludes() {
        let mut mgr = FilterManager::new(1, cfg(0, 0));
        let t0 = Instant::now();
        let a = [ep("198.51.100.5:443", Proto::Tcp)];
        let ab = [
            ep("198.51.100.5:443", Proto::Tcp),
            ep("203.0.113.9:5055", Proto::Udp),
        ];
        let abc = [
            ep("198.51.100.5:443", Proto::Tcp),
            ep("203.0.113.9:5055", Proto::Udp),
            ep("[2001:db8::1]:80", Proto::Tcp),
        ];

        // Install A and confirm it.
        assert_eq!(mgr.poll(&a, t0).len(), 1);
        mgr.acknowledge(0, true);
        // B is added: its gap opens against the installed A program, and an install
        // for AB is issued (now pending).
        assert_eq!(mgr.poll(&ab, t0 + Duration::from_millis(10)).len(), 1);
        assert_eq!(mgr.filter_gaps(), 1, "B excluded by A");
        // C is added while AB is still pending: its gap opens too (A is still
        // installed), and no new install is issued while one is in flight.
        assert!(
            mgr.poll(&abc, t0 + Duration::from_millis(20)).is_empty(),
            "AB still pending, so no new install is issued"
        );
        assert_eq!(mgr.filter_gaps(), 2, "C also excluded by the installed A");
        // AB is confirmed. It admits B (that gap closes) but still excludes C.
        mgr.acknowledge(0, true);
        // The next poll sees C still excluded by the installed AB program. C was
        // already counted, so its continuous gap must not be counted again.
        let _ = mgr.poll(&abc, t0 + Duration::from_millis(30));
        assert_eq!(
            mgr.filter_gaps(),
            2,
            "C's continuous gap is counted once, not recounted at the AB install"
        );
    }

    // FR-003. An acknowledgement for a handle with no install in flight is a
    // stale or duplicate ack and is ignored rather than corrupting state.
    #[test]
    fn an_acknowledgement_with_no_pending_install_is_ignored() {
        let mut mgr = FilterManager::new(1, cfg(0, 0));
        let t0 = Instant::now();
        let want = [ep("198.51.100.5:443", Proto::Tcp)];
        // No install issued yet: acknowledgements do nothing.
        mgr.acknowledge(0, true);
        mgr.acknowledge(0, false);
        mgr.acknowledge(9, true); // out of range, also ignored
                                  // The manager still narrows normally.
        assert_eq!(mgr.poll(&want, t0).len(), 1);
        mgr.acknowledge(0, true);
        // A duplicate ack after the commit changes nothing.
        mgr.acknowledge(0, true);
        assert!(mgr.poll(&want, t0 + Duration::from_millis(1)).is_empty());
    }
}
