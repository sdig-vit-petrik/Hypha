//! An in-process deterministic executor: nodes on a virtual clock that the caller advances.
//!
//! An [`Executor`] makes nodes whose host clocks are the [`VirtualClock`] and whose
//! `WaitSet`s run at the manual pace: no native wait, no real time. The caller drives the
//! sets in a fixed order with [`Executor::run_until_idle`], which serves every item of work
//! until a pass finds nothing to do, and then moves time with [`Executor::advance_to`] or
//! [`Executor::advance_to_next`]. The same inputs give the same samples and stamps.
//!
//! Time is simulated time only: the executor enables the process's simulated clock at its
//! start and sets it with the virtual clock, so a timer, a rate cycle and a stamp all read
//! the virtual time. The clock is a process-static until #656 brings a context; one executor
//! lives in a process at a time, and its nodes must be dropped before it.

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use hypha_node::cycle::{Cycle, DriverSetup};
use hypha_node::node::{HyphaNode, node_create};
use hypha_node::status::Error;
use hypha_node::timeline::{
    CycleClock, HostClock, HostOnly, NodeSetup, TimeMode, Timeline, TimelineSource, activity,
    sent_samples,
};
use hypha_node::waitset::{
    HYPHA_RUN_REASON_DEADLINE, HyphaWaitSet, Next, Work, waitset_done, waitset_next,
    waitset_next_wake,
};

/// The offset of the virtual wall clock from the virtual steady clock, in nanoseconds: 2001-09-09.
const WALL_OFFSET_NANOS: i64 = 1_000_000_000_000_000_000;

/// The passes one [`Executor::run_until_idle`] makes at most. A chain of work that feeds
/// itself without end reaches it and is refused with `ResourceLimit`.
const MAX_PASSES: u64 = 1_000_000;

/// The host clocks of an executor: a time that only the executor moves.
///
/// The steady clock reads the virtual time, the wall clock reads it plus a fixed offset, and
/// the [`Instant`] is a base instant plus the virtual time. It never sleeps, so the
/// `WaitSet`s of its nodes run at the manual pace.
pub struct VirtualClock {
    nanos: AtomicI64,
    /// The instant of virtual time zero, taken once from the system clock as an origin: only
    /// differences of the virtual `instant` carry meaning.
    base: OnceLock<Instant>,
}

impl VirtualClock {
    /// A clock at virtual time zero.
    #[must_use]
    pub const fn new() -> Self {
        Self { nanos: AtomicI64::new(0), base: OnceLock::new() }
    }

    /// The virtual time, in nanoseconds.
    #[must_use]
    pub fn nanos(&self) -> i64 {
        self.nanos.load(Ordering::Acquire)
    }

    /// Set the virtual time to `nanos`.
    pub fn set(&self, nanos: i64) {
        self.nanos.store(nanos, Ordering::Release);
    }
}

impl Default for VirtualClock {
    fn default() -> Self {
        Self::new()
    }
}

impl HostClock for VirtualClock {
    fn steady(&self) -> hypha_time::Time {
        hypha_time::Time::from_nanos(self.nanos())
    }

    fn try_wall(&self) -> Option<hypha_time::Time> {
        self.nanos().checked_add(WALL_OFFSET_NANOS).map(hypha_time::Time::from_nanos)
    }

    fn instant(&self) -> Instant {
        let base = *self.base.get_or_init(|| hypha_node::timeline::SystemClock.instant());
        let elapsed = u64::try_from(self.nanos()).unwrap_or(0);
        // Centuries of virtual time overflow an `Instant`; no test runs that long.
        base.checked_add(Duration::from_nanos(elapsed)).unwrap_or(base)
    }

    fn sleeps(&self) -> bool {
        false
    }
}

/// The virtual clock of the process's executor.
static CLOCK: VirtualClock = VirtualClock::new();

/// Whether an executor lives in the process.
static LIVE: AtomicBool = AtomicBool::new(false);

/// The timeline source of an executor's nodes: simulated time that the process's clock
/// holds, the virtual host clock, no `/clock`, no replay progress and no clock driver.
struct DeterministicSource;

static SOURCE: DeterministicSource = DeterministicSource;

impl TimelineSource for DeterministicSource {
    fn mode(&self) -> Result<TimeMode, Error> {
        Ok(TimeMode::Host)
    }

    fn open(&self, mode: TimeMode, setup: &NodeSetup<'_>) -> Result<Box<dyn Timeline>, Error> {
        HostOnly.open(mode, setup)
    }

    fn host_clock(&self) -> &dyn HostClock {
        &CLOCK
    }

    fn grid_clock(&self, cadence: hypha_time::Cadence) -> Result<Box<dyn CycleClock>, Error> {
        crate::Replay.grid_clock(cadence)
    }

    fn driver_clock(
        &self,
        set: &HyphaWaitSet,
        cycle: &Cycle,
        setup: &DriverSetup,
    ) -> Result<(Box<dyn CycleClock>, Duration), Error> {
        HostOnly.driver_clock(set, cycle, setup)
    }
}

/// What a pass can change besides the work it hands out: the samples the nodes sent and
/// the wake-ups they consumed with an effect on their ports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pulse {
    sent: u64,
    activity: u64,
}

impl Pulse {
    /// The pulse of the nodes of `sets`.
    fn of(sets: &[&HyphaWaitSet]) -> Self {
        sets.iter().fold(Self { sent: 0, activity: 0 }, |pulse, set| Self {
            sent: pulse.sent.wrapping_add(sent_samples(set.node())),
            activity: pulse.activity.wrapping_add(activity(set.node())),
        })
    }
}

/// Whether a pass was idle: it handed out no work, and the nodes sent nothing and consumed no
/// wake-up with an effect.
const fn is_idle(worked: bool, before: Pulse, after: Pulse) -> bool {
    !worked && before.sent == after.sent && before.activity == after.activity
}

/// The deterministic executor of a process. See the module documentation.
pub struct Executor {
    _private: (),
}

impl Executor {
    /// Start an executor whose virtual time and simulated time read `start_nanos`.
    ///
    /// # Errors
    /// `InvalidArgument` for a negative start; `InvalidState` when another executor lives, or
    /// the process is on simulated time already.
    pub fn new(start_nanos: i64) -> Result<Self, Error> {
        if start_nanos < 0 {
            return Err(Error::InvalidArgument);
        }
        if LIVE.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return Err(Error::InvalidState);
        }
        // The guard is held: the drop of the executor frees it, and ends simulated time, which
        // only an executor that enabled it may do.
        if hypha_time::is_sim_time() {
            LIVE.store(false, Ordering::Release);
            return Err(Error::InvalidState);
        }
        if let Err(error) = hypha_node::clock::clock_enable_sim_time(start_nanos) {
            LIVE.store(false, Ordering::Release);
            return Err(error);
        }
        CLOCK.set(start_nanos);
        Ok(Self { _private: () })
    }

    /// The timeline source of the executor's nodes, for a caller that creates them itself.
    #[must_use]
    pub fn source(&self) -> &'static dyn TimelineSource {
        &SOURCE
    }

    /// Create a node called `name` on the executor's clocks.
    ///
    /// # Errors
    /// The error of `node_create`.
    pub fn node(&self, name: &str) -> Result<Arc<HyphaNode>, Error> {
        node_create(self.source(), name, None, None)
    }

    /// The virtual time, in nanoseconds.
    #[must_use]
    pub fn now(&self) -> i64 {
        CLOCK.nanos()
    }

    /// Move the virtual and the simulated time to `nanos`.
    ///
    /// # Errors
    /// `ClockRewound` for a time before now.
    pub fn advance_to(&self, nanos: i64) -> Result<(), Error> {
        if nanos < self.now() {
            return Err(Error::ClockRewound);
        }
        hypha_node::clock::clock_set_sim_time(nanos)?;
        CLOCK.set(nanos);
        Ok(())
    }

    /// Move the time to the earliest next wake of `sets`, and return it; `None`, and the time
    /// stays, when no registration has one. A wake that is not after now leaves the time as
    /// it is.
    ///
    /// # Errors
    /// `InvalidState` inside a run of one of the sets; the error of [`Self::advance_to`].
    pub fn advance_to_next(&self, sets: &[&HyphaWaitSet]) -> Result<Option<i64>, Error> {
        let mut earliest = None::<i64>;
        for set in sets {
            if let Some(wake) = waitset_next_wake(set)? {
                earliest = Some(earliest.map_or(wake, |known| known.min(wake)));
            }
        }
        let Some(wake) = earliest else {
            return Ok(None);
        };
        let target = wake.max(self.now());
        self.advance_to(target)?;
        Ok(Some(target))
    }

    /// Make passes over `sets`, in their order, until one is idle, and return the passes made.
    /// A pass pulls each set until its turn ends and hands every item of work to `serve`,
    /// which the executor then gives back with its answer. A pass is idle when it handed out
    /// no work and the nodes of `sets` sent no sample and consumed no wake-up with an effect.
    ///
    /// # Errors
    /// The error that a failed `serve` or a failed run ends with; `ResourceLimit` after
    /// [`MAX_PASSES`] passes.
    pub fn run_until_idle(
        &self,
        sets: &[&HyphaWaitSet],
        mut serve: impl FnMut(&HyphaWaitSet, &Work) -> Result<(), Error>,
    ) -> Result<u64, Error> {
        for passes in 1..=MAX_PASSES {
            let before = Pulse::of(sets);
            let mut worked = false;
            for &set in sets {
                worked |= pull_turn(set, &mut serve)?;
            }
            if is_idle(worked, before, Pulse::of(sets)) {
                return Ok(passes);
            }
        }
        Err(Error::ResourceLimit)
    }
}

impl Drop for Executor {
    fn drop(&mut self) {
        hypha_node::clock::clock_disable_sim_time();
        LIVE.store(false, Ordering::Release);
    }
}

/// Pull one turn of `set` at the manual pace: give each item of work to `serve`, then give it
/// back. `true` when the turn handed out any.
fn pull_turn(
    set: &HyphaWaitSet,
    serve: &mut impl FnMut(&HyphaWaitSet, &Work) -> Result<(), Error>,
) -> Result<bool, Error> {
    let mut worked = false;
    loop {
        match waitset_next(set, Some(Duration::ZERO))? {
            Next::Work(work) => {
                worked = true;
                let answer = serve(set, &work);
                waitset_done(set, work, answer)?;
            }
            Next::End(report) => {
                let failure = Error::from_status_code(report.status);
                return match failure {
                    Some(error) => Err(error),
                    None if report.reason == HYPHA_RUN_REASON_DEADLINE => Ok(worked),
                    // A run that ends for another reason, such as a stop, has left the turn
                    // unfinished: the executor does not go on over it.
                    None => Err(Error::InvalidState),
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Pulse, is_idle};

    #[test]
    fn a_pass_is_idle_only_when_nothing_moved() {
        let still = Pulse { sent: 4, activity: 2 };
        // (worked, sent grew, activity grew) -> idle
        let table = [
            (false, false, false, true),
            (true, false, false, false),
            (false, true, false, false),
            (false, false, true, false),
            (true, true, true, false),
        ];
        for (worked, sent, active, idle) in table {
            let after = Pulse {
                sent: still.sent + u64::from(sent),
                activity: still.activity + u64::from(active),
            };
            assert_eq!(is_idle(worked, still, after), idle, "{worked} {sent} {active}");
        }
    }
}
