//! When a timer registration is due: a plain timer on the framework clock, a timer
//! cycle as its clock says, and the rewind that ends the run (FSR-37).

use super::super::{AttachmentId, HyphaNode, Instant, Registration, Target};
use super::{Due, Subject, find_cycle, slow_since};
use crate::cycle::Cycle;
use crate::status::Error;
use hypha_core::dispatch::callback_budget;

/// Start a host timer's periods at the first run turn, not at the attach, and return
/// the deadline it is due at now.
pub(crate) fn anchor_at_first_run(
    cadence: &mut hypha_time::Cadence,
    run_anchored: &mut bool,
    now: hypha_time::Time,
) -> i64 {
    if !*run_anchored {
        cadence.reset(now);
        *run_anchored = true;
    }
    cadence.next_deadline().nanos()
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
) -> Result<Option<Due>, Error> {
    match *target {
        Target::Timer { ref mut cadence, ref mut run_anchored, ref mut due } => {
            if let Some(advance) = plain_advance(node, id, cadence, run_anchored, now)? {
                *due = missed_when_due(*due, advance);
            }
            Ok(due.map(|_| Due::Timer(id)))
        }
        Target::Cycle { cycle, ref mut clock } => {
            let cycle = find_cycle(cycles, cycle)?;
            Ok(clock.observe(now, node, cycle)?.then_some(Due::Cycle(id)))
        }
        _ => Ok(None),
    }
}

/// The missed periods of the call that is due after `advance`, or `None` when none is.
/// `unserved` is a call that was due before and that its run ended without: it is due still,
/// and one more period of a later deadline.
pub(crate) fn missed_when_due(unserved: Option<u64>, advance: hypha_time::Advance) -> Option<u64> {
    if advance.fired() == 0 {
        return unserved;
    }
    let owed = unserved.map_or(0, |missed| missed.saturating_add(1));
    Some(advance.missed.saturating_add(owed))
}

/// On simulated time a host-anchored timer starts on the first clock value, not on the
/// placeholder zero a node starts with: until then it is not due.
pub(crate) fn before_first_clock(node: &HyphaNode, run_anchored: bool) -> bool {
    !run_anchored && node.on_sim_time() && !hypha_time::sim_time_has_value()
}

/// Advance the plain timer `id` to `now`; `None` before its first clock value.
fn plain_advance(
    node: &HyphaNode,
    id: AttachmentId,
    cadence: &mut hypha_time::Cadence,
    run_anchored: &mut bool,
    now: hypha_time::Time,
) -> Result<Option<hypha_time::Advance>, Error> {
    if before_first_clock(node, *run_anchored) {
        return Ok(None);
    }
    anchor_at_first_run(cadence, run_anchored, now);
    // Time gone back is a rewind: the run ends and the process restarts (FSR-37).
    let period = cadence.period().nanos();
    crate::clock::observe_period(cadence, now, || timer_subject(id, period)).map(Some)
}

impl super::CallbackDispatcher<'_> {
    /// Whether the call of the plain timer `attachment`, handed out at `started`, was slow.
    pub(in crate::waitset) fn timer_is_slow(
        &mut self,
        attachment: AttachmentId,
        started: Instant,
    ) -> bool {
        let configured = self.node.slow_callback_ms;
        let clock = self.node.host_clock();
        let Some(registration) = self.find(attachment) else {
            // The registration was detached while its item was out: not slow.
            return false;
        };
        let Registration { ref target, ref mut warnings, .. } = *registration;
        let Target::Timer { ref cadence, .. } = *target else {
            // COVERAGE: a `Due::Timer` item is built from a timer target only.
            return false;
        };
        let period = cadence.period().nanos();
        let budget = callback_budget(configured, Some(period.unsigned_abs()));
        slow_since(clock, warnings, started, Subject::Timer(period), budget)
    }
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
