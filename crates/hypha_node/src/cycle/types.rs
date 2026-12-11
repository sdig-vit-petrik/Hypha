//! The values of the cycle surface, as plain Rust types. `hypha_ffi` holds the C-layout copies.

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

/// Fault bit: the input is stale, its newest sample older than the silence limit.
pub const HYPHA_FAULT_STALE: u32 = 1;
/// Fault bit: the alive counter unchanged within the stagnation limit.
pub const HYPHA_FAULT_STAGNANT: u32 = 2;
const _: () = assert!(HYPHA_FAULT_STALE == hypha_cycle::FAULT_STALE);
const _: () = assert!(HYPHA_FAULT_STAGNANT == hypha_cycle::FAULT_STAGNANT);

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

/// The supervision state of one input binding.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HyphaSupervisionReport {
    /// Bit mask of `HYPHA_FAULT_*`. Zero when unsupervised.
    pub faults: u32,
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

/// The held sample facts of one input binding: the newest usable sample it captured.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HyphaCycleHeldReport {
    /// Samples the source had accepted at capture. Wraps.
    pub received_total: u64,
    /// Whether a held sample exists.
    pub has_held: bool,
    /// Zero when there is none.
    pub held_sequence: u64,
}

/// Capture result for one input binding. The default is the report of a binding that has not
/// captured yet: never arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HyphaCycleBindingReport {
    /// One of the `HYPHA_CYCLE_VERDICT_*` values.
    pub verdict: u32,
    /// Usable samples selected for this iteration.
    pub sample_count: usize,
    /// Queued retained samples still pending; zero for a latest binding.
    pub backlog_samples: usize,
    /// Oldest excess pending samples discarded in this step, and samples a newest-only trigger passed.
    pub work_limit_drops: u64,
    /// Samples overwritten before this binding examined them since last capture.
    pub lost_since_capture: u64,
    /// Cumulative samples lost to internal history retention for this binding.
    pub lost_total: u64,
    /// Samples older than the silence limit, and late triggers, in this capture.
    pub stale_since_capture: u64,
    /// Cumulative samples rejected by age for this binding.
    pub stale_total: u64,
}

impl Default for HyphaCycleBindingReport {
    fn default() -> Self {
        Self {
            verdict: HYPHA_CYCLE_VERDICT_NEVER_ARRIVED,
            sample_count: 0,
            backlog_samples: 0,
            work_limit_drops: 0,
            lost_since_capture: 0,
            lost_total: 0,
            stale_since_capture: 0,
            stale_total: 0,
        }
    }
}

/// Cumulative cycle outcomes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HyphaCycleHealth {
    /// Completed step callbacks.
    pub iterations: u64,
    /// Cumulative timer missed periods.
    pub missed_periods: u64,
    /// Step and pre-dispatch failures.
    pub callback_failures: u64,
    /// Output send attempts.
    pub output_attempts: u64,
    /// Successful output sends.
    pub output_successes: u64,
    /// Failed output sends.
    pub output_failures: u64,
    /// Framework time of the latest capture.
    pub observed_framework_nanos: i64,
    /// Host steady time of the latest capture.
    pub observed_steady_nanos: i64,
    /// Step callbacks that returned, failed ones included.
    pub steps: u64,
    /// Host monotonic duration of the last step callback; zero before the first.
    pub last_step_nanos: u64,
    /// The longest step callback since the commit, in host monotonic time.
    pub max_step_nanos: u64,
    /// Steps longer than the period, on host time only.
    pub overruns: u64,
}

/// Cumulative outcomes for one input binding. Every count wraps.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HyphaCycleBindingHealth {
    /// Most recent image report.
    pub capture: HyphaCycleBindingReport,
    /// Cumulative history losses and, for a queued binding, transport sequence gaps.
    pub overrun_total: u64,
    /// Cumulative samples discarded by queued work policies, newest-only passes included.
    pub work_limit_drops_total: u64,
    /// Cumulative age rejections.
    pub age_rejections_total: u64,
    /// Latest iterations with no usable value.
    pub latest_unavailable_iterations: u64,
    /// Transitions from usable to stale latest value.
    pub usable_to_stale_transitions: u64,
}

/// Everything one input binding reports.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HyphaCycleBindingView {
    /// The cumulative counts, with the capture of the step the view describes.
    pub health: HyphaCycleBindingHealth,
    /// The held sample facts at that capture.
    pub held: HyphaCycleHeldReport,
    /// The supervision faults at that capture. Zero for an unsupervised binding.
    pub supervision: HyphaSupervisionReport,
    /// Whether the binding is ok for its node: unwired, advisory, or usable and not stagnant.
    pub ok: bool,
    /// The age the verdict compared with the silence limit, on the capture clock.
    pub age_nanos: u64,
}

/// Names the step a caller works on, from `hypha_waitset_next` (or the step harness) to its
/// `hypha_waitset_done`: the `token` of a `HYPHA_WORK_STEP` item. The library checks it; zero
/// names no step. The image and emission calls take it.
pub type HyphaStep = u64;

/// The C view of a cycle's health.
impl From<hypha_cycle::CycleHealth> for HyphaCycleHealth {
    fn from(health: hypha_cycle::CycleHealth) -> Self {
        Self {
            iterations: health.iterations,
            missed_periods: health.missed_periods,
            callback_failures: health.callback_failures,
            output_attempts: health.output_attempts,
            output_successes: health.output_successes,
            output_failures: health.output_failures,
            observed_framework_nanos: health.observed_framework_nanos,
            observed_steady_nanos: health.observed_steady_nanos,
            steps: health.steps,
            last_step_nanos: health.last_step_nanos,
            max_step_nanos: health.max_step_nanos,
            overruns: health.overruns,
        }
    }
}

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
