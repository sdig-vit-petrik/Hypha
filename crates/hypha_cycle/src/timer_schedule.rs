//! The due arithmetic of a clock-driven timer, as pure rules, and the one question every
//! schedule answers: when does it want the next step ([`Wake`]).

use hypha_time::Cadence;

/// What a registration with a schedule tells the `WaitSet`: a timer, a rate cycle on host
/// time or on the grid, a triggered cycle with its fallbacks and step deadline. The
/// `WaitSet` takes the minimum over its registrations for its wait, and for the progress it
/// reports.
pub trait Wake {
    /// The host monotonic instant of the next step that needs no sample, which bounds the
    /// wait on host time; `None` when the schedule has none.
    fn next_wake(&self) -> Option<i64>;

    /// The earliest step the schedule has not run, for the progress report on simulated
    /// time; `None` when it knows of none. A schedule that takes no part in the replay
    /// knows of none.
    fn next_event(&self) -> Option<i64> {
        None
    }

    /// Whether due steps are left over from a sliced turn: the next turn starts at once.
    fn sliced(&self) -> bool {
        false
    }
}

/// A polled period (a plain timer, or a rate cycle on host time) wakes at its next deadline.
impl Wake for Cadence {
    fn next_wake(&self) -> Option<i64> {
        Some(self.next_deadline().nanos())
    }
}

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
    use crate::trigger_schedule::{TriggerClock, TriggerEvent, TriggerSchedule};
    use hypha_time::{Duration, Time};

    /// A schedule that takes no part in the replay knows of no event for the progress.
    #[test]
    fn a_schedule_without_a_replay_part_names_no_next_event() {
        struct HostOnly;
        impl Wake for HostOnly {
            fn next_wake(&self) -> Option<i64> {
                Some(7)
            }
        }
        assert_eq!((HostOnly.next_wake(), HostOnly.next_event()), (Some(7), None));
    }

    #[test]
    fn replay_runs_no_period_without_a_fired_deadline() {
        assert_eq!(replay_periods(0, 7), 0);
        assert_eq!(replay_periods(1, 0), 1);
        assert_eq!(replay_periods(2, 4), 5);
        assert_eq!(replay_periods(1, u64::MAX), u64::MAX);
    }

    /// What a schedule ran at: the label and the time.
    fn label(event: TriggerEvent) -> (&'static str, i64) {
        match event {
            TriggerEvent::Bell { time } => ("bell", time),
            TriggerEvent::Deadline { time } => ("deadline", time),
            TriggerEvent::Fallback { time, .. } => ("fallback", time),
            TriggerEvent::Trigger { time, .. } => ("trigger", time),
            TriggerEvent::Superseded { stamp, .. } | TriggerEvent::Late { stamp, .. } => {
                ("passed", stamp)
            }
        }
    }

    #[test]
    fn a_timer_a_rate_cycle_a_fallback_and_a_deadline_run_in_the_order_of_one_schedule() {
        let at = Time::from_nanos;
        let host = |now: i64| TriggerClock::Host { wall: at(now), steady: at(now) };
        let mut timer = Cadence::new(Duration::from_nanos(100), at(0));
        let mut rate = Cadence::new(Duration::from_nanos(40), at(0));
        // One trigger port that falls silent after 70 ns, and a step that asked for 55.
        let mut triggered = TriggerSchedule::new(&[70]).expect("one port with a limit");
        let mut events = Vec::new();
        triggered.admit(&[Vec::new()], host(0), &mut events).expect("the first evaluation");
        triggered.set_deadline(Some(55));

        let mut order = Vec::new();
        for _turn in 0..32 {
            let wakes: [(&str, &dyn Wake); 3] =
                [("timer", &timer), ("rate", &rate), ("triggered", &triggered)];
            let Some(now) = wakes.iter().filter_map(|(_, schedule)| schedule.next_wake()).min()
            else {
                break;
            };
            if now > 130 {
                break;
            }
            if timer.next_wake() == Some(now) {
                assert_eq!(timer.advance(at(now)).fired(), 1);
                order.push(("timer", now));
            }
            if rate.next_wake() == Some(now) {
                assert_eq!(rate.advance(at(now)).fired(), 1);
                order.push(("rate", now));
            }
            if triggered.next_wake() == Some(now) {
                triggered.admit(&[Vec::new()], host(now), &mut events).expect("a turn");
                order.extend(events.iter().copied().map(label));
            }
        }

        // The step at 55 counts as an event, so the fallback is 70 ns after it.
        let expected =
            [("rate", 40), ("deadline", 55), ("rate", 80), ("timer", 100), ("rate", 120)];
        assert_eq!(order, [expected.as_slice(), &[("fallback", 125)]].concat());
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
