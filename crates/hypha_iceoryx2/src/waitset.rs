//! Caller-owned execution: the application attaches work to a configuration and
//! calls [`Iox2WaitSet::run`] on a thread it owns. This module creates no thread.
//!
//! Only a listener is attachable, and a guard borrows its listener for the whole
//! run, so listeners live apart from the endpoints the dispatcher mutates.

mod deadline;
mod run;

use core::sync::atomic::{AtomicBool, Ordering};
use core::time::Duration;
use std::sync::Arc;

use iceoryx2::port::listener::Listener;
use iceoryx2::port::notifier::Notifier;

use hypha_core::port::PortError;
use hypha_core::port::dispatch::{AttachmentId, RunReport, next_free_identifier};

use crate::transport::Ipc;

/// The listener of one subscriber's event service, as `Iox2WaitSet::attach` takes it.
pub type Iox2Listener = Listener<Ipc>;

pub use hypha_core::port::dispatch::{
    Dispatcher, EventOutcome, MAX_REGISTRATIONS, Progression, Trigger,
};

/// One registration. The `WaitSet` holds the listener; the dispatcher the endpoint.
struct Registration {
    id: AttachmentId,
    trigger: Trigger,
}

struct Control {
    listener: Listener<Ipc>,
    notifier: Arc<Notifier<Ipc>>,
}

/// A caller-owned `WaitSet`. It owns its registrations and creates no thread.
pub struct Iox2WaitSet {
    /// Index-aligned with `registrations`. A guard borrows an entry here for
    /// the whole run, so nothing in this collection may be mutated during one.
    listeners: Vec<Vec<Listener<Ipc>>>,
    registrations: Vec<Registration>,
    control: Control,
    /// Ends a run's wait at the dispatcher's timed deadline.
    timer: deadline::DeadlineTimer,
    stop: Arc<AtomicBool>,
    /// The identifier handed out last.
    last_id: AttachmentId,
}

impl Iox2WaitSet {
    /// Create a `WaitSet` on `node`. The node lock is not held while the
    /// control service is opened.
    ///
    /// # Errors
    /// Returns [`PortError`] when the control event service cannot be opened, or
    /// [`PortError::Backend`] when the deadline timer cannot be created.
    pub(crate) fn new(
        node: &crate::transport::SharedNode,
        control_service: &str,
    ) -> Result<Self, PortError> {
        let limits = Some(crate::notification::EventLimits::CONTROL);
        let listener = crate::notification::create_listener(node, control_service, limits)?;
        let notifier = crate::notification::create_notifier(node, control_service, limits)?;
        Ok(Self {
            listeners: Vec::with_capacity(MAX_REGISTRATIONS),
            registrations: Vec::with_capacity(MAX_REGISTRATIONS),
            control: Control { listener, notifier: Arc::new(notifier) },
            timer: deadline::DeadlineTimer::new()?,
            stop: Arc::new(AtomicBool::new(false)),
            last_id: 0,
        })
    }

    /// A handle that stops this `WaitSet` from another thread.
    #[must_use]
    pub fn stop_handle(&self) -> StopHandle {
        StopHandle { stop: Arc::clone(&self.stop), notifier: Arc::clone(&self.control.notifier) }
    }

    /// The next free id, at most `LAST_NATIVE_IDENTIFIER`: the ids above it name the
    /// registrations a dispatcher holds alone, which this set never sees.
    fn claim_id(&mut self) -> Result<AttachmentId, PortError> {
        let registrations = &self.registrations;
        let in_use =
            |candidate: AttachmentId| registrations.iter().any(|held| held.id == candidate);
        let id = next_free_identifier(self.last_id, registrations.len(), in_use)
            .ok_or(PortError::ResourceLimit)?;
        self.last_id = id;
        Ok(id)
    }

    /// Attach `listeners` under `trigger`: an event on any of them makes the registration
    /// ready. A trigger that needs a listener refuses none rather than poll.
    ///
    /// # Errors
    /// Returns [`PortError::ResourceLimit`] when the registration limit is
    /// reached, or [`PortError::InvalidTopic`] when the trigger needs a
    /// listener that was not supplied.
    pub fn attach(
        &mut self,
        listeners: Vec<Listener<Ipc>>,
        trigger: Trigger,
    ) -> Result<AttachmentId, PortError> {
        if self.registrations.len() >= MAX_REGISTRATIONS {
            return Err(PortError::ResourceLimit);
        }
        if matches!(trigger, Trigger::Event | Trigger::Wake) && listeners.is_empty() {
            return Err(PortError::InvalidTopic);
        }
        let id = self.claim_id()?;
        self.listeners.push(listeners);
        self.registrations.push(Registration { id, trigger });
        Ok(id)
    }

    /// Remove a registration. Only permitted while the `WaitSet` is stopped.
    ///
    /// # Errors
    /// Returns [`PortError::InvalidTopic`] when no registration has this id.
    pub fn detach(&mut self, attachment: AttachmentId) -> Result<(), PortError> {
        let index = self
            .registrations
            .iter()
            .position(|registration| registration.id == attachment)
            .ok_or(PortError::InvalidTopic)?;
        self.registrations.remove(index);
        self.listeners.remove(index);
        Ok(())
    }

    /// Run on the calling thread until a stop or a failure.
    ///
    /// Every native attachment is created before the first callback; a setup failure
    /// runs no callback. `budget` bounds the turns before native readiness is checked again.
    #[must_use]
    pub fn run(&mut self, budget: u32, dispatcher: &mut impl Dispatcher) -> RunReport {
        self.run_bounded(budget, None, dispatcher)
    }

    /// Run for at most `limit`, then stop as if the application had asked.
    /// One blocking run with a deadline: the native `WaitSet` stays on one run stack.
    #[must_use]
    pub fn run_for(
        &mut self,
        budget: u32,
        limit: Duration,
        dispatcher: &mut impl Dispatcher,
    ) -> RunReport {
        let deadline = std::time::Instant::now().checked_add(limit);
        self.run_bounded(budget, deadline, dispatcher)
    }
}

/// Stops a running `WaitSet` from another thread.
#[derive(Clone)]
pub struct StopHandle {
    stop: Arc<AtomicBool>,
    notifier: Arc<Notifier<Ipc>>,
}

impl StopHandle {
    /// Ask the `WaitSet` to stop. Idempotent.
    ///
    /// # Errors
    /// Returns [`PortError::Disconnected`] when the wake-up cannot be sent. The
    /// stop flag is still set, so the next wait slice observes it.
    pub fn request_stop(&self) -> Result<(), PortError> {
        self.stop.store(true, Ordering::SeqCst);
        self.notifier.notify().map(|_| ()).map_err(|_| PortError::Disconnected)
    }
}
