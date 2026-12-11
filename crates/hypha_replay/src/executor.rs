//! An in-process deterministic executor: nodes on a virtual clock that the caller advances.
//!
//! An [`Executor`] makes nodes whose host clocks read the process's simulated time and whose
//! `WaitSet`s run at the manual pace: no native wait, no real time. The caller drives the
//! sets in a fixed order with [`Executor::run_until_idle`], which serves every item of work
//! until a pass finds nothing to do, and then moves time with [`Executor::advance_to`] or
//! [`Executor::advance_to_next`]. The same inputs give the same samples and stamps.
//!
//! Time is simulated time only, and the process's simulated clock is its one owner: the
//! executor enables it at its start, and `advance_to` writes it. The steady clock, the wall
//! clock and the framework time of every node read that one value. The simulated clock is
//! process-wide until #656 brings a context, so one executor lives in a process at a time.
//!
//! The executor and the nodes it made share one lease. Simulated time ends, and a new
//! executor may start, when the executor and every node it made are gone, in any order. A
//! node that outlives the executor keeps reading the simulated time it had.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use hypha_node::cycle::{Cycle, DriverSetup};
use hypha_node::last_error::refuse;
use hypha_node::node::{HyphaNode, node_create};
use hypha_node::status::Error;
use hypha_node::timeline::{
    CycleClock, HostClock, HostOnly, NodeSetup, Progression, SystemClock, TimeMode, Timeline,
    TimelineSource, Turn, TurnMark,
};
use hypha_node::waitset::{
    HYPHA_RUN_REASON_DEADLINE, HYPHA_RUN_REASON_STOPPED, HyphaWaitSet, Next, WaitSetId, Work,
    waitset_done, waitset_next, waitset_next_wake, waitset_run_acted,
};

/// The offset of the virtual wall clock from the virtual steady clock, in nanoseconds: 2001-09-09.
const WALL_OFFSET_NANOS: i64 = 1_000_000_000_000_000_000;

/// The latest virtual time, in nanoseconds: the wall clock, which reads the steady clock plus
/// [`WALL_OFFSET_NANOS`], then always fits.
const MAX_NANOS: i64 = i64::MAX - WALL_OFFSET_NANOS;

/// The passes one [`Executor::run_until_idle`] makes at most. A chain of work that feeds
/// itself without end reaches it and is refused with `ResourceLimit`.
const MAX_PASSES: u64 = 1_000_000;

/// The [`Instant`] of virtual time zero, taken once from the system clock as an origin: only
/// differences of the virtual `instant` carry meaning.
static BASE: OnceLock<Instant> = OnceLock::new();

fn base() -> Instant {
    *BASE.get_or_init(|| SystemClock.instant())
}

/// The [`Instant`] of virtual time `nanos`; `None` for a time that is negative or that an
/// `Instant` cannot hold.
fn instant_at(nanos: i64) -> Option<Instant> {
    base().checked_add(Duration::from_nanos(u64::try_from(nanos).ok()?))
}

/// Whether the clocks can read `nanos`: it is in `0..=MAX_NANOS` and the base [`Instant`]
/// can hold it. The executor accepts no other time, so `instant` never overflows.
fn is_representable(nanos: i64) -> bool {
    (0..=MAX_NANOS).contains(&nanos) && instant_at(nanos).is_some()
}

/// The host clocks of an executor's nodes. It holds no time of its own: every reading is the
/// process's simulated time, which only the executor moves. It never sleeps, so the
/// `WaitSet`s of its nodes run at the manual pace.
struct VirtualClock;

impl VirtualClock {
    /// The virtual time, in nanoseconds.
    fn nanos() -> i64 {
        hypha_time::now().nanos()
    }
}

impl HostClock for VirtualClock {
    fn steady(&self) -> hypha_time::Time {
        hypha_time::Time::from_nanos(Self::nanos())
    }

    fn try_wall(&self) -> Option<hypha_time::Time> {
        Self::nanos().checked_add(WALL_OFFSET_NANOS).map(hypha_time::Time::from_nanos)
    }

    fn instant(&self) -> Instant {
        // COVERAGE: the executor writes only times that `is_representable` accepts, so the
        // base is not the answer; a writer of the process's simulated time outside the
        // executor is the one case that reaches it.
        instant_at(Self::nanos()).unwrap_or_else(base)
    }

    fn sleeps(&self) -> bool {
        false
    }
}

/// Whether an executor lives in the process.
static LIVE: AtomicBool = AtomicBool::new(false);

/// The lease of the live executor, which its nodes take a share of when they open.
static LEASE: Mutex<Weak<Lease>> = Mutex::new(Weak::new());

/// What the executor and its nodes hold in common. Its drop is the end of the executor's
/// state: simulated time ends, and the one-per-process guard is free again.
struct Lease;

impl Drop for Lease {
    fn drop(&mut self) {
        hypha_node::clock::clock_disable_sim_time();
        LIVE.store(false, Ordering::Release);
    }
}

/// The timeline of a node of an executor: the host-only timeline, which keeps a share of the
/// lease for as long as the node lives.
struct Leased {
    inner: Box<dyn Timeline>,
    _lease: Arc<Lease>,
}

impl Timeline for Leased {
    fn mode(&self) -> TimeMode {
        self.inner.mode()
    }

    fn start(&self, node: &HyphaNode) -> Result<(), Error> {
        self.inner.start(node)
    }

    fn attach(&self, set: &HyphaWaitSet) -> Result<(), Error> {
        self.inner.attach(set)
    }

    fn begin_turn(&self, turn: &mut Turn<'_, '_>) -> Result<Option<TurnMark>, Progression> {
        self.inner.begin_turn(turn)
    }

    fn end_turn(&self, turn: &mut Turn<'_, '_>, mark: Option<TurnMark>, now: hypha_time::Time) {
        self.inner.end_turn(turn, mark, now);
    }

    fn leave(&self, node: &HyphaNode, waitset: WaitSetId) {
        self.inner.leave(node, waitset);
    }

    fn commit(&self, node: &HyphaNode) -> Result<(), Error> {
        self.inner.commit(node)
    }
}

/// The timeline source of an executor's nodes: simulated time that the process's clock
/// holds, the virtual host clock, no `/clock`, no replay progress and no clock driver.
struct DeterministicSource;

static SOURCE: DeterministicSource = DeterministicSource;

impl TimelineSource for DeterministicSource {
    fn mode(&self) -> Result<TimeMode, Error> {
        Ok(TimeMode::Host)
    }

    fn open(&self, mode: TimeMode, setup: &NodeSetup<'_>) -> Result<Box<dyn Timeline>, Error> {
        let lease = crate::locked(&LEASE).upgrade();
        let lease = lease.ok_or_else(|| {
            refuse(Error::InvalidState, "the deterministic executor of this node is gone")
        })?;
        Ok(Box::new(Leased { inner: HostOnly.open(mode, setup)?, _lease: lease }))
    }

    fn host_clock(&self) -> &dyn HostClock {
        &VirtualClock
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

/// The deterministic executor of a process. See the module documentation.
pub struct Executor {
    _lease: Arc<Lease>,
}

impl Executor {
    /// Start an executor whose virtual time and simulated time read `start_nanos`.
    ///
    /// # Errors
    /// `InvalidArgument` for a start that is negative or that the clocks cannot read (see
    /// [`Self::advance_to`]); `InvalidState` when another executor, or a node of one, lives,
    /// or the process is on simulated time already.
    pub fn new(start_nanos: i64) -> Result<Self, Error> {
        if !is_representable(start_nanos) {
            return Err(refuse(
                Error::InvalidArgument,
                "the start of the executor is out of range",
            ));
        }
        if LIVE.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return Err(Error::InvalidState);
        }
        // The guard is held: the lease frees it, and ends simulated time, which only an
        // executor that enabled it may do.
        if hypha_time::is_sim_time() {
            LIVE.store(false, Ordering::Release);
            return Err(Error::InvalidState);
        }
        if let Err(error) = hypha_node::clock::clock_enable_sim_time(start_nanos) {
            LIVE.store(false, Ordering::Release);
            return Err(error);
        }
        let lease = Arc::new(Lease);
        *crate::locked(&LEASE) = Arc::downgrade(&lease);
        Ok(Self { _lease: lease })
    }

    /// The timeline source of the executor's nodes, for a caller that creates them itself.
    /// A node it makes keeps the executor's lease; once the executor and its nodes are gone,
    /// it refuses a node with `InvalidState`.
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
        VirtualClock::nanos()
    }

    /// Move the virtual time, which is the process's simulated time, to `nanos`. The wall
    /// clock of the nodes reads it plus a fixed offset. The latest time is
    /// `i64::MAX - 10^18` nanoseconds, or less where the base `Instant` of the host cannot
    /// hold it.
    ///
    /// # Errors
    /// `ClockRewound` for a time before now; `InvalidArgument` for a time the clocks cannot
    /// read, with the time left as it is.
    pub fn advance_to(&self, nanos: i64) -> Result<(), Error> {
        if nanos < self.now() {
            return Err(Error::ClockRewound);
        }
        if !is_representable(nanos) {
            return Err(refuse(Error::InvalidArgument, "the time is out of range of the clocks"));
        }
        hypha_node::clock::clock_set_sim_time(nanos)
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
    /// which the executor then gives back with its answer. A pass is idle when no turn of it
    /// did anything, as the turn itself reports ([`waitset_run_acted`]).
    ///
    /// # Errors
    /// The error that a failed `serve` or a failed run ends with; `InvalidState` for a run
    /// that ends before its deadline with no failure, such as a requested stop, with its
    /// reason logged and in `hypha_node::last_error`; `ResourceLimit` after [`MAX_PASSES`]
    /// passes.
    pub fn run_until_idle(
        &self,
        sets: &[&HyphaWaitSet],
        mut serve: impl FnMut(&HyphaWaitSet, &Work) -> Result<(), Error>,
    ) -> Result<u64, Error> {
        for passes in 1..=MAX_PASSES {
            let mut acted = false;
            for &set in sets {
                acted |= pull_turn(set, &mut serve)?;
            }
            if !acted {
                return Ok(passes);
            }
        }
        Err(Error::ResourceLimit)
    }
}

/// Pull one turn of `set` at the manual pace: give each item of work to `serve`, then give it
/// back. `true` when the turn did anything.
fn pull_turn(
    set: &HyphaWaitSet,
    serve: &mut impl FnMut(&HyphaWaitSet, &Work) -> Result<(), Error>,
) -> Result<bool, Error> {
    loop {
        match waitset_next(set, Some(Duration::ZERO))? {
            Next::Work(work) => {
                let answer = serve(set, &work);
                waitset_done(set, work, answer)?;
            }
            Next::End(report) => {
                if let Some(error) = Error::from_status_code(report.status) {
                    return Err(error);
                }
                if report.reason == HYPHA_RUN_REASON_DEADLINE {
                    return waitset_run_acted(set);
                }
                // A run that ends for another reason has left the turn unfinished: the
                // executor does not go on over it.
                let cause = if report.reason == HYPHA_RUN_REASON_STOPPED {
                    "was stopped".to_owned()
                } else {
                    format!("ended with reason {}", report.reason)
                };
                return Err(refuse(
                    Error::InvalidState,
                    &format!("a run of the deterministic executor {cause} before its deadline"),
                ));
            }
        }
    }
}
