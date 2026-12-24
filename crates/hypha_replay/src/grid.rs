//! Replay cycles on simulated time: the clock of a cycle on the epoch grid.
//!
//! A replay cycle runs one step per expired deadline. Its clock drains the inputs once,
//! then cuts each step at its deadline. It holds no deadline for another node: in the
//! lockstep the scheduler settles each `/clock` value before the next, and a drain takes
//! what was sent before the `/clock` sample of its round (replay-flow-control.md §4.2,
//! §4.3).

use std::time::Instant;

use crate::rules::replay_steps::{Step, Steps, Window, join_windows, window_steps};
use hypha_cycle::timer_schedule::nth_deadline;
use hypha_cycle::timer_schedule::{Wake, replay_periods};

use hypha_cycle::TIME_BASE_BOUND_PERIODS;
use hypha_node::cycle::Cycle;
use hypha_node::node::HyphaNode;
use hypha_node::status::Error;
use hypha_node::timeline::{ClockTurn, CycleClock, Progression, StepRequest, StepRunner};

/// The most steps a replay cycle runs in one `WaitSet` turn.
const MAX_STEPS_PER_TURN: u64 = 1024;

/// The steady time after which a turn starts no further step of a replay cycle. At
/// least one step runs per turn.
const STEP_SLICE_BUDGET: std::time::Duration = std::time::Duration::from_millis(50);

/// The clock of a cycle attached on simulated time: its deadlines lie on the epoch grid
/// (#282), and it steps once per expired deadline.
pub(crate) struct GridClock {
    cadence: hypha_time::Cadence,
    /// Due deadlines a turn's slice did not reach, run first on the next turn.
    deferred: Option<Window>,
    /// The expired deadlines the last observation found: `periods` of them from
    /// `first_nanos`, which may be zero when only `deferred` is due.
    due: Option<Window>,
    /// The window the turn is stepping through, from the first step to its end.
    walk: Option<Walk>,
}

/// The place of a turn in its window of expired deadlines.
struct Walk {
    window: Window,
    steps: Steps,
    /// The steps that have run.
    ran: u64,
    /// When the turn began stepping, for its slice.
    started: Instant,
}

impl GridClock {
    /// The clock of a grid `cadence`, with no deadline left over.
    pub(crate) const fn new(cadence: hypha_time::Cadence) -> Self {
        Self { cadence, deferred: None, due: None, walk: None }
    }

    fn period_nanos(&self) -> i64 {
        self.cadence.period().nanos()
    }

    /// Begin the turn on the `due` window: drain the inputs once, report the time base, and
    /// join the deadlines a sliced turn left to the new ones. `None` when no step is due.
    ///
    /// # Errors
    /// The decision that ends the run.
    fn open_walk(
        &mut self,
        steps: &mut StepRunner<'_, '_>,
        due: Window,
    ) -> Result<Option<Walk>, Progression> {
        let Window { first_nanos, periods } = due;
        let period_nanos = self.period_nanos();
        let cycle = steps.cycle();
        if let Err(status) = steps.drain_inputs() {
            return Err(steps.fail(status));
        }
        let fresh = (periods > 0).then_some(Window { first_nanos, periods });
        if periods > MAX_STEPS_PER_TURN {
            let last_nanos = nth_deadline(first_nanos, period_nanos, periods.saturating_sub(1));
            log::info!(target: "hypha", "hypha: cycle '{}' steps {periods} periods for a forward jump of /clock from {first_nanos} ns to {} ns", cycle.name(), last_nanos.unwrap_or(i64::MAX));
        }
        if let Some(last) = periods.checked_sub(1) {
            report_counted(steps, nth_deadline(first_nanos, period_nanos, last), period_nanos);
        }
        let window = match join_windows(self.deferred.take(), fresh, period_nanos) {
            Ok(Some(window)) => window,
            Ok(None) => return Ok(None),
            Err(_) => return Err(steps.fail(Error::InvalidState)),
        };
        let started = steps.node().host_clock().instant();
        let steps = window_steps(window, period_nanos);
        Ok(Some(Walk { window, steps, ran: 0, started }))
    }
}

impl CycleClock for GridClock {
    fn observe(
        &mut self,
        now: hypha_time::Time,
        _node: &HyphaNode,
        cycle: &Cycle,
    ) -> Result<bool, Error> {
        // A window that a failed run ended before is due still.
        let unserved = self.due.take();
        self.walk = None;
        if self.cadence.awaiting_anchor() {
            // Nothing fires before the first clock value sets the phase.
            if !hypha_time::sim_time_has_value() {
                return Ok(false);
            }
            self.cadence.anchor_grid(now);
        }
        let first_nanos = self.cadence.next_deadline().nanos();
        let advance = hypha_node::clock::observe_period(&mut self.cadence, now, || {
            format!("cycle '{}'", cycle.name())
        })?;
        // A sliced cycle runs the deadlines its last turn did not reach on a turn with no
        // new deadline.
        if advance.fired() == 0 && self.deferred.is_none() && unserved.is_none() {
            return Ok(false);
        }
        let expired =
            Window { first_nanos, periods: replay_periods(advance.fired(), advance.missed) };
        self.due = Some(unserved.map_or(expired, |unserved| Window {
            periods: unserved.periods.saturating_add(expired.periods),
            ..unserved
        }));
        Ok(true)
    }

    /// The next expired deadline to step. The first call of a turn drains the inputs once;
    /// every step then captures the samples stamped before its own deadline.
    fn next_step(&mut self, steps: &mut StepRunner<'_, '_>) -> ClockTurn {
        if self.walk.is_none() {
            let Some(due) = self.due.take() else {
                return ClockTurn::End(Progression::Continue);
            };
            match self.open_walk(steps, due) {
                Ok(walk) => self.walk = walk,
                Err(decision) => return ClockTurn::End(decision),
            }
        }
        let Some(walk) = self.walk.as_mut() else {
            return ClockTurn::End(Progression::Continue);
        };
        let period_nanos = self.cadence.period().nanos();
        let Some(step) = walk.steps.next() else {
            self.walk = None;
            return ClockTurn::End(Progression::Continue);
        };
        let Ok(Step { deadline }) = step else {
            self.walk = None;
            return ClockTurn::End(steps.fail(Error::InvalidState));
        };
        let slice_is_over = walk.ran >= MAX_STEPS_PER_TURN
            || steps.node().host_clock().instant().saturating_duration_since(walk.started)
                >= STEP_SLICE_BUDGET;
        if walk.ran > 0 && slice_is_over {
            // Keep the deadlines after the first `ran` for the next turn.
            let first = nth_deadline(walk.window.first_nanos, period_nanos, walk.ran);
            let periods = walk.window.periods.saturating_sub(walk.ran);
            self.walk = None;
            let Some(first_nanos) = first else {
                return ClockTurn::End(steps.fail(Error::InvalidState));
            };
            self.deferred = Some(Window { first_nanos, periods });
            return ClockTurn::End(Progression::Continue);
        }
        // One replay step at `deadline`, with the inputs cut at that deadline.
        ClockTurn::Step(StepRequest::Replay { deadline_nanos: deadline })
    }

    /// Count the step that ran, or give up the window when its answer ends the turn.
    fn after_step(
        &mut self,
        _steps: &mut StepRunner<'_, '_>,
        decision: Progression,
    ) -> Progression {
        if decision != Progression::Continue {
            self.walk = None;
            return decision;
        }
        if let Some(walk) = self.walk.as_mut() {
            walk.ran = walk.ran.saturating_add(1);
        }
        decision
    }

    fn replays(&self) -> bool {
        true
    }
}

impl Wake for GridClock {
    fn next_wake(&self) -> Option<i64> {
        self.cadence.next_wake()
    }

    fn sliced(&self) -> bool {
        self.deferred.is_some()
    }

    /// The next deadline: the first one a sliced turn did not reach. A cycle that has not
    /// seen the clock yet knows of none.
    fn next_event(&self) -> Option<i64> {
        if self.cadence.awaiting_anchor() {
            return None;
        }
        let sliced = self.deferred.map(|window| window.first_nanos);
        Some(sliced.unwrap_or(self.cadence.next_deadline().nanos()))
    }
}

/// Report the time base up to `counted`, the newest deadline the timer has counted.
fn report_counted(steps: &StepRunner<'_, '_>, counted: Option<i64>, period_nanos: i64) {
    let Some(last) = counted else {
        return;
    };
    let period = u64::try_from(period_nanos).unwrap_or(0);
    steps.report_time_base(last, TIME_BASE_BOUND_PERIODS.saturating_mul(period));
}
