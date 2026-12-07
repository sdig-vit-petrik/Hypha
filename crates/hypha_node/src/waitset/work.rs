//! The work of one dispatch turn, one item at a time.
//!
//! The dispatcher keeps where its turn stands in a [`RunState`]. [`CallbackDispatcher::advance`]
//! hands out the next [`WorkItem`] and [`CallbackDispatcher::finish`] takes its answer back,
//! so a driver may run an item and come back to the turn later. The `Dispatcher` methods the
//! transports call are loops over the two ([`CallbackDispatcher::drive`]), which run each item
//! with [`CallbackDispatcher::run`], inline.
//!
//! An item is one delivered sample, one call of a plain timer, or one step of a cycle, which
//! `begin_step` opens when the item is made, `run` calls the SDK step of, and `finish` ends.

use std::time::Instant;

use hypha_core::dispatch::{BatchStep, BatchTurn, callback_budget};

use super::dispatch::{Due, Subject, fail_with, is_detached_in, slow_since, timed};
use super::triggered::TriggeredCycle;
use super::{
    AttachmentId, CallbackDispatcher, EventOutcome, Progression, ReceiveFailure, Registration,
    Target, invoke_data,
};
use crate::cycle::{Cycle, StepCall};
use crate::status::{CallbackAction, Error};
use crate::subscriber::BackendSample;
use crate::timeline::{ClockTurn, StepRequest};

/// Where the turn of the dispatcher stands. Empty between turns.
#[derive(Default)]
pub(super) struct RunState {
    phase: Phase,
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    /// The drain of one subscription, for an event.
    Drain(Drain),
    /// The due timers and cycles of a timer turn, in `due`.
    Due(DueTurn),
}

/// The drain of one subscription: a batch of samples, each a work item.
struct Drain {
    attachment: AttachmentId,
    turn: BatchTurn,
    /// The slow callbacks of the drain, counted when it ends.
    slow: u64,
    /// The answer that stops or fails the run, acted on when the drain ends.
    answer: Option<CallbackAction>,
    /// No further sample is taken: the batch is full or exhausted, or a callback stopped it.
    over: bool,
}

/// The due list of a timer turn is walked entry by entry; an entry that is a cycle yields
/// several items.
struct DueTurn {
    /// The turn's reading of the clock, in nanoseconds.
    now: i64,
    active: Active,
}

/// The due entry that is yielding items now.
#[derive(Clone, Copy)]
enum Active {
    /// None: the next entry of `due` comes next.
    Idle,
    /// A timer cycle, whose clock decides its steps.
    Clock(AttachmentId),
    /// A triggered cycle on simulated time or not, whose events are in its state.
    Triggered { attachment: AttachmentId, sim: bool },
}

impl RunState {
    /// Start walking the due list of a timer turn that read the clock at `now` nanoseconds.
    pub(super) fn begin_due(&mut self, now: i64) {
        self.phase = Phase::Due(DueTurn { now, active: Active::Idle });
    }

    /// The turn is over.
    pub(super) fn end(&mut self) {
        self.phase = Phase::Idle;
    }

    fn set_active(&mut self, active: Active) {
        if let Phase::Due(turn) = &mut self.phase {
            turn.active = active;
        }
    }
}

/// One piece of work the dispatcher hands out.
pub(super) enum WorkItem<'a> {
    /// One validated sample of a subscription, for its callback.
    Sample(SampleWork),
    /// One call of a plain timer.
    Timer(TimerWork),
    /// One step of a cycle.
    Step(StepWork<'a>),
}

pub(super) struct SampleWork {
    attachment: AttachmentId,
    sample: BackendSample,
    received_nanos: u64,
    /// Whether the callback was slow, which `run` found.
    slow: bool,
}

pub(super) struct TimerWork {
    attachment: AttachmentId,
    missed: u64,
    /// Whether the callback was slow, which `run` found.
    slow: bool,
}

pub(super) struct StepWork<'a> {
    attachment: AttachmentId,
    cycle: &'a Cycle,
    /// Where the step comes from, and so what its end does.
    from: StepFrom,
    /// The answer of a step that did not begin: it has no handler to run.
    refused: Option<CallbackAction>,
    /// When a timed step began, and the period of its cycle, which sets its budget.
    timing: Option<(Instant, i64)>,
}

#[derive(Clone, Copy)]
enum StepFrom {
    /// The clock of a timer cycle asked for the step.
    Clock,
    /// An event of a triggered cycle, on simulated time or not.
    Trigger { sim: bool },
}

fn triggered_state(target: &mut Target) -> Option<&mut TriggeredCycle> {
    match target {
        Target::Triggered(state) => Some(&mut **state),
        // COVERAGE: a `Due::Triggered` entry is built from a triggered target in the same
        // turn; another kind would end the run with InvalidState.
        _ => None,
    }
}

impl<'a> CallbackDispatcher<'a> {
    /// Run the items of the turn in progress, each as soon as it is handed out, until the
    /// turn is over or an item does not continue.
    pub(super) fn drive(&mut self) -> Progression {
        loop {
            match self.advance() {
                Ok(Some(mut item)) => {
                    let answer = self.run(&mut item);
                    let decision = self.finish(item, answer);
                    if decision != Progression::Continue {
                        return decision;
                    }
                }
                Ok(None) => return Progression::Continue,
                Err(decision) => return decision,
            }
        }
    }

    /// The next item of the turn in progress. `Ok(None)` when it has none left.
    ///
    /// # Errors
    /// The decision that ends the run, recorded as a failure when it is one.
    pub(super) fn advance(&mut self) -> Result<Option<WorkItem<'a>>, Progression> {
        match self.state.phase {
            Phase::Idle => Ok(None),
            Phase::Drain(_) => Ok(self.advance_drain()),
            Phase::Due(_) => self.advance_due(),
        }
    }

    /// Run `item`: call its handler, inline, and return the answer to give [`Self::finish`].
    /// A step answers when it ends, so its handler's answer is read there.
    pub(super) fn run(&mut self, item: &mut WorkItem<'a>) -> CallbackAction {
        match item {
            WorkItem::Sample(work) => self.run_sample(work),
            WorkItem::Timer(work) => {
                let (answer, slow) = self.invoke_timer(work.attachment, work.missed);
                work.slow = slow;
                answer
            }
            WorkItem::Step(work) => {
                if work.refused.is_none() {
                    crate::cycle::step_run(work.cycle);
                }
                CallbackAction::Continue
            }
        }
    }

    /// End `item`, whose handler answered `answer`, and return what it asks of the run.
    /// Anything but `Continue` ends the turn.
    pub(super) fn finish(&mut self, item: WorkItem<'a>, answer: CallbackAction) -> Progression {
        match item {
            WorkItem::Sample(work) => {
                self.finish_sample(work, answer);
                Progression::Continue
            }
            WorkItem::Timer(work) => {
                self.count_slow(u64::from(work.slow));
                self.act(work.attachment, answer)
            }
            WorkItem::Step(work) => self.finish_step(work),
        }
    }

    // The drain of a subscription.

    /// Begin the drain of the subscription `attachment`, which an event woke.
    ///
    /// # Errors
    /// What the event came to with no sample to take.
    pub(super) fn begin_drain(&mut self, attachment: AttachmentId) -> Result<(), EventOutcome> {
        if self.is_detached(attachment) {
            return Err(EventOutcome::Drained);
        }
        let node = self.node;
        let Some(registration) = self.find(attachment) else {
            // COVERAGE: the wait reports only ids of attached registrations, and a detach
            // during the run is caught above; an unknown id drains nothing.
            return Err(EventOutcome::Drained);
        };
        match registration.target {
            Target::Subscription { .. } => {}
            Target::LatchReplay => {
                // An endpoint came or went: replay latched topics to a new subscriber.
                node.transport.replay_latched();
                return Err(EventOutcome::Drained);
            }
            // These are time-driven. A trigger wake only wakes the turn.
            Target::FrameworkWake
            | Target::Timer { .. }
            | Target::Cycle { .. }
            | Target::Triggered(_)
            | Target::TriggerWake => return Err(EventOutcome::Drained),
        }
        let turn = BatchTurn::new(self.batch_size);
        self.state.phase =
            Phase::Drain(Drain { attachment, turn, slow: 0, answer: None, over: false });
        Ok(())
    }

    /// End the drain: count its slow callbacks and act on the answer that stopped it.
    pub(super) fn end_drain(&mut self) -> EventOutcome {
        let Phase::Drain(drain) = std::mem::take(&mut self.state.phase) else {
            // COVERAGE: `on_event` ends the drain it began.
            return EventOutcome::Drained;
        };
        let outcome =
            if drain.turn.is_full() { EventOutcome::MoreWork } else { EventOutcome::Drained };
        self.count_slow(drain.slow);
        let Some(result) = drain.answer else {
            return outcome;
        };
        match self.act(drain.attachment, result) {
            Progression::Stop => EventOutcome::Stop,
            Progression::Fail(cause) => EventOutcome::Fail(cause),
            // COVERAGE: `answer` holds only an answer that stops or fails the run, which `act`
            // never turns into Continue; it would leave the outcome as it is.
            Progression::Continue => outcome,
        }
    }

    /// The next valid sample of the drain, which refused and failed receives do not hand out.
    fn advance_drain(&mut self) -> Option<WorkItem<'a>> {
        loop {
            let Phase::Drain(drain) = &mut self.state.phase else {
                return None;
            };
            if drain.over {
                return None;
            }
            let attachment = drain.attachment;
            let Some(registration) =
                self.registrations.iter_mut().find(|registration| registration.id == attachment)
            else {
                // COVERAGE: `begin_drain` found it, and a detach only marks it until the run ends.
                drain.over = true;
                return None;
            };
            let Registration { id, ref target, ref mut transport_failing, .. } = *registration;
            let Target::Subscription { ref subscriber, .. } = *target else {
                // COVERAGE: `begin_drain` found a subscription, and a registration keeps its kind.
                drain.over = true;
                return None;
            };
            // The one validated receive: a refused frame is counted inside it and never
            // reaches the callback.
            let mut received_nanos = 0;
            let received = subscriber
                .receive_validated_with(&mut received_nanos, |_| ())
                .map(|received| received.map(|(sample, ())| sample));
            let failed = matches!(received, Err(ReceiveFailure::Transport(_)));
            let starts = hypha_core::dispatch::transport_failure_starts(*transport_failing, failed);
            if starts && let Err(ReceiveFailure::Transport(status)) = received {
                // COVERAGE: the transport fails a receive only on a corrupt segment, which
                // no test builds; the failure is then logged once and the sample is not delivered.
                log::error!(target: "hypha", "hypha: attachment {id} lost its subscriber transport: status {status:?}; \
                             its samples are not delivered until the transport recovers");
            }
            *transport_failing = failed;
            let step = match received {
                Ok(Some(sample)) => {
                    return Some(WorkItem::Sample(SampleWork {
                        attachment,
                        sample,
                        received_nanos,
                        slow: false,
                    }));
                }
                // A refused frame was taken from the queue, so valid traffic behind it
                // still reaches its callback.
                Err(ReceiveFailure::Refused(_)) => BatchStep::Refused,
                // A transport failure took no sample, so repeating it makes no progress.
                Ok(None) | Err(ReceiveFailure::Transport(_)) => BatchStep::Exhausted,
            };
            let should_continue = drain.turn.record(step);
            // The callback may have detached its own registration: no further sample.
            if !should_continue || is_detached_in(self.detached, attachment) {
                drain.over = true;
                return None;
            }
        }
    }

    /// Call the callback of the subscription of `work`, timed as a callback is.
    fn run_sample(&mut self, work: &mut SampleWork) -> CallbackAction {
        let budget = callback_budget(self.node.slow_callback_ms, None);
        let (warn_interval, health, set) = (self.warn_interval_nanos, self.health, self.set);
        let Some(registration) = self.find(work.attachment) else {
            // COVERAGE: the sample was received from this registration just before, and a
            // detach only marks it until the run ends; a missing one fails the run.
            return CallbackAction::Fail(Error::InvalidState);
        };
        let Registration { ref mut target, ref mut warnings, .. } = *registration;
        let Target::Subscription { ref subscriber, ref mut callback, .. } = *target else {
            // COVERAGE: the sample came from a subscription, and a registration keeps its kind.
            return CallbackAction::Fail(Error::InvalidState);
        };
        let (result, slow) =
            timed(warnings, Subject::Topic(&subscriber.topic), budget, warn_interval, || {
                invoke_data(health, callback, &work.sample, work.received_nanos, set)
            });
        work.slow = slow;
        result
    }

    /// End the sample of `work`, whose callback answered `result`: the batch counts it.
    fn finish_sample(&mut self, work: SampleWork, result: CallbackAction) {
        let SampleWork { attachment, sample, slow, .. } = work;
        // The sample goes back to its queue before the batch counts it.
        drop(sample);
        let Phase::Drain(drain) = &mut self.state.phase else {
            // COVERAGE: a sample item is made by a drain, which stays until it ends.
            return;
        };
        if slow {
            drain.slow = drain.slow.saturating_add(1);
        }
        let stop_early = !result.continues();
        if stop_early {
            drain.answer = Some(result);
        }
        let should_continue = drain.turn.record(BatchStep::Accepted);
        // The callback may have detached its own registration: no further sample.
        if stop_early || !should_continue || is_detached_in(self.detached, attachment) {
            drain.over = true;
        }
    }

    // The due timers and cycles of a timer turn.

    fn advance_due(&mut self) -> Result<Option<WorkItem<'a>>, Progression> {
        loop {
            let Phase::Due(turn) = &self.state.phase else {
                return Ok(None);
            };
            let (now, active) = (turn.now, turn.active);
            match active {
                Active::Idle => {}
                Active::Clock(attachment) => match self.clock_next(attachment)? {
                    Some(item) => return Ok(Some(item)),
                    None => self.state.set_active(Active::Idle),
                },
                Active::Triggered { attachment, sim } => {
                    match self.triggered_next(attachment, sim)? {
                        Some(item) => return Ok(Some(item)),
                        None => self.state.set_active(Active::Idle),
                    }
                }
            }
            let Some(&entry) = self.due.get(self.due_index) else {
                // COVERAGE: no callback changes `due` during the walk; an index past the end
                // ends the turn's loop.
                return Ok(None);
            };
            self.due_index = self.due_index.saturating_add(1);
            // A callback earlier in this turn may have detached the registration.
            if self.is_detached(entry.attachment()) {
                // COVERAGE: only a C callback can detach a timer that is due in the same turn,
                // through the C ABI; no Rust timer handler holds the WaitSet. The entry is skipped.
                continue;
            }
            match entry {
                Due::Timer { attachment, missed } => {
                    return Ok(Some(WorkItem::Timer(TimerWork {
                        attachment,
                        missed,
                        slow: false,
                    })));
                }
                Due::Cycle(attachment) => self.state.set_active(Active::Clock(attachment)),
                Due::Triggered(attachment) => {
                    let opened =
                        self.with_target(attachment, triggered_state, |dispatcher, state| {
                            dispatcher.triggered_open(state, now)
                        })?;
                    match opened {
                        Err(status) => {
                            return Err(fail_with(attachment, status));
                        }
                        Ok(Some(sim)) => {
                            self.state.set_active(Active::Triggered { attachment, sim });
                        }
                        Ok(None) => {}
                    }
                }
            }
        }
    }

    /// The next step the clock of the timer cycle `attachment` asks for.
    fn clock_next(
        &mut self,
        attachment: AttachmentId,
    ) -> Result<Option<WorkItem<'a>>, Progression> {
        let (cycle, turn) = self.with_clock(attachment, |clock, runner| clock.next_step(runner))?;
        match turn {
            ClockTurn::End(Progression::Continue) => Ok(None),
            ClockTurn::End(decision) => Err(decision),
            ClockTurn::Step(StepRequest::Replay { deadline_nanos }) => {
                let call = StepCall::Replay { deadline_nanos };
                Ok(Some(Self::open_step(attachment, cycle, call, StepFrom::Clock, None)))
            }
            ClockTurn::Step(StepRequest::Host { deadline_nanos, missed_periods, period_nanos }) => {
                let call = StepCall::Host { scheduled_nanos: deadline_nanos, missed_periods };
                let item =
                    Self::open_step(attachment, cycle, call, StepFrom::Clock, Some(period_nanos));
                Ok(Some(item))
            }
        }
    }

    /// The next step of the open turn of the triggered cycle `attachment`; at the end of the
    /// turn, read the stamps its ports still hold.
    fn triggered_next(
        &mut self,
        attachment: AttachmentId,
        sim: bool,
    ) -> Result<Option<WorkItem<'a>>, Progression> {
        let event = self.with_target(attachment, triggered_state, |dispatcher, state| {
            dispatcher.triggered_event(state, attachment, sim)
        })?;
        match event {
            Err(status) => Err(fail_with(attachment, status)),
            Ok(Some((cycle, call))) => {
                let from = StepFrom::Trigger { sim };
                Ok(Some(Self::open_step(attachment, cycle, call, from, None)))
            }
            Ok(None) => self.triggered_end(attachment).map(|()| None),
        }
    }

    /// End the turn of the triggered cycle `attachment`.
    ///
    /// # Errors
    /// The decision that fails the run, when the stamps its ports hold cannot be read.
    fn triggered_end(&mut self, attachment: AttachmentId) -> Result<(), Progression> {
        let closed = self.with_target(attachment, triggered_state, |dispatcher, state| {
            dispatcher.triggered_close(state)
        })?;
        closed.map_err(|status| fail_with(attachment, status))
    }

    // The steps of a cycle.

    /// Begin one step of `cycle` and hand it out, timed from here when `period` is set.
    fn open_step(
        attachment: AttachmentId,
        cycle: &'a Cycle,
        call: StepCall,
        from: StepFrom,
        period: Option<i64>,
    ) -> WorkItem<'a> {
        let timing = period.map(|period| (Instant::now(), period));
        let refused = crate::cycle::step_begin(cycle, call).err();
        WorkItem::Step(StepWork { attachment, cycle, from, refused, timing })
    }

    /// End the step of `work` and turn its answer into the run's decision.
    fn finish_step(&mut self, work: StepWork<'a>) -> Progression {
        let StepWork { attachment, cycle, from, refused, timing } = work;
        let action = refused.unwrap_or_else(|| crate::cycle::step_end(cycle, self.set));
        let result = self.health.recorded(action);
        if let Some((started, period)) = timing {
            let budget = callback_budget(self.node.slow_callback_ms, Some(period.unsigned_abs()));
            let interval = self.warn_interval_nanos;
            let subject = Subject::Cycle(cycle.name());
            let slow = self.find(attachment).is_some_and(|registration| {
                slow_since(&mut registration.warnings, started, subject, budget, interval)
            });
            self.count_slow(u64::from(slow));
        }
        match from {
            StepFrom::Clock => {
                let decision = self.act(attachment, result);
                self.with_clock(attachment, |clock, runner| clock.after_step(runner, decision))
                    .map_or_else(|decision| decision, |(_, decision)| decision)
            }
            StepFrom::Trigger { sim } => self.finish_triggered_step(attachment, cycle, sim, result),
        }
    }

    /// End a step of a triggered cycle that answered `result`.
    fn finish_triggered_step(
        &mut self,
        attachment: AttachmentId,
        cycle: &Cycle,
        sim: bool,
        result: CallbackAction,
    ) -> Progression {
        let after = self.with_target(attachment, triggered_state, |dispatcher, state| {
            dispatcher.triggered_after(state, cycle, sim, attachment, result)
        });
        let decision = match after {
            Err(decision) => return decision,
            Ok(Err(status)) => return fail_with(attachment, status),
            Ok(Ok(decision)) => decision,
        };
        if decision == Progression::Continue {
            return decision;
        }
        // The turn ends here, and still reads the stamps its ports hold.
        match self.triggered_end(attachment) {
            Ok(()) => decision,
            Err(failed) => failed,
        }
    }
}
