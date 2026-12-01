//! The steps of a replay window: the deadlines one admitted window runs.

/// Consecutive deadlines of one replay cycle that are due and have not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    /// The first deadline of the window, in nanoseconds.
    pub first_nanos: i64,
    /// The number of consecutive deadlines in the window.
    pub periods: u64,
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

/// `deferred`, the deadlines a turn's slice did not reach, followed by `fresh`, the ones
/// that came due since: one window, or whichever of the two exists.
///
/// # Errors
/// [`ScheduleError::Gap`] when `fresh` does not follow `deferred` at once, and
/// [`ScheduleError::Overflow`] for a count that is not representable.
pub fn join_windows(
    deferred: Option<Window>,
    fresh: Option<Window>,
    period_nanos: i64,
) -> Result<Option<Window>, ScheduleError> {
    let (Some(deferred), Some(fresh)) = (deferred, fresh) else {
        return Ok(deferred.or(fresh));
    };
    let follows = nth_deadline(deferred.first_nanos, period_nanos, deferred.periods)
        == Some(fresh.first_nanos);
    if !follows {
        return Err(ScheduleError::Gap);
    }
    let periods = deferred.periods.checked_add(fresh.periods).ok_or(ScheduleError::Overflow)?;
    Ok(Some(Window { first_nanos: deferred.first_nanos, periods }))
}

/// One step of an admitted window: the deadline it runs at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    /// The deadline of the step, in nanoseconds.
    pub deadline: i64,
}

/// The steps of an admitted window, in order. See [`window_steps`].
#[derive(Debug, Clone)]
pub struct Steps {
    first_nanos: i64,
    period_nanos: i64,
    /// The index of the next deadline to step.
    next: u64,
    /// One past the index of the last deadline to step.
    end: u64,
}

/// The steps that an admitted window runs: one step at each of its deadlines. Each item
/// fails when its deadline is not representable.
#[must_use]
pub fn window_steps(window: Window, period_nanos: i64) -> Steps {
    Steps { first_nanos: window.first_nanos, period_nanos, next: 0, end: window.periods }
}

impl Iterator for Steps {
    type Item = Result<Step, ScheduleError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.next >= self.end {
            return None;
        }
        let index = self.next;
        self.next = self.next.saturating_add(1);
        let deadline = nth_deadline(self.first_nanos, self.period_nanos, index);
        Some(deadline.map(|deadline| Step { deadline }).ok_or(ScheduleError::Overflow))
    }
}

#[cfg(test)]
#[expect(clippy::expect_used, reason = "a failing test stops with its message")]
mod tests {
    use super::*;

    const PERIOD: i64 = 10;

    fn window(first_nanos: i64, periods: u64) -> Window {
        Window { first_nanos, periods }
    }

    #[test]
    fn deferred_deadlines_join_the_fresh_ones_that_follow_them() {
        assert_eq!(join_windows(None, None, PERIOD), Ok(None));
        assert_eq!(join_windows(Some(window(100, 2)), None, PERIOD), Ok(Some(window(100, 2))));
        assert_eq!(join_windows(None, Some(window(120, 1)), PERIOD), Ok(Some(window(120, 1))));
        let joined = join_windows(Some(window(100, 2)), Some(window(120, 3)), PERIOD);
        assert_eq!(joined, Ok(Some(window(100, 5))));
        let gap = join_windows(Some(window(100, 2)), Some(window(130, 1)), PERIOD);
        assert_eq!(gap, Err(ScheduleError::Gap));
    }

    #[test]
    fn the_nth_deadline_is_refused_when_it_is_not_representable() {
        assert_eq!(nth_deadline(100, 10, 3), Some(130));
        assert_eq!(nth_deadline(i64::MAX, 10, 1), None);
    }

    #[test]
    fn a_window_steps_at_each_of_its_deadlines() {
        let steps: Vec<Step> =
            window_steps(window(100, 3), PERIOD).map(|step| step.expect("representable")).collect();
        assert_eq!(steps, [Step { deadline: 100 }, Step { deadline: 110 }, Step { deadline: 120 }]);
        assert_eq!(window_steps(window(100, 0), PERIOD).count(), 0);
    }

    #[test]
    fn a_jump_of_many_periods_steps_at_each_of_the_periods_it_covers() {
        let steps: Vec<Step> =
            window_steps(window(100, 4), PERIOD).map(|step| step.expect("representable")).collect();
        assert_eq!(
            steps,
            [
                Step { deadline: 100 },
                Step { deadline: 110 },
                Step { deadline: 120 },
                Step { deadline: 130 },
            ]
        );
    }

    #[test]
    fn a_step_past_the_representable_clock_fails_the_window() {
        let mut steps = window_steps(window(i64::MAX - 5, 2), PERIOD);
        assert_eq!(steps.next(), Some(Ok(Step { deadline: i64::MAX - 5 })));
        assert_eq!(steps.next(), Some(Err(ScheduleError::Overflow)));
        assert_eq!(steps.next(), None);
    }
}
