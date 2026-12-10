// SPDX-License-Identifier: Apache-2.0

//! The completion summary of specification section 17.5 and FR-021.
//!
//! The end-of-run accounting an operator reads. It surfaces the captured and
//! attributed counts and every existing discard counter, the ones the pipeline
//! and the session already maintain, and invents none: a bare success that hid a
//! buffer drop or a watch-time discard is exactly what FR-021 forbids.

use fragcap::StopReason;

use crate::events::Event;

/// The end-of-run accounting, assembled from the pipeline report and the
/// session statistics.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompletionSummary {
    /// Whether a target was ever acquired. `false` is the target-never-appeared
    /// outcome that exits 1.
    pub acquired: bool,
    /// Why capture stopped, once it has.
    pub stop_reason: Option<StopReason>,
    /// Packets fragcap accepted from the source.
    pub packets_captured: u64,
    /// Packets written to every capture sink. Unknown when a sink refused or
    /// failed, because the aggregate sink-loss count cannot identify which
    /// packet artifact retained a given packet.
    pub retained: Option<u64>,
    /// Packets that resolved to a process.
    pub packets_attributed: u64,
    /// Packets retained and marked because attribution did not resolve.
    pub packets_unattributed: u64,
    /// Packets discarded while watching, before a target was acquired.
    pub watching_discarded: u64,
    /// Packets discarded out of the capture window (offered after a stop or
    /// before arm).
    pub discarded_out_of_window: u64,
    /// Packets fragcap's bounded buffer dropped.
    pub buffer_dropped: u64,
    /// Packets a sink could not accept.
    pub sink_dropped: u64,
    /// Packets excluded because they belong to a process this capture does not
    /// cover (slice S064).
    pub scope_discarded: u64,
    /// Packets excluded on scope grounds that carried no attribution at all, so
    /// it is not known whether they were the capture's.
    ///
    /// Observed packets excluded because a known process could not be proven
    /// inside the managed causal scope. Owner-unknown packets otherwise eligible
    /// for target-scoped packet output are admitted and counted separately.
    pub scope_unresolved_discarded: u64,
    /// Target-scope packets admitted without proven ownership. A failed sink
    /// remains separately counted, so admission is not called retention.
    pub scope_unresolved_admitted: u64,
    /// Packets excluded because their known direction opposed the selection.
    pub direction_discarded: u64,
    /// Packets excluded because direction could not be established.
    pub direction_unknown_discarded: u64,
    /// Gate-admitted packets, per process image.
    ///
    /// When `retained` is known, every sink accepted these packets and this is
    /// also the file breakdown. Under sink loss, it is only an admission tally.
    pub written_by_image: Vec<(String, u64)>,
}

impl CompletionSummary {
    /// The stop reason as a stable word, for both the human line and any future
    /// machine field.
    pub fn stop_word(&self) -> &'static str {
        match self.stop_reason {
            Some(StopReason::DurationReached) => "duration-reached",
            Some(StopReason::VolumeReached) => "volume-reached",
            Some(StopReason::TerminalStageExited) => "terminal-stage-exited",
            Some(StopReason::AllProcessesExited) => "all-processes-exited",
            Some(StopReason::Interrupt) => "interrupt",
            Some(StopReason::SinkError) => "sink-error",
            Some(StopReason::AcquisitionTimeout) => "acquisition-timeout",
            Some(StopReason::HandoffIncomplete) => "handoff-incomplete",
            Some(StopReason::AmbiguousStageMatch) => "ambiguous-stage-match",
            Some(StopReason::PlatformExitedBeforeClient) => "platform-exited-before-client",
            Some(StopReason::EscapedPlatformClient) => "escaped-platform-client",
            Some(StopReason::PlatformDispatchFailed) => "platform-dispatch-failed",
            Some(StopReason::PlatformStartFailed) => "platform-start-failed",
            Some(StopReason::ProcessWatcherLost) => "process-watcher-lost",
            None => "source-exhausted",
        }
    }

    /// The `session.complete` event carrying the headline counters.
    ///
    /// `dropped` is fragcap's own drops (buffer plus sink), the discards inside
    /// the pipeline's conservation identity. The watch-time and out-of-window
    /// discards are the session's; they ride the event too so a `--json`
    /// consumer, which never sees the human summary, still reads every discard
    /// counter FR-021 requires be surfaced.
    pub fn complete_event(&self) -> Event {
        Event::SessionComplete {
            acquired: self.acquired,
            stop_reason: self.stop_word().to_string(),
            packets: self.packets_captured,
            attributed: self.packets_attributed,
            dropped: self.buffer_dropped.saturating_add(self.sink_dropped),
            watching_discarded: self.watching_discarded,
            discarded_out_of_window: self.discarded_out_of_window,
            scope_discarded: self.scope_discarded,
            scope_unresolved_discarded: self.scope_unresolved_discarded,
            scope_unresolved_admitted: self.scope_unresolved_admitted,
            direction_discarded: self.direction_discarded,
            direction_unknown_discarded: self.direction_unknown_discarded,
        }
    }

    /// Render the human-readable summary, one field per line, to `out`.
    pub fn render(&self, out: &mut String) {
        if self.scope_unresolved_discarded == 0 && self.scope_unresolved_admitted == 0 {
            out.push_str("capture complete\n");
        } else {
            out.push_str("capture finished; coverage limited\n");
        }
        let mut fields = Vec::new();
        if !self.acquired {
            fields.push(("target:".into(), "never acquired".into()));
        }
        fields.push(("stop reason".into(), self.stop_word().into()));
        fields.push(("packets captured".into(), self.packets_captured.to_string()));
        fields.push((
            "retained".into(),
            self.retained
                .map_or_else(|| "unavailable".into(), |n| n.to_string()),
        ));
        for (label, value) in [
            ("attributed", self.packets_attributed),
            ("unattributed", self.packets_unattributed),
            ("watching discarded", self.watching_discarded),
            ("out of window", self.discarded_out_of_window),
            ("out of scope", self.scope_discarded),
            ("managed scope unproven", self.scope_unresolved_discarded),
            ("owner unknown admitted", self.scope_unresolved_admitted),
            ("direction excluded", self.direction_discarded),
            ("direction unknown", self.direction_unknown_discarded),
            ("buffer dropped", self.buffer_dropped),
            ("sink dropped", self.sink_dropped),
        ] {
            fields.push((label.into(), value.to_string()));
        }
        out.push_str(&crate::display::render_fields(2, &fields, 80));
        if self.scope_unresolved_discarded != 0 {
            out.push_str(&format!(
                "  coverage: limited; {} packet(s) excluded because managed scope could not prove target membership\n",
                self.scope_unresolved_discarded
            ));
        }
        if self.scope_unresolved_admitted != 0 {
            out.push_str(&format!(
                "  coverage: limited; {} packet(s) admitted without proven owner and not attributed to the target\n",
                self.scope_unresolved_admitted
            ));
        }
        // What was admitted for output, per image. Issue #184 was invisible in
        // this summary for want of exactly this: `attributed` counted packets
        // resolved to any process on the machine, which read as "attributed to
        // the game" while 91 percent of the file belonged to something else.
        if !self.written_by_image.is_empty() {
            out.push_str(if self.retained.is_some() {
                "  written by process\n"
            } else {
                "  admitted by process (file retention unverified)\n"
            });
            let fields: Vec<(String, String)> = self
                .written_by_image
                .iter()
                .map(|(image, count)| (image.clone(), count.to_string()))
                .collect();
            out.push_str(&crate::display::render_fields(4, &fields, 80));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stop_word_is_stable_per_reason() {
        let mut s = CompletionSummary {
            acquired: true,
            stop_reason: Some(StopReason::DurationReached),
            ..CompletionSummary::default()
        };
        assert_eq!(s.stop_word(), "duration-reached");
        s.stop_reason = Some(StopReason::Interrupt);
        assert_eq!(s.stop_word(), "interrupt");
        s.stop_reason = None;
        assert_eq!(s.stop_word(), "source-exhausted");
    }

    #[test]
    fn the_complete_event_reports_fragcap_drops_only() {
        let s = CompletionSummary {
            packets_captured: 100,
            packets_attributed: 90,
            buffer_dropped: 2,
            sink_dropped: 1,
            watching_discarded: 7,
            discarded_out_of_window: 4,
            ..CompletionSummary::default()
        };
        assert_eq!(
            s.complete_event(),
            Event::SessionComplete {
                acquired: false,
                stop_reason: "source-exhausted".to_string(),
                packets: 100,
                attributed: 90,
                dropped: 3,
                watching_discarded: 7,
                discarded_out_of_window: 4,
                scope_discarded: 0,
                scope_unresolved_discarded: 0,
                scope_unresolved_admitted: 0,
                direction_discarded: 0,
                direction_unknown_discarded: 0,
            }
        );
    }

    #[test]
    fn an_unacquired_summary_says_so() {
        let s = CompletionSummary {
            acquired: false,
            stop_reason: Some(StopReason::AcquisitionTimeout),
            ..CompletionSummary::default()
        };
        let mut out = String::new();
        s.render(&mut out);
        assert!(out.contains("never acquired"));
        assert!(out.contains("acquisition-timeout"));
        let event = s.complete_event().render(std::time::UNIX_EPOCH);
        assert!(event.contains("\"acquired\":false"));
        assert!(event.contains("\"stop_reason\":\"acquisition-timeout\""));
    }

    #[test]
    fn unresolved_owner_warns_without_claiming_target_packet_loss() {
        let mut summary = CompletionSummary::default();
        let mut out = String::new();
        summary.render(&mut out);
        assert!(!out.contains("coverage: limited"));

        summary.scope_unresolved_discarded = 5;
        out.clear();
        summary.render(&mut out);
        assert!(out.starts_with("capture finished; coverage limited\n"));
        assert!(out.contains("coverage: limited; 5 packet(s) excluded because managed scope could not prove target membership"));
        assert!(!out.contains("target packets lost"));

        summary.scope_unresolved_discarded = 0;
        summary.scope_unresolved_admitted = 3;
        out.clear();
        summary.render(&mut out);
        assert!(out.starts_with("capture finished; coverage limited\n"));
        assert!(out.contains("3 packet(s) admitted without proven owner"));
        assert!(out.contains("not attributed to the target"));
        assert!(!out.contains("target output may omit traffic"));
    }
}
