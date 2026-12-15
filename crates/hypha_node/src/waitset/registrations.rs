//! `WaitSet` registrations: the typed attaches, and the shared admission check.
//!
//! A registration may join or leave between two calls of a run, also while the caller holds
//! an item; the run follows it at its next `next`.

use super::{
    Arc, Duration, Error, HyphaAttachmentId, HyphaSubscriber, HyphaWaitSet, Registration, Target,
    Trigger,
};
use crate::cycle::{Cycle, CycleId};
use crate::timeline::CycleClock;
use hypha_cycle::trigger_schedule::TriggerSchedule;
use hypha_time::Cadence;

/// How often a wildcard subscription, which has no event service, is read.
const WILDCARD_POLL_PERIOD: Duration = Duration::from_millis(1);

/// A registration, decoded and checked.
pub(crate) enum Request {
    Subscription {
        subscriber: Arc<HyphaSubscriber>,
    },
    /// A timer whose periods the caller works on, or, for a cycle timer, steps `cycle`.
    Timer {
        period: Duration,
        framework_period: hypha_time::Duration,
        cycle: Option<CycleId>,
    },
    /// The periodic wake of a triggered cycle, whose trigger ports fall silent after
    /// `silences_nanos`, in port order, and whose bell, if it has one, after the second
    /// of its pair.
    Triggered {
        cycle: CycleId,
        silences_nanos: Vec<i64>,
        /// The trigger ports that step on their newest due sample only.
        newest: hypha_cycle::TriggerPorts,
        bell: Option<(crate::backend::Bell, i64)>,
    },
    /// A timer cycle whose `clock` the caller made, woken by `wake`: a cycle that drives
    /// `/clock`.
    Cycle {
        cycle: CycleId,
        clock: Box<dyn CycleClock>,
        wake: Trigger,
    },
    /// The listener on one trigger topic of a triggered cycle.
    TriggerWake {
        listener: Box<crate::backend::Listener>,
    },
    /// The listeners of subscribers that another reader drains: a sample on any of them ends
    /// the run.
    DataWake {
        listeners: Vec<crate::backend::Listener>,
    },
}

impl Request {
    /// A timer of `period_nanos`, `InvalidArgument` unless it is positive and fits the
    /// framework clock.
    fn timer(period_nanos: u64, cycle: Option<CycleId>) -> Result<Self, Error> {
        Ok(Self::Timer {
            period: Duration::from_nanos(period_nanos),
            framework_period: framework_period(period_nanos)?,
            cycle,
        })
    }
}

/// A period as a framework-time duration, which holds an i64 count.
fn framework_period(period_nanos: u64) -> Result<hypha_time::Duration, Error> {
    let framework_nanos = i64::try_from(period_nanos)
        .ok()
        .filter(|nanos| *nanos > 0)
        .ok_or(Error::InvalidArgument)?;
    Ok(hypha_time::Duration::from_nanos(framework_nanos))
}

/// Attach a decoded request to `set` and record it.
///
/// The one attach path, so every registration passes the same admission check
/// before any native attach.
pub(crate) fn attach(set: &HyphaWaitSet, request: Request) -> Result<HyphaAttachmentId, Error> {
    // Held across the native attach, so an accepted registration is always recorded.
    let mut registrations = set.registrations.try_borrow_mut().map_err(|_| Error::InvalidState)?;
    if registrations.len() >= registration_limit(set) {
        return Err(Error::ResourceLimit);
    }
    let (id, target) = register(set, request)?;
    registrations.push(Registration::new(id, target));
    Ok(id)
}

/// The clock of a plain timer: framework time for a timer on simulated time, which is
/// the event's time inside a replayed callback, else the host's monotonic scheduling clock.
fn clock_now(sim_time: bool) -> hypha_time::Time {
    if sim_time { hypha_time::framework_now() } else { hypha_time::scheduling_now() }
}

fn registration_limit(set: &HyphaWaitSet) -> usize {
    usize::try_from(set.limits.max_registrations()).unwrap_or(usize::MAX)
}

/// Attach `subscriber` to the `WaitSet`: each sample it takes comes out of the run as a work
/// item. The registration shares the subscriber until the detach or the destruction of the
/// `WaitSet`.
///
/// # Errors
/// `InvalidState` for a subscriber another registration dispatches,
/// `InvalidOperation` for one an owning receive claimed, `ResourceLimit` at the
/// registration limit, and the transport's error otherwise.
pub fn waitset_attach_subscription(
    set: &HyphaWaitSet,
    subscriber: Arc<HyphaSubscriber>,
) -> Result<HyphaAttachmentId, Error> {
    attach(set, Request::Subscription { subscriber })
}

/// Attach a timer on framework time: each due period comes out of the run as a work item
/// with the periods missed since the previous one (0 on time; not a running total). Simulated
/// time earlier than the timer has seen fires nothing and ends the run with `ClockRewound`,
/// canceled or not. Its first period comes one period after the attach.
///
/// # Errors
/// `InvalidArgument` for a period that is zero or longer than the largest framework duration,
/// `ResourceLimit` at the registration limit, and the transport's error otherwise.
pub fn waitset_attach_timer(
    set: &HyphaWaitSet,
    period: Duration,
) -> Result<HyphaAttachmentId, Error> {
    let period_nanos = u64::try_from(period.as_nanos()).map_err(|_| Error::InvalidArgument)?;
    attach(set, Request::timer(period_nanos, None)?)
}

/// Attach the listeners of `subscribers` as one registration that ends a run when a sample
/// reaches any of them, and takes none: the caller reads the subscribers itself, so a tool
/// that follows streams blocks on the `WaitSet` instead of polling them. The subscribers are
/// not claimed for dispatch, and the registration does not keep them alive. A sample that
/// came since the last run ends the next run at its first turn, and one that comes during a
/// run ends it.
///
/// # Errors
/// `InvalidArgument` for a subscriber of a wildcard pattern (it has no listener),
/// `ResourceLimit` at the registration limit, and the transport's error otherwise.
pub fn waitset_attach_data_wake(
    set: &HyphaWaitSet,
    subscribers: &[&HyphaSubscriber],
) -> Result<HyphaAttachmentId, Error> {
    let mut listeners = Vec::new();
    for subscriber in subscribers {
        let opened = subscriber.port.open_listeners().map_err(Error::from)?;
        // A wildcard subscriber has no listener, so no sample of it could wake the run.
        if opened.is_empty() {
            return Err(Error::InvalidArgument);
        }
        listeners.extend(opened);
    }
    attach(set, Request::DataWake { listeners })
}

fn register(set: &HyphaWaitSet, request: Request) -> Result<(HyphaAttachmentId, Target), Error> {
    match request {
        Request::Subscription { subscriber } => {
            let previous = subscriber.attach_for_dispatch()?;
            // A wildcard pattern has no event service, so it is read on the poll period; a
            // topic has one per stream, and a sample on any of them wakes the run.
            let attached =
                subscriber.port.open_listeners().map_err(Error::from).and_then(|listeners| {
                    let trigger = if listeners.is_empty() {
                        Trigger::Periodic(WILDCARD_POLL_PERIOD)
                    } else {
                        Trigger::Event
                    };
                    set.native_attach(listeners, trigger)
                });
            match attached {
                Ok(id) => Ok((id, Target::Subscription { subscriber })),
                // COVERAGE: the native attach fails only at the backend's registration limit,
                // which the check before it keeps, or on a faulty transport; the subscriber
                // is then released and the status returned.
                Err(status) => {
                    subscriber.undo_attach(previous);
                    Err(status)
                }
            }
        }
        Request::Timer { period, framework_period, cycle } => {
            let node_clock = set.node().uses_sim_time();
            let sim_time = set.node().on_sim_time();
            let wake = timer_wake(period, node_clock, sim_time);
            // A cycle on simulated time keeps its deadlines on the epoch grid.
            let cadence = match (cycle.is_some() && sim_time, hypha_time::sim_time_has_value()) {
                (true, true) => Cadence::on_grid(framework_period, hypha_time::now()),
                (true, false) => Cadence::awaiting_grid(framework_period),
                (false, _) => Cadence::new(framework_period, clock_now(sim_time)),
            };
            // A plain timer made before the first clock value starts on that value, not on
            // the placeholder zero. One made during a run is anchored now, not at the
            // run's next turn, which would delay its first period.
            let run_anchored = if sim_time {
                cycle.is_some() || hypha_time::sim_time_has_value()
            } else {
                set.is_running()
            };
            // The kind is fixed here (#282): a cycle runs at its rate, on the epoch grid when
            // it is attached on simulated time, which the node's timeline source steps.
            let target = match cycle {
                None => Err(cadence),
                Some(cycle) => {
                    let clock: Box<dyn CycleClock> = if cadence.is_grid() {
                        set.node().source.grid_clock(cadence)?
                    } else {
                        Box::new(super::cycle_clock::HostRate::new(cadence, run_anchored))
                    };
                    Ok(Target::Cycle { cycle, clock })
                }
            };
            let id = set.native_attach(Vec::new(), wake)?;
            let target = target.unwrap_or_else(|cadence| Target::Timer { cadence, run_anchored });
            Ok((id, target))
        }
        Request::Triggered { cycle, silences_nanos, newest, bell } => {
            let schedule = match &bell {
                Some((_, silence)) => TriggerSchedule::with_bell(&silences_nanos, *silence),
                None => TriggerSchedule::new(&silences_nanos),
            };
            let schedule = schedule.ok_or(Error::InvalidArgument)?.newest_only(newest);
            let wake = triggered_wake(set);
            let id = set.native_attach(Vec::new(), wake)?;
            let bell = bell.map(|(bell, _)| bell);
            let state = super::triggered::TriggeredCycle::new(cycle, schedule, bell);
            Ok((id, Target::Triggered(state)))
        }
        Request::Cycle { cycle, clock, wake } => {
            let id = set.native_attach(Vec::new(), wake)?;
            Ok((id, Target::Cycle { cycle, clock }))
        }
        Request::TriggerWake { listener } => {
            let id = set.native_attach(vec![*listener], Trigger::Event)?;
            Ok((id, Target::WakeOnly))
        }
        Request::DataWake { listeners } => {
            let id = set.native_attach(listeners, Trigger::Wake)?;
            Ok((id, Target::DataWake))
        }
    }
}

/// The wake of a framework timer.
///
/// Host time has no wake period of its own, and a node on its own simulated clock is
/// woken by its `/clock` listener; a clock driven from outside is polled at 1 ms.
fn timer_wake(period: Duration, node_clock: bool, sim_time: bool) -> Trigger {
    if !sim_time || node_clock {
        return Trigger::Timed;
    }
    Trigger::Periodic(period.min(Duration::from_millis(1)))
}

/// The wake of a triggered cycle. On host time the listener of each trigger topic wakes
/// it, and its deadline serves the fallbacks.
fn triggered_wake(set: &HyphaWaitSet) -> Trigger {
    // A node on its own simulated clock is woken by its `/clock` listener.
    if set.node().uses_sim_time() {
        return Trigger::Timed;
    }
    if hypha_time::is_sim_time() {
        return Trigger::Periodic(Duration::from_millis(1));
    }
    Trigger::Timed
}

/// Attach a committed triggered cycle: its periodic wake, the listener of each trigger
/// topic and the listener of its bell. Returns the wake and the listener registrations. On
/// failure nothing stays attached.
pub(crate) fn attach_triggered_cycle(
    set: &HyphaWaitSet,
    cycle: &Cycle,
    silences_nanos: Vec<i64>,
    newest: hypha_cycle::TriggerPorts,
    listeners: Vec<Vec<crate::backend::Listener>>,
    bell: Option<(crate::backend::Bell, i64)>,
) -> Result<(HyphaAttachmentId, Vec<HyphaAttachmentId>), Error> {
    let bell_listener = bell.as_ref().map(|(bell, _)| bell.listener());
    let request = Request::Triggered { cycle: cycle.id, silences_nanos, newest, bell };
    let wake = attach(set, request)?;
    let mut attached = Vec::with_capacity(listeners.len());
    for listener in listeners.into_iter().flatten().chain(bell_listener) {
        match attach(set, Request::TriggerWake { listener: Box::new(listener) }) {
            Ok(id) => attached.push(id),
            // COVERAGE: each listener attach fails only at the registration limit or on a
            // faulty transport; the wake and the listeners attached so far are then
            // detached and the error returned.
            Err(error) => {
                for id in attached.into_iter().chain([wake]) {
                    let _ = waitset_detach(set, id);
                }
                return Err(error);
            }
        }
    }
    Ok((wake, attached))
}

/// Attach the uncommitted cycle `cycle` of `set` as the driver of `/clock` that `setup`
/// describes, with the clock the node's timeline source gives it.
///
/// # Errors
/// The status of the source, which refuses a driver without simulated time, or of the
/// attach.
pub(crate) fn attach_driver_cycle(
    set: &HyphaWaitSet,
    cycle: &Cycle,
    setup: &crate::cycle::DriverSetup,
) -> Result<HyphaAttachmentId, Error> {
    let (clock, wake) = set.node().source.driver_clock(set, cycle, setup)?;
    attach(set, Request::Cycle { cycle: cycle.id, clock, wake: Trigger::Periodic(wake) })
}

/// Attach the framework-time timer of `cycle`, a cycle of `set`. The cycle is its owner.
pub(crate) fn attach_cycle_timer(
    set: &HyphaWaitSet,
    cycle: &Cycle,
) -> Result<HyphaAttachmentId, Error> {
    let period_nanos = u64::try_from(cycle.period_nanos()).unwrap_or(0);
    let request = Request::timer(period_nanos, Some(cycle.id))?;
    attach(set, request)
}

/// Remove the registration `attachment` of `set` and release what it owns. An open run no
/// longer hands out its items; an item it has out stays valid until it is done.
///
/// # Errors
/// `InvalidArgument` for an unknown registration; `InvalidState` inside a call of the run.
pub fn waitset_detach(set: &HyphaWaitSet, attachment: HyphaAttachmentId) -> Result<(), Error> {
    // The registration leaves the registry, and the borrows end, before it drops: a drop
    // that reaches this `WaitSet` again finds it consistent.
    let registration = {
        let (Ok(mut registrations), Ok(mut native)) =
            (set.registrations.try_borrow_mut(), set.native.try_borrow_mut())
        else {
            // COVERAGE: no one holds the registry between two calls; a held borrow would
            // refuse the detach with InvalidState.
            return Err(Error::InvalidState);
        };
        let Some(index) =
            registrations.iter().position(|registration| registration.id == attachment)
        else {
            return Err(Error::InvalidArgument);
        };
        if native.detach(attachment).is_err() {
            // COVERAGE: every registration was attached to the native wait, so its detach
            // finds it; a miss would refuse the detach with InvalidArgument.
            return Err(Error::InvalidArgument);
        }
        registrations.remove(index)
    };
    registration.end_dispatch();
    Ok(())
}
