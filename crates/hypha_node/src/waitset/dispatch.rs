//! `WaitSet` dispatch ownership and C ABI implementation.

use super::work::RunState;
use super::{
    AttachmentId, CallbackWarnings, Dispatcher, Duration, EventOutcome, ExecutionHealth, HyphaNode,
    HyphaStatus, HyphaWaitSet, Instant, Progression, Registration, Target, Turn,
};
use crate::cycle::{Cycle, CycleId};
use crate::status::{CallbackAction, Error};
use hypha_core::dispatch::CallbackBudget;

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
    /// Counts every callback answer, over every run of every `WaitSet` on the node.
    pub(super) health: &'a ExecutionHealth,
    pub(super) due: Vec<Due>,
    /// The index in `due` of the item that comes next.
    pub(super) due_index: usize,
    /// Where the turn in progress stands: what its next work item is.
    pub(super) state: RunState,
    /// Registrations a callback detached during this run: never dispatched again.
    pub(super) detached: &'a std::cell::RefCell<Vec<AttachmentId>>,
}

impl Due {
    pub(super) fn attachment(&self) -> AttachmentId {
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

    /// Run `run` on the state of `attachment`, which `state_of` finds in its target (#282).
    /// The registrations are taken out of the dispatcher for the call, so `run` holds the
    /// state and the dispatcher at once; nothing reaches them through the dispatcher
    /// meanwhile (an attach during a run waits in `run_attaches`).
    ///
    /// # Errors
    /// The decision that ends the run: a registration that is gone or of another kind.
    pub(super) fn with_target<S: ?Sized, R>(
        &mut self,
        attachment: AttachmentId,
        state_of: fn(&mut Target) -> Option<&mut S>,
        run: impl FnOnce(&mut Self, &mut S) -> R,
    ) -> Result<R, Progression> {
        let mut registrations = std::mem::take(self.registrations);
        let own = registrations.iter_mut().find(|registration| registration.id == attachment);
        let outcome = match own.and_then(|registration| state_of(&mut registration.target)) {
            Some(state) => Ok(run(self, state)),
            // COVERAGE: the registration is found by the turn's own lookup just before, and
            // nothing detaches it in between; if it were gone the run would fail with InvalidState.
            None => Err(fail_with(attachment, HyphaStatus::InvalidState)),
        };
        // Any registration that joined meanwhile stays, after the others.
        let joined = std::mem::replace(self.registrations, registrations);
        self.registrations.extend(joined);
        outcome
    }

    pub(super) fn find(&mut self, attachment: AttachmentId) -> Option<&mut Registration> {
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
                Err(status) => return fail_with(registration.id, status),
            }
        }
        self.run_due(now)
    }

    /// Run the due items of this turn in order, until one does not continue.
    fn run_due(&mut self, now: hypha_time::Time) -> Progression {
        self.due_index = 0;
        self.state.begin_due(now.nanos());
        let decision = self.drive();
        self.state.end();
        decision
    }

    pub(super) fn act(&mut self, attachment: AttachmentId, answer: CallbackAction) -> Progression {
        record_action(self.node.is_running(), attachment, answer)
    }
}

/// Turn a callback answer into a run-loop decision; a failure carries its attachment and
/// status. `running` is whether the node still runs.
pub(super) fn record_action(
    running: bool,
    attachment: AttachmentId,
    answer: CallbackAction,
) -> Progression {
    match answer {
        CallbackAction::Stop | CallbackAction::StopAfter(_) => Progression::Stop,
        CallbackAction::Fail(error) => fail_with(attachment, error),
        // A continue after a failure is a failure the run survives.
        CallbackAction::Continue | CallbackAction::ContinueAfter(_) if !running => {
            Progression::Stop
        }
        CallbackAction::Continue | CallbackAction::ContinueAfter(_) => Progression::Continue,
    }
}

/// The decision that fails the run with `status`, for the callback of `attachment`.
pub(super) fn fail_with(attachment: AttachmentId, status: impl Into<HyphaStatus>) -> Progression {
    let status: HyphaStatus = status.into();
    Progression::Fail(hypha_core::port::PortError::Callback { attachment, status: status as i32 })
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
    let was_slow = slow_since(warnings, started, subject, budget, warn_interval_nanos);
    (result, was_slow)
}

/// Whether a callback of `subject` that began at `started` was slow for its `budget`: it
/// counts in `warnings`, and a line names it when the budget says so and one is due.
pub(super) fn slow_since(
    warnings: &mut CallbackWarnings,
    started: Instant,
    subject: Subject<'_>,
    budget: CallbackBudget,
    warn_interval_nanos: u64,
) -> bool {
    let elapsed = started.elapsed();
    if !hypha_core::dispatch::is_slow_callback(elapsed, budget.nanos) {
        return false;
    }
    warnings.slow_callbacks = warnings.slow_callbacks.wrapping_add(1);
    if !budget.warns {
        return true;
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
    true
}

impl Dispatcher for CallbackDispatcher<'_> {
    fn on_event(&mut self, attachment: AttachmentId) -> EventOutcome {
        if let Err(outcome) = self.begin_drain(attachment) {
            return outcome;
        }
        // A drain's items continue the run: its answer is acted on once it ends.
        let _decision = self.drive();
        self.end_drain()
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
