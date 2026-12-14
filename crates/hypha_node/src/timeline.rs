//! Where a node's framework time comes from, and how the node takes part in a replay.
//!
//! A node holds one [`Timeline`], and each timer cycle of a `WaitSet` holds one
//! [`CycleClock`], which says when it steps. The node's creation, the `WaitSet` and the
//! cycle commit ask these, and know nothing else of `/clock` or the replay progress.
//!
//! A node takes both from the [`TimelineSource`] it is created with, and keeps it. A
//! process that wants no simulated time passes [`HostOnly`]. The crate `hypha_replay` holds
//! the source that follows `/clock` and replays.
//!
//! The same source says where the host clocks come from: `HyphaNode::host_clock` is the
//! only way `hypha_node` and `hypha_replay` read the monotonic or the wall clock, so a
//! source that supplies another [`HostClock`] drives every time read of its nodes.

mod framework;

use std::sync::Arc;
#[cfg(feature = "testing")]
use std::sync::OnceLock;
use std::sync::atomic::AtomicU64;
#[cfg(feature = "testing")]
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant};

pub use framework::{
    FrameWatch, FrameworkInput, FrameworkOutput, FrameworkSample, FrameworkTopic, Received,
    topic_has_live_publisher,
};
pub use hypha_core::port::dispatch::Progression;

use crate::cycle::{Cycle, DriverSetup};
use crate::node::HyphaNode;
use crate::status::Error;
use crate::waitset::HyphaWaitSet;
pub use crate::waitset::{StepRunner, Turn};
pub use hypha_cycle::timer_schedule::Wake;

/// How the node's own clock runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeMode {
    /// The host clocks, or a simulated time that the process set through the C ABI.
    Host,
    /// The node's own `/clock` (`HYPHA_USE_SIM_TIME`), in the replay lockstep.
    Lockstep,
    /// The node's own `/clock` in an open-loop playback (`HYPHA_OPEN_LOOP=1`): it reports
    /// no progress, and a replay input that lost samples is warned of.
    OpenLoop,
}

/// The newest `/clock` sample a `WaitSet` turn started from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TurnMark {
    /// The clock value, in nanoseconds.
    pub nanos: u64,
    /// The host monotonic time, in nanoseconds, at which the sample was sent.
    pub sent_nanos: u64,
}

/// A node's source of framework time and its part in a replay.
pub trait Timeline: Send + Sync {
    /// How the node's own clock runs. Fixed at the node's creation.
    fn mode(&self) -> TimeMode;

    /// Start the timeline of `node`, once it exists and its log is committed, before any
    /// port of its own.
    ///
    /// # Errors
    /// The status that refuses the node's creation.
    fn start(&self, node: &HyphaNode) -> Result<(), Error>;

    /// Attach what wakes `set` for this timeline, such as the listener of `/clock`.
    ///
    /// # Errors
    /// The status of the attach.
    fn attach(&self, set: &HyphaWaitSet) -> Result<(), Error>;

    /// Advance the clock before a turn evaluates its timers, and return the mark the
    /// turn's progress answers: the newest `/clock` sample before the clock is read.
    ///
    /// # Errors
    /// The decision that ends the run: a `/clock` sample that cannot be applied or rewinds.
    fn begin_turn(&self, turn: &mut Turn<'_, '_>) -> Result<Option<TurnMark>, Progression>;

    /// Offer the turn's progress after its steps ran at `now`.
    fn end_turn(&self, turn: &mut Turn<'_, '_>, mark: Option<TurnMark>, now: hypha_time::Time);

    /// Forget the `WaitSet` `waitset`: it stopped or was dropped.
    fn leave(&self, node: &HyphaNode, waitset: crate::waitset::WaitSetId);

    /// Prepare `node` for a cycle it commits on simulated time.
    ///
    /// # Errors
    /// The status of the preparation, which refuses the commit.
    fn commit(&self, node: &HyphaNode) -> Result<(), Error>;
}

/// The host clocks of a process: what a node reads for ages, silence limits, timeouts, send
/// stamps and step timing. Simulated time is no host clock: it is the framework time.
pub trait HostClock: Send + Sync {
    /// The monotonic clock, which ignores simulated time and steps of the wall clock. Its
    /// origin is the system's, the same for every process of the host.
    fn steady(&self) -> hypha_time::Time;

    /// The UTC wall clock, or `None` when it reads before the Unix epoch.
    fn try_wall(&self) -> Option<hypha_time::Time>;

    /// The monotonic clock as an [`Instant`], for deadlines and spans that need its
    /// arithmetic. It moves with [`steady`](Self::steady).
    fn instant(&self) -> Instant;

    /// The UTC wall clock; zero when it reads before the Unix epoch.
    fn wall(&self) -> hypha_time::Time {
        self.try_wall().unwrap_or(hypha_time::Time::ZERO)
    }

    /// Whether the clock passes while a wait sleeps. A source whose clock does not sleep (a
    /// virtual clock that its caller advances) makes its nodes' `WaitSet`s run at the manual
    /// pace: a turn never enters the native wait, and every periodic registration ticks once
    /// per turn.
    fn sleeps(&self) -> bool {
        true
    }
}

/// The operating-system clocks: the host clocks of a source that supplies none.
pub struct SystemClock;

impl HostClock for SystemClock {
    fn steady(&self) -> hypha_time::Time {
        hypha_time::steady_now()
    }

    fn try_wall(&self) -> Option<hypha_time::Time> {
        hypha_time::try_wall_now()
    }

    fn instant(&self) -> Instant {
        Instant::now()
    }
}

/// The clocks of a caller that moves time itself, as the step harness does: the monotonic
/// and the wall clock both read the value it last set, and a wait on it never sleeps.
#[derive(Default)]
#[cfg(feature = "testing")]
pub struct ManualClock {
    nanos: AtomicI64,
    base: OnceLock<Instant>,
}

#[cfg(feature = "testing")]
impl ManualClock {
    /// A clock that reads zero.
    #[must_use]
    pub const fn new() -> Self {
        Self { nanos: AtomicI64::new(0), base: OnceLock::new() }
    }

    /// Both clocks read `nanos` from now on.
    ///
    /// # Errors
    /// `InvalidArgument`, and the clock keeps its time, for a negative time or one that an
    /// [`Instant`] cannot hold, so [`HostClock::instant`] always reads the time set.
    pub fn set(&self, nanos: i64) -> Result<(), crate::status::Error> {
        self.instant_at(nanos).ok_or(crate::status::Error::InvalidArgument)?;
        self.nanos.store(nanos, Ordering::Release);
        Ok(())
    }

    /// The [`Instant`] of `nanos`, from a base taken once from the system clock: only
    /// differences carry meaning. `None` for a negative time or one an `Instant` cannot hold.
    fn instant_at(&self, nanos: i64) -> Option<Instant> {
        let base = *self.base.get_or_init(|| SystemClock.instant());
        base.checked_add(Duration::from_nanos(u64::try_from(nanos).ok()?))
    }

    fn nanos(&self) -> i64 {
        self.nanos.load(Ordering::Acquire)
    }
}

#[cfg(feature = "testing")]
impl HostClock for ManualClock {
    fn steady(&self) -> hypha_time::Time {
        hypha_time::Time::from_nanos(self.nanos())
    }

    fn try_wall(&self) -> Option<hypha_time::Time> {
        (self.nanos() >= 0).then(|| hypha_time::Time::from_nanos(self.nanos()))
    }

    fn instant(&self) -> Instant {
        // `set` stores only a time that `instant_at` holds, and zero always fits, so the base
        // is the answer only before the first `set`.
        self.instant_at(self.nanos())
            .unwrap_or_else(|| *self.base.get_or_init(|| SystemClock.instant()))
    }

    fn sleeps(&self) -> bool {
        false
    }
}

/// One step a [`CycleClock`] asks the dispatcher to run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepRequest {
    /// A step at the simulated deadline, with the inputs cut at it.
    Replay {
        /// The deadline, in nanoseconds of framework time.
        deadline_nanos: i64,
    },
    /// A step of a rate cycle on host time, for its deadline. It is timed as a callback is,
    /// against the budget of a cycle with `period_nanos`.
    Host {
        /// The deadline the step runs for, in nanoseconds.
        deadline_nanos: i64,
        /// The periods that passed since the previous step without one.
        missed_periods: u64,
        /// The period of the cycle, in nanoseconds.
        period_nanos: i64,
    },
}

/// What a [`CycleClock`] asks of the dispatcher next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClockTurn {
    /// Run this step, then call `after_step`.
    Step(StepRequest),
    /// The clock has no step left in this turn. Anything but `Continue` ends the run.
    End(Progression),
}

/// When one timer cycle of a `WaitSet` steps, and with which step calls: at its host
/// deadline, at each expired deadline of its grid on simulated time, or when it drives
/// `/clock` itself.
///
/// A turn reads the clock once, observes every registration at that reading, and then
/// runs the due ones in registration order. The [`Wake`] of a clock says when it wants the
/// next step on host time, which step it has not run on simulated time, and whether a sliced
/// turn left some.
pub trait CycleClock: Wake + Send {
    /// Look at the clock at `now` for `cycle` of `node`, and say whether it has steps to run.
    ///
    /// # Errors
    /// The status that ends the run: a rewind of simulated time, or a deadline outside the
    /// range of the clock.
    fn observe(
        &mut self,
        now: hypha_time::Time,
        node: &HyphaNode,
        cycle: &Cycle,
    ) -> Result<bool, Error>;

    /// The next step of the turn, after the last `observe` found steps due, or the end of
    /// the turn. A clock keeps its place between calls, in itself. The dispatcher runs the
    /// step it asks for, tells the clock its [`after_step`](Self::after_step), and asks
    /// again.
    fn next_step(&mut self, steps: &mut StepRunner<'_, '_>) -> ClockTurn;

    /// The step that [`next_step`](Self::next_step) asked for has run, and `decision` is
    /// what its answer asks of the run. Return the decision that goes on: anything but
    /// `Continue` ends the turn. A clock that has more to do after a step does it here.
    fn after_step(
        &mut self,
        _steps: &mut StepRunner<'_, '_>,
        decision: Progression,
    ) -> Progression {
        decision
    }

    /// Whether the cycle replays: the progress reports its steps, and its inputs are
    /// drained after each turn.
    fn replays(&self) -> bool {
        false
    }
}

/// What a node being created lends its timeline: its transport, before any port of its
/// own is open, and its round bound.
pub struct NodeSetup<'a> {
    pub(crate) transport: &'a crate::backend::Transport,
    pub(crate) visible_before: &'a Arc<AtomicU64>,
    pub(crate) clock: &'static dyn HostClock,
}

impl NodeSetup<'_> {
    /// Open a framework input of the node on `topic`, keeping `depth` samples.
    ///
    /// # Errors
    /// The transport's error.
    pub fn open_input(
        &self,
        topic: FrameworkTopic<'_>,
        depth: usize,
    ) -> Result<FrameworkInput, Error> {
        FrameworkInput::open_on(self.transport, self.clock, topic, depth)
    }

    /// The node's round bound: its cycle inputs take only the samples sent before this
    /// host monotonic time; zero takes every sample.
    #[must_use]
    pub fn round_bound(&self) -> Arc<AtomicU64> {
        Arc::clone(self.visible_before)
    }
}

/// The source of a node's timeline, and of the clocks of its cycles on simulated time.
pub trait TimelineSource: Sync {
    /// The mode the environment asks for. Read before anything else of a node is made.
    ///
    /// # Errors
    /// `InvalidArgument` for an invalid setting; `NotAvailable` for a mode the source does
    /// not have.
    fn mode(&self) -> Result<TimeMode, Error>;

    /// The timeline of a node in `mode`.
    ///
    /// # Errors
    /// The status that refuses the node's creation.
    fn open(&self, mode: TimeMode, setup: &NodeSetup<'_>) -> Result<Box<dyn Timeline>, Error>;

    /// The host clocks of the nodes made from this source: the operating system's unless the
    /// source supplies its own.
    fn host_clock(&self) -> &dyn HostClock {
        &SystemClock
    }

    /// The clock of a cycle attached on simulated time, whose `cadence` is on the epoch grid.
    ///
    /// # Errors
    /// `NotAvailable` when the source has no simulated time.
    fn grid_clock(&self, cadence: hypha_time::Cadence) -> Result<Box<dyn CycleClock>, Error>;

    /// The clock of `cycle` of `set`, which drives `/clock` as `setup` says, and the period
    /// of the wake it needs.
    ///
    /// # Errors
    /// The status that refuses the commit.
    fn driver_clock(
        &self,
        set: &HyphaWaitSet,
        cycle: &Cycle,
        setup: &DriverSetup,
    ) -> Result<(Box<dyn CycleClock>, Duration), Error>;
}

/// The source of nodes with no simulated time: every node runs on host time, and a
/// node or a cycle that asks for simulated time is refused with `NotAvailable`.
pub struct HostOnly;

/// The timeline of [`HostOnly`]: host time, no `/clock`, no replay.
struct HostTime;

/// Refuse `what`, which needs simulated time, in a process without it.
fn no_simulated_time(what: &str) -> Error {
    crate::last_error::refuse(
        Error::NotAvailable,
        &format!("{what} needs simulated time, and this process has none"),
    )
}

impl TimelineSource for HostOnly {
    fn mode(&self) -> Result<TimeMode, Error> {
        let requested = hypha_core::parameters::switch_from_env("HYPHA_USE_SIM_TIME")
            .map_err(|cause| crate::last_error::refuse(Error::InvalidArgument, &cause))?;
        if requested {
            return Err(no_simulated_time("HYPHA_USE_SIM_TIME"));
        }
        Ok(TimeMode::Host)
    }

    fn open(&self, _mode: TimeMode, _setup: &NodeSetup<'_>) -> Result<Box<dyn Timeline>, Error> {
        Ok(Box::new(HostTime))
    }

    fn grid_clock(&self, _cadence: hypha_time::Cadence) -> Result<Box<dyn CycleClock>, Error> {
        Err(no_simulated_time("a cycle on simulated time"))
    }

    fn driver_clock(
        &self,
        _set: &HyphaWaitSet,
        _cycle: &Cycle,
        _setup: &DriverSetup,
    ) -> Result<(Box<dyn CycleClock>, Duration), Error> {
        Err(no_simulated_time("a clock driver"))
    }
}

impl Timeline for HostTime {
    fn mode(&self) -> TimeMode {
        TimeMode::Host
    }

    fn start(&self, _node: &HyphaNode) -> Result<(), Error> {
        Ok(())
    }

    fn attach(&self, _set: &HyphaWaitSet) -> Result<(), Error> {
        Ok(())
    }

    fn begin_turn(&self, _turn: &mut Turn<'_, '_>) -> Result<Option<TurnMark>, Progression> {
        Ok(None)
    }

    fn end_turn(&self, _turn: &mut Turn<'_, '_>, _mark: Option<TurnMark>, _now: hypha_time::Time) {}

    fn leave(&self, _node: &HyphaNode, _waitset: crate::waitset::WaitSetId) {}

    fn commit(&self, _node: &HyphaNode) -> Result<(), Error> {
        Ok(())
    }
}

/// The samples the node's own publishers have sent: those of the application and of its
/// cycles, not the framework's. A replay progress report counts them.
#[must_use]
pub fn sent_samples(node: &HyphaNode) -> u64 {
    node.sent_samples.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use std::time::Duration;

    use super::{HostClock as _, ManualClock};

    #[test]
    fn a_manual_clock_never_sleeps_and_its_instant_follows_the_time_set() {
        let clock = ManualClock::new();
        assert!(!clock.sleeps());
        let zero = clock.instant();
        clock.set(5_000).expect("a time an instant holds");
        assert_eq!(clock.instant().duration_since(zero), Duration::from_nanos(5_000));
    }
}
