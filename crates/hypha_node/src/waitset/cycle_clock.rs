//! Timer cycles of a `WaitSet`: the view a [`CycleClock`] gets of the dispatcher while it
//! decides the next step, and the clock of a rate cycle on host time.

use hypha_cycle::timer_schedule::callback_deadline;

use super::dispatch::{CallbackDispatcher, fail_with, is_detached_in};
use super::{AttachmentId, HyphaStatus, Progression, Registration, Target};
use crate::cycle::{Cycle, DrainClock};
use crate::node::HyphaNode;
use crate::status::Error;
use crate::timeline::{ClockTurn, CycleClock, StepRequest};

/// The dispatcher as one timer cycle sees it while its clock decides the cycle's due steps.
pub struct StepRunner<'r, 'a> {
    dispatcher: &'r mut CallbackDispatcher<'a>,
    attachment: AttachmentId,
    cycle: &'a Cycle,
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
        fail_with(self.attachment, status)
    }

    /// Drain the cycle's inputs into their histories, on simulated time.
    ///
    /// # Errors
    /// The status of the drain.
    pub fn drain_inputs(&self) -> Result<(), Error> {
        crate::cycle::drain_inputs(self.cycle, DrainClock::Simulated)
    }

    /// Report the cycle's time base up to `cut_nanos`, the newest deadline its clock has
    /// counted, with an input bound of `bound_nanos`.
    pub fn report_time_base(&self, cut_nanos: i64, bound_nanos: u64) {
        crate::cycle::report_time_base(self.cycle, cut_nanos, bound_nanos);
    }
}

impl<'a> CallbackDispatcher<'a> {
    /// Call `run` on the clock of the timer cycle `attachment`, with the view the clock gets
    /// of the dispatcher, and return the cycle with its result. The registrations are taken
    /// out of the dispatcher for the call, so the clock holds its own state and the
    /// dispatcher at once; nothing reaches them through the dispatcher meanwhile (an attach
    /// during a run waits in `run_attaches`).
    ///
    /// # Errors
    /// The decision that ends the run: a registration that is gone or of another kind.
    pub(super) fn with_clock<R>(
        &mut self,
        attachment: AttachmentId,
        run: impl FnOnce(&mut dyn CycleClock, &mut StepRunner<'_, 'a>) -> R,
    ) -> Result<(&'a Cycle, R), Progression> {
        let mut registrations = std::mem::take(self.registrations);
        let own = registrations.iter_mut().find(|registration| registration.id == attachment);
        let outcome = match own {
            Some(Registration { target: Target::Cycle { cycle, clock }, .. }) => {
                match self.cycle(*cycle) {
                    Ok(cycle) => {
                        let mut steps = StepRunner { dispatcher: self, attachment, cycle };
                        Ok((cycle, run(&mut **clock, &mut steps)))
                    }
                    // COVERAGE: a cycle is removed only with its WaitSet, so the cycle of an
                    // attached timer is always found; a missing one fails the run.
                    Err(status) => Err(fail_with(attachment, status)),
                }
            }
            // COVERAGE: `Due::Cycle` is built from a cycle registration in the same turn;
            // another kind fails the run with InvalidState.
            _ => Err(fail_with(attachment, HyphaStatus::InvalidState)),
        };
        // Any registration that joined meanwhile stays, after the others.
        let joined = std::mem::replace(self.registrations, registrations);
        self.registrations.extend(joined);
        outcome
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

    fn next_step(&mut self, _steps: &mut StepRunner<'_, '_>) -> ClockTurn {
        let Some((deadline_nanos, missed_periods)) = self.due.take() else {
            // The one step of the turn has run, or `observe` found none due.
            return ClockTurn::End(Progression::Continue);
        };
        let period_nanos = self.timer.period().nanos();
        ClockTurn::Step(StepRequest::Host { deadline_nanos, missed_periods, period_nanos })
    }

    fn host_deadline(&self) -> Option<i64> {
        Some(self.timer.next_due().nanos())
    }
}
