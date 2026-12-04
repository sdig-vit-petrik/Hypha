//! The due arithmetic of a clock-driven timer, as pure rules.

/// The periods a replay step runs: zero when no deadline expired, else the periods
/// missed in this poll plus the deadline that fired.
#[must_use]
pub const fn replay_periods(fired: u32, missed_delta: u64) -> u64 {
    if fired == 0 { 0 } else { missed_delta.saturating_add(1) }
}

/// The deadline of a cycle after `missed_delta` more periods, from `scheduled_nanos`.
/// `None` when the deadline leaves the `i64` range.
#[must_use]
pub fn callback_deadline(
    scheduled_nanos: i64,
    missed_delta: u64,
    period_nanos: i64,
) -> Option<i64> {
    nth_deadline(scheduled_nanos, period_nanos, missed_delta)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_runs_no_period_without_a_fired_deadline() {
        assert_eq!(replay_periods(0, 7), 0);
        assert_eq!(replay_periods(1, 0), 1);
        assert_eq!(replay_periods(2, 4), 5);
        assert_eq!(replay_periods(1, u64::MAX), u64::MAX);
    }

    #[test]
    fn a_callback_deadline_advances_by_its_missed_periods_and_refuses_overflow() {
        assert_eq!(callback_deadline(100, 3, 10), Some(130));
        assert_eq!(callback_deadline(-50, 0, 10), Some(-50));
        assert_eq!(callback_deadline(i64::MAX, 1, 1), None);
    }
}

/// A value of a schedule that is not representable, or a schedule asked for ports it
/// does not have. Each one is an invalid state of the cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleError {
    /// A window does not continue the deadlines before it without a gap.
    Gap,
    /// A deadline or a count is not representable.
    Overflow,
    /// The pending stamps of a triggered cycle name other ports than its schedule.
    Ports,
}

/// The deadline `index` periods after `first_nanos`, or `None` when it is not representable.
#[must_use]
pub fn nth_deadline(first_nanos: i64, period_nanos: i64, index: u64) -> Option<i64> {
    let advance = i128::from(period_nanos).checked_mul(i128::from(index))?;
    let deadline = i128::from(first_nanos).checked_add(advance)?;
    i64::try_from(deadline).ok()
}
