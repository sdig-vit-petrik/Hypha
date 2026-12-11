//! Where a node's framework time comes from, and how the node takes part in a replay.
//!
//! A node holds one [`Timeline`], and each timer cycle of a `WaitSet` holds one
//! [`CycleClock`], which says when it steps. The node's creation, the `WaitSet` and the
//! cycle commit ask these, and know nothing else of `/clock` or the replay progress.
//!
//! A process takes both from one [`TimelineSource`], which it [`install`]s before its
//! first node. A process that installs none runs on [`HostOnly`]. The crate
//! `hypha_replay` holds the source that follows `/clock` and replays.
//!
//! The same source says where the host clocks come from: [`host_clock`] is the only way
//! `hypha_node` and `hypha_replay` read the monotonic or the wall clock, so a source
//! that supplies another [`HostClock`] drives every time read of the node.

mod framework;

use std::sync::atomic::AtomicU64;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

pub use framework::{
    FrameworkInput, FrameworkOutput, FrameworkSample, FrameworkTopic, Received,
    topic_has_live_publisher,
};
pub use hypha_core::port::dispatch::Progression;

use crate::cycle::{Cycle, DriverSetup};
use crate::node::HyphaNode;
use crate::status::Error;
use crate::waitset::HyphaWaitSet;
pub use crate::waitset::{StepRunner, Turn, observe_with_delta};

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
/// runs the due ones in registration order.
pub trait CycleClock: Send {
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

    /// Whether due steps are left over from a sliced turn: the next turn starts at once.
    fn sliced(&self) -> bool {
        false
    }

    /// Whether the cycle replays: the progress reports its steps, and its inputs are
    /// drained after each turn.
    fn replays(&self) -> bool {
        false
    }

    /// The host monotonic deadline of the next step, which bounds the wait on host time.
    // COVERAGE: only a clock on simulated time uses this default, and the node asks a clock
    // for its host deadline on host time alone.
    fn host_deadline(&self) -> Option<i64> {
        None
    }

    /// The earliest step it has not run, for the progress report; `None` when it knows
    /// of none.
    // COVERAGE: only a host rate clock uses this default, and the progress report that asks
    // for the next event runs on simulated time alone.
    fn next_event(&self) -> Option<i64> {
        None
    }
}

/// What a node being created lends its timeline: its transport, before any port of its
/// own is open, and its round bound.
pub struct NodeSetup<'a> {
    pub(crate) transport: &'a crate::backend::Transport,
    pub(crate) introspection: &'a Arc<hypha_core::introspection::IntrospectionRegistry>,
    pub(crate) visible_before: &'a Arc<AtomicU64>,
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
        FrameworkInput::open_on(self.transport, self.introspection, topic, depth)
    }

    /// The node's round bound: its cycle inputs take only the samples sent before this
    /// host monotonic time; zero takes every sample.
    #[must_use]
    pub fn round_bound(&self) -> Arc<AtomicU64> {
        Arc::clone(self.visible_before)
    }
}

/// The source of a process's timelines, and of the clocks of its cycles on simulated time.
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

    /// The host clocks of the process: the operating system's unless the source supplies
    /// its own.
    fn host_clock(&self) -> &dyn HostClock {
        &SystemClock
    }

    /// The clock of a cycle attached on simulated time, whose `timer` is on the epoch grid.
    ///
    /// # Errors
    /// `NotAvailable` when the source has no simulated time.
    fn grid_clock(&self, timer: hypha_core::timer::Timer) -> Result<Box<dyn CycleClock>, Error>;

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

/// The source of a process with no simulated time: every node runs on host time, and a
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

    fn grid_clock(&self, _timer: hypha_core::timer::Timer) -> Result<Box<dyn CycleClock>, Error> {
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

/// The timeline source of this process, once installed.
static SOURCE: OnceLock<&'static dyn TimelineSource> = OnceLock::new();

/// Make `source` the timeline source of this process. Call it before the first node: the
/// first call wins, and a later one changes nothing. A process that never calls it runs
/// on [`HostOnly`].
pub fn install(source: &'static dyn TimelineSource) {
    // One process has one source: a second install keeps the first.
    let _kept = SOURCE.set(source);
}

/// The timeline source of this process.
pub(crate) fn source() -> &'static dyn TimelineSource {
    SOURCE.get().copied().unwrap_or(&HostOnly)
}

/// The host clocks of this process, from its timeline source. Every read of the monotonic
/// or the wall clock in `hypha_node` and `hypha_replay` goes through it.
#[must_use]
pub fn host_clock() -> &'static dyn HostClock {
    source().host_clock()
}

/// The samples the node's own publishers have sent: those of the application and of its
/// cycles, not the framework's. A replay progress report counts them.
#[must_use]
pub fn sent_samples(node: &HyphaNode) -> u64 {
    node.sent_samples.load(std::sync::atomic::Ordering::Relaxed)
}
