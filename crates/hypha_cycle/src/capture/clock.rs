//! Capture admission and freshness on host or replay time.

use std::sync::Arc;

use super::{CycleHistory, HistorySample};

/// The clock a capture admits and judges its samples on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureClock {
    /// Host monotonic time. Every retained sample is admitted and judged by its send time.
    Host {
        /// Host monotonic time of the capture.
        steady_nanos: u64,
    },
    /// Data time for one replay step: only samples sent before `cut_nanos` are admitted,
    /// each judged by `cut_nanos - framework_sent_nanos`.
    Replay {
        /// The deadline of the step, in framework nanoseconds.
        cut_nanos: u64,
    },
    /// Data time for a step of a triggered cycle: the samples sent at or before
    /// `cut_nanos` are admitted, each judged by `cut_nanos - framework_sent_nanos`.
    ReplayThrough {
        /// The time of the step, in framework nanoseconds.
        cut_nanos: u64,
    },
}

impl CaptureClock {
    /// The clock of a step: host time without a replay cut; with one, the strict cut, or
    /// for a triggered step everything through it. A triggered step at T reads every input
    /// through T: the samples one upstream step sent with the trigger sample carry T, and
    /// the upstream hold has every sample stamped T of the reporting upstreams queued
    /// (§6.6, #231).
    pub(crate) const fn of_step(replay_cut: Option<u64>, triggered: bool, steady: u64) -> Self {
        match (replay_cut, triggered) {
            (Some(cut_nanos), true) => Self::ReplayThrough { cut_nanos },
            (Some(cut_nanos), false) => Self::Replay { cut_nanos },
            (None, _) => Self::Host { steady_nanos: steady },
        }
    }

    /// The stamp below which this step takes or passes the samples of a replay input; none
    /// on host time.
    pub(crate) const fn settled_bound(self) -> Option<u64> {
        match self {
            Self::Host { .. } => None,
            Self::Replay { cut_nanos } => Some(cut_nanos),
            Self::ReplayThrough { cut_nanos } => Some(cut_nanos.saturating_add(1)),
        }
    }

    /// Whether this clock cuts by data time.
    pub(super) const fn is_replay(self) -> bool {
        matches!(self, Self::Replay { .. } | Self::ReplayThrough { .. })
    }

    /// Whether this clock admits a sample with framework send time `sent_nanos`.
    const fn admits_sent(self, sent_nanos: u64) -> bool {
        match self {
            Self::Host { .. } => true,
            Self::Replay { cut_nanos } => sent_nanos < cut_nanos,
            Self::ReplayThrough { cut_nanos } => sent_nanos <= cut_nanos,
        }
    }

    /// The end of the retained prefix that this clock admits; `None` when the admitted
    /// samples are no prefix.
    pub(super) fn admitted_end(self, history: &CycleHistory) -> Option<usize> {
        match self {
            Self::Host { .. } => Some(history.samples().len()),
            Self::Replay { .. } | Self::ReplayThrough { .. } => {
                history.replay_end(|sent_nanos| self.admits_sent(sent_nanos))
            }
        }
    }

    /// Whether this capture may select `sample` at all.
    pub(super) const fn admits(self, sample: &HistorySample) -> bool {
        self.admits_sent(sample.framework_sent_nanos)
    }

    /// The time of this clock: host monotonic time, or the replay cut.
    pub(super) const fn nanos(self) -> u64 {
        match self {
            Self::Host { steady_nanos } => steady_nanos,
            Self::Replay { cut_nanos } | Self::ReplayThrough { cut_nanos } => cut_nanos,
        }
    }

    /// The send time of `sample` on this clock.
    pub(super) const fn sent(self, sample: &HistorySample) -> u64 {
        match self {
            Self::Host { .. } => sample.transport_sent_nanos,
            Self::Replay { .. } | Self::ReplayThrough { .. } => sample.framework_sent_nanos,
        }
    }

    /// Whether `sample` passes a silence limit of `silence_nanos` on this clock.
    pub(super) fn usable(self, silence_nanos: u64, sample: &HistorySample) -> bool {
        value_usable_within(silence_nanos, self.sent(sample), self.nanos())
    }
}

/// Return whether a value sent at `transport_sent_nanos` is usable at
/// `now_nanos` under `silence_nanos`. A zero silence limit keeps every earlier value usable.
pub(super) fn value_usable_within(
    silence_nanos: u64,
    transport_sent_nanos: u64,
    now_nanos: u64,
) -> bool {
    let sent_in_the_future = transport_sent_nanos > now_nanos;
    if sent_in_the_future {
        return false;
    }
    let age = now_nanos.saturating_sub(transport_sent_nanos);
    !crate::supervision::beyond_limit(age, silence_nanos)
}

/// The accepted count that `clock` admits, less the samples a reader rejected. A replay
/// clock admits the samples stamped before its cut, or through it.
pub(super) fn accepted_on(history: &CycleHistory, clock: CaptureClock) -> u64 {
    let stats = history.stats();
    let accepted = stats.accepted.wrapping_sub(stats.rejected);
    if !clock.is_replay() {
        return accepted;
    }
    // The count above is already without the rejected ones.
    let after_cut = |sample: &&Arc<HistorySample>| {
        !clock.admits(sample) && !history.is_rejected(sample.sequence)
    };
    let samples = history.samples();
    let retained_after_cut = clock.admitted_end(history).map_or_else(
        || samples.iter().filter(after_cut).count(),
        |end| samples.range(end..).filter(after_cut).count(),
    );
    accepted.wrapping_sub(u64::try_from(retained_after_cut).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::value_usable_within;

    #[test]
    fn a_value_is_usable_within_its_silence_limit_and_never_from_the_future() {
        // (silence limit, sent, now, usable)
        let rows = [
            (500, 600, 1_000, true),
            (500, 500, 1_000, true),       // the limit is inclusive
            (500, 499, 1_000, false),      // past the limit
            (0, 1, 1_000_000, true),       // a zero limit keeps every earlier value
            (0, 1_001, 1_000, false),      // sent after the instant
            (500, 1_001, 1_000, false),    // sent after the instant, with a limit
            (500, u64::MAX, 1_000, false), // a corrupt stamp is never fresh
        ];
        for (silence, sent, now, usable) in rows {
            assert_eq!(value_usable_within(silence, sent, now), usable, "{silence} {sent} {now}");
        }
    }
}
