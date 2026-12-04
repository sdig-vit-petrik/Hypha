//! Where a node's framework time comes from, and how the node takes part in a replay.
//!
//! A node holds one [`Timeline`]. The `WaitSet`, the cycle commit and the node's creation
//! ask it, and know nothing else of simulated time, `/clock` or the replay progress
//! (`docs/design/replay-crate.md`). [`ReplayTimeline`] is the one implementation today.
//! Each timer cycle of a `WaitSet` holds one [`CycleClock`], which says when it steps.

mod progress;
mod restart;
mod sim;

pub(crate) use progress::PROGRESS_TOPIC;
pub(crate) use sim::ReplayTimeline;

use crate::cycle::Cycle;
use crate::node::HyphaNode;
use crate::status::{Error, HyphaStatus};
use crate::waitset::{HyphaWaitSet, Progression, StepRunner, Turn};

/// How the node's own clock runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TimeMode {
    /// The host clocks, or a simulated time that the process set through the C ABI.
    Host,
    /// The node's own `/clock` (`HYPHA_USE_SIM_TIME`), in the replay lockstep.
    Lockstep,
    /// The node's own `/clock` in an open-loop playback (`HYPHA_OPEN_LOOP=1`): it reports
    /// no progress, and a replay input that lost samples is warned of.
    OpenLoop,
}

/// The newest `/clock` sample a `WaitSet` turn started from: its value and its send time,
/// in nanoseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TurnMark {
    pub(crate) nanos: u64,
    pub(crate) sent_nanos: u64,
}

/// A node's source of framework time and its part in a replay.
pub(crate) trait Timeline: Send + Sync {
    /// How the node's own clock runs. Fixed at the node's creation.
    fn mode(&self) -> TimeMode;

    /// Start the timeline of `node`, once it exists and its log is committed, before any
    /// port of its own: on simulated time, a process that a backward `/clock` restarted
    /// waits here for the new timeline.
    ///
    /// # Errors
    /// The status that refuses the node's creation.
    fn start(&self, node: &HyphaNode) -> Result<(), Error>;

    /// Attach what wakes `set` for this timeline: the listener of `/clock`.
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

    /// Forget the `WaitSet` at `waitset`: it stopped or was dropped.
    fn leave(&self, node: &HyphaNode, waitset: usize);

    /// Prepare `node` for a cycle it commits on simulated time.
    ///
    /// # Errors
    /// The status of the preparation, which refuses the commit.
    fn commit(&self, node: &HyphaNode) -> Result<(), Error>;
}

/// When one timer cycle of a `WaitSet` steps, and with which step calls: at its host
/// deadline, at each expired deadline of its grid on simulated time, or when it drives
/// `/clock` itself.
///
/// A turn reads the clock once, observes every registration at that reading, and then
/// runs the due ones in registration order.
pub(crate) trait CycleClock: Send {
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
    ) -> Result<bool, HyphaStatus>;

    /// Run the steps that the last `observe` found due.
    fn run(&mut self, steps: &mut StepRunner<'_, '_>) -> Progression;

    /// The host monotonic deadline of the next step, which bounds the wait on host time.
    fn host_deadline(&self) -> Option<i64> {
        None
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

    /// The earliest step it has not run, for the progress report; `None` when it knows
    /// of none.
    fn next_event(&self) -> Option<i64> {
        None
    }
}
