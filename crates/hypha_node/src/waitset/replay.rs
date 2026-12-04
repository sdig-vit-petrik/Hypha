//! Replay cycles on simulated time: the clock of a cycle on the epoch grid.
//!
//! A replay cycle runs one step per expired deadline. Its clock drains the inputs once,
//! then cuts each step at its deadline. It holds no deadline for another node: in the
//! lockstep the scheduler settles each `/clock` value before the next, and a drain takes
//! what was sent before the `/clock` sample of its round (replay-flow-control.md §4.2,
//! §4.3).

use std::time::Instant;

use hypha_cycle::replay_steps::{Step, Window, join_windows, nth_deadline, window_steps};
use hypha_cycle::timer_schedule::replay_periods;

use super::{HyphaStatus, Progression, StepRunner};
use crate::cycle::{Cycle, DrainClock, StepCall, TIME_BASE_BOUND_PERIODS};
use crate::node::HyphaNode;
use crate::timeline::CycleClock;

/// The most steps a replay cycle runs in one `WaitSet` turn.
pub(super) const MAX_STEPS_PER_TURN: u64 = 1024;

/// The steady time after which a turn starts no further step of a replay cycle. At
/// least one step runs per turn.
pub(super) const STEP_SLICE_BUDGET: std::time::Duration = std::time::Duration::from_millis(50);

/// The clock of a cycle attached on simulated time: its deadlines lie on the epoch grid
/// (#282), and it steps once per expired deadline.
pub(super) struct GridClock {
    timer: hypha_core::timer::Timer,
    /// Due deadlines a turn's slice did not reach, run first on the next turn.
    deferred: Option<Window>,
    /// The expired deadlines the last observation found: `periods` of them from
    /// `first_nanos`, which may be zero when only `deferred` is due.
    due: Option<Window>,
}

impl GridClock {
    /// The clock of a grid `timer`, with no deadline left over.
    pub(super) const fn new(timer: hypha_core::timer::Timer) -> Self {
        Self { timer, deferred: None, due: None }
    }

    fn period_nanos(&self) -> i64 {
        self.timer.period().nanos()
    }
}

impl CycleClock for GridClock {
    fn observe(
        &mut self,
        now: hypha_time::Time,
        _node: &HyphaNode,
        cycle: &Cycle,
    ) -> Result<bool, HyphaStatus> {
        self.due = None;
        if self.timer.awaiting_anchor() {
            // Nothing fires before the first clock value sets the phase.
            if !hypha_time::sim_time_has_value() {
                return Ok(false);
            }
            self.timer.anchor_grid(now);
        }
        let first_nanos = self.timer.next_due().nanos();
        let (hypha_core::timer::Observation { fired, rewound }, missed) =
            super::dispatch::observe_with_delta(&mut self.timer, now);
        if rewound {
            let subject = format!("cycle '{}'", cycle.name());
            return Err(crate::clock::refuse_rewind(&subject, now.nanos()));
        }
        // A sliced cycle runs the deadlines its last turn did not reach on a turn with no
        // new deadline.
        if fired == 0 && self.deferred.is_none() {
            return Ok(false);
        }
        self.due = Some(Window { first_nanos, periods: replay_periods(fired, missed) });
        Ok(true)
    }

    /// Run the expired deadlines, one step each. The inputs are drained once, and every
    /// step then captures the samples stamped before its own deadline.
    fn run(&mut self, steps: &mut StepRunner<'_, '_>) -> Progression {
        let Some(Window { first_nanos, periods }) = self.due.take() else {
            return Progression::Continue;
        };
        let period_nanos = self.period_nanos();
        let cycle = steps.cycle();
        if let Err(status) = steps.drain_inputs(DrainClock::Simulated) {
            return steps.fail(status);
        }
        let fresh = (periods > 0).then_some(Window { first_nanos, periods });
        if periods > MAX_STEPS_PER_TURN {
            let last_nanos = nth_deadline(first_nanos, period_nanos, periods.saturating_sub(1));
            log::info!(target: "hypha", "hypha: cycle '{}' steps {periods} periods for a forward jump of /clock from {first_nanos} ns to {} ns", cycle.name(), last_nanos.unwrap_or(i64::MAX));
        }
        if let Some(last) = periods.checked_sub(1) {
            report_counted(cycle, nth_deadline(first_nanos, period_nanos, last), period_nanos);
        }
        let window = match join_windows(self.deferred.take(), fresh, period_nanos) {
            Ok(Some(window)) => window,
            Ok(None) => return Progression::Continue,
            Err(_) => return steps.fail(HyphaStatus::InvalidState),
        };
        let started = Instant::now();
        let mut ran: u64 = 0;
        for step in window_steps(window, period_nanos) {
            let Ok(Step { deadline }) = step else {
                return steps.fail(HyphaStatus::InvalidState);
            };
            // A step may detach its own cycle's registration: no further step then.
            if steps.is_detached() {
                return Progression::Continue;
            }
            let slice_is_over = ran >= MAX_STEPS_PER_TURN || started.elapsed() >= STEP_SLICE_BUDGET;
            if ran > 0 && slice_is_over {
                // Keep the deadlines after the first `ran` for the next turn.
                let Some(first_nanos) = nth_deadline(window.first_nanos, period_nanos, ran) else {
                    return steps.fail(HyphaStatus::InvalidState);
                };
                let periods = window.periods.saturating_sub(ran);
                self.deferred = Some(Window { first_nanos, periods });
                return Progression::Continue;
            }
            // One replay step at `deadline`, with the inputs cut at that deadline.
            let decision = steps.step(StepCall::Replay { deadline_nanos: deadline });
            if decision != Progression::Continue {
                return decision;
            }
            ran = ran.saturating_add(1);
        }
        Progression::Continue
    }

    fn host_deadline(&self) -> Option<i64> {
        Some(self.timer.next_due().nanos())
    }

    fn sliced(&self) -> bool {
        self.deferred.is_some()
    }

    fn replays(&self) -> bool {
        true
    }

    /// The next deadline: the first one a sliced turn did not reach. A cycle that has not
    /// seen the clock yet knows of none.
    fn next_event(&self) -> Option<i64> {
        if self.timer.awaiting_anchor() {
            return None;
        }
        let sliced = self.deferred.map(|window| window.first_nanos);
        Some(sliced.unwrap_or(self.timer.next_due().nanos()))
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
