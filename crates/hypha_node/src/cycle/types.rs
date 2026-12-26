//! The values of the cycle surface, as plain Rust types. `hypha_ffi` holds the C-layout copies.

use crate::node_state::ReportedState;
pub use crate::subscriber::Transport;
pub use hypha_cycle::{CycleHealth, InputVerdict};

/// Freshness verdict: the newest admitted sample is within the silence limit (for a latest
/// binding with none retained, its held sample). A queued binding with no new sample is
/// usable.
pub const HYPHA_CYCLE_VERDICT_USABLE: u32 = hypha_cycle::InputVerdict::Usable.code() as u32;
/// The capture clock has admitted no sample since the binding was created.
pub const HYPHA_CYCLE_VERDICT_NEVER_ARRIVED: u32 =
    hypha_cycle::InputVerdict::NeverArrived.code() as u32;
/// The newest admitted sample is older than the silence limit or stamped after the
/// capture clock.
pub const HYPHA_CYCLE_VERDICT_STALE: u32 = hypha_cycle::InputVerdict::Stale.code() as u32;

/// Silence and stagnation limits of one supervised input, in nanoseconds; zero turns a check off.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HyphaSupervisionLimits {
    /// Time without an accepted sample before the input is silent.
    pub silence_nanos: i64,
    /// Time without an alive change before the input is stagnant.
    pub stagnation_nanos: i64,
}

/// The settings of a cycle that drives `/clock` for a simulator.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HyphaClockDriverOptions {
    /// The first `/clock` value, in nanoseconds: zero or more, below 2^32 seconds.
    pub start_nanos: i64,
    /// A required participant silent this long fails the run. Positive.
    pub timeout_nanos: u64,
    /// Simulated seconds per host second: zero (as fast as possible), or positive and finite.
    pub real_time_factor: f64,
}

/// How one cycle input binding consumes retained samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HyphaCycleInputMode {
    /// Select the newest accepted sample.
    Latest,
    /// Consume retained samples with an independent cursor.
    Queued,
    /// Queued, newest only: a step examines the newest pending sample and drops the older ones.
    Newest,
}

/// The SDK default of `HyphaCycleBindingOptions::max_samples_per_iteration` for a
/// queued input that sets no limit of its own: 8 samples per step.
pub const HYPHA_DEFAULT_ARRIVALS_PER_STEP: usize = 8;

/// Capture policy for one cycle input binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HyphaCycleBindingOptions {
    /// Latest, queued or newest capture.
    pub mode: HyphaCycleInputMode,
    /// Samples examined per step: nonzero for a queued or newest binding.
    pub max_samples_per_iteration: usize,
    /// An optional binding is left out of node health.
    pub optional: bool,
}

/// Time observed for one cycle iteration.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HyphaCycleTime {
    /// The time the timer was scheduled to fire: simulated time, else the monotonic host clock.
    pub scheduled_nanos: i64,
    /// Framework time at entry to the step, which every frame the step sends carries.
    pub callback_start_nanos: i64,
    /// Host monotonic time used to evaluate binding ages.
    pub capture_steady_nanos: i64,
    /// Time between the previous step and this one on the clock the step runs on.
    pub elapsed_nanos: i64,
    /// Periods that passed since the previous step without a step; 0 for a replay or triggered step.
    pub missed_periods: u64,
    /// Whether elapsed time is present.
    pub has_elapsed: bool,
    /// A triggered step that runs at the deadline the cycle asked for: no sample.
    pub at_deadline: bool,
    /// Header stamp of this iteration, in nanoseconds since the Unix epoch.
    pub message_stamp_nanos: i64,
    /// Whether a `RosTime` can hold the stamp; false also when the wall clock reads before the epoch.
    pub message_stamp_valid: bool,
}

/// Samples one input lost, by cause. Every count wraps.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Loss {
    /// Samples overwritten in the history before the binding examined them.
    pub overflow: u64,
    /// Samples discarded by a queued work policy, newest-only passes included.
    pub work_limit: u64,
    /// Samples the transport lost, from sequence gaps. Only a binding that needs every
    /// sample counts them (`hypha_cycle::counts_losses`).
    pub sequence: u64,
}

impl Loss {
    /// Every sample the input never delivered: the one loss count of `~/state`.
    #[must_use]
    pub const fn total(self) -> u64 {
        self.overflow.wrapping_add(self.work_limit).wrapping_add(self.sequence)
    }
}

/// What one input binding reported at the capture of its cycle's step. The default is the
/// capture of a binding that has not captured yet: never arrived, not ok.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InputCapture {
    /// The freshness verdict.
    pub verdict: InputVerdict,
    /// The alive counter has not changed for longer than the stagnation limit.
    pub stagnant: bool,
    /// No sample within the silence limit, an input that never arrived and has passed its
    /// limit included. It can stand beside `NeverArrived`. False when unsupervised.
    pub late: bool,
    /// Whether the binding is ok for its node: unwired, advisory, or usable and not stagnant.
    pub ok: bool,
    /// The age the verdict compared with the silence limit, on the capture clock.
    pub age_nanos: u64,
    /// Samples the source had accepted at capture. Wraps.
    pub received_total: u64,
    /// The sequence of the held sample, when one exists.
    pub held_sequence: Option<u64>,
    /// Usable samples selected for the step.
    pub sample_count: usize,
    /// Samples the step discarded as work-limit drops, and samples a newest-only trigger passed.
    pub work_limit_drops: u64,
}

/// Everything one input reports: who it reads, the capture of the cycle's last step, and the
/// counts since the input began. Every count wraps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InputState {
    /// The topic of the input's source.
    pub topic: String,
    /// The message type of its subscriber; empty for none.
    pub data_type: String,
    /// The MD5 of its subscriber; empty for none.
    pub md5: String,
    /// Whether the input counts for its node: wired and not advisory.
    pub required: bool,
    /// The last step's capture; `None` before the first, or for an input no cycle reads.
    pub capture: Option<InputCapture>,
    /// The samples it never delivered.
    pub loss: Loss,
    /// Samples rejected by their age.
    pub age_rejections: u64,
    /// Samples a port of its source could not decode.
    pub undecodable: u64,
    /// The counters of its subscriber.
    pub transport: Transport,
}

/// One cycle: its name, its counters and its inputs in binding order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CycleState {
    /// The cycle's name.
    pub name: String,
    /// The cumulative outcomes as of the last finished step.
    pub health: CycleHealth,
    /// What the last completed step said of the node.
    pub reported: ReportedState,
    /// The steps that ran to their end.
    pub steps: u64,
    /// The time of the last completed step on the node's event clock; `None` before the first.
    pub stepped_at_nanos: Option<i64>,
    /// The longest time between two steps: the period, or the shortest silence limit of the
    /// triggers. `None` for a cycle that steps only when a sample arrives.
    pub due_nanos: Option<i64>,
    /// One state per input binding.
    pub inputs: Vec<InputState>,
}

/// Names the step a caller works on, from `hypha_waitset_next` (or the step harness) to its
/// `hypha_waitset_done`: the `token` of a `HYPHA_WORK_STEP` item. The library checks it; zero
/// names no step. The image and emission calls take it.
pub type HyphaStep = u64;

/// What the dispatcher asks of one step (#281): an argument of the tick, never state the
/// dispatcher writes into the cycle before the call.
#[derive(Clone, Copy, Debug)]
pub(crate) enum StepCall {
    /// A rate cycle on host time, for its deadline: the step drains its own inputs.
    Host { scheduled_nanos: i64, missed_periods: u64 },
    /// A replay step, or a step of the clock driver: its inputs are drained by the caller
    /// and cut at the deadline.
    Replay { deadline_nanos: i64 },
    /// A triggered step at `time_nanos`: its inputs are drained by the caller; `cut` is true
    /// under simulated time, where they are cut at that time.
    Triggered { time_nanos: i64, trigger: hypha_cycle::TriggerStep, cut: bool },
}

impl StepCall {
    pub(crate) fn scheduled_nanos(self) -> i64 {
        match self {
            Self::Host { scheduled_nanos, .. } => scheduled_nanos,
            Self::Replay { deadline_nanos } => deadline_nanos,
            Self::Triggered { time_nanos, .. } => time_nanos,
        }
    }

    pub(crate) fn missed_periods(self) -> u64 {
        match self {
            Self::Host { missed_periods, .. } => missed_periods,
            Self::Replay { .. } | Self::Triggered { .. } => 0,
        }
    }

    /// The data-time cut of a replay step, or of a triggered step under simulated time.
    pub(crate) fn replay_cut(self) -> Option<i64> {
        match self {
            Self::Host { .. } | Self::Triggered { cut: false, .. } => None,
            Self::Replay { deadline_nanos } => Some(deadline_nanos),
            Self::Triggered { time_nanos, cut: true, .. } => Some(time_nanos),
        }
    }

    pub(crate) fn trigger_step(self) -> Option<hypha_cycle::TriggerStep> {
        match self {
            Self::Triggered { trigger, .. } => Some(trigger),
            Self::Host { .. } | Self::Replay { .. } => None,
        }
    }
}

/// What a step asked of the wake-up of its triggered cycle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DeadlineRequest {
    /// Nothing: the earlier request stands.
    #[default]
    Keep,
    /// A step with no sample at this framework time, in nanoseconds.
    Set(i64),
    /// No wake-up.
    Clear,
}

/// Declaration of one input binding on a `HyphaStepCycle` (the `testing` feature).
#[derive(Debug, Clone, Copy)]
pub struct StepInputSpec<'a> {
    /// Capture options (mode, max samples per step, optional/advisory health flag).
    pub options: HyphaCycleBindingOptions,
    /// Table name under `[ports.inputs.<name>]`, empty for an unnamed port.
    pub port_name: &'a str,
    /// Whether the port reads its topic from `[ports.inputs.<name>]`.
    pub from_param: bool,
    /// Whether the port is tagged `optionalTopic`.
    pub optional_topic: bool,
    /// Whether the port is tagged `unsupervised`.
    pub unsupervised: bool,
}

/// Declaration of one output binding on a `HyphaStepCycle` (the `testing` feature).
#[derive(Debug, Clone, Copy)]
pub struct StepOutputSpec<'a> {
    /// Maximum messages the output may send in one step (`perStep`).
    pub max_messages_per_step: u32,
    /// Table name under `[ports.outputs.<name>]`, empty for an unnamed output.
    pub port_name: &'a str,
    /// Whether the output reads its topic from `[ports.outputs.<name>]`.
    pub from_param: bool,
    /// Whether the output is tagged `optionalTopic`.
    pub optional_topic: bool,
}
