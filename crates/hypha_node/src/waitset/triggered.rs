//! Triggered cycles: one step per sample of any trigger port and per ring of the bell, and a
//! fallback step when the triggers fall silent. The schedule rules are in `hypha_cycle::trigger_schedule`.

use hypha_cycle::TriggerStep;
use hypha_cycle::timer_schedule::Wake;
use hypha_cycle::trigger_schedule::{TriggerAdmit, TriggerClock, TriggerEvent, TriggerSchedule};

use super::dispatch::{CallbackDispatcher, record_action};
use super::{AttachmentId, Progression};
use crate::cycle::types::DeadlineRequest;
use crate::cycle::{Cycle, CycleId, DrainClock};
use crate::status::Error;

impl From<hypha_cycle::timer_schedule::ScheduleError> for Error {
    /// Every refusal of a schedule is an invalid state of the cycle.
    // COVERAGE: a schedule refuses only a deadline or a count that overflows i64, or ports that
    // do not match the cycle; the cycle's own ports make the second impossible, and the first
    // needs centuries of time. The run would end with InvalidState.
    fn from(_: hypha_cycle::timer_schedule::ScheduleError) -> Self {
        Error::InvalidState
    }
}

/// The registration state of one triggered cycle. Only the dispatcher reads it.
pub(super) struct TriggeredCycle {
    pub(super) cycle: CycleId,
    pub(super) schedule: TriggerSchedule,
    /// The stamps each trigger port still holds after the last turn, for the progress
    /// report.
    pub(super) pending: Vec<Vec<i64>>,
    /// Scratch for the events of one turn.
    pub(super) events: Vec<TriggerEvent>,
    /// The clock of the last turn, to see a rewind.
    pub(super) last_now: Option<i64>,
    /// The index in `events` of the event the turn runs next.
    pub(super) event_index: usize,
    /// The cycle's bell, whose ring the turn takes.
    bell: Option<crate::backend::Bell>,
}

impl TriggeredCycle {
    /// The state of `cycle`, whose trigger ports fall silent after `schedule`'s limits.
    pub(super) fn new(
        cycle: CycleId,
        schedule: TriggerSchedule,
        bell: Option<crate::backend::Bell>,
    ) -> Box<Self> {
        Box::new(Self {
            cycle,
            schedule,
            pending: Vec::new(),
            events: Vec::new(),
            last_now: None,
            event_index: 0,
            bell,
        })
    }

    /// Take the clock of a turn: the first evaluation starts the silence of every trigger
    /// port, and a clock that went back ends the run.
    fn observe(&mut self, cycle: &Cycle, now: i64) -> Result<(), Error> {
        match self.last_now {
            None => {
                let clock = u64::try_from(now).map_err(|_| Error::InvalidState)?;
                cycle.step_mut()?.runtime.start_trigger_silence(clock);
            }
            Some(last) if now < last => {
                let subject = format!("cycle '{}'", cycle.name());
                let rewound = crate::clock::refuse_rewind(&subject, now);
                return Err(rewound);
            }
            Some(_) => {}
        }
        self.last_now = Some(now);
        Ok(())
    }

    /// Read the stamps each trigger port of `cycle` holds.
    fn read_pending(&mut self, cycle: &Cycle) -> Result<(), Error> {
        let step = cycle.step_ref()?;
        step.runtime.pending_trigger_stamps(&mut self.pending).map_err(Error::from)
    }

    /// Admit the events of this turn on `clock` into `events`.
    fn admit(&mut self, cycle: &Cycle, clock: TriggerClock) -> Result<(), Error> {
        // The turn takes a ring at the reading of its own clock.
        if self.bell.as_ref().is_some_and(crate::backend::Bell::take) {
            self.schedule.ring(clock)?;
        }
        match self.schedule.admit(&self.pending, clock, &mut self.events)? {
            TriggerAdmit::Run => Ok(()),
            TriggerAdmit::OutOfOrder { stamp, before } => {
                log::error!(target: "hypha", "hypha: cycle '{}' has a trigger stamped {stamp} ns after a step at {before} ns: under simulated time the trigger stamps of each port must ascend, and each publisher must take part in the replay", cycle.name());
                Err(Error::SequenceGap)
            }
        }
    }
}

impl Wake for TriggeredCycle {
    fn next_wake(&self) -> Option<i64> {
        self.schedule.next_wake()
    }

    /// The oldest pending trigger or the next wake-up, whichever is first.
    fn next_event(&self) -> Option<i64> {
        self.schedule.frontier(&self.pending)
    }

    fn sliced(&self) -> bool {
        self.schedule.sliced()
    }
}

impl<'a> CallbackDispatcher<'a> {
    /// Open the turn of the triggered cycle `attachment` at `now`: take the clock, drain the
    /// inputs and admit the events of the turn, one per sample of any trigger port in merge
    /// order, and the fallbacks due before them. `Some(sim)` says whether the turn runs on
    /// simulated time, and its events follow ([`Self::triggered_event`]); `None` when
    /// nothing runs this turn.
    ///
    /// Under simulated time a step at `t` runs once the clock reached `t`, and every input
    /// is read through `t`. In the lockstep the scheduler settles each `/clock` value in
    /// rounds, so every sample stamped `t` that an earlier round sent is in the inputs.
    /// `state` is the state of its registration (#282).
    pub(super) fn triggered_open(
        &mut self,
        state: &mut TriggeredCycle,
        now: i64,
    ) -> Result<Option<bool>, Error> {
        let sim = self.node.on_sim_time();
        if sim && !hypha_time::sim_time_has_value() {
            // Nothing runs before the first clock value, as for a grid timer.
            return Ok(None);
        }
        // On host time the turn takes its own steady and wall readings, together: a trigger
        // stamp is mapped from the wall clock onto the steady one by their difference.
        let (now, wall) = if sim {
            (now, 0)
        } else {
            {
                let clock = self.node.host_clock();
                (clock.steady().nanos(), clock.wall().nanos())
            }
        };
        let node = self.node;
        let cycle: &Cycle = self.cycle(state.cycle)?;
        state.observe(cycle, now)?;
        let drain = if sim { DrainClock::Simulated } else { DrainClock::Host };
        crate::cycle::drain_inputs(cycle, drain)?;
        state.read_pending(cycle)?;
        let clock = if node.open_loop() {
            // Outside the lockstep two publishers' samples arrive in any order (#412).
            TriggerClock::OpenLoop { now: hypha_time::Time::from_nanos(now) }
        } else if sim {
            TriggerClock::Sim { now: hypha_time::Time::from_nanos(now) }
        } else {
            TriggerClock::Host {
                wall: hypha_time::Time::from_nanos(wall),
                steady: hypha_time::Time::from_nanos(now),
            }
        };
        state.admit(cycle, clock)?;
        state.event_index = 0;
        Ok(Some(sim))
    }

    /// The next step of the open turn of the triggered cycle `attachment`: its cycle and
    /// call. A newer or older sample that no step takes is passed on the way. `None` when no
    /// event is left.
    pub(super) fn triggered_event(
        &mut self,
        state: &mut TriggeredCycle,
        sim: bool,
    ) -> Result<Option<(&'a Cycle, crate::cycle::StepCall)>, Error> {
        let cycle: &'a Cycle = self.cycle(state.cycle)?;
        loop {
            let Some(&event) = state.events.get(state.event_index) else {
                return Ok(None);
            };
            state.event_index = state.event_index.saturating_add(1);
            let (time, trigger) = match event {
                TriggerEvent::Trigger { time, port } => (time, TriggerStep::Sample { port }),
                TriggerEvent::Fallback { time, due } => (time, TriggerStep::Fallback { due }),
                TriggerEvent::Deadline { time } => (time, TriggerStep::Deadline),
                TriggerEvent::Bell { time } => (time, TriggerStep::Bell),
                TriggerEvent::Superseded { port, .. } => {
                    // A newer sample of a newest-only port is due with it: consumed and
                    // counted as a work-limit drop of that port, with no step.
                    let passed = hypha_cycle::Passed::Superseded;
                    cycle.step_mut()?.runtime.pass_trigger(port, passed).map_err(Error::from)?;
                    continue;
                }
                TriggerEvent::Late { port, .. } => {
                    // Older than its port's limit, or stamped before its port's last step:
                    // consumed and counted as an age rejection of that port, with no step.
                    let passed = hypha_cycle::Passed::Late;
                    cycle.step_mut()?.runtime.pass_trigger(port, passed).map_err(Error::from)?;
                    continue;
                }
            };
            // Under simulated time the step reads its inputs through `time`.
            let call = crate::cycle::StepCall::Triggered { time_nanos: time, trigger, cut: sim };
            return Ok(Some((cycle, call)));
        }
    }

    /// The step of the triggered cycle `attachment` has ended with `result`: pass on the
    /// wake-up it asked for and turn its answer into the run's decision.
    pub(super) fn triggered_after(
        &mut self,
        state: &mut TriggeredCycle,
        cycle: &Cycle,
        sim: bool,
        attachment: AttachmentId,
        result: crate::status::CallbackAction,
    ) -> Result<Progression, Error> {
        let request = std::mem::take(&mut cycle.step_mut()?.deadline_request);
        pass_deadline(request, self.node.host_clock(), &mut state.schedule, sim)?;
        Ok(record_action(self.node.is_running(), attachment, result))
    }

    /// Close the turn of the triggered cycle: read the stamps its ports still hold.
    pub(super) fn triggered_close(&mut self, state: &mut TriggeredCycle) -> Result<(), Error> {
        let cycle: &Cycle = self.cycle(state.cycle)?;
        state.read_pending(cycle)
    }
}

/// Pass on the wake-up a step asked for, or cleared, to the `schedule` of its cycle. The step
/// gave a framework time: under simulated time that is the schedule's clock; on host time it
/// is a wall instant, taken onto the monotonic clock by its distance from now. The step
/// harness runs its schedule on its own clock, as simulated time.
pub(crate) fn pass_deadline(
    request: DeadlineRequest,
    clock: &dyn crate::timeline::HostClock,
    schedule: &mut TriggerSchedule,
    sim: bool,
) -> Result<(), Error> {
    let at = match request {
        DeadlineRequest::Keep => return Ok(()),
        DeadlineRequest::Clear => None,
        DeadlineRequest::Set(framework) if sim => Some(framework),
        DeadlineRequest::Set(framework) => {
            let ahead = framework.checked_sub(clock.wall().nanos());
            let steady = clock.steady().nanos();
            Some(ahead.and_then(|ahead| steady.checked_add(ahead)).ok_or(Error::InvalidArgument)?)
        }
    };
    schedule.set_deadline(at);
    Ok(())
}
