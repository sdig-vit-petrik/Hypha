//! Caller-owned execution: the application attaches work to a `WaitSet` and calls
//! [`WaitSet::run`] on a thread it owns. This module creates no thread
//! (`docs/architecture/shm-transport.md` §7).
//!
//! A `WaitSet` sleeps on the wait word of its bell (a futex), at most until the dispatcher's
//! deadline or the next periodic tick; with neither it waits for a ring: a sample, a stop
//! request, a process stop or a node's shutdown. After a wake it reads the word
//! first, then takes each attached entry's pending flag (SHM-W2), then dispatches; the next
//! wait is on the value it read, so a ring after that read ends the wait at once.
//!
//! The session's [`Pace`] says how a run keeps time. Under [`Pace::Host`] a run reads the
//! host clocks and sleeps as above. Under [`Pace::Manual`] it reads no clock and never
//! enters the native wait: each turn ticks every periodic registration once, and a caller
//! that drives the turns decides what time it is.

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use core::time::Duration;
use std::sync::Arc;
use std::time::Instant;

use hypha_core::port::PortError;
use hypha_core::port::dispatch::{
    AttachmentId, RunReport, StopReason, TurnCall, TurnState, TurnWalk, next_free_identifier,
    next_wait_slice, terminal, time_until,
};

pub use hypha_core::port::dispatch::{
    Dispatcher, EventOutcome, MAX_REGISTRATIONS, Pace, Progression, Trigger,
};

use crate::layout::subscriber_entry;
use crate::subscriber::EntryHandle;
use crate::transport::Session;
use crate::wake::Doorbell;

/// The shorter of a wait limit (`None`: no limit) and `limit`.
fn shorter(wait: Option<Duration>, limit: Duration) -> Duration {
    wait.map_or(limit, |wait| wait.min(limit))
}

/// What a listener watches.
#[derive(Debug)]
enum Watched {
    /// A subscriber entry of one stream: its pending flag.
    Entry(EntryHandle),
    /// The domain graph event: its epoch.
    Graph { session: Arc<Session>, seen: AtomicU64 },
    /// A cycle's bell: whether it is rung. Looking takes nothing: the cycle takes the ring
    /// ([`Bell::take`]), so a ring is never lost between the scan and the cycle's turn.
    Bell(Arc<AtomicU8>),
}

/// Something a `WaitSet` registration wakes on: a subscriber's stream, or the graph event.
#[derive(Debug)]
pub struct Listener {
    watched: Watched,
}

impl Listener {
    pub(crate) const fn entry(entry: EntryHandle) -> Self {
        Self { watched: Watched::Entry(entry) }
    }

    pub(crate) fn graph(session: Arc<Session>) -> Self {
        let seen = AtomicU64::new(session.graph_epoch());
        Self { watched: Watched::Graph { session, seen } }
    }

    pub(crate) const fn bell(state: Arc<AtomicU8>) -> Self {
        Self { watched: Watched::Bell(state) }
    }

    /// Point the watched entry's wake-ups at `WaitSet` `id`; 0 stops them. An entry that
    /// was taken over since (another generation) is left alone.
    fn direct(&self, id: u64, only_if: Option<u64>) {
        let Watched::Entry(handle) = &self.watched else { return };
        let Some(entry) = handle.upgrade() else { return };
        if let Some(waker) = entry.words().and_then(|words| words.get(subscriber_entry::WAKER)) {
            match only_if {
                Some(current) => {
                    let _ =
                        waker.compare_exchange(current, id, Ordering::AcqRel, Ordering::Acquire);
                }
                None => waker.store(id, Ordering::Release),
            }
        }
    }

    /// Take the listener's pending event: true when one came since the last call.
    fn take(&self) -> bool {
        match &self.watched {
            Watched::Entry(handle) => handle.upgrade().is_some_and(|entry| {
                entry
                    .words()
                    .and_then(|words| words.get(subscriber_entry::PENDING))
                    .is_some_and(|pending| pending.swap(0, Ordering::AcqRel) != 0)
            }),
            Watched::Graph { session, seen } => {
                let epoch = session.graph_epoch();
                seen.swap(epoch, Ordering::AcqRel) != epoch
            }
            Watched::Bell(state) => state.load(Ordering::Acquire) == RUNG,
        }
    }

    const fn is_graph(&self) -> bool {
        matches!(self.watched, Watched::Graph { .. })
    }
}

/// One registration. The `WaitSet` holds the listeners; the dispatcher the endpoint.
#[derive(Debug)]
struct Registration {
    id: AttachmentId,
    trigger: Trigger,
    listeners: Vec<Listener>,
    /// True when this registration watches the domain graph event (#770).
    watches_graph: bool,
}

/// A caller-owned `WaitSet`. It owns its registrations and creates no thread.
#[derive(Debug)]
pub struct WaitSet {
    session: Arc<Session>,
    id: u64,
    doorbell: Arc<Doorbell>,
    registrations: Vec<Registration>,
    /// Active event-driven graph registrations; `FLAG_GRAPH` is kept while `> 0` (#770).
    graph_watchers: usize,
    stop: Arc<AtomicBool>,
    /// The identifier handed out last.
    last_id: AttachmentId,
    /// Counts the attaches and detaches, so an open run finds that its registrations changed.
    changes: u64,
}

impl WaitSet {
    /// Create a `WaitSet` of `session`, with a bell slot of its own.
    ///
    /// # Errors
    /// [`PortError::Backend`] (32) when its bell cannot be bound.
    pub(crate) fn new(session: Arc<Session>) -> Result<Self, PortError> {
        let doorbell = {
            let registry = crate::registry::Registry::lock(
                session.directory(),
                crate::registry::Access::Write,
            )?;
            Arc::new(Doorbell::bind(&registry, session.bell_table(), session.node_id())?)
        };
        let id = doorbell.handle();
        Ok(Self {
            session,
            id,
            doorbell,
            registrations: Vec::with_capacity(MAX_REGISTRATIONS),
            graph_watchers: 0,
            stop: Arc::new(AtomicBool::new(false)),
            last_id: 0,
            changes: 0,
        })
    }

    /// A new bell of this `WaitSet`: a ring from any thread wakes it. Attach its
    /// [`Bell::listener`] to watch it.
    #[must_use]
    pub fn bell(&self) -> Bell {
        Bell {
            state: Arc::new(AtomicU8::new(IDLE)),
            session: Arc::clone(&self.session),
            id: self.id,
        }
    }

    /// A handle that stops this `WaitSet` from another thread.
    #[must_use]
    pub fn stop_handle(&self) -> StopHandle {
        StopHandle { stop: Arc::clone(&self.stop), session: Arc::clone(&self.session), id: self.id }
    }

    /// Attach `listeners` under `trigger`: an event on any of them makes the registration
    /// ready. An open [`RunLoop`] takes the registration at its next [`RunLoop::next`].
    ///
    /// # Errors
    /// [`PortError::ResourceLimit`] when the registration limit is reached,
    /// [`PortError::InvalidTopic`] when the trigger needs a listener that was not supplied,
    /// [`PortError::Backend`] when the graph event cannot be watched.
    pub fn attach(
        &mut self,
        listeners: Vec<Listener>,
        trigger: Trigger,
    ) -> Result<AttachmentId, PortError> {
        if self.registrations.len() >= MAX_REGISTRATIONS {
            return Err(PortError::ResourceLimit);
        }
        if matches!(trigger, Trigger::Event | Trigger::Wake) && listeners.is_empty() {
            return Err(PortError::InvalidTopic);
        }
        if matches!(trigger, Trigger::Periodic(period) if period.is_zero()) {
            return Err(PortError::InvalidArgument);
        }
        let registrations = &self.registrations;
        let in_use =
            |candidate: AttachmentId| registrations.iter().any(|held| held.id == candidate);
        let id = next_free_identifier(self.last_id, registrations.len(), in_use)
            .ok_or(PortError::ResourceLimit)?;
        let event_driven = matches!(trigger, Trigger::Event | Trigger::Wake);
        let watches_graph = event_driven && listeners.iter().any(Listener::is_graph);
        if watches_graph {
            self.graph_watchers = self.graph_watchers.saturating_add(1);
            if self.graph_watchers == 1 {
                self.doorbell.set_graph_watching(true);
            }
        }
        if event_driven {
            for listener in &listeners {
                listener.direct(self.id, None);
            }
        }
        self.last_id = id;
        self.changes = self.changes.wrapping_add(1);
        self.registrations.push(Registration { id, trigger, listeners, watches_graph });
        Ok(id)
    }

    /// Remove a registration. An open [`RunLoop`] takes the change at its next
    /// [`RunLoop::next`].
    ///
    /// # Errors
    /// [`PortError::InvalidTopic`] when no registration has this id.
    pub fn detach(&mut self, attachment: AttachmentId) -> Result<(), PortError> {
        let index = self
            .registrations
            .iter()
            .position(|registration| registration.id == attachment)
            .ok_or(PortError::InvalidTopic)?;
        let registration = self.registrations.remove(index);
        self.changes = self.changes.wrapping_add(1);
        if registration.watches_graph {
            self.graph_watchers = self.graph_watchers.saturating_sub(1);
            if self.graph_watchers == 0 {
                self.doorbell.set_graph_watching(false);
            }
        }
        for listener in &registration.listeners {
            listener.direct(0, Some(self.id));
        }
        Ok(())
    }

    /// Run on the calling thread until a stop or a failure. `budget` bounds the turns
    /// before readiness is checked again.
    #[must_use]
    pub fn run(&mut self, budget: u32, dispatcher: &mut impl Dispatcher) -> RunReport {
        self.run_bounded(budget, None, dispatcher)
    }

    /// Run for at most `limit`, then stop as if the application had asked. A limit is time,
    /// which a [`Pace::Manual`] session has no clock for: its run fails with
    /// [`PortError::InvalidState`].
    #[must_use]
    pub fn run_for(
        &mut self,
        budget: u32,
        limit: Duration,
        dispatcher: &mut impl Dispatcher,
    ) -> RunReport {
        match self.session.pace().instant() {
            Some(now) => self.run_bounded(budget, now.checked_add(limit), dispatcher),
            None => RunReport::runtime_failed(PortError::InvalidState, None),
        }
    }

    fn run_bounded(
        &self,
        budget: u32,
        deadline: Option<Instant>,
        dispatcher: &mut impl Dispatcher,
    ) -> RunReport {
        let mut run = self.start_run(budget, deadline);
        loop {
            let call = match run.next(self, |now| dispatcher.next_deadline(now)) {
                Next::Call(call) => call,
                Next::End(report) => return self.end_run(report),
            };
            let answer = match call {
                Call::Timers => Answer::Progress(dispatcher.on_timers()),
                Call::Interval { attachment, missed } => {
                    Answer::Progress(dispatcher.on_interval(attachment, missed))
                }
                Call::Event(attachment) => Answer::Event(dispatcher.on_event(attachment)),
                Call::Tick => Answer::Progress(dispatcher.on_tick()),
            };
            if let Some(report) = run.answer(answer) {
                return self.end_run(report);
            }
        }
    }

    /// Start a run of this `WaitSet` that `RunLoop::next` drives, one call at a time, until
    /// `deadline` if it has one. `budget` bounds the calls of one turn. End it with
    /// [`Self::end_run`].
    #[must_use]
    pub fn start_run(&self, budget: u32, deadline: Option<Instant>) -> RunLoop {
        let mut run = RunLoop {
            budget,
            deadline,
            ids: Vec::new(),
            ticks: Vec::new(),
            state: TurnState::new(0),
            changes: 0,
            seen: 0,
            first_turn: true,
            at: At::Wait,
            walk: TurnWalk::default(),
        };
        self.restart_run(&mut run, budget, deadline);
        run
    }

    /// [`Self::start_run`] into `run`, whose buffers the new run keeps: a run started
    /// this way allocates nothing. Under [`Pace::Manual`] a `deadline` is not compared with
    /// a clock: the run takes its first turn and ends.
    pub fn restart_run(&self, run: &mut RunLoop, budget: u32, deadline: Option<Instant>) {
        let started = self.session.pace().instant();
        let registrations = &self.registrations;
        run.ids.clear();
        run.ids.extend(registrations.iter().map(|registration| registration.id));
        run.ticks.clear();
        run.ticks
            .extend(registrations.iter().map(|registration| first_tick(registration, started)));
        run.state.reset(registrations.len());
        // Every registration starts ready, so an event that came before the run attached
        // its wake-ups is found on the first turn; a wake registration waits for one.
        for (index, registration) in registrations.iter().enumerate() {
            if registration.trigger == Trigger::Wake {
                run.state.start_idle(index);
            }
        }
        run.budget = budget;
        run.deadline = deadline;
        run.changes = self.changes;
        // The word as of the last scan: a ring after it ends the next wait at once.
        run.seen = self.doorbell.current();
        run.first_turn = true;
        run.at = At::Wait;
        run.walk = TurnWalk::default();
    }

    /// The report of a run that `report` ended. A stop that came while the run ended
    /// is consumed here, never at the start: clearing it there would lose a stop that
    /// arrived while the run was starting.
    #[must_use]
    pub fn end_run(&self, report: RunReport) -> RunReport {
        if self.stop.swap(false, Ordering::SeqCst) && report.reason == StopReason::Deadline {
            // COVERAGE: a stop request must land between the loop's stop check and its
            // deadline check, a few instructions apart, from another thread; a test cannot
            // place it, and the run then reports the stop, not the deadline.
            return RunReport::requested();
        }
        report
    }
}

/// What a run asks of its dispatcher: each is one call of [`Dispatcher`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Call {
    /// [`Dispatcher::on_timers`], before each bounded turn.
    Timers,
    /// [`Dispatcher::on_interval`].
    Interval {
        /// The periodic registration.
        attachment: AttachmentId,
        /// The periods it skipped.
        missed: u64,
    },
    /// [`Dispatcher::on_event`].
    Event(AttachmentId),
    /// [`Dispatcher::on_tick`], after each bounded turn.
    Tick,
}

/// The dispatcher's answer to a [`Call`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// The answer to [`Call::Timers`], [`Call::Interval`] or [`Call::Tick`].
    Progress(Progression),
    /// The answer to [`Call::Event`].
    Event(EventOutcome),
}

/// What [`RunLoop::next`] hands out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// A call for the dispatcher; its answer goes to [`RunLoop::answer`].
    Call(Call),
    /// The run is over; [`WaitSet::end_run`] gives its final report.
    End(RunReport),
}

/// Where a run stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum At {
    /// The wait for readiness comes next.
    Wait,
    /// The timers call is out.
    Timers,
    /// The calls of the bounded turn.
    Turn,
    /// The tick call is out.
    Tick,
}

/// One run of a [`WaitSet`], held by its caller between calls. It borrows nothing: the
/// caller may run each call's work, and come back, as it likes.
#[derive(Debug)]
pub struct RunLoop {
    budget: u32,
    deadline: Option<Instant>,
    ids: Vec<AttachmentId>,
    ticks: Vec<Option<(Duration, Instant)>>,
    state: TurnState,
    /// The `changes` of the `WaitSet` as of the registrations above.
    changes: u64,
    seen: u32,
    first_turn: bool,
    at: At,
    walk: TurnWalk,
}

/// The first tick of a periodic registration that a run began at `started`, or `None` for a
/// run with no clock (`started` is `None`): that run ticks each turn instead.
fn first_tick(
    registration: &Registration,
    started: Option<Instant>,
) -> Option<(Duration, Instant)> {
    match (registration.trigger, started) {
        (Trigger::Periodic(period), Some(started)) if !period.is_zero() => {
            started.checked_add(period).map(|next| (period, next))
        }
        _ => None,
    }
}

impl RunLoop {
    /// Follow the attaches and detaches since the last call: a registration that stayed keeps
    /// its state, and a new one starts as at the start of a run.
    fn sync(&mut self, set: &WaitSet) {
        let (started, old) = (set.session.pace().instant(), core::mem::take(&mut self.ids));
        let old_ticks = core::mem::take(&mut self.ticks);
        self.ids.extend(set.registrations.iter().map(|registration| registration.id));
        self.state.realign(&old, &self.ids, &mut self.walk);
        for (index, registration) in set.registrations.iter().enumerate() {
            let was = old.iter().position(|id| *id == registration.id);
            if was.is_none() && registration.trigger == Trigger::Wake {
                self.state.start_idle(index);
            }
            let tick = match was {
                Some(was) => old_ticks.get(was).copied().flatten(),
                None => first_tick(registration, started),
            };
            self.ticks.push(tick);
        }
        self.changes = set.changes;
    }

    /// Wait as the run needs and hand out the next call, or the end of the run.
    /// `next_deadline` answers as [`Dispatcher::next_deadline`] does, for the wait.
    pub fn next(
        &mut self,
        set: &WaitSet,
        next_deadline: impl FnOnce(hypha_time::Time) -> Option<hypha_time::Time>,
    ) -> Next {
        if self.changes != set.changes {
            self.sync(set);
        }
        if self.at == At::Turn {
            return Next::Call(
                match self.state.next_call(&mut self.walk, &self.ids, self.budget) {
                    Some(TurnCall::Interval { attachment, missed }) => {
                        Call::Interval { attachment, missed }
                    }
                    Some(TurnCall::Event(attachment)) => Call::Event(attachment),
                    None => {
                        self.at = At::Tick;
                        Call::Tick
                    }
                },
            );
        }
        if let Some(report) = self.wait(set, next_deadline) {
            return Next::End(report);
        }
        self.at = At::Timers;
        Next::Call(Call::Timers)
    }

    /// Take the dispatcher's answer to the call [`Self::next`] handed out last. `Some`
    /// ends the run with that report.
    pub fn answer(&mut self, answer: Answer) -> Option<RunReport> {
        match (self.at, answer) {
            (At::Timers, Answer::Progress(progression)) => {
                // Timers first, so a sample one publishes goes out this turn.
                self.at = At::Turn;
                self.walk = TurnWalk::default();
                terminal(progression, 0)
            }
            (At::Turn, Answer::Progress(progression)) => {
                let attachment = self.walk_interval();
                terminal(progression, attachment)
            }
            (At::Turn, Answer::Event(outcome)) => {
                self.state.event_answered(&mut self.walk, outcome)
            }
            (At::Tick, Answer::Progress(progression)) => {
                self.at = At::Wait;
                terminal(progression, 0)
            }
            // COVERAGE: each answer follows the call of its kind that `next` handed out; a
            // caller that answers out of turn ends the run with InvalidState.
            _ => Some(RunReport::runtime_failed(PortError::InvalidState, None)),
        }
    }

    /// The registration of the interval call just answered.
    fn walk_interval(&self) -> AttachmentId {
        self.walk.interval().unwrap_or(0)
    }

    /// The native wait of a run on host time: until the next deadline or periodic tick, the
    /// run's own deadline, or a ring. `Err` is the report of a run that ended.
    fn sleep(
        &self,
        set: &WaitSet,
        next_deadline: impl FnOnce(hypha_time::Time) -> Option<hypha_time::Time>,
        first: bool,
    ) -> Result<(), RunReport> {
        let pending = self.state.has_pending_work();
        let Some(mut slice) = next_wait_slice(self.deadline, pending, first) else {
            return Err(RunReport::deadline());
        };
        let pace = set.session.pace();
        if let Some(now) = pace.steady()
            && let Some(due) = next_deadline(now)
        {
            slice = Some(shorter(slice, time_until(due, now)));
        }
        // COVERAGE: `sleep` runs only under `Pace::Host`, where `instant` is always `Some`.
        if let Some(instant) = pace.instant() {
            for (_, next) in self.ticks.iter().flatten() {
                slice = Some(shorter(slice, next.saturating_duration_since(instant)));
            }
        }
        if slice != Some(Duration::ZERO) {
            set.session.count_native_wait();
            if let Err(cause) = set.doorbell.wait(self.seen, slice) {
                // COVERAGE: `FUTEX_WAIT` on the mapped word of this `WaitSet` fails only with
                // EFAULT or EINVAL, which no test can make the kernel return; the run ends
                // with a runtime failure that carries the error (Backend 34).
                return Err(RunReport::runtime_failed(cause, None));
            }
        }
        Ok(())
    }

    /// Wait for readiness, then mark what is ready and what ticked. `Some` ends the run.
    fn wait(
        &mut self,
        set: &WaitSet,
        next_deadline: impl FnOnce(hypha_time::Time) -> Option<hypha_time::Time>,
    ) -> Option<RunReport> {
        if set.stop.load(Ordering::SeqCst) {
            return Some(RunReport::requested());
        }
        let first = core::mem::take(&mut self.first_turn);
        let pace = set.session.pace();
        if pace == Pace::Manual {
            // No clock: a deadline is spent once the first turn ran, and nothing sleeps.
            if self.deadline.is_some() && !first {
                return Some(RunReport::deadline());
            }
        } else if let Err(report) = self.sleep(set, next_deadline, first) {
            return Some(report);
        }
        // SHM-W2: the word first, then the flags, so a send after the scan ends the next
        // wait at once.
        self.seen = set.doorbell.current();
        if set.stop.load(Ordering::SeqCst) {
            return Some(RunReport::requested());
        }
        for (index, registration) in set.registrations.iter().enumerate() {
            if matches!(registration.trigger, Trigger::Event | Trigger::Wake)
                && registration.listeners.iter().fold(false, |any, listener| listener.take() || any)
                && let Some(ready) = self.state.ready.get_mut(index)
            {
                *ready = true;
            }
        }
        let Some(instant) = pace.instant() else {
            // No clock: every periodic registration ticks once per turn.
            for (index, registration) in set.registrations.iter().enumerate() {
                if matches!(registration.trigger, Trigger::Periodic(period) if !period.is_zero()) {
                    self.state.add_ticks(index, 1);
                }
            }
            return None;
        };
        for (index, tick) in self.ticks.iter_mut().enumerate() {
            let Some((period, next)) = tick else { continue };
            if instant < *next {
                continue;
            }
            let late = instant.saturating_duration_since(*next).as_nanos();
            let missed = late.checked_div(period.as_nanos()).unwrap_or(0);
            let count = u64::try_from(missed).unwrap_or(u64::MAX).saturating_add(1);
            let step = period.saturating_mul(u32::try_from(count).unwrap_or(u32::MAX));
            *next = next.checked_add(step).unwrap_or(instant);
            self.state.add_ticks(index, count);
        }
        None
    }
}

impl Drop for WaitSet {
    fn drop(&mut self) {
        for registration in &self.registrations {
            for listener in &registration.listeners {
                listener.direct(0, Some(self.id));
            }
        }
    }
}

/// Stops a running `WaitSet` from another thread.
#[derive(Debug, Clone)]
pub struct StopHandle {
    stop: Arc<AtomicBool>,
    session: Arc<Session>,
    id: u64,
}

impl StopHandle {
    /// Ask the `WaitSet` to stop. Idempotent.
    ///
    /// # Errors
    /// [`PortError::Disconnected`] when the wake-up cannot be sent. The stop flag is still
    /// set, so the next wait slice observes it.
    pub fn request_stop(&self) -> Result<(), PortError> {
        self.stop.store(true, Ordering::SeqCst);
        match self.session.waker().wake(self.id) {
            crate::wake::Woken::Sent => Ok(()),
            crate::wake::Woken::Gone | crate::wake::Woken::Failed => Err(PortError::Disconnected),
        }
    }
}

/// The state of a bell: nothing rung, a ring no one took yet, or closed for good.
const IDLE: u8 = 0;
const RUNG: u8 = 1;
const CLOSED: u8 = 2;

/// A bell that wakes one `WaitSet` from any thread. A ring sets a flag and wakes the
/// `WaitSet`; rings before the flag is taken are one.
#[derive(Debug, Clone)]
pub struct Bell {
    state: Arc<AtomicU8>,
    session: Arc<Session>,
    id: u64,
}

impl Bell {
    /// A listener that finds this bell rung, to attach to the `WaitSet` that made it.
    #[must_use]
    pub fn listener(&self) -> Listener {
        Listener::bell(Arc::clone(&self.state))
    }

    /// Ring the bell: never blocks, and a ring before the last was taken adds nothing.
    ///
    /// # Errors
    /// [`PortError::Disconnected`] when the bell is closed or its `WaitSet` is gone, or the
    /// wake-up cannot be sent. A ring on a live bell stays set when the wake-up fails, so the
    /// next wait slice finds it.
    pub fn ring(&self) -> Result<(), PortError> {
        let open = |state: u8| (state != CLOSED).then_some(RUNG);
        self.state
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, open)
            .map_err(|_| PortError::Disconnected)?;
        match self.session.waker().wake(self.id) {
            crate::wake::Woken::Sent => Ok(()),
            crate::wake::Woken::Gone | crate::wake::Woken::Failed => Err(PortError::Disconnected),
        }
    }

    /// Take the ring: true when the bell was rung since the last take.
    #[must_use]
    pub fn take(&self) -> bool {
        self.state.compare_exchange(RUNG, IDLE, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }

    /// Close the bell: every later ring is refused. Idempotent.
    pub fn close(&self) {
        self.state.store(CLOSED, Ordering::Release);
    }
}
