//! Caller-owned execution: the application attaches work to a `WaitSet` and calls
//! [`WaitSet::run`] on a thread it owns. This module creates no thread
//! (`docs/architecture/shm-transport.md` §7).
//!
//! A `WaitSet` sleeps on the wait word of its bell (a futex), at most until the dispatcher's
//! deadline or the next periodic tick; with neither it waits for a ring: a sample, a stop
//! request, a process stop or a node's shutdown. After a wake it reads the word
//! first, then takes each attached entry's pending flag (SHM-W2), then dispatches; the next
//! wait is on the value it read, so a ring after that read ends the wait at once.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use core::time::Duration;
use std::sync::Arc;
use std::time::Instant;

use hypha_core::port::PortError;
use hypha_core::port::dispatch::{
    AttachmentId, RunReport, StopReason, TurnState, next_free_identifier, next_wait_slice,
    terminal, time_until,
};

pub use hypha_core::port::dispatch::{
    Dispatcher, EventOutcome, MAX_REGISTRATIONS, Progression, Trigger,
};

use crate::layout::subscriber_entry;
use crate::subscriber::EntryHandle;
use crate::transport::Session;
use crate::wake::{Doorbell, WatchMark};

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
    /// The graph event's mark of this `WaitSet`, for a registration that watches it.
    _graph_mark: Option<WatchMark>,
}

/// A caller-owned `WaitSet`. It owns its registrations and creates no thread.
#[derive(Debug)]
pub struct WaitSet {
    session: Arc<Session>,
    id: u64,
    doorbell: Arc<Doorbell>,
    registrations: Vec<Registration>,
    stop: Arc<AtomicBool>,
    /// The identifier handed out last.
    last_id: AttachmentId,
}

impl WaitSet {
    /// Create a `WaitSet` of `session`, with a bell of its own.
    ///
    /// # Errors
    /// [`PortError::Backend`] (32) when its bell cannot be created.
    pub(crate) fn new(session: Arc<Session>) -> Result<Self, PortError> {
        // The bell is bound under the registry lock, so a reclaim, which removes the bells
        // no process holds under it, never meets one that is still being bound.
        let (id, doorbell) = {
            let registry = crate::registry::Registry::lock(
                session.directory(),
                crate::registry::Access::Write,
            )?;
            let id = registry.next_id()?;
            (id, Arc::new(Doorbell::bind(session.directory(), id)?))
        };
        Ok(Self {
            session,
            id,
            doorbell,
            registrations: Vec::with_capacity(MAX_REGISTRATIONS),
            stop: Arc::new(AtomicBool::new(false)),
            last_id: 0,
        })
    }

    /// A handle that stops this `WaitSet` from another thread.
    #[must_use]
    pub fn stop_handle(&self) -> StopHandle {
        StopHandle { stop: Arc::clone(&self.stop), session: Arc::clone(&self.session), id: self.id }
    }

    /// Attach `listeners` under `trigger`: an event on any of them makes the registration
    /// ready.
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
        let registrations = &self.registrations;
        let in_use =
            |candidate: AttachmentId| registrations.iter().any(|held| held.id == candidate);
        let id = next_free_identifier(self.last_id, registrations.len(), in_use)
            .ok_or(PortError::ResourceLimit)?;
        let graph_mark = if listeners.iter().any(Listener::is_graph) {
            Some(self.session.watch_graph(self.id)?)
        } else {
            None
        };
        for listener in &listeners {
            listener.direct(self.id, None);
        }
        self.last_id = id;
        self.registrations.push(Registration { id, trigger, listeners, _graph_mark: graph_mark });
        Ok(id)
    }

    /// Remove a registration. Only permitted while the `WaitSet` is stopped.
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

    /// Run for at most `limit`, then stop as if the application had asked.
    #[must_use]
    pub fn run_for(
        &mut self,
        budget: u32,
        limit: Duration,
        dispatcher: &mut impl Dispatcher,
    ) -> RunReport {
        self.run_bounded(budget, Instant::now().checked_add(limit), dispatcher)
    }

    fn run_bounded(
        &mut self,
        budget: u32,
        deadline: Option<Instant>,
        dispatcher: &mut impl Dispatcher,
    ) -> RunReport {
        // Cleared when this run returns, never at entry: clearing here would lose a stop
        // that arrived while the run was starting.
        let mut report = self.run_inner(budget, deadline, dispatcher);
        if self.stop.swap(false, Ordering::SeqCst) && report.reason == StopReason::Deadline {
            // COVERAGE: a stop request must land between the loop's stop check and its
            // deadline check, a few instructions apart, from another thread; a test cannot
            // place it, and the run then reports the stop, not the deadline.
            report = RunReport::requested();
        }
        report
    }

    fn run_inner(
        &self,
        budget: u32,
        deadline: Option<Instant>,
        dispatcher: &mut impl Dispatcher,
    ) -> RunReport {
        let ids: Vec<AttachmentId> =
            self.registrations.iter().map(|registration| registration.id).collect();
        let started = Instant::now();
        let mut ticks: Vec<Option<(Duration, Instant)>> = self
            .registrations
            .iter()
            .map(|registration| match registration.trigger {
                Trigger::Periodic(period) if !period.is_zero() => {
                    started.checked_add(period).map(|next| (period, next))
                }
                _ => None,
            })
            .collect();
        let mut state = TurnState::new(self.registrations.len());
        for (index, registration) in self.registrations.iter().enumerate() {
            if registration.trigger == Trigger::Wake {
                state.start_idle(index);
            }
        }
        // The word as of the last scan: a ring after it ends the next wait at once.
        let mut seen = self.doorbell.current();
        // An event that came before the run attached its wake-ups is found on the first turn.
        for (index, registration) in self.registrations.iter().enumerate() {
            if registration.trigger == Trigger::Event
                && let Some(ready) = state.ready.get_mut(index)
            {
                *ready = true;
            }
        }
        let mut first_turn = true;
        loop {
            if self.stop.load(Ordering::SeqCst) {
                return RunReport::requested();
            }
            let first = core::mem::take(&mut first_turn);
            let Some(mut slice) = next_wait_slice(deadline, state.has_pending_work(), first) else {
                return RunReport::deadline();
            };
            let now = hypha_time::steady_now();
            if let Some(due) = dispatcher.next_deadline(now) {
                slice = Some(shorter(slice, time_until(due, now)));
            }
            let instant = Instant::now();
            for (_, next) in ticks.iter().flatten() {
                slice = Some(shorter(slice, next.saturating_duration_since(instant)));
            }
            if slice != Some(Duration::ZERO)
                && let Err(cause) = self.doorbell.wait(seen, slice)
            {
                // COVERAGE: `FUTEX_WAIT` on the mapped word of this `WaitSet` fails only with
                // EFAULT or EINVAL, which no test can make the kernel return; the run ends
                // with a runtime failure that carries the error (Backend 34).
                return RunReport::runtime_failed(cause, None);
            }
            // SHM-W2: the word first, then the flags, so a send after the scan ends the next
            // wait at once.
            seen = self.doorbell.current();
            if self.stop.load(Ordering::SeqCst) {
                return RunReport::requested();
            }
            for (index, registration) in self.registrations.iter().enumerate() {
                if registration.listeners.iter().fold(false, |any, listener| listener.take() || any)
                    && let Some(ready) = state.ready.get_mut(index)
                {
                    *ready = true;
                }
            }
            let instant = Instant::now();
            for (index, tick) in ticks.iter_mut().enumerate() {
                let Some((period, next)) = tick else { continue };
                if instant < *next {
                    continue;
                }
                let late = instant.saturating_duration_since(*next).as_nanos();
                let missed = late.checked_div(period.as_nanos()).unwrap_or(0);
                let count = u64::try_from(missed).unwrap_or(u64::MAX).saturating_add(1);
                let step = period.saturating_mul(u32::try_from(count).unwrap_or(u32::MAX));
                *next = next.checked_add(step).unwrap_or(instant);
                state.add_ticks(index, count);
            }
            // Timers first, so a sample one publishes goes out this turn.
            if let Some(report) = terminal(dispatcher.on_timers(), 0) {
                return report;
            }
            if let Some(report) = state.dispatch_turn(&ids, budget, dispatcher) {
                return report;
            }
            if let Some(report) = terminal(dispatcher.on_tick(), 0) {
                return report;
            }
        }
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
