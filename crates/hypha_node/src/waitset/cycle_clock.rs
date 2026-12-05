//! Timer cycles of a `WaitSet`: the view a [`CycleClock`] gets of the dispatcher while it
//! runs, and the clock of a rate cycle on host time.

use hypha_core::dispatch::callback_budget;
use hypha_cycle::timer_schedule::callback_deadline;

use super::dispatch::{CallbackDispatcher, Subject, fail_with, is_detached_in, timed};
use super::{AttachmentId, CallbackWarnings, HyphaStatus, Progression, Registration, Target};
use crate::cycle::{Cycle, DrainClock, StepCall};
use crate::node::HyphaNode;
use crate::status::Error;
use crate::timeline::CycleClock;

/// The dispatcher as one timer cycle sees it while its clock runs the cycle's due steps.
pub struct StepRunner<'r, 'a> {
    dispatcher: &'r mut CallbackDispatcher<'a>,
    attachment: AttachmentId,
    cycle: &'a Cycle,
    warnings: &'r mut CallbackWarnings,
}

impl<'a> StepRunner<'_, 'a> {
    /// The cycle the clock steps.
    #[must_use]
    pub const fn cycle(&self) -> &'a Cycle {
        self.cycle
    }

    /// The node of the `WaitSet`.
    #[must_use]
    pub const fn node(&self) -> &'a HyphaNode {
        self.dispatcher.node
    }

    /// Whether a callback of this run detached the cycle's registration: no further step.
    #[must_use]
    pub fn is_detached(&self) -> bool {
        is_detached_in(self.dispatcher.detached, self.attachment)
    }

    /// End the run with `status`.
    pub fn fail(&mut self, status: impl Into<HyphaStatus>) -> Progression {
        fail_with(&mut self.dispatcher.failure, self.attachment, status)
    }

    /// Drain the cycle's inputs into their histories, on simulated time.
    ///
    /// # Errors
    /// The status of the drain.
    pub fn drain_inputs(&self) -> Result<(), Error> {
        crate::cycle::drain_inputs(self.cycle, DrainClock::Simulated)
    }

    /// Run one step of the cycle at the simulated `deadline_nanos`, with its inputs cut at
    /// that deadline, and turn its answer into the run's decision.
    pub fn step_at(&mut self, deadline_nanos: i64) -> Progression {
        self.step(StepCall::Replay { deadline_nanos })
    }

    /// Report the cycle's time base up to `cut_nanos`, the newest deadline its clock has
    /// counted, with an input bound of `bound_nanos`.
    pub fn report_time_base(&self, cut_nanos: i64, bound_nanos: u64) {
        crate::cycle::report_time_base(self.cycle, cut_nanos, bound_nanos);
    }

    /// Run one step of the cycle as `call` asks, and turn its answer into the run's
    /// decision.
    fn step(&mut self, call: StepCall) -> Progression {
        let dispatcher = &mut *self.dispatcher;
        let step = crate::cycle::cycle_timer_tick(self.cycle, dispatcher.set, call);
        let result = dispatcher.health.recorded(step);
        dispatcher.act(self.attachment, result)
    }

    /// Run one step as [`step`](Self::step) does, timed as a subscription callback is,
    /// against the budget of a cycle with `period_nanos`.
    fn timed_step(&mut self, call: StepCall, period_nanos: i64) -> Progression {
        let dispatcher = &mut *self.dispatcher;
        let (cycle, set, health) = (self.cycle, dispatcher.set, dispatcher.health);
        let budget =
            callback_budget(dispatcher.node.slow_callback_ms, Some(period_nanos.unsigned_abs()));
        let (result, was_slow) = timed(
            self.warnings,
            Subject::Cycle(cycle.name()),
            budget,
            dispatcher.warn_interval_nanos,
            || health.recorded(crate::cycle::cycle_timer_tick(cycle, set, call)),
        );
        dispatcher.count_slow(u64::from(was_slow));
        dispatcher.act(self.attachment, result)
    }
}

impl CallbackDispatcher<'_> {
    /// Run the due steps of the timer cycle `attachment` through its clock. The
    /// registrations are taken out of the dispatcher for the turn, so the clock holds its
    /// own state and the dispatcher at once; nothing reaches them through the dispatcher
    /// meanwhile (an attach during a run waits in `run_attaches`). A registration that is
    /// gone or of another kind ends the run.
    pub(super) fn run_cycle(&mut self, attachment: AttachmentId) -> Progression {
        let mut registrations = std::mem::take(self.registrations);
        let own = registrations.iter_mut().find(|registration| registration.id == attachment);
        let decision = match own {
            Some(Registration { target: Target::Cycle { cycle, clock }, warnings, .. }) => {
                match self.cycle(*cycle) {
                    Ok(cycle) => {
                        let mut steps =
                            StepRunner { dispatcher: self, attachment, cycle, warnings };
                        clock.run(&mut steps)
                    }
                    // COVERAGE: a cycle is removed only with its WaitSet, so the cycle of an
                    // attached timer is always found; a missing one fails the run.
                    Err(status) => fail_with(&mut self.failure, attachment, status),
                }
            }
            // COVERAGE: `Due::Cycle` is built from a cycle registration in the same turn;
            // another kind fails the run with InvalidState.
            _ => fail_with(&mut self.failure, attachment, HyphaStatus::InvalidState),
        };
        // Any registration that joined meanwhile stays, after the others.
        let joined = std::mem::replace(self.registrations, registrations);
        self.registrations.extend(joined);
        decision
    }
}

/// The clock of a rate cycle on host time: one step per expired period, for its deadline.
pub(super) struct HostRate {
    timer: hypha_core::timer::Timer,
    /// False until the first run turn re-anchors the timer, so the time before the first
    /// run is not counted as missed.
    run_anchored: bool,
    /// The deadline and the missed periods of the step the last observation found due.
    due: Option<(i64, u64)>,
}

impl HostRate {
    pub(super) const fn new(timer: hypha_core::timer::Timer, run_anchored: bool) -> Self {
        Self { timer, run_anchored, due: None }
    }
}

impl CycleClock for HostRate {
    fn observe(
        &mut self,
        now: hypha_time::Time,
        node: &HyphaNode,
        cycle: &Cycle,
    ) -> Result<bool, HyphaStatus> {
        self.due = None;
        if super::dispatch::before_first_clock(node, self.run_anchored) {
            // COVERAGE: a host rate clock is attached only when the process is on host time,
            // where `before_first_clock` is false; on simulated time the replay grid clock runs.
            return Ok(false);
        }
        let scheduled =
            super::dispatch::anchor_at_first_run(&mut self.timer, &mut self.run_anchored, now);
        let (hypha_core::timer::Observation { fired, rewound }, missed) =
            super::dispatch::observe_with_delta(&mut self.timer, now);
        if rewound {
            // COVERAGE: the host clock goes back only when the system time is set back, which
            // a test cannot do; the run then ends with ClockRewound.
            return Err(crate::clock::refuse_rewind(
                &format!("cycle '{}'", cycle.name()),
                now.nanos(),
            ));
        }
        if fired == 0 {
            return Ok(false);
        }
        // The step learns the deadline it runs for, as the argument of its call (#281).
        let deadline = callback_deadline(scheduled, missed, self.timer.period().nanos())
            .ok_or(HyphaStatus::InvalidState)?;
        self.due = Some((deadline, missed));
        Ok(true)
    }

    fn run(&mut self, steps: &mut StepRunner<'_, '_>) -> Progression {
        let Some((deadline, missed)) = self.due.take() else {
            // COVERAGE: `run` follows an `observe` that returned true, which sets `due`; with
            // none set the cycle takes no step.
            return Progression::Continue;
        };
        let call = StepCall::Host { scheduled_nanos: deadline, missed_periods: missed };
        steps.timed_step(call, self.timer.period().nanos())
    }

    fn host_deadline(&self) -> Option<i64> {
        Some(self.timer.next_due().nanos())
    }
}
