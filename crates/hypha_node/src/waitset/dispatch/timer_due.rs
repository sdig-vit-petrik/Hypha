//! When a timer registration is due: a plain timer on the framework clock, a timer
//! cycle as its clock says, and the rewind that ends the run (FSR-37).

use super::super::{AttachmentId, HyphaNode, HyphaStatus, Registration, Target, invoke_interval};
use super::{Due, Subject, find_cycle, timed};
use crate::cycle::Cycle;
use crate::status::{CallbackAction, Error};
use hypha_core::dispatch::callback_budget;

/// Start a host timer's periods at the first run turn, not at the attach, and return
/// the deadline it is due at now.
pub(crate) fn anchor_at_first_run(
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
pub fn observe_with_delta(
    timer: &mut hypha_core::timer::Timer,
    now: hypha_time::Time,
) -> (hypha_core::timer::Observation, u64) {
    let previous_missed = timer.missed_count();
    let observation = timer.observe(now);
    (observation, timer.missed_count().wrapping_sub(previous_missed))
}

/// What the timer of registration `id` is due for at `now`: one call of a plain timer, or
/// the steps of a timer cycle, which its clock decides. `None` when it has nothing to run,
/// or when `target` is no timer.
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
        Target::Timer { ref mut timer, ref mut run_anchored, .. } => {
            plain_due(node, id, timer, run_anchored, now)
        }
        Target::Cycle { cycle, ref mut clock } => {
            let cycle = find_cycle(cycles, cycle)?;
            Ok(clock.observe(now, node, cycle)?.then_some(Due::Cycle(id)))
        }
        _ => Ok(None),
    }
}

/// On simulated time a host-anchored timer starts on the first clock value, not on the
/// placeholder zero a node starts with: until then it is not due.
pub(crate) fn before_first_clock(node: &HyphaNode, run_anchored: bool) -> bool {
    !run_anchored && node.on_sim_time() && !hypha_time::sim_time_has_value()
}

/// One call of the plain timer `id` when its period expired.
fn plain_due(
    node: &HyphaNode,
    id: AttachmentId,
    timer: &mut hypha_core::timer::Timer,
    run_anchored: &mut bool,
    now: hypha_time::Time,
) -> Result<Option<Due>, HyphaStatus> {
    if before_first_clock(node, *run_anchored) {
        return Ok(None);
    }
    anchor_at_first_run(timer, run_anchored, now);
    let (hypha_core::timer::Observation { fired, rewound }, missed_delta) =
        observe_with_delta(timer, now);
    // Time gone back is a rewind: the run ends and the process restarts (FSR-37).
    if rewound {
        return Err(refuse_timer_rewind(id, timer, now));
    }
    if fired == 0 {
        return Ok(None);
    }
    Ok(Some(Due::Timer { attachment: id, missed: missed_delta }))
}

impl super::CallbackDispatcher<'_> {
    /// Run one call of the plain timer `attachment`, timed as a subscription callback is.
    pub(super) fn invoke_timer(
        &mut self,
        attachment: AttachmentId,
        missed: u64,
    ) -> crate::status::CallbackAction {
        let (configured, warn_interval, health) =
            (self.node.slow_callback_ms, self.warn_interval_nanos, self.health);
        let Some(registration) = self.find(attachment) else {
            // COVERAGE: the due item was built from this registration in the same turn and a
            // detach in between is caught before the call; a missing one fails the run.
            return CallbackAction::Fail(Error::InvalidState);
        };
        let Registration { ref mut target, ref mut warnings, .. } = *registration;
        let Target::Timer { ref timer, ref mut callback, .. } = *target else {
            // COVERAGE: a `Due::Timer` item is built from a timer target only; another kind
            // fails the run with InvalidState.
            return CallbackAction::Fail(Error::InvalidState);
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
}

/// The monotonic deadline of a registration that runs on the host clock, or `None`.
pub(super) fn host_deadline(target: &Target, host_timers: bool) -> Option<i64> {
    match *target {
        Target::Timer { ref timer, .. } if host_timers => Some(timer.next_due().nanos()),
        Target::Cycle { ref clock, .. } if host_timers => clock.host_deadline(),
        Target::Triggered(ref state) if host_timers => state.schedule.next_wake(),
        _ => None,
    }
}

/// The status that ends the run when the plain timer of registration `id` saw simulated
/// time go back to `now`. Nothing rewinds in place: the run ends and the process restarts
/// (FSR-37).
fn refuse_timer_rewind(
    id: AttachmentId,
    timer: &hypha_core::timer::Timer,
    now: hypha_time::Time,
) -> HyphaStatus {
    crate::clock::refuse_rewind(&timer_subject(id, timer.period().nanos()), now.nanos())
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
