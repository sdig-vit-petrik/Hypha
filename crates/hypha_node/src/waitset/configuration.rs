//! `WaitSet` construction and the C ABI call that hands out a node's `WaitSet`.

use super::{
    Arc, DispatchLimits, Error, HyphaNode, HyphaWaitSet, Registration, Target, Trigger,
    WaitSetShared,
};
use std::cell::RefCell;

/// A new `WaitSet` on `node`, which co-owns the node.
fn build(node: Arc<HyphaNode>) -> Result<Box<HyphaWaitSet>, Error> {
    let session: &HyphaNode = &node;
    let native = session.transport.waitset(&control_service_name(session)).map_err(Error::from)?;
    let shared = Arc::new(WaitSetShared::new(native.stop_handle()));
    Ok(Box::new(HyphaWaitSet {
        node,
        native: RefCell::new(native),
        shared,
        registrations: RefCell::new(Vec::new()),
        cycles: RefCell::new(Vec::new()),
        next_cycle: std::cell::Cell::new(1),
        limits: DispatchLimits::default(),
        open_run: RefCell::new(None),
        input_sources: RefCell::new(Vec::new()),
        id: super::WaitSetId::next(),
    }))
}

/// Where a node keeps its default `WaitSet`.
pub(crate) enum WaitSetSlot {
    /// Not created yet.
    Absent,
    /// Created, and owned here.
    Held(Box<HyphaWaitSet>),
    /// Lent to a Rust owner, a [`WaitSetLease`], which brings it back.
    Lent,
    /// The node was destroyed: a lease that comes back releases its `WaitSet`.
    Closed,
}

impl WaitSetSlot {
    /// Close the slot for a node that is destroyed, and hand out what it held.
    pub(crate) fn close(&mut self) -> Option<Box<HyphaWaitSet>> {
        match std::mem::replace(self, Self::Closed) {
            Self::Held(set) => Some(set),
            Self::Absent | Self::Lent | Self::Closed => None,
        }
    }

    /// Created with the node's housekeeping on first use. `InvalidState` while it is lent
    /// or after the node was destroyed.
    fn held_or_built(&mut self, node: &Arc<HyphaNode>) -> Result<&HyphaWaitSet, Error> {
        if matches!(self, Self::Absent) {
            let waitset = build(Arc::clone(node))?;
            // Attached once, here, so a repeated run never duplicates it.
            attach_housekeeping(&waitset)?;
            *self = Self::Held(waitset);
        }
        match self {
            Self::Held(set) => Ok(set),
            Self::Lent | Self::Closed => Err(Error::InvalidState),
            // COVERAGE: the slot was built just above when it was Absent, so it holds its
            // WaitSet here; an absent slot would be refused with Backend.
            Self::Absent => Err(Error::Backend),
        }
    }
}

/// Run `read` on the default `WaitSet` of `node`, created on first use. The node owns
/// it, and `node_destroy` releases it.
///
/// # Errors
/// The error of its creation, or `InvalidState` while a [`WaitSetLease`] holds it.
pub fn with_default_waitset<R>(
    node: &Arc<HyphaNode>,
    read: impl FnOnce(&HyphaWaitSet) -> R,
) -> Result<R, Error> {
    let mut slot = crate::locked(&node.default_waitset);
    let set = slot.held_or_built(node)?;
    Ok(read(set))
}

/// The default `WaitSet` of a node, lent to one Rust owner until it drops the lease.
/// What is attached to it stays.
pub struct WaitSetLease<'node> {
    node: &'node HyphaNode,
    set: Option<Box<HyphaWaitSet>>,
}

impl WaitSetLease<'_> {
    /// The lent `WaitSet`.
    ///
    /// # Errors
    /// `InvalidState` once the lease gave it back.
    pub fn waitset(&self) -> Result<&HyphaWaitSet, Error> {
        self.set.as_deref().ok_or(Error::InvalidState)
    }
}

impl Drop for WaitSetLease<'_> {
    fn drop(&mut self) {
        let Some(set) = self.set.take() else {
            // COVERAGE: the lease drops once and nothing else takes its WaitSet; a lease with
            // none would release nothing.
            return;
        };
        let mut slot = crate::locked(&self.node.default_waitset);
        let returned = matches!(*slot, WaitSetSlot::Lent);
        if returned {
            *slot = WaitSetSlot::Held(set);
            return;
        }
        drop(slot);
        drop(set);
    }
}

/// How many turns the `WaitSets` of `node` have run to their tick. A test counts wake-ups with
/// it: a turn is one wake of a run, whatever woke it.
#[must_use]
pub fn waitset_turns(node: &HyphaNode) -> u64 {
    node.turns.load(std::sync::atomic::Ordering::Relaxed)
}

/// How many native waits the `WaitSets` of `node` entered. A `WaitSet` of a node whose host
/// clock does not sleep ([`crate::timeline::HostClock::sleeps`]) enters none.
#[must_use]
pub fn waitset_native_waits(node: &HyphaNode) -> u64 {
    node.transport.native_waits()
}

/// The earliest time, in nanoseconds of the clock the timers of `set` read, at which a
/// registration of `set` next steps with no sample: the next deadline of a timer, a timer
/// cycle or a fallback of a triggered cycle. `None` when none has one. A caller that
/// advances a virtual clock moves it to this time.
///
/// # Errors
/// `InvalidState` inside a call of the run of `set`.
pub fn waitset_next_wake(set: &HyphaWaitSet) -> Result<Option<i64>, Error> {
    let registrations = set.registrations.try_borrow().map_err(|_| Error::InvalidState)?;
    Ok(registrations
        .iter()
        .filter_map(|registration| registration.target.wake()?.next_wake())
        .min())
}

/// Lend the default `WaitSet` of `node`, created on first use, to the caller until the
/// lease drops. One lease at a time.
///
/// # Errors
/// The error of its creation, or `InvalidState` while another lease holds it.
pub fn node_default_waitset(node: &Arc<HyphaNode>) -> Result<WaitSetLease<'_>, Error> {
    let mut slot = crate::locked(&node.default_waitset);
    slot.held_or_built(node)?;
    match std::mem::replace(&mut *slot, WaitSetSlot::Lent) {
        WaitSetSlot::Held(set) => Ok(WaitSetLease { node, set: Some(set) }),
        // COVERAGE: `held_or_built` returns Ok only for a slot that holds its WaitSet, so the
        // replaced slot is always Held; any other would be put back and refused.
        other => {
            *slot = other;
            Err(Error::InvalidState)
        }
    }
}

/// The period of the transport's housekeeping while a `WaitSet` runs: the admission tries
/// and the shrink of its publishers are due on whole seconds of steady time.
const HOUSEKEEPING_PERIOD: std::time::Duration = std::time::Duration::from_secs(1);

/// Attach this node's own housekeeping to its default `WaitSet`.
///
/// Latched replay progresses only while a `WaitSet` runs.
fn attach_housekeeping(waitset: &HyphaWaitSet) -> Result<(), Error> {
    // A subscriber created before this listener exists fired its graph event
    // with no listener to hear it. One replay now covers those joins.
    let transport = &waitset.node().transport;
    let graph = transport.graph_listener().map_err(Error::from)?;
    attach_framework(waitset, vec![graph], Trigger::Event, Target::LatchReplay)?;
    // The same each second with no event: a publisher that sends nothing still admits a
    // subscriber whose refused growth is due again, and releases what one that left held.
    attach_framework(
        waitset,
        Vec::new(),
        Trigger::Periodic(HOUSEKEEPING_PERIOD),
        Target::LatchReplay,
    )?;
    transport.replay_latched();

    waitset.node().timeline.attach(waitset)
}

/// Attach the listener of one framework input of the node's timeline, so that its samples
/// wake this `WaitSet`.
pub(crate) fn attach_framework_input(
    waitset: &HyphaWaitSet,
    subscriber_mutex: &std::sync::Mutex<Box<crate::subscriber::HyphaSubscriber>>,
) -> Result<(), Error> {
    let subscriber = crate::locked(subscriber_mutex);
    let listeners = subscriber.port.open_listeners().map_err(Error::from)?;
    if listeners.is_empty() {
        // COVERAGE: a framework input subscribes to a literal topic, which has a listener per
        // stream; only a wildcard has none, and the input is then refused with InvalidState.
        return Err(Error::InvalidState);
    }
    attach_framework(waitset, listeners, Trigger::Event, Target::WakeOnly)
}

/// Attach one framework registration with no caller context.
fn attach_framework(
    waitset: &HyphaWaitSet,
    listeners: Vec<crate::backend::Listener>,
    trigger: Trigger,
    target: Target,
) -> Result<(), Error> {
    let mut registrations =
        waitset.registrations.try_borrow_mut().map_err(|_| Error::InvalidState)?;
    let id = waitset.native_attach(listeners, trigger)?;
    registrations.push(Registration::new(id, target));
    Ok(())
}

/// A process-local control service name that no two `WaitSet`s share.
fn control_service_name(node: &HyphaNode) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let ordinal = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = node.host_clock().try_wall().map_or(0, hypha_time::Time::nanos);
    format!("hypha/hk/waitset_ctl/{}_{nanos}_{ordinal}", std::process::id())
}

#[cfg(test)]
mod tests {
    /// The housekeeping of a `WaitSet` at the host's pace runs each second of steady time:
    /// the retries (1, 2, 4 ... 32 s), the release after 10 s and the probe every 5 s are
    /// counted in whole seconds. At the manual pace it runs each turn (`runtime`
    /// `waitset_runs::an_idle_publisher_admits_a_join_and_releases_its_unit_with_its_waitset_running`).
    #[test]
    fn the_housekeeping_runs_each_second_at_the_host_pace() {
        assert_eq!(super::HOUSEKEEPING_PERIOD, std::time::Duration::from_secs(1));
    }
}
