//! The changes of one binding's judgement, each reported once, the samples it lost unread,
//! and their log lines.

use crate::supervision::FAULT_STAGNANT;
use crate::{BindingCapture, BindingCounters, BindingOptions, InputVerdict, QueueOverflowPolicy};

/// The condition of one binding at a capture.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Condition {
    /// No sample yet, and the silence limit (if any) has not passed.
    #[default]
    Waiting,
    /// No sample for the whole silence limit since the first capture.
    NeverArrived,
    Stale,
    Stagnant,
    Usable,
}

/// The least time between two reports of the samples one binding lost unread, in nanoseconds.
const UNREAD_INTERVAL_NANOS: u64 = 10_000_000_000;

/// One reported change of a binding's judgement, or the samples it lost unread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JudgementEvent {
    /// The first usable sample of this binding.
    Usable,
    /// Usable again after a fault.
    UsableAgain,
    /// The newest sample passed the silence limit.
    Stale {
        /// Age of the newest sample, nanoseconds.
        age_nanos: u64,
        /// The silence limit, nanoseconds.
        limit_nanos: u64,
    },
    /// No sample for the whole silence limit since the first capture.
    NeverArrived {
        /// Time since the first capture, nanoseconds.
        age_nanos: u64,
        /// The silence limit, nanoseconds.
        limit_nanos: u64,
    },
    /// The alive value stopped changing.
    Stagnant {
        /// Time the alive value has not changed, nanoseconds.
        unchanged_nanos: u64,
        /// The stagnation limit, nanoseconds.
        limit_nanos: u64,
    },
    /// Samples arrived and no step read them, counted since the last such event.
    Unread {
        /// Samples older than the silence limit when a step, or their turn as triggers, came.
        too_old: u64,
        /// Samples over what one step examines.
        over_share: u64,
        /// The silence limit, nanoseconds.
        limit_nanos: u64,
        /// The most samples one step examines.
        share: usize,
    },
}

/// The last reported judgement of one binding. Starts as waiting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct JudgementTracker {
    condition: Condition,
    was_usable: bool,
}

impl JudgementTracker {
    /// The change since the last call, if the condition changed.
    pub(crate) fn observe(
        &mut self,
        capture: &BindingCapture,
        silence_nanos: u64,
    ) -> Option<JudgementEvent> {
        let supervision = capture.supervision();
        let stagnant = supervision.is_some_and(|state| state.faults() & FAULT_STAGNANT != 0);
        let condition = match capture.verdict {
            InputVerdict::Stale => Condition::Stale,
            InputVerdict::NeverArrived if capture.stale() => Condition::NeverArrived,
            InputVerdict::NeverArrived => Condition::Waiting,
            InputVerdict::Usable if stagnant => Condition::Stagnant,
            InputVerdict::Usable => Condition::Usable,
        };
        let mut event = None;
        if condition != self.condition {
            event = match condition {
                Condition::Waiting => None,
                Condition::Usable if self.was_usable => Some(JudgementEvent::UsableAgain),
                Condition::Usable => Some(JudgementEvent::Usable),
                Condition::Stale => Some(JudgementEvent::Stale {
                    age_nanos: capture.age_nanos,
                    limit_nanos: silence_nanos,
                }),
                Condition::NeverArrived => Some(JudgementEvent::NeverArrived {
                    age_nanos: capture.age_nanos,
                    limit_nanos: silence_nanos,
                }),
                Condition::Stagnant => Some(JudgementEvent::Stagnant {
                    unchanged_nanos: supervision
                        .map_or(0, crate::Supervision::alive_unchanged_nanos),
                    limit_nanos: supervision.map_or(0, |state| state.limits().stagnation_nanos),
                }),
            };
        }
        self.was_usable |= condition == Condition::Usable;
        self.condition = condition;
        event
    }
}

/// The samples of one binding that were reported as lost unread, and the gate of the report.
#[derive(Debug)]
pub(crate) struct UnreadTracker {
    reported: BindingCounters,
    gate: hypha_time::Throttle,
}

impl Default for UnreadTracker {
    fn default() -> Self {
        Self {
            reported: BindingCounters::default(),
            gate: hypha_time::Throttle::new(UNREAD_INTERVAL_NANOS),
        }
    }
}

impl UnreadTracker {
    /// The samples lost unread since the last event, when there are any and an event is due at
    /// `now_nanos`. A newest-only binding passes its older samples by design and has no event.
    pub(crate) fn observe(
        &mut self,
        counters: BindingCounters,
        options: BindingOptions,
        now_nanos: u64,
    ) -> Option<JudgementEvent> {
        if options.overflow_policy == QueueOverflowPolicy::PassOlder {
            return None;
        }
        let too_old =
            counters.age_rejections_total.wrapping_sub(self.reported.age_rejections_total);
        let over_share =
            counters.work_limit_drops_total.wrapping_sub(self.reported.work_limit_drops_total);
        if too_old == 0 && over_share == 0 {
            return None;
        }
        self.gate.due(now_nanos)?;
        self.reported = counters;
        Some(JudgementEvent::Unread {
            too_old,
            over_share,
            limit_nanos: options.silence_nanos,
            share: options.max_samples_per_iteration,
        })
    }
}

/// Whole milliseconds of `nanos`, rounded down.
const fn millis(nanos: u64) -> u64 {
    nanos / 1_000_000
}

/// The log level and text of `event` for the binding named `subject`. An `advisory`
/// binding's line ends in ` (advisory)`, and its faults are reported at INFO, not WARN:
/// the node is healthy without it, so a fault of it is not one of the node's.
#[must_use]
pub fn judgement_line(
    subject: &str,
    event: JudgementEvent,
    advisory: bool,
) -> (log::Level, String) {
    let suffix = if advisory { " (advisory)" } else { "" };
    let (level, text) = match event {
        JudgementEvent::Usable => (log::Level::Info, "is usable".to_owned()),
        JudgementEvent::UsableAgain => (log::Level::Info, "is usable again".to_owned()),
        JudgementEvent::Stale { age_nanos, limit_nanos } => (
            log::Level::Warn,
            format!(
                "is stale: newest sample is {} ms old, silence_ms = {}",
                millis(age_nanos),
                millis(limit_nanos)
            ),
        ),
        JudgementEvent::NeverArrived { age_nanos, limit_nanos } => (
            log::Level::Warn,
            format!(
                "never arrived: no sample for {} ms, silence_ms = {}",
                millis(age_nanos),
                millis(limit_nanos)
            ),
        ),
        JudgementEvent::Stagnant { unchanged_nanos, limit_nanos } => (
            log::Level::Warn,
            format!(
                "is stagnant: alive value unchanged for {} ms, stagnation_ms = {}",
                millis(unchanged_nanos),
                millis(limit_nanos)
            ),
        ),
        JudgementEvent::Unread { too_old, over_share, limit_nanos, share } => {
            let late = format!("{too_old} older than silence_ms = {}", millis(limit_nanos));
            let over = format!("{over_share} over perStep({share})");
            let causes = match (too_old, over_share) {
                (_, 0) => late,
                (0, _) => over,
                _ => format!("{late}, {over}"),
            };
            (log::Level::Warn, format!("lost samples that no step read: {causes}"))
        }
    };
    let level = if advisory && level == log::Level::Warn { log::Level::Info } else { level };
    (level, format!("{subject} {text}{suffix}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unread(too_old: u64, over_share: u64) -> JudgementEvent {
        JudgementEvent::Unread { too_old, over_share, limit_nanos: 500_000_000, share: 8 }
    }

    #[test]
    fn each_judgement_change_gives_its_line_and_level() {
        let warn = log::Level::Warn;
        let info = log::Level::Info;
        let cases = [
            (JudgementEvent::Usable, info, "in is usable"),
            (
                JudgementEvent::Stale { age_nanos: 250_999_999, limit_nanos: 200_000_000 },
                warn,
                "in is stale: newest sample is 250 ms old, silence_ms = 200",
            ),
            (
                JudgementEvent::NeverArrived { age_nanos: 201_000_000, limit_nanos: 200_000_000 },
                warn,
                "in never arrived: no sample for 201 ms, silence_ms = 200",
            ),
            (
                JudgementEvent::Stagnant { unchanged_nanos: 100_500_000, limit_nanos: 100_000_000 },
                warn,
                "in is stagnant: alive value unchanged for 100 ms, stagnation_ms = 100",
            ),
            (JudgementEvent::UsableAgain, info, "in is usable again"),
            (
                unread(3, 0),
                warn,
                "in lost samples that no step read: 3 older than silence_ms = 500",
            ),
            (unread(0, 2), warn, "in lost samples that no step read: 2 over perStep(8)"),
            (
                unread(3, 2),
                warn,
                "in lost samples that no step read: 3 older than silence_ms = 500, 2 over perStep(8)",
            ),
        ];
        for (event, level, text) in cases {
            assert_eq!(judgement_line("in", event, false), (level, text.to_owned()));
        }
    }

    #[test]
    fn an_advisory_input_line_carries_the_suffix() {
        assert_eq!(
            judgement_line("in", JudgementEvent::UsableAgain, true),
            (log::Level::Info, "in is usable again (advisory)".to_owned())
        );
    }

    /// An advisory input is not needed for the node's health, so its faults are reported
    /// at INFO; the same events of a required input stay at WARN.
    #[test]
    fn an_advisory_input_reports_its_faults_at_info_and_a_required_one_at_warn() {
        let faults = [
            JudgementEvent::Stale { age_nanos: 250_000_000, limit_nanos: 200_000_000 },
            JudgementEvent::NeverArrived { age_nanos: 201_000_000, limit_nanos: 200_000_000 },
            JudgementEvent::Stagnant { unchanged_nanos: 100_500_000, limit_nanos: 100_000_000 },
            unread(1, 1),
        ];
        for event in faults {
            let (required, _) = judgement_line("in", event, false);
            let (advisory, _) = judgement_line("in", event, true);
            assert_eq!(required, log::Level::Warn, "{event:?} required");
            assert_eq!(advisory, log::Level::Info, "{event:?} advisory");
        }
    }
}
