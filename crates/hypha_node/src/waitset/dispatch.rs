//! `WaitSet` dispatch ownership and C ABI implementation.

use super::{
    AttachmentId, BatchStep, BatchTurn, CallbackWarnings, Dispatcher, Duration, EventOutcome,
    ExecutionHealth, HyphaNode, HyphaStatus, HyphaWaitSet, Instant, Progression, ReceiveFailure,
    Registration, Target, Turn, invoke_data,
};
use crate::cycle::{Cycle, CycleId};
use crate::status::{CallbackAction, Error};
use hypha_core::dispatch::{CallbackBudget, callback_budget};

mod timer_due;
pub use timer_due::observe_with_delta;
pub(super) use timer_due::{anchor_at_first_run, before_first_clock};
use timer_due::{host_deadline, timer_due};

/// One timer firing of the current turn, in registration order.
#[derive(Clone, Copy)]
pub(super) enum Due {
    /// A plain timer of the application, with its count.
    Timer { attachment: AttachmentId, missed: u64 },
    /// A timer cycle whose clock found steps due.
    Cycle(AttachmentId),
    /// A triggered cycle, which decides its own steps.
    Triggered(AttachmentId),
}

/// Connects native readiness to the C callbacks.
pub(super) struct CallbackDispatcher<'a> {
    /// A `Vec`, so the timers a callback attached during the run join before the next wait.
    pub(super) registrations: &'a mut Vec<Registration>,
    /// The cycles of the `WaitSet`, shared for the run.
    pub(super) cycles: &'a [Cycle],
    /// The address of the `WaitSet` this run serves. It keys the `WaitSet`'s offer among
    /// the node's progress reporters.
    pub(super) waitset: usize,
    /// The `WaitSet` this run serves, which a Rust subscription callback receives.
    pub(super) set: &'a HyphaWaitSet,
    /// The node this run serves. Its transport owns the latched topics.
    pub(super) node: &'a HyphaNode,
    pub(super) batch_size: u32,
    /// A drain of `/clock` or `/clock_progress` stopped at a full batch: the rest is read
    /// on the next turn, which starts at once, since no new sample may come to wake it.
    pub(super) framework_backlog: bool,
    pub(super) warn_interval_nanos: u64,
    pub(super) slow_callbacks: u64,
    pub(super) failure: Option<(AttachmentId, HyphaStatus)>,
    /// Counts every callback answer, over every run of every `WaitSet` on the node.
    pub(super) health: &'a ExecutionHealth,
    pub(super) due: Vec<Due>,
    /// The index in `due` of the item that runs now.
    pub(super) due_index: usize,
    /// Registrations a callback detached during this run: never dispatched again.
    pub(super) detached: &'a std::cell::RefCell<Vec<AttachmentId>>,
}

impl Due {
    fn attachment(&self) -> AttachmentId {
        match *self {
            Self::Timer { attachment, .. }
            | Self::Cycle(attachment)
            | Self::Triggered(attachment) => attachment,
        }
    }
}

impl<'a> CallbackDispatcher<'a> {
    /// Whether a callback of this run detached `attachment`.
    pub(super) fn is_detached(&self, attachment: AttachmentId) -> bool {
        is_detached_in(self.detached, attachment)
    }

    /// The cycle a registration named at its attach; its absence is an invalid state.
    pub(super) fn cycle(&self, id: CycleId) -> Result<&'a Cycle, Error> {
        find_cycle(self.cycles, id)
    }
}

/// See [`CallbackDispatcher::cycle`]; for a turn that holds the registrations.
fn find_cycle(cycles: &[Cycle], id: CycleId) -> Result<&Cycle, Error> {
    cycles.iter().find(|cycle| cycle.id == id).ok_or(Error::InvalidState)
}

impl CallbackDispatcher<'_> {
    /// Add slow callbacks to this run's report and to the node's health.
    pub(super) fn count_slow(&mut self, slow: u64) {
        self.slow_callbacks = self.slow_callbacks.wrapping_add(slow);
        self.health.add_slow_callbacks(slow);
    }

    /// Run the turn of `attachment` on its state, which `state_of` finds in its target
    /// (#282). The registrations are taken out of the dispatcher for the turn, so the turn
    /// holds its own state and the dispatcher at once; nothing reaches them through the
    /// dispatcher meanwhile (an attach during a run waits in `run_attaches`). A registration
    /// that is gone or of another kind ends the run.
    fn turn<S: ?Sized>(
        &mut self,
        attachment: AttachmentId,
        state_of: fn(&mut Target) -> Option<&mut S>,
        run: impl FnOnce(&mut Self, &mut S) -> Progression,
    ) -> Progression {
        let mut registrations = std::mem::take(self.registrations);
        let own = registrations.iter_mut().find(|registration| registration.id == attachment);
        let decision = match own.and_then(|registration| state_of(&mut registration.target)) {
            Some(state) => run(self, state),
            // COVERAGE: the registration is found by the turn's own lookup just before, and
            // nothing detaches it in between; if it were gone the run would fail with InvalidState.
            None => fail_with(&mut self.failure, attachment, HyphaStatus::InvalidState),
        };
        // Any registration that joined meanwhile stays, after the others.
        let joined = std::mem::replace(self.registrations, registrations);
        self.registrations.extend(joined);
        decision
    }

    fn find(&mut self, attachment: AttachmentId) -> Option<&mut Registration> {
        self.registrations.iter_mut().find(|registration| registration.id == attachment)
    }

    /// Take the timers a callback attached since the last wait into the dispatch.
    pub(super) fn admit_attached(&mut self) {
        let Ok(mut attaches) = self.set.run_attaches.try_borrow_mut() else {
            // COVERAGE: the dispatcher is the only holder of this cell while it runs, and no
            // callback keeps a borrow across its return; a held borrow would skip the admit.
            return;
        };
        if attaches.pending.is_empty() {
            return;
        }
        self.registrations.append(&mut attaches.pending);
        attaches.held = self.registrations.len();
    }

    /// Fire every clock-driven timer that is due.
    ///
    /// The due time is measured against the node's clock, so a timer follows
    /// simulation pause and jump. The native interval only supplies wake-ups.
    fn fire_due_timers(&mut self, now: hypha_time::Time) -> Progression {
        self.due.clear();
        let (cycles, node) = (self.cycles, self.node);
        // A registration a callback detached is not observed: it neither fires nor fails.
        let live = self.registrations.iter_mut().filter(|r| !is_detached_in(self.detached, r.id));
        for registration in live {
            let due = match self_scheduled(registration) {
                Some(item) => Ok(Some(item)),
                None => timer_due(cycles, node, registration.id, &mut registration.target, now),
            };
            match due {
                Ok(Some(item)) => self.due.push(item),
                Ok(None) => {}
                Err(status) => return fail_with(&mut self.failure, registration.id, status),
            }
        }
        self.run_due(now)
    }

    /// Run the due items of this turn in order, until one does not continue.
    fn run_due(&mut self, now: hypha_time::Time) -> Progression {
        for index in 0..self.due.len() {
            let Some(&item) = self.due.get(index) else {
                // COVERAGE: `index` counts up to the length of `due`, which no callback
                // changes during the loop; an index past the end would end the turn's loop.
                break;
            };
            self.due_index = index;
            // A callback earlier in this turn may have detached the registration.
            if self.is_detached(item.attachment()) {
                // COVERAGE: only a C callback can detach a timer that is due in the same turn,
                // through the C ABI; no Rust timer handler holds the WaitSet. The item is skipped.
                continue;
            }
            let decision = match item {
                Due::Timer { attachment, missed } => {
                    let result = self.invoke_timer(attachment, missed);
                    self.act(attachment, result)
                }
                // Each of these finds its registration once and works on its state (#282).
                Due::Cycle(attachment) => self.run_cycle(attachment),
                Due::Triggered(attachment) => self.turn(
                    attachment,
                    |target| match target {
                        Target::Triggered(state) => Some(&mut **state),
                        // COVERAGE: a `Due::Triggered` item is built from a triggered target in
                        // the same turn; another kind would end the run with InvalidState.
                        _ => None,
                    },
                    |dispatcher, state| dispatcher.run_triggered(state, attachment, now.nanos()),
                ),
            };
            if decision != Progression::Continue {
                return decision;
            }
        }
        Progression::Continue
    }

    pub(super) fn act(&mut self, attachment: AttachmentId, answer: CallbackAction) -> Progression {
        record_action(self.node.is_running(), &mut self.failure, attachment, answer)
    }
}

/// Turn a callback answer into a run-loop decision, recording any failure in `failure`;
/// `running` is whether the node still runs.
///
/// Takes the dispatcher's fields apart so the borrow of the registration never
/// overlaps a borrow of the whole dispatcher.
pub(super) fn record_action(
    running: bool,
    failure: &mut Option<(AttachmentId, HyphaStatus)>,
    attachment: AttachmentId,
    answer: CallbackAction,
) -> Progression {
    match answer {
        CallbackAction::Stop | CallbackAction::StopAfter(_) => Progression::Stop,
        CallbackAction::Fail(error) => fail_with(failure, attachment, error),
        // A continue after a failure is a failure the run survives.
        CallbackAction::Continue | CallbackAction::ContinueAfter(_) if !running => {
            Progression::Stop
        }
        CallbackAction::Continue | CallbackAction::ContinueAfter(_) => Progression::Continue,
    }
}

pub(super) fn fail_with(
    failure: &mut Option<(AttachmentId, HyphaStatus)>,
    attachment: AttachmentId,
    status: impl Into<HyphaStatus>,
) -> Progression {
    *failure = Some((attachment, status.into()));
    Progression::Fail(hypha_core::port::PortError::Backend(35))
}

/// The due item of a cycle that decides its own steps: a triggered cycle.
fn self_scheduled(registration: &Registration) -> Option<Due> {
    match registration.target {
        Target::Triggered(_) => Some(Due::Triggered(registration.id)),
        _ => None,
    }
}

/// What a slow-callback line calls the registration: a topic, a timer by its period or a
/// cycle by its name, as the user knows them.
#[derive(Clone, Copy)]
pub(super) enum Subject<'a> {
    Topic(&'a str),
    /// A timer, by its period in nanoseconds.
    Timer(i64),
    Cycle(&'a str),
}

impl std::fmt::Display for Subject<'_> {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Topic(topic) => write!(out, "topic '{topic}'"),
            Self::Timer(period) => {
                let period = u64::try_from(period).unwrap_or(0);
                write!(out, "timer {} ms", hypha_core::dispatch::millis_text(period))
            }
            Self::Cycle(name) => write!(out, "cycle '{name}'"),
        }
    }
}

/// Time one callback of `subject` and count it in `warnings` when it takes longer than its
/// `budget`, which a line names when the budget says so.
pub(super) fn timed<F: FnOnce() -> CallbackAction>(
    warnings: &mut CallbackWarnings,
    subject: Subject<'_>,
    budget: CallbackBudget,
    warn_interval_nanos: u64,
    body: F,
) -> (CallbackAction, bool) {
    let started = Instant::now();
    let result = body();
    let elapsed = started.elapsed();
    if !hypha_core::dispatch::is_slow_callback(elapsed, budget.nanos) {
        return (result, false);
    }
    warnings.slow_callbacks = warnings.slow_callbacks.wrapping_add(1);
    if !budget.warns {
        return (result, true);
    }

    let interval = Duration::from_nanos(warn_interval_nanos);
    let is_due = hypha_core::dispatch::is_warning_due(
        warnings.last_warning.map(|last| last.elapsed()),
        interval,
    );
    if is_due {
        let nanos = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
        let line = hypha_core::dispatch::slow_callback_line(
            &subject.to_string(),
            nanos,
            budget.nanos,
            warnings.suppressed_warnings,
        );
        log::warn!(target: "hypha", "{line}");
        warnings.last_warning = Some(Instant::now());
        warnings.suppressed_warnings = 0;
    } else {
        warnings.suppressed_warnings = warnings.suppressed_warnings.wrapping_add(1);
    }
    (result, true)
}

impl Dispatcher for CallbackDispatcher<'_> {
    fn on_event(&mut self, attachment: AttachmentId) -> EventOutcome {
        let batch_size = self.batch_size;
        let budget = callback_budget(self.node.slow_callback_ms, None);
        let warn_interval = self.warn_interval_nanos;
        let health = self.health;
        let set = self.set;

        if self.is_detached(attachment) {
            return EventOutcome::Drained;
        }
        let detached = self.detached;
        let mut outcome = EventOutcome::Drained;
        let mut answer: Option<CallbackAction> = None;
        let mut slow = 0_u64;

        {
            let Some(registration) = self.find(attachment) else {
                // COVERAGE: the wait reports only ids of attached registrations, and a detach
                // during the run is caught above; an unknown id drains nothing.
                return EventOutcome::Drained;
            };
            let Registration { id, ref mut target, ref mut warnings, ref mut transport_failing } =
                *registration;
            let (subscriber, callback) = match *target {
                Target::Subscription { ref subscriber, ref mut callback, .. } => {
                    (subscriber, callback)
                }
                // The application reads these subscribers itself: the run ends and the sample
                // stays in the queue.
                Target::DataWake => return EventOutcome::Stop,
                Target::LatchReplay => {
                    // An endpoint came or went: replay latched topics to a new subscriber.
                    self.node.transport.replay_latched();
                    return EventOutcome::Drained;
                }
                // These are time-driven. A trigger wake only wakes the turn.
                Target::FrameworkWake
                | Target::Timer { .. }
                | Target::Cycle { .. }
                | Target::Triggered(_)
                | Target::TriggerWake => return EventOutcome::Drained,
            };

            let mut turn = BatchTurn::new(batch_size);
            loop {
                // The one validated receive: a refused frame is counted inside it and never
                // reaches the callback.
                let mut received_nanos = 0;
                let received = subscriber
                    .receive_validated_with(&mut received_nanos, |_| ())
                    .map(|received| received.map(|(sample, ())| sample));
                let failed = matches!(received, Err(ReceiveFailure::Transport(_)));
                let starts =
                    hypha_core::dispatch::transport_failure_starts(*transport_failing, failed);
                if starts && let Err(ReceiveFailure::Transport(status)) = received {
                    // COVERAGE: the transport fails a receive only on a corrupt segment, which
                    // no test builds; the failure is then logged once and the sample is not delivered.
                    log::error!(target: "hypha", "hypha: attachment {id} lost its subscriber transport: status {status:?}; \
                                 its samples are not delivered until the transport recovers");
                }
                *transport_failing = failed;
                let (step, stop_early) = match received {
                    Ok(Some(sample)) => {
                        let (result, was_slow) = timed(
                            warnings,
                            Subject::Topic(&subscriber.topic),
                            budget,
                            warn_interval,
                            || invoke_data(health, callback, &sample, received_nanos, set),
                        );
                        if was_slow {
                            slow = slow.saturating_add(1);
                        }
                        let stop_early = !result.continues();
                        if stop_early {
                            answer = Some(result);
                        }
                        (BatchStep::Accepted, stop_early)
                    }
                    // A refused frame was taken from the queue, so valid traffic behind it
                    // still reaches its callback.
                    Err(ReceiveFailure::Refused(_)) => (BatchStep::Refused, false),
                    // A transport failure took no sample, so repeating it makes no progress.
                    Ok(None) | Err(ReceiveFailure::Transport(_)) => (BatchStep::Exhausted, false),
                };
                let should_continue = turn.record(step);
                // The callback may have detached its own registration: no further sample.
                let detached_now = is_detached_in(detached, attachment);
                if stop_early || !should_continue || detached_now {
                    break;
                }
            }
            if turn.is_full() {
                outcome = EventOutcome::MoreWork;
            }
        }

        self.count_slow(slow);
        let Some(result) = answer else {
            return outcome;
        };
        match self.act(attachment, result) {
            Progression::Stop => EventOutcome::Stop,
            Progression::Fail(cause) => EventOutcome::Fail(cause),
            // COVERAGE: `answer` holds only an answer that stops or fails the run, which `act`
            // never turns into Continue; it would leave the outcome as it is.
            Progression::Continue => outcome,
        }
    }

    fn on_timers(&mut self) -> Progression {
        if !self.node.is_running() {
            return Progression::Stop;
        }
        let timeline = &*self.node.timeline;
        let mark = match timeline.begin_turn(&mut Turn::new(self)) {
            Ok(mark) => mark,
            Err(decision) => return decision,
        };
        let now = hypha_time::scheduling_now();
        let decision = self.fire_due_timers(now);
        if decision != Progression::Continue {
            return decision;
        }
        // A replay cycle runs on the node's own `/clock` or on simulated time set through
        // the C ABI, which `on_sim_time` adds. Only then can one be attached.
        if self.node.on_sim_time() {
            let decision = self.drain_replay_inputs();
            if decision != Progression::Continue {
                // COVERAGE: the drain fails only when a source's receive fails on a corrupt
                // segment; the run then ends with that decision.
                return decision;
            }
        }
        timeline.end_turn(&mut Turn::new(self), mark, now);
        Progression::Continue
    }

    fn on_tick(&mut self) -> Progression {
        let now_nanos = crate::subscriber::host_now_nanos();
        for registration in &*self.registrations {
            if is_detached_in(self.detached, registration.id) {
                continue;
            }
            if let Target::Subscription { ref subscriber, .. } = registration.target {
                subscriber.check_no_publisher_warning(now_nanos);
            }
        }
        for cycle in self.cycles {
            crate::cycle::check_input_publishers(cycle, now_nanos);
        }
        // Every dispatch sweep ends here, so an unbounded run is observed too.
        self.health.record_sweep_end();
        Progression::Continue
    }

    /// A periodic wake of the native set. A polled subscription reads its queue here; a
    /// timer's wake only ends the wait.
    fn on_interval(&mut self, attachment: AttachmentId, _missed: u64) -> Progression {
        let is_polled_subscription = self
            .find(attachment)
            .is_some_and(|registration| matches!(registration.target, Target::Subscription { .. }));
        if is_polled_subscription {
            return match self.on_event(attachment) {
                EventOutcome::Drained | EventOutcome::MoreWork => Progression::Continue,
                // COVERAGE: the generic drain after each wake reads a polled queue first in
                // all but a race: a sample must land between this poll and that drain, which a
                // test cannot stage; the poll would then stop or fail the run itself.
                EventOutcome::Stop => Progression::Stop,
                EventOutcome::Fail(cause) => Progression::Fail(cause),
            };
        }
        Progression::Continue
    }

    /// The wait may last until the earliest host deadline, from `now`, the host monotonic
    /// reading before the wait. Under simulated time the timers hold no host deadline.
    fn next_deadline(&mut self, now: hypha_time::Time) -> Option<hypha_time::Time> {
        // What a callback attached takes effect before this wait.
        self.admit_attached();
        // A replay cycle with deadlines its last slice did not reach goes on at once.
        let sliced = self.registrations.iter().any(|registration| match registration.target {
            Target::Cycle { ref clock, .. } => clock.sliced(),
            Target::Triggered(ref state) => state.schedule.capped(),
            _ => false,
        });
        if sliced || self.framework_backlog {
            return Some(now);
        }
        let host_timers = !self.node.on_sim_time();
        let live = self.registrations.iter().filter(|r| !is_detached_in(self.detached, r.id));
        live.filter_map(|r| host_deadline(&r.target, host_timers))
            .min()
            .map(hypha_time::Time::from_nanos)
    }
}

pub(super) fn is_detached_in(
    detached: &std::cell::RefCell<Vec<AttachmentId>>,
    attachment: AttachmentId,
) -> bool {
    detached.try_borrow().is_ok_and(|detached| detached.contains(&attachment))
}

#[cfg(test)]
#[path = "dispatch/answer_tests.rs"]
mod answer_tests;
