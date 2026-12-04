//! Where a node's framework time comes from, and how the node takes part in a replay.
//!
//! A node holds one [`Timeline`]. The `WaitSet`, the cycle commit and the node's creation
//! ask it, and know nothing else of simulated time, `/clock` or the replay progress
//! (`docs/design/replay-crate.md`). [`ReplayTimeline`] is the one implementation today.

mod progress;
mod restart;
mod sim;

pub(crate) use progress::PROGRESS_TOPIC;
pub(crate) use sim::ReplayTimeline;

use crate::node::HyphaNode;
use crate::status::Error;
use crate::waitset::{HyphaWaitSet, Progression, Turn};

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
