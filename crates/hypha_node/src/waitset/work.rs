//! The work of one dispatch turn, one item at a time.
//!
//! The dispatcher keeps where its turn stands in a [`RunState`]. [`CallbackDispatcher::advance`]
//! hands out the next [`WorkItem`] and [`CallbackDispatcher::finish`] takes its answer back,
//! so a driver may take an item and come back to the turn later. `run::run_next` and
//! `run::run_done` drive them. A sample or a timer period goes to the caller of
//! `waitset_next`; [`CallbackDispatcher::run`] runs the step of a cycle inline.
//!
//! An item is one delivered sample, one call of a plain timer, or one step of a cycle, which
//! `open_step` opens when the item is made, `run` calls the SDK step of, and `finish` ends.

use std::time::Instant;

use hypha_core::dispatch::{BatchStep, BatchTurn, callback_budget};

use super::dispatch::{Due, Subject, fail_with, slow_since};
use super::triggered::TriggeredCycle;
use super::{
    AttachmentId, CallbackDispatcher, EventOutcome, FrameIdentity, Progression, Registration,
    SampleDelivery, Target, host_now_nanos,
};
use crate::cycle::{Cycle, CycleId, StepCall, StepStart};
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
pub(super) enum WorkItem {
    /// One validated sample of a subscription, for its callback.
    Sample(SampleWork),
    /// One call of a plain timer.
    Timer(TimerWork),
    /// One step of a cycle.
    Step(StepWork),
}

impl WorkItem {
    /// The registration the item belongs to.
    pub(super) fn attachment(&self) -> AttachmentId {
        match self {
            Self::Sample(work) => work.attachment,
            Self::Timer(work) => work.attachment,
            Self::Step(work) => work.attachment,
        }
    }

    /// The sample of a sample item.
    pub(super) fn sample(&self) -> Option<&BackendSample> {
        match self {
            Self::Sample(work) => Some(&work.sample),
            Self::Timer(_) | Self::Step(_) => None,
        }
    }

    /// The cycle and time of a step the caller works on, and the framework time of the step.
    /// `None` for any other item, and for a step with no work: its capture failed or it did
    /// not begin.
    pub(super) fn step(&self) -> Option<(CycleId, crate::cycle::HyphaCycleTime, i64)> {
        let Self::Step(work) = self else {
            return None;
        };
        let start = work.start.filter(|_| work.refused.is_none())?;
        Some((work.cycle, start.time?, start.step_nanos))
    }

    /// The periods a timer item missed; zero for any other.
    pub(super) fn missed(&self) -> u64 {
        match self {
            Self::Timer(work) => work.missed,
            // COVERAGE: the run reads the missed periods of a timer item only.
            Self::Sample(_) | Self::Step(_) => 0,
        }
    }
}

/// The delivery of one sample, which the dispatcher has validated.
pub(super) fn sample_delivery<'a>(
    sample: &'a BackendSample,
    clock: &dyn crate::timeline::HostClock,
) -> SampleDelivery<'a> {
    let header = sample.header().metadata;
    let age = host_now_nanos(clock).saturating_sub(header.transport_sent_nanos);
    SampleDelivery {
        payload: sample.payload(),
        identity: FrameIdentity {
            topic: sample.topic(),
            transport_sent_nanos: header.transport_sent_nanos,
            framework_sent_nanos: header.framework_sent_nanos,
            schema_hash: header.schema_hash,
        },
        transport_age_nanos: age,
    }
}

pub(super) struct SampleWork {
    attachment: AttachmentId,
    sample: BackendSample,
    /// When the item was handed out; the item is slow when it is done late.
    started: Instant,
}

pub(super) struct TimerWork {
    attachment: AttachmentId,
    missed: u64,
    /// When the item was handed out.
    started: Instant,
}

pub(super) struct StepWork {
    attachment: AttachmentId,
    /// The cycle whose step is open; the cycle holds the step's state.
    cycle: CycleId,
    /// Where the step comes from, and so what its end does.
    from: StepFrom,
    /// The answer of a step that did not begin: nothing is open, and the caller has no work.
    refused: Option<CallbackAction>,
    /// What the begun step tells: its time, `None` when its capture failed. `None` when
    /// the step did not begin too.
    start: Option<StepStart>,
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

/// Take the call that is due of the timer `registration`: the periods it missed.
fn take_due_timer(registration: &mut Registration) -> Option<u64> {
    match &mut registration.target {
        Target::Timer { due, .. } => due.take(),
        // COVERAGE: see the one caller, which names a timer.
        _ => None,
    }
}

impl CallbackDispatcher<'_> {
    /// The next item of the turn in progress. `Ok(None)` when it has none left.
    ///
    /// # Errors
    /// The decision that ends the run, recorded as a failure when it is one.
    pub(super) fn advance(&mut self) -> Result<Option<WorkItem>, Progression> {
        match self.core.state.phase {
            // COVERAGE: a call opens a phase before it asks for items, and a closed call asks no more.
            Phase::Idle => Ok(None),
            Phase::Drain(_) => Ok(self.advance_drain()),
            Phase::Due(_) => self.advance_due(),
        }
    }

    /// End `item`, whose handler answered `answer`, and return what it asks of the run.
    /// Anything but `Continue` ends the turn.
    pub(super) fn finish(&mut self, item: WorkItem, answer: CallbackAction) -> Progression {
        match item {
            WorkItem::Sample(work) => {
                self.finish_sample(work, answer);
                Progression::Continue
            }
            WorkItem::Timer(work) => {
                let slow = self.timer_is_slow(work.attachment, work.started);
                self.count_slow(u64::from(slow));
                self.act(work.attachment, answer)
            }
            WorkItem::Step(work) => self.finish_step(work, answer),
        }
    }

    // The drain of a subscription.

    /// Begin the drain of the subscription `attachment`, which an event woke.
    ///
    /// # Errors
    /// What the event came to with no sample to take.
    pub(super) fn begin_drain(&mut self, attachment: AttachmentId) -> Result<(), EventOutcome> {
        let node = self.node;
        let Some(registration) = self.find(attachment) else {
            // COVERAGE: the wait reports only ids of attached registrations, and the run
            // follows each detach before it waits; an unknown id drains nothing.
            return Err(EventOutcome::Drained);
        };
        match registration.target {
            Target::Subscription { .. } => {}
            // The application reads these subscribers itself: the run ends and the sample
            // stays in the queue.
            Target::DataWake => return Err(EventOutcome::Stop),
            Target::Housekeeping => {
                // An endpoint came or went, or a second passed: admit the new subscribers, which
                // get the latched samples.
                // Every run starts with this wake ready: only a moved epoch is an event.
                let epoch = node.transport.graph_epoch();
                if node.graph_seen.swap(epoch, std::sync::atomic::Ordering::Relaxed) != epoch {
                    self.core.acted = true;
                }
                node.transport.housekeep();
                return Err(EventOutcome::Drained);
            }
            // These are time-driven. A wake-only listener only wakes the turn.
            Target::WakeOnly
            | Target::Timer { .. }
            | Target::Cycle { .. }
            | Target::Triggered(_) => return Err(EventOutcome::Drained),
        }
        let turn = BatchTurn::new(self.core.batch_size);
        self.core.state.phase =
            Phase::Drain(Drain { attachment, turn, slow: 0, answer: None, over: false });
        Ok(())
    }

    /// End the drain: count its slow callbacks and act on the answer that stopped it.
    pub(super) fn end_drain(&mut self) -> EventOutcome {
        let Phase::Drain(drain) = std::mem::take(&mut self.core.state.phase) else {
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
            // COVERAGE: a sample item is answered with a result (`waitset_done`), so its answer
            // is `Continue` or `Fail` and `act` never stops the run for it.
            Progression::Stop => EventOutcome::Stop,
            Progression::Fail(cause) => EventOutcome::Fail(cause),
            // COVERAGE: `answer` holds only an answer that stops or fails the run, which `act`
            // never turns into Continue; it would leave the outcome as it is.
            Progression::Continue => outcome,
        }
    }

    /// The next valid sample of the drain, which refused and failed receives do not hand out.
    fn advance_drain(&mut self) -> Option<WorkItem> {
        loop {
            let Phase::Drain(drain) = &mut self.core.state.phase else {
                // COVERAGE: the call asks for drain items only in the phase it opened (see
                // `advance`).
                return None;
            };
            if drain.over {
                return None;
            }
            let attachment = drain.attachment;
            let Some(registration) =
                self.registrations.iter_mut().find(|registration| registration.id == attachment)
            else {
                // The registration was detached between two items: no further sample.
                drain.over = true;
                return None;
            };
            let Target::Subscription { ref subscriber } = registration.target else {
                // COVERAGE: `begin_drain` found a subscription, and a registration keeps its kind.
                drain.over = true;
                return None;
            };
            // The one validated receive: a refused frame is counted inside it and never
            // reaches the callback.
            let step = match subscriber.receive_validated() {
                Ok(Some(sample)) => {
                    let started = self.node.host_clock().instant();
                    return Some(WorkItem::Sample(SampleWork { attachment, sample, started }));
                }
                // A refused frame was taken from the queue, so valid traffic behind it
                // still reaches its callback.
                Err(_) => {
                    self.core.acted = true;
                    BatchStep::Refused
                }
                Ok(None) => BatchStep::Exhausted,
            };
            if !drain.turn.record(step) {
                drain.over = true;
                return None;
            }
        }
    }

    /// End the sample of `work`, which the caller answered with `result`: the batch counts it.
    fn finish_sample(&mut self, work: SampleWork, result: CallbackAction) {
        let SampleWork { attachment, sample, started } = work;
        let budget = callback_budget(self.node.slow_callback_ms, None);
        let clock = self.node.host_clock();
        let registration = self.find(attachment);
        let gone = registration.is_none();
        let slow = registration.is_some_and(|registration| {
            let Registration { ref target, ref mut warnings, .. } = *registration;
            let Target::Subscription { ref subscriber } = *target else {
                // COVERAGE: the sample came from a subscription, and a registration keeps its kind.
                return false;
            };
            slow_since(clock, warnings, started, Subject::Topic(&subscriber.topic), budget)
        });
        // The sample goes back to its queue before the batch counts it.
        drop(sample);
        let Phase::Drain(drain) = &mut self.core.state.phase else {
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
        // A registration the caller detached drains no further.
        if stop_early || !should_continue || gone {
            drain.over = true;
        }
    }

    // The due timers and cycles of a timer turn.

    fn advance_due(&mut self) -> Result<Option<WorkItem>, Progression> {
        loop {
            let Phase::Due(turn) = &self.core.state.phase else {
                // COVERAGE: the call asks for due items only in the phase it opened (see
                // `advance`).
                return Ok(None);
            };
            let (now, active) = (turn.now, turn.active);
            // A registration detached between two items ends its walk.
            let walked = match active {
                Active::Idle => None,
                Active::Clock(attachment) | Active::Triggered { attachment, .. } => {
                    Some(attachment)
                }
            };
            if walked.is_some_and(|attachment| self.is_gone(attachment)) {
                self.core.state.set_active(Active::Idle);
                continue;
            }
            match active {
                Active::Idle => {}
                Active::Clock(attachment) => match self.clock_next(attachment)? {
                    Some(item) => return Ok(Some(item)),
                    None => self.core.state.set_active(Active::Idle),
                },
                Active::Triggered { attachment, sim } => {
                    match self.triggered_next(attachment, sim)? {
                        Some(item) => return Ok(Some(item)),
                        None => self.core.state.set_active(Active::Idle),
                    }
                }
            }
            let Some(&entry) = self.core.due.get(self.core.due_index) else {
                // No callback changes `due` during the walk; an index past the end
                // ends the turn's loop.
                return Ok(None);
            };
            self.core.due_index = self.core.due_index.saturating_add(1);
            // An item earlier in this turn may have detached the registration.
            if self.is_gone(entry.attachment()) {
                // COVERAGE: a second timer of one turn whose first item detaches it needs two
                // timers due in the same turn, which the host clock cannot give a test twice.
                continue;
            }
            match entry {
                Due::Timer(attachment) => {
                    let Some(missed) = self.find(attachment).and_then(take_due_timer) else {
                        // COVERAGE: a `Due::Timer` entry is built from a timer with a call due
                        // in the same turn; another would end the run with InvalidState.
                        return Err(fail_with(attachment, Error::InvalidState));
                    };
                    let started = self.node.host_clock().instant();
                    return Ok(Some(WorkItem::Timer(TimerWork { attachment, missed, started })));
                }
                Due::Cycle(attachment) => self.core.state.set_active(Active::Clock(attachment)),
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
                            self.core.state.set_active(Active::Triggered { attachment, sim });
                        }
                        Ok(None) => {}
                    }
                }
            }
        }
    }

    /// The next step the clock of the timer cycle `attachment` asks for.
    fn clock_next(&mut self, attachment: AttachmentId) -> Result<Option<WorkItem>, Progression> {
        let (cycle, turn) = self.with_clock(attachment, |clock, runner| clock.next_step(runner))?;
        match turn {
            ClockTurn::End(Progression::Continue) => Ok(None),
            ClockTurn::End(decision) => Err(decision),
            ClockTurn::Step(StepRequest::Replay { deadline_nanos }) => {
                let call = StepCall::Replay { deadline_nanos };
                Ok(Some(self.open_step(attachment, cycle, call, StepFrom::Clock, None)))
            }
            ClockTurn::Step(StepRequest::Host { deadline_nanos, missed_periods, period_nanos }) => {
                let call = StepCall::Host { scheduled_nanos: deadline_nanos, missed_periods };
                let item =
                    self.open_step(attachment, cycle, call, StepFrom::Clock, Some(period_nanos));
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
    ) -> Result<Option<WorkItem>, Progression> {
        let event = self.with_target(attachment, triggered_state, |dispatcher, state| {
            dispatcher.triggered_event(state, sim)
        })?;
        match event {
            // COVERAGE: `triggered_event` fails only for a stamp or a capture the transport
            // refuses to read; a faulty transport only.
            Err(status) => Err(fail_with(attachment, status)),
            Ok(Some((cycle, call))) => {
                let from = StepFrom::Trigger { sim };
                Ok(Some(self.open_step(attachment, cycle, call, from, None)))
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
        &self,
        attachment: AttachmentId,
        cycle: &Cycle,
        call: StepCall,
        from: StepFrom,
        period: Option<i64>,
    ) -> WorkItem {
        let timing = period.map(|period| (self.node.host_clock().instant(), period));
        let (refused, start) = match crate::cycle::step_begin(self.set, cycle, call) {
            Ok(start) => (None, Some(start)),
            // COVERAGE: `step_begin` fails only for a drain fault or a borrowed step state, as the
            // marks of `begin_step` and `step_begin` say.
            Err(action) => (Some(action), None),
        };
        WorkItem::Step(StepWork { attachment, cycle: cycle.id, from, refused, start, timing })
    }

    /// End the step of `work` and turn its answer into the run's decision.
    fn finish_step(&mut self, work: StepWork, answer: CallbackAction) -> Progression {
        let StepWork { attachment, cycle, from, refused, start, timing } = work;
        let gone = self.is_gone(attachment);
        let cycle = match self.cycle(cycle) {
            Ok(cycle) => cycle,
            // COVERAGE: a run's cycles do not change while it runs, so the cycle that began
            // the step is found; a missing one fails the run with InvalidState.
            Err(error) => return fail_with(attachment, error),
        };
        // A step whose capture failed ran no work, and its answer is its refusal.
        let ran = start.and_then(|start| start.time).map(|_| answer);
        let result = refused.unwrap_or_else(|| crate::cycle::step_end(cycle, self.set, ran));
        if let Some((started, period)) = timing {
            let budget = callback_budget(self.node.slow_callback_ms, Some(period.unsigned_abs()));
            let clock = self.node.host_clock();
            let subject = Subject::Cycle(cycle.name());
            let slow = self.find(attachment).is_some_and(|registration| {
                slow_since(clock, &mut registration.warnings, started, subject, budget)
            });
            self.count_slow(u64::from(slow));
        }
        match from {
            // The registration was detached while the step ran: its answer still counts.
            // COVERAGE: a cycle's registration is detached only by `cycle_destroy`, which refuses
            // a cycle whose step is out (`step_is_out`), so a step ends on its registration.
            _ if gone => self.act(attachment, result),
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
            // COVERAGE: `with_target` and the triggered state fail only when the registration is
            // gone or of another kind, which a step in progress rules out (see `finish_step`).
            Err(decision) => return decision,
            // COVERAGE: `triggered_after` fails only for a transport fault when it reads stamps.
            Ok(Err(status)) => return fail_with(attachment, status),
            Ok(Ok(decision)) => decision,
        };
        if decision == Progression::Continue {
            return decision;
        }
        // The turn ends here, and still reads the stamps its ports hold.
        match self.triggered_end(attachment) {
            Ok(()) => decision,
            // COVERAGE: see `triggered_next`; the stamps of the ports are read again here.
            Err(failed) => failed,
        }
    }
}
