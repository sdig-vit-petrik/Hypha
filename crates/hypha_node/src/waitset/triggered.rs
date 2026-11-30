//! Triggered cycles: one step per sample of any trigger port, and a fallback step when the
//! triggers fall silent. The schedule rules are in `hypha_runtime::trigger_schedule`.

use hypha_cycle::TriggerStep;
use hypha_runtime::trigger_schedule::{TriggerAdmit, TriggerClock, TriggerEvent, TriggerSchedule};
use hypha_runtime::upstream_hold::Limit;

use super::dispatch::{CallbackDispatcher, fail_with, record_action};
use super::local_edges::Others;
use super::upstream::UpstreamHold;
use super::{AttachmentId, ExecutionHealth, Progression, invoke_cycle};
use crate::cycle::types::DeadlineRequest;
use crate::cycle::{Cycle, CycleId, DrainClock};
use crate::status::Error;
use crate::waitset::HyphaWaitSet;

/// The registration state of one triggered cycle. Only the dispatcher reads it.
pub(super) struct TriggeredCycle {
    pub(super) cycle: CycleId,
    pub(super) schedule: TriggerSchedule,
    pub(super) upstream: UpstreamHold,
    /// The stamps each trigger port still holds after the last turn, for the progress
    /// report.
    pub(super) pending: Vec<Vec<i64>>,
    /// The upstream limit of the last turn, for the progress report.
    pub(super) limit: Limit,
    /// Scratch for the events of one turn.
    pub(super) events: Vec<TriggerEvent>,
    /// The clock of the last turn, to see a rewind.
    pub(super) last_now: Option<i64>,
}

impl TriggeredCycle {
    /// The state of `cycle`, whose trigger ports fall silent after `schedule`'s limits.
    pub(super) fn new(cycle: CycleId, schedule: TriggerSchedule) -> Box<Self> {
        Box::new(Self {
            cycle,
            schedule,
            upstream: UpstreamHold::default(),
            pending: Vec::new(),
            limit: Limit { at: None, blocking: None },
            events: Vec::new(),
            last_now: None,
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
                let rewound = crate::replay_restart::refuse_rewind(&subject, now);
                return Err(Error::from_status(rewound));
            }
            Some(_) => {}
        }
        self.last_now = Some(now);
        Ok(())
    }

    /// Read the stamps each trigger port of `cycle` holds.
    fn read_pending(&mut self, cycle: &Cycle) -> Result<(), Error> {
        let step = cycle.step_ref()?;
        step.runtime.pending_trigger_stamps(&mut self.pending).map_err(Error::from_code)
    }

    /// Admit the events of this turn on `clock` into `events`.
    fn admit(&mut self, cycle: &Cycle, clock: TriggerClock<'_>) -> Result<(), Error> {
        match self.schedule.admit(&self.pending, clock, &mut self.events)? {
            TriggerAdmit::Run => Ok(()),
            TriggerAdmit::OutOfOrder { stamp, before } => {
                log::error!(target: "hypha", "hypha: cycle '{}' has a trigger stamped {stamp} ns after a step at {before} ns: under simulated time the trigger stamps of each port must ascend, and each publisher must report its progress", cycle.name());
                Err(Error::SequenceGap)
            }
        }
    }
}

impl CallbackDispatcher<'_> {
    /// Run the due steps of the triggered cycle `attachment` at `now`: one per sample of
    /// any trigger port, in merge order, and the fallbacks due before them.
    ///
    /// Under simulated time a step at `t` runs once the clock reached `t` and every
    /// upstream reported at least `t`, and every input is read through `t`.
    /// `state` is the state of its registration, and `others` the other registrations of
    /// the `WaitSet` (#282).
    pub(super) fn run_triggered(
        &mut self,
        state: &mut TriggeredCycle,
        others: Others<'_>,
        attachment: AttachmentId,
        now: i64,
    ) -> Progression {
        self.triggered_turn(state, others, attachment, now)
            .unwrap_or_else(|status| fail_with(&mut self.failure, attachment, status))
    }

    fn triggered_turn(
        &mut self,
        state: &mut TriggeredCycle,
        others: Others<'_>,
        attachment: AttachmentId,
        now: i64,
    ) -> Result<Progression, Error> {
        let sim = self.node.on_sim_time();
        if sim && !hypha_time::sim_time_has_value() {
            // Nothing runs before the first clock value, as for a grid timer.
            return Ok(Progression::Continue);
        }
        // On host time the turn takes its own steady and wall readings, together: a trigger
        // stamp is mapped from the wall clock onto the steady one by their difference.
        let (now, wall) = if sim {
            (now, 0)
        } else {
            (hypha_time::steady_now().nanos(), hypha_time::wall_now().nanos())
        };
        let node = self.node;
        let health = self.health;
        let set = self.set;
        let detached = self.detached;
        let cycle: &Cycle = self.cycle(state.cycle)?;
        let local = if sim { Some(self.local_limits(others, cycle)?) } else { None };
        state.observe(cycle, now)?;
        // A step at `t` reads its topics through `t`, so their upstreams must have reported
        // `t`; requests and responses are cut before `t`, so those upstreams need only
        // `t - 1 ns` (execution-model.md §6.6 item 5). Requests and responses step no cycle,
        // so they bound the steps that may run, not the progress the cycle reports. A cycle
        // of this `WaitSet` that sends a topic the cycle reads is a topic upstream: it may
        // still send a trigger, so it bounds the progress too.
        let (limit, admit) = if let Some(local) = local {
            let step = cycle.step_ref()?;
            let limits = state.upstream.settle(&step.inputs, &step.services, node)?;
            drop(step);
            cycle.step_mut()?.services.set_reporters(limits.reporters.clone());
            let topic = limits.topic.min(local.topic);
            let strict = limits.service.min(local.service).through_strict_edge();
            let admit = topic.clone().min(strict);
            (topic, admit)
        } else {
            (Limit { at: None, blocking: None }, Limit { at: None, blocking: None })
        };
        let drain = if sim { DrainClock::Simulated } else { DrainClock::Host };
        crate::cycle::drain_inputs(cycle, drain)?;
        state.read_pending(cycle)?;
        let clock = if node.open_loop() {
            // Outside the lockstep two publishers' samples arrive in any order (#412).
            TriggerClock::OpenLoop { now: hypha_time::FrameworkTime::from_nanos(now) }
        } else if sim {
            TriggerClock::Sim { now: hypha_time::FrameworkTime::from_nanos(now), limit: &admit }
        } else {
            TriggerClock::Host {
                wall: hypha_time::FrameworkTime::from_nanos(wall),
                steady: hypha_time::MonotonicTime::from_nanos(now),
            }
        };
        state.admit(cycle, clock)?;
        if state.limit.at != limit.at {
            self.limits_moved = self.limits_moved.wrapping_add(1);
        }
        state.limit = limit;
        let mut decision = Progression::Continue;
        for &event in &state.events {
            // A step may detach its own cycle's registration: no further step then.
            let gone = detached.try_borrow().is_ok_and(|ids| ids.contains(&attachment));
            if gone {
                break;
            }
            let (time, trigger) = match event {
                TriggerEvent::Trigger { time, port } => (time, TriggerStep::Sample { port }),
                TriggerEvent::Fallback { time, due } => (time, TriggerStep::Fallback { due }),
                TriggerEvent::Deadline { time } => (time, TriggerStep::Deadline),
                TriggerEvent::Superseded { port, .. } => {
                    // A newer sample of a newest-only port is due with it: consumed and
                    // counted as a work-limit drop of that port, with no step.
                    let passed = hypha_cycle::Passed::Superseded;
                    cycle
                        .step_mut()?
                        .runtime
                        .pass_trigger(port, passed)
                        .map_err(Error::from_code)?;
                    continue;
                }
                TriggerEvent::Late { port, .. } => {
                    // Older than its port's limit, or stamped before its port's last step:
                    // consumed and counted as an age rejection of that port, with no step.
                    let passed = hypha_cycle::Passed::Late;
                    cycle
                        .step_mut()?
                        .runtime
                        .pass_trigger(port, passed)
                        .map_err(Error::from_code)?;
                    continue;
                }
            };
            let result = step_triggered(cycle, set, health, time, trigger, sim);
            self.steps_run = self.steps_run.wrapping_add(1);
            take_deadline(cycle, &mut state.schedule, sim)?;
            decision = record_action(node.is_running(), &mut self.failure, attachment, result);
            if decision != Progression::Continue {
                break;
            }
        }
        state.read_pending(cycle)?;
        Ok(decision)
    }
}

/// Pass on the wake-up the step of `cycle` asked for, or cleared, to its `schedule`. The step
/// gave a framework time: under simulated time that is the schedule's clock; on host time it
/// is a wall instant, taken onto the monotonic clock by its distance from now.
fn take_deadline(cycle: &Cycle, schedule: &mut TriggerSchedule, sim: bool) -> Result<(), Error> {
    let request = std::mem::take(&mut cycle.step_mut()?.deadline_request);
    let at = match request {
        DeadlineRequest::Keep => return Ok(()),
        DeadlineRequest::Clear => None,
        DeadlineRequest::Set(framework) if sim => Some(framework),
        DeadlineRequest::Set(framework) => {
            let ahead = framework.checked_sub(hypha_time::wall_now().nanos());
            let steady = hypha_time::steady_now().nanos();
            Some(ahead.and_then(|ahead| steady.checked_add(ahead)).ok_or(Error::InvalidArgument)?)
        }
    };
    schedule.set_deadline(at);
    Ok(())
}

/// Run one step of `cycle` at `time`, its trigger ports holding `trigger`; under simulated
/// time its inputs are read through `time`.
fn step_triggered(
    cycle: &Cycle,
    set: &HyphaWaitSet,
    health: &ExecutionHealth,
    time: i64,
    trigger: TriggerStep,
    sim: bool,
) -> crate::status::CallbackAction {
    let call = crate::cycle::StepCall::Triggered { time_nanos: time, trigger, cut: sim };
    invoke_cycle(health, cycle, set, call)
}
