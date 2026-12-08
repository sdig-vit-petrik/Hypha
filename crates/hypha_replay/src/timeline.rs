//! The timeline of a node that can follow `/clock`: its own `/clock` input when the
//! environment asks for simulated time, the replay progress it reports, and the restart
//! of a process that a backward `/clock` ended.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::rules::replay_progress::{ClockRead, ProgressTurn, progress_turn};

use hypha_node::node::HyphaNode;
use hypha_node::status::Error;
use hypha_node::timeline::{
    FrameworkInput, FrameworkSample, FrameworkTopic, NodeSetup, Progression, TimeMode, Timeline,
    Turn, TurnMark,
};
use hypha_node::waitset::HyphaWaitSet;

use crate::progress::NodeProgress;
use crate::restart;

/// The environment variable that switches a node to simulated time; a parameter file
/// cannot turn simulated time on or off.
const SIM_TIME_VARIABLE: &str = "HYPHA_USE_SIM_TIME";

/// The line written once per process when a node starts on simulated time.
const SIM_TIME_WARNING: &str =
    "simulated time is on (HYPHA_USE_SIM_TIME): this node follows /clock";

static SIM_TIME_WARNED: AtomicBool = AtomicBool::new(false);

/// The identity of `/clock` frames.
const CLOCK_TOPIC: FrameworkTopic<'static> = FrameworkTopic {
    topic: "/clock",
    data_type: "rosgraph_msgs/Clock",
    md5: hypha_node::clock::CLOCK_MD5,
};

/// The `/clock` samples a node keeps of each publisher: the newest one.
const CLOCK_DEPTH: usize = 1;

/// The timeline of a node: on its own `/clock` when `HYPHA_USE_SIM_TIME` is on, else on
/// host time. Every node keeps the progress state: one that a process put on simulated
/// time through the C ABI commits replay cycles too.
pub(crate) struct SimTimeline {
    /// The framework input on `/clock`; `None` on host time (#284).
    clock: Option<FrameworkInput>,
    mode: TimeMode,
    /// The replay progress publisher and the reads of `/clock`.
    pub(crate) progress: std::sync::Mutex<NodeProgress>,
    /// The node's round bound, which its cycle inputs read: see `HyphaNode::visible_before`.
    visible_before: Arc<AtomicU64>,
}

/// Whether the environment asks for simulated time: unset, `0` or `false` is host time,
/// `1` or `true` simulated time. Any other value is an error: a wrong deployment setting
/// must stop the node.
fn sim_time_requested() -> Result<bool, String> {
    hypha_core::parameters::switch_from_env(SIM_TIME_VARIABLE)
}

/// Log one startup error and return the error that node creation reports for it.
fn report_invalid(cause: &str) -> Error {
    log::error!(target: "hypha", "hypha: {cause}");
    Error::InvalidArgument
}

/// The mode the environment asks for. Read before anything else of the node is made.
///
/// # Errors
/// `InvalidArgument` for an invalid `HYPHA_USE_SIM_TIME` or `HYPHA_OPEN_LOOP`, or a set
/// `HYPHA_ENABLE_LOCKSTEP` or `HYPHA_REPLAY_LOCKSTEP`.
pub(crate) fn requested() -> Result<TimeMode, Error> {
    let lockstep =
        crate::rules::clock_barrier::lockstep_from_env().map_err(|cause| report_invalid(&cause))?;
    let use_sim_time = sim_time_requested().map_err(|cause| report_invalid(&cause))?;
    Ok(match (use_sim_time, lockstep) {
        (false, _) => TimeMode::Host,
        (true, true) => TimeMode::Lockstep,
        (true, false) => TimeMode::OpenLoop,
    })
}

impl SimTimeline {
    /// The timeline of `mode`. On simulated time it opens the `/clock` input; a node reads
    /// no other node's report, in the lockstep or outside it.
    ///
    /// # Errors
    /// The transport's error.
    pub(crate) fn open(mode: TimeMode, setup: &NodeSetup<'_>) -> Result<Self, Error> {
        let clock = (mode != TimeMode::Host)
            .then(|| setup.open_input(CLOCK_TOPIC, CLOCK_DEPTH))
            .transpose()?;
        let visible_before = setup.round_bound();
        Ok(Self { clock, mode, progress: std::sync::Mutex::default(), visible_before })
    }

    /// A round begins with `read`: in the lockstep the cycle inputs of the node take, from
    /// now on, the samples sent before it.
    pub(crate) fn open_round(&self, read: ClockRead) {
        if self.mode == TimeMode::Lockstep {
            self.visible_before.store(read.sent_nanos, Ordering::Release);
        }
    }

    /// Record a `/clock` sample that a `WaitSet` of the node has read, node-wide, and
    /// open its round.
    pub(crate) fn record_read(&self, read: ClockRead) {
        crate::locked(&self.progress).note_read(read);
        self.open_round(read);
    }

    /// The newest `/clock` sample that any `WaitSet` of the node has read, if any.
    fn newest_read(&self) -> Option<ClockRead> {
        crate::locked(&self.progress).newest()
    }

    /// The `/clock` input; `None` on host time.
    pub(crate) const fn clock(&self) -> Option<&FrameworkInput> {
        self.clock.as_ref()
    }

    /// On simulated time in an open-loop playback: the node reports no progress.
    pub(crate) fn open_loop(&self) -> bool {
        self.mode == TimeMode::OpenLoop
    }
}

impl Timeline for SimTimeline {
    fn mode(&self) -> TimeMode {
        self.mode
    }

    fn start(&self, node: &HyphaNode) -> Result<(), Error> {
        if self.clock.is_none() {
            return Ok(());
        }
        // Written after the log commit, so the configured console and sinks receive it.
        if !SIM_TIME_WARNED.swap(true, Ordering::AcqRel) {
            log::warn!(target: "hypha", "{SIM_TIME_WARNING}");
        }
        // A process that a backward /clock rewound builds its node again: the clock starts
        // over, so the first /clock value of the new timeline anchors the cycles.
        let rewound = restart::take_rewind();
        // The first /clock value, not this zero, anchors the replay cycles. A later sim node
        // must not reset another node's time.
        let placeholder_needed = rewound.is_some() || !hypha_time::is_sim_time();
        if placeholder_needed
            && !hypha_time::enable_sim_time_placeholder(hypha_time::Time::from_nanos(0))
        {
            return Err(Error::InvalidState);
        }
        // In the lockstep the node of a rewound process waits here, before any port of its
        // own, so the player sees every participant leave before one comes back.
        match rewound {
            Some(after) if !self.open_loop() => restart::rejoin(self, node, after),
            _ => Ok(()),
        }
    }

    fn attach(&self, set: &HyphaWaitSet) -> Result<(), Error> {
        let Some(clock) = self.clock.as_ref() else {
            return Ok(());
        };
        // A `/clock` sample wakes this WaitSet, which then drains it.
        clock.attach(set)
    }

    /// Advance simulated time from `/clock` before the turn evaluates timers or callbacks.
    ///
    /// Each `/clock` sample is recorded on the node still under the input's lock, so the
    /// recorded newest is never older than the clock. A sample lower than the newest one
    /// the node applied is not applied and ends the run with `ClockRewound`, whatever the
    /// `WaitSet` holds and in the lockstep or not: nothing rewinds in place (#130). A CLI
    /// tool follows the clock back.
    fn begin_turn(&self, turn: &mut Turn<'_, '_>) -> Result<Option<TurnMark>, Progression> {
        let Some(clock) = self.clock.as_ref() else {
            return Ok(None);
        };
        let node = turn.node();
        let name = hypha_node::node::node_name(node);
        let refuses_rewind =
            hypha_node::node::node_kind(node) == hypha_core::port::NodeKind::Application;
        turn.drain(clock, |sample| {
            let read = read_clock_sample(sample)?;
            if refuses_rewind
                && let Some(newest) = self.newest_read()
                && read.nanos < newest.nanos
            {
                let rewound = restart::refuse_clock_rewind(name, newest.nanos, read);
                return Err(Error::from_status(rewound));
            }
            apply_clock_read(read)?;
            self.record_read(read);
            Ok(())
        })?;
        // Taken before the clock is read: the deadlines up to it are then among those that
        // this turn's timers fire.
        Ok(self
            .newest_read()
            .map(|read| TurnMark { nanos: read.nanos, sent_nanos: read.sent_nanos }))
    }

    fn end_turn(&self, turn: &mut Turn<'_, '_>, mark: Option<TurnMark>, now: hypha_time::Time) {
        let snapshot =
            mark.map(|mark| ClockRead { nanos: mark.nanos, sent_nanos: mark.sent_nanos });
        let node = turn.node();
        match progress_turn(snapshot, now.nanos(), || turn.reports_progress(), || turn.next_event())
        {
            ProgressTurn::Hold => {}
            ProgressTurn::Withdraw => self.leave(node, turn.waitset()),
            ProgressTurn::Offer(read) => {
                let next = turn.next_event().and_then(|nanos| u64::try_from(nanos).ok());
                let next = next.unwrap_or(crate::rules::replay_progress::NO_NEXT_EVENT);
                self.report(node, turn.waitset(), read, next);
            }
        }
    }

    fn leave(&self, node: &HyphaNode, waitset: hypha_node::WaitSetId) {
        self.withdraw(node, waitset);
    }

    /// Open the progress publisher, so that an upstream is visible to its downstream
    /// before its first report.
    fn commit(&self, node: &HyphaNode) -> Result<(), Error> {
        self.ensure_publisher(node).map_err(Error::from_status)
    }
}

/// Set simulated time from one `/clock` sample, and return what the sample carried.
pub(crate) fn apply_clock_sample(sample: FrameworkSample<'_>) -> Result<ClockRead, Error> {
    let read = read_clock_sample(sample)?;
    apply_clock_read(read)?;
    Ok(read)
}

/// What one `/clock` sample carries; `CorruptPayload` for one that is no clock.
fn read_clock_sample(sample: FrameworkSample<'_>) -> Result<ClockRead, Error> {
    let nanos = hypha_wire::ros_time::RosTime::decode_clock(sample.payload())
        .map(hypha_wire::ros_time::RosTime::as_nanos)
        .ok_or(Error::CorruptPayload)?;
    Ok(ClockRead { nanos, sent_nanos: sample.sent_nanos() })
}

/// Set simulated time to the value of `read`.
fn apply_clock_read(read: ClockRead) -> Result<(), Error> {
    let signed = i64::try_from(read.nanos).map_err(|_| Error::CorruptPayload)?;
    hypha_node::clock::clock_set_sim_time(signed)
}
