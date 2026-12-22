//! Silence and stagnation checks of one supervised input: the one supervisor of a cycle
//! binding (owned by `BindingCapture`) and of a gateway route (`hypha_fieldbus`).
//!
//! One rule decides both checks, [`beyond_limit`]: an input is faulted only once more than
//! its limit has passed, so the limit itself still holds. All times are nanoseconds on one
//! clock that the owner chooses (a cycle: the deadlines of its steps); only differences are
//! used.

/// Bit set in `faults()` when the input is stale: its newest sample was sent longer
/// than the silence limit ago, or none arrived for that long since the start.
pub const FAULT_STALE: u32 = 1;
/// Bit set in `faults()` when the alive counter has not changed for the stagnation limit.
pub const FAULT_STAGNANT: u32 = 2;

/// Limits of the two checks, in nanoseconds. Zero turns that check off.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SupervisionLimits {
    /// The most a sample may age after it was sent before the input is stale.
    pub silence_nanos: u64,
    /// Time without an alive change before the input is stagnant.
    pub stagnation_nanos: u64,
}

/// Staleness and stagnation state of one input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Supervision {
    limits: SupervisionLimits,
    start_nanos: Option<i64>,
    now_nanos: i64,
    last_received: u64,
    ever_accepted: bool,
    stale: bool,
    alive: Option<u64>,
    alive_changed_nanos: Option<i64>,
    forced_faults: u32,
}

impl Supervision {
    /// Create a check with `limits`. It reports no fault before `on_capture`.
    #[must_use]
    pub const fn new(limits: SupervisionLimits) -> Self {
        Self {
            limits,
            start_nanos: None,
            now_nanos: 0,
            last_received: 0,
            ever_accepted: false,
            stale: false,
            alive: None,
            alive_changed_nanos: None,
            forced_faults: 0,
        }
    }

    /// Update the configured silence limit without dropping existing supervision state.
    pub const fn set_silence_limit(&mut self, silence_nanos: u64) {
        self.limits.silence_nanos = silence_nanos;
    }

    /// Force or clear the stagnant fault directly (used by headless step tests).
    pub const fn set_forced_stagnant(&mut self, stagnant: bool) {
        self.forced_faults = if stagnant { FAULT_STAGNANT } else { 0 };
    }

    /// Configured silence and stagnation limits.
    #[must_use]
    pub const fn limits(&self) -> SupervisionLimits {
        self.limits
    }

    /// Record one iteration at `now_nanos`.
    ///
    /// Any change of `received_total`, also a wrap, means a sample was accepted.
    pub fn on_capture(&mut self, now_nanos: i64, received_total: u64, stale: bool) {
        self.now_nanos = now_nanos;
        self.start_nanos = self.start_nanos.or(Some(now_nanos));
        let accepted_since_last_capture = received_total != self.last_received;
        self.last_received = received_total;
        self.ever_accepted |= accepted_since_last_capture;
        self.stale = stale;
    }

    /// Replace the binding's judgement of the last capture, after a re-judgement.
    pub fn set_stale(&mut self, stale: bool) {
        self.stale = stale;
    }

    /// Record the alive counter of the newest accepted sample.
    ///
    ///
    /// Does nothing before the first `on_capture`. Any change, also a wrap, restarts the
    /// stagnation timer.
    pub fn on_alive(&mut self, value: u64) {
        let no_capture_yet = self.start_nanos.is_none();
        if no_capture_yet {
            return;
        }
        let unchanged = self.alive == Some(value);
        if unchanged {
            return;
        }
        self.alive = Some(value);
        self.alive_changed_nanos = Some(self.now_nanos);
    }

    /// The fault condition as a bit mask of `FAULT_*`.
    #[must_use]
    pub fn faults(&self) -> u32 {
        let stale_bit = if self.stale { FAULT_STALE } else { 0 };
        let stagnant_bit = if self.stagnant() { FAULT_STAGNANT } else { 0 };
        stale_bit | stagnant_bit
    }

    /// How long the alive value has not changed at the last capture, in nanoseconds.
    /// Zero before an alive value or when the clock went back.
    #[must_use]
    pub fn alive_unchanged_nanos(&self) -> u64 {
        let Some(changed) = self.alive_changed_nanos else {
            return 0;
        };
        u64::try_from(self.now_nanos.saturating_sub(changed)).unwrap_or(0)
    }

    /// Whether a fault is present.
    #[must_use]
    pub fn faulted(&self) -> bool {
        self.faults() != 0
    }

    /// Whether the alive value stood unchanged beyond the stagnation limit at `now_nanos`:
    /// for a reader that asks between captures. Never while the input is stale.
    #[must_use]
    pub fn stagnant_at(&self, now_nanos: i64) -> bool {
        if self.forced_faults & FAULT_STAGNANT != 0 {
            return true;
        }
        let Some(changed) = self.alive_changed_nanos else {
            return false;
        };
        let checked = self.ever_accepted && !self.stale;
        checked
            && elapsed_since(changed, now_nanos)
                .is_some_and(|elapsed| beyond_limit(elapsed, self.limits.stagnation_nanos))
    }

    fn stagnant(&self) -> bool {
        self.stagnant_at(self.now_nanos)
    }
}

/// The one edge of silence and stagnation: whether `elapsed_nanos` is beyond `limit_nanos`.
/// The limit itself still holds, and a zero limit is no check.
#[must_use]
pub const fn beyond_limit(elapsed_nanos: u64, limit_nanos: u64) -> bool {
    limit_nanos != 0 && elapsed_nanos > limit_nanos
}

/// The nanoseconds from `since_nanos` to `now_nanos`; `None` for a clock that went back.
#[must_use]
pub fn elapsed_since(since_nanos: i64, now_nanos: i64) -> Option<u64> {
    u64::try_from(now_nanos.saturating_sub(since_nanos)).ok()
}

#[cfg(test)]
mod tests {
    use super::{beyond_limit, elapsed_since};

    #[test]
    fn an_input_is_faulted_only_beyond_its_limit() {
        // (elapsed, limit, faulted)
        let cases: [(u64, u64, bool); 6] = [
            (0, 0, false),
            (u64::MAX, 0, false),
            (49, 50, false),
            (50, 50, false),
            (51, 50, true),
            (u64::MAX, 1, true),
        ];
        for (elapsed, limit, faulted) in cases {
            assert_eq!(beyond_limit(elapsed, limit), faulted, "{elapsed} of {limit}");
        }
    }

    #[test]
    fn a_clock_that_went_back_has_no_elapsed_time() {
        assert_eq!(elapsed_since(10, 25), Some(15));
        assert_eq!(elapsed_since(10, 10), Some(0));
        assert_eq!(elapsed_since(10, 9), None);
        assert_eq!(elapsed_since(i64::MIN, i64::MAX), Some(i64::MAX.unsigned_abs()));
    }
}
