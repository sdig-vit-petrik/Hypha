//! Replay cycles on simulated time: the steps of one timer turn.
//!
//! A replay cycle runs one step per expired deadline. The dispatcher drains its inputs
//! once, then cuts each step at its deadline. It holds no deadline for another node: in
//! the lockstep the scheduler settles each `/clock` value before the next, and a drain
//! takes what was sent before the `/clock` sample of its round
//! (replay-flow-control.md §4.2, §4.3).

use std::time::Instant;

use super::dispatch::CallbackDispatcher;
use super::{AttachmentId, HyphaStatus, Progression};
use crate::cycle::{Cycle, CycleId, DrainClock, TIME_BASE_BOUND_PERIODS};
use hypha_cycle::replay_steps::{Step, Window, join_windows, nth_deadline, window_steps};

/// The cycle that a timer registration steps.
pub(super) struct CycleTimer {
    pub(super) cycle: CycleId,
    /// Due deadlines a turn's slice did not reach, run first on the next turn.
    pub(super) deferred: Option<Window>,
}

impl CycleTimer {
    /// The timer of `cycle`, with no deadline left over.
    pub(super) const fn new(cycle: CycleId) -> Self {
        Self { cycle, deferred: None }
    }
}

/// The most steps a replay cycle runs in one `WaitSet` turn.
pub(super) const MAX_STEPS_PER_TURN: u64 = 1024;

/// The steady time after which a turn starts no further step of a replay cycle. At
/// least one step runs per turn.
pub(super) const STEP_SLICE_BUDGET: std::time::Duration = std::time::Duration::from_millis(50);

/// The expired deadlines of one replay cycle: `periods` of them, from `first_nanos`
/// in steps of `period_nanos`.
#[derive(Clone, Copy)]
pub(super) struct ReplayDue {
    pub(super) attachment: AttachmentId,
    pub(super) cycle: CycleId,
    pub(super) first_nanos: i64,
    pub(super) period_nanos: i64,
    pub(super) periods: u64,
}

impl CallbackDispatcher<'_> {
    /// Run a replay cycle's expired deadlines, one step each.
    ///
    /// The inputs are drained once, and every step then captures the samples stamped
    /// before its own deadline. `timer` is the state of its registration (#282).
    pub(super) fn run_replay(&mut self, timer: &mut CycleTimer, due: ReplayDue) -> Progression {
        let ReplayDue { attachment, cycle, first_nanos, period_nanos, periods } = due;
        let cycle = match self.cycle(cycle) {
            Ok(cycle) => cycle,
            Err(status) => return self.fail(attachment, HyphaStatus::from(status)),
        };
        #[cfg(feature = "services")]
        if let Err(status) = self.name_service_participants(cycle) {
            return self.fail(attachment, HyphaStatus::from(status));
        }
        if let Err(status) = crate::cycle::drain_inputs(cycle, DrainClock::Simulated) {
            return self.fail(attachment, HyphaStatus::from(status));
        }
        let fresh = (periods > 0).then_some(Window { first_nanos, periods });
        if periods > MAX_STEPS_PER_TURN {
            let last_nanos = nth_deadline(first_nanos, period_nanos, periods.saturating_sub(1));
            log::info!(target: "hypha", "hypha: cycle '{}' steps {periods} periods for a forward jump of /clock from {first_nanos} ns to {} ns", cycle.name(), last_nanos.unwrap_or(i64::MAX));
        }
        if let Some(last) = periods.checked_sub(1) {
            report_counted(cycle, nth_deadline(first_nanos, period_nanos, last), period_nanos);
        }
        let window = match join_windows(timer.deferred.take(), fresh, period_nanos) {
            Ok(Some(window)) => window,
            Ok(None) => return Progression::Continue,
            Err(_) => return self.fail(attachment, HyphaStatus::InvalidState),
        };
        let started = Instant::now();
        let mut ran: u64 = 0;
        for step in window_steps(window, period_nanos) {
            let Ok(Step { deadline }) = step else {
                return self.fail(attachment, HyphaStatus::InvalidState);
            };
            // A step may detach its own cycle's registration: no further step then.
            if self.is_detached(attachment) {
                return Progression::Continue;
            }
            let slice_is_over = ran >= MAX_STEPS_PER_TURN || started.elapsed() >= STEP_SLICE_BUDGET;
            if ran > 0 && slice_is_over {
                return self.defer_rest(&mut timer.deferred, attachment, window, ran, period_nanos);
            }
            let decision = self.run_replay_step(attachment, cycle, deadline);
            if decision != Progression::Continue {
                return decision;
            }
            ran = ran.saturating_add(1);
        }
        Progression::Continue
    }

    /// Keep the deadlines of `window` after its first `ran` in `deferred`, for the next turn.
    fn defer_rest(
        &mut self,
        deferred: &mut Option<Window>,
        attachment: AttachmentId,
        window: Window,
        ran: u64,
        period_nanos: i64,
    ) -> Progression {
        let Some(first_nanos) = nth_deadline(window.first_nanos, period_nanos, ran) else {
            return self.fail(attachment, HyphaStatus::InvalidState);
        };
        *deferred = Some(Window { first_nanos, periods: window.periods.saturating_sub(ran) });
        Progression::Continue
    }

    fn fail(&mut self, attachment: AttachmentId, status: HyphaStatus) -> Progression {
        super::dispatch::fail_with(&mut self.failure, attachment, status)
    }

    /// Run one replay step at `deadline`, with the inputs cut at that deadline.
    fn run_replay_step(
        &mut self,
        attachment: AttachmentId,
        cycle: &Cycle,
        deadline: i64,
    ) -> Progression {
        let call = crate::cycle::StepCall::Replay { deadline_nanos: deadline };
        let result = self.health.recorded(crate::cycle::cycle_timer_tick(cycle, self.set, call));
        self.act(attachment, result)
    }
}

/// Report the time base up to `counted`, the newest deadline the timer has counted.
fn report_counted(cycle: &Cycle, counted: Option<i64>, period_nanos: i64) {
    let Some(last) = counted else {
        return;
    };
    let period = u64::try_from(period_nanos).unwrap_or(0);
    crate::cycle::report_time_base(cycle, last, TIME_BASE_BOUND_PERIODS.saturating_mul(period));
}
