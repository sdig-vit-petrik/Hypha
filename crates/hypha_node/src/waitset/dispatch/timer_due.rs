//! When a timer registration is due: the host-clock timers, a cycle's replay grid, and the
//! rewind that ends the run (FSR-37).

use hypha_runtime::timer_schedule::{callback_deadline, replay_periods};

use super::super::replay::{CycleTimer, ReplayDue};
use super::super::{
    AttachmentId, HyphaCallbackResult, HyphaNode, HyphaStatus, Registration, Target, invoke_cycle,
    invoke_interval,
};
use super::{Due, Subject, find_cycle, invalid, timed};
use crate::cycle::{Cycle, CycleId, StepCall};
use crate::status::Error;
use hypha_core::dispatch::callback_budget;

/// Start a host timer's periods at the first run turn, not at the attach, and return
/// the deadline it is due at now.
fn anchor_at_first_run(
    timer: &mut hypha_core::timer::Timer,
    run_anchored: &mut bool,
    now: hypha_time::Time,
) -> i64 {
    if !*run_anchored {
        timer.reset(now);
        *run_anchored = true;
    }
    timer.next_due().nanos()
}

/// Observe `timer` at `now`, with the periods this observation skipped: the `missed` of
/// the callback, not the running total.
fn observe_with_delta(
    timer: &mut hypha_core::timer::Timer,
    now: hypha_time::Time,
) -> (hypha_core::timer::Observation, u64) {
    let previous_missed = timer.missed_count();
    let observation = timer.observe(now);
    (observation, timer.missed_count().wrapping_sub(previous_missed))
}

/// What the timer of registration `id` is due for at `now`: the replay call of a cycle's
/// grid timer, one step of a rate cycle, or one call of a plain timer. `None` when it has
/// nothing to run, or when `target` is no timer. One function per kind (#282).
///
/// # Errors
/// The status that ends the run: a rewind of simulated time (FSR-37), an unknown cycle,
/// or a deadline outside the range of the clock.
pub(super) fn timer_due(
    cycles: &[Cycle],
    node: &HyphaNode,
    id: AttachmentId,
    target: &mut Target,
    now: hypha_time::Time,
) -> Result<Option<Due>, HyphaStatus> {
    match *target {
        Target::Timer { ref mut timer, ref mut run_anchored, ref control, .. } => {
            plain_due(node, id, timer, run_anchored, control, now)
        }
        Target::RateCycle { ref mut timer, cycle, ref mut run_anchored } => {
            let cycle = find_cycle(cycles, cycle)?;
            rate_due(node, id, timer, run_anchored, cycle, now)
        }
        Target::ReplayCycle { ref mut timer, ref mut cycle } => {
            grid_due(cycles, id, timer, cycle, now)
        }
        _ => Ok(None),
    }
}

/// On simulated time a host-anchored timer starts on the first clock value, not on the
/// placeholder zero a node starts with: until then it is not due.
fn before_first_clock(node: &HyphaNode, run_anchored: bool) -> bool {
    !run_anchored && node.on_sim_time() && !hypha_time::sim_time_has_value()
}

/// One call of the plain timer `id`: its cancel and reset first, then its period.
fn plain_due(
    node: &HyphaNode,
    id: AttachmentId,
    timer: &mut hypha_core::timer::Timer,
    run_anchored: &mut bool,
    control: &super::super::TimerControl,
    now: hypha_time::Time,
) -> Result<Option<Due>, HyphaStatus> {
    if before_first_clock(node, *run_anchored) {
        return Ok(None);
    }
    // A reset or a canceled timer that finds time gone back is a rewind, as for any
    // timer: the run ends and the process restarts (FSR-37).
    let followed = control.apply_reset(timer, run_anchored)
        && (!control.is_canceled()
            || super::super::TimerControl::follow_while_canceled(timer, now));
    if !followed {
        return Err(refuse_timer_rewind(None, id, timer, now));
    }
    // A canceled timer calls nothing and counts no missed period.
    if control.is_canceled() {
        return Ok(None);
    }
    anchor_at_first_run(timer, run_anchored, now);
    let (hypha_core::timer::Observation { fired, rewound }, missed_delta) =
        observe_with_delta(timer, now);
    control.observed(timer.next_due());
    if rewound {
        return Err(refuse_timer_rewind(None, id, timer, now));
    }
    if fired == 0 {
        return Ok(None);
    }
    Ok(Some(Due::Timer { attachment: id, missed: missed_delta }))
}

/// One step of the rate cycle `cycle` on host time, with the deadline it runs for.
fn rate_due(
    node: &HyphaNode,
    id: AttachmentId,
    timer: &mut hypha_core::timer::Timer,
    run_anchored: &mut bool,
    cycle: &Cycle,
    now: hypha_time::Time,
) -> Result<Option<Due>, HyphaStatus> {
    if before_first_clock(node, *run_anchored) {
        return Ok(None);
    }
    let scheduled = anchor_at_first_run(timer, run_anchored, now);
    let (hypha_core::timer::Observation { fired, rewound }, missed_delta) =
        observe_with_delta(timer, now);
    if rewound {
        return Err(refuse_timer_rewind(Some(cycle), id, timer, now));
    }
    if fired == 0 {
        return Ok(None);
    }
    // The step learns the deadline it runs for, as the argument of its call (#281).
    let deadline = callback_deadline(scheduled, missed_delta, timer.period().nanos())
        .ok_or(HyphaStatus::InvalidState)?;
    Ok(Some(Due::Rate { attachment: id, cycle: cycle.id, deadline, missed: missed_delta }))
}

/// The replay call of the grid timer of a cycle at `now`, `None` when it has nothing to
/// run; the status that ends the run for an unknown cycle or a rewind.
fn grid_due(
    cycles: &[Cycle],
    attachment: AttachmentId,
    timer: &mut hypha_core::timer::Timer,
    owned: &mut CycleTimer,
    now: hypha_time::Time,
) -> Result<Option<Due>, HyphaStatus> {
    let CycleTimer { cycle: id, ref mut upstream, ref deferred } = *owned;
    let cycle = find_cycle(cycles, id)?;
    if timer.awaiting_anchor() {
        // Nothing fires before the first clock value sets the phase.
        if !hypha_time::sim_time_has_value() {
            return Ok(None);
        }
        timer.anchor_grid(now);
    }
    let first_nanos = timer.next_due().nanos();
    let (hypha_core::timer::Observation { fired, rewound }, missed_delta) =
        observe_with_delta(timer, now);
    if rewound {
        return Err(refuse_timer_rewind(Some(cycle), attachment, timer, now));
    }
    // A held cycle runs its backlog, and a sliced one the deadlines its last turn did not
    // reach, on a turn with no new deadline.
    let held = upstream.hold.backlog_first().is_some();
    let sliced = deferred.is_some();
    if fired == 0 && !held && !sliced {
        return Ok(None);
    }
    let periods = replay_periods(fired, missed_delta);
    Ok(Some(Due::Replay(ReplayDue {
        attachment,
        cycle: id,
        first_nanos,
        period_nanos: timer.period().nanos(),
        periods,
    })))
}

impl super::CallbackDispatcher<'_> {
    /// Run one call of the plain timer `attachment`, timed as a subscription callback is.
    pub(super) fn invoke_timer(
        &mut self,
        attachment: AttachmentId,
        missed: u64,
    ) -> HyphaCallbackResult {
        let (configured, warn_interval, health) =
            (self.node.slow_callback_ms, self.warn_interval_nanos, self.health);
        let Some(registration) = self.find(attachment) else {
            return invalid(Error::InvalidState);
        };
        let Registration { ref mut target, ref mut warnings, .. } = *registration;
        let Target::Timer { ref timer, ref mut callback, .. } = *target else {
            return invalid(Error::InvalidState);
        };
        let period = timer.period().nanos();
        let budget = callback_budget(configured, Some(period.unsigned_abs()));
        let (result, was_slow) =
            timed(warnings, Subject::Timer(period), budget, warn_interval, || {
                invoke_interval(health, callback, missed)
            });
        self.count_slow(u64::from(was_slow));
        result
    }

    /// Run one step of the rate cycle `cycle` on host time for `deadline`, timed as a
    /// subscription callback is.
    pub(super) fn invoke_rate(
        &mut self,
        attachment: AttachmentId,
        cycle: CycleId,
        deadline: i64,
        missed: u64,
    ) -> HyphaCallbackResult {
        let (configured, warn_interval, health, set) =
            (self.node.slow_callback_ms, self.warn_interval_nanos, self.health, self.set);
        let cycle = match find_cycle(self.cycles, cycle) {
            Ok(cycle) => cycle,
            Err(status) => return invalid(status),
        };
        let Some(registration) = self.find(attachment) else {
            return invalid(Error::InvalidState);
        };
        let Registration { ref target, ref mut warnings, .. } = *registration;
        let Target::RateCycle { ref timer, .. } = *target else {
            return invalid(Error::InvalidState);
        };
        let budget = callback_budget(configured, Some(timer.period().nanos().unsigned_abs()));
        let call = StepCall::Host { scheduled_nanos: deadline, missed_periods: missed };
        let (result, was_slow) =
            timed(warnings, Subject::Cycle(cycle.name()), budget, warn_interval, || {
                invoke_cycle(health, cycle, set, call)
            });
        self.count_slow(u64::from(was_slow));
        result
    }
}

/// The monotonic deadline of a registration that runs on the host clock, or `None`.
pub(super) fn host_deadline(target: &Target, host_timers: bool) -> Option<i64> {
    match *target {
        Target::Timer { ref timer, ref control, .. } if host_timers => {
            (!control.is_canceled()).then(|| timer.next_due().nanos())
        }
        Target::RateCycle { ref timer, .. } | Target::ReplayCycle { ref timer, .. }
            if host_timers =>
        {
            Some(timer.next_due().nanos())
        }
        Target::Triggered(ref state) if host_timers => state.schedule.next_fallback(),
        _ => None,
    }
}

/// The status that ends the run when the timer of registration `id` saw simulated time
/// go back to `now`. Nothing rewinds in place: the run ends and the process restarts
/// (FSR-37). The line names the cycle `owner` that the timer steps, or the plain timer.
fn refuse_timer_rewind(
    owner: Option<&Cycle>,
    id: AttachmentId,
    timer: &hypha_core::timer::Timer,
    now: hypha_time::Time,
) -> HyphaStatus {
    let subject = owner.map_or_else(
        || timer_subject(id, timer.period().nanos()),
        |cycle| format!("cycle '{}'", cycle.name()),
    );
    crate::replay_restart::refuse_rewind(&subject, now.nanos())
}

/// How a rewind line names a plain timer: by its attachment id and period.
fn timer_subject(id: AttachmentId, period_nanos: i64) -> String {
    let period_millis = period_nanos / 1_000_000;
    format!("timer {id} (period {period_millis} ms)")
}

#[cfg(test)]
mod timer_subject_tests {
    use super::timer_subject;

    #[test]
    fn a_rewound_plain_timer_is_named_by_its_attachment_and_period() {
        assert_eq!(timer_subject(7, 1_000_000_000), "timer 7 (period 1000 ms)");
        assert_eq!(timer_subject(2, 2_500_000), "timer 2 (period 2 ms)");
    }
}

#[cfg(test)]
mod host_deadline_tests {
    use std::sync::Arc;

    use hypha_core::timer::Timer;
    use hypha_time::{Duration, Time};

    use super::host_deadline;
    use crate::waitset::Target;
    use crate::waitset::TimerControl;

    #[test]
    fn a_canceled_host_timer_holds_no_deadline_and_costs_no_wake_up() {
        let timer = Timer::new(Duration::from_nanos(100), Time::from_nanos(1_000));
        let control = TimerControl::new(&timer, false);
        let target = Target::Timer {
            timer,
            callback: None,
            run_anchored: true,
            control: Arc::clone(&control),
        };
        assert_eq!(host_deadline(&target, true), Some(1_100));
        control.cancel();
        assert_eq!(host_deadline(&target, true), None);
    }
}
