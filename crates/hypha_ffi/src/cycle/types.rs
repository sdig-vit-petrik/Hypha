//! The `#[repr(C)]` values of the cycle surface, and their conversions from and to the plain
//! types of `hypha_node`. A conversion maps fields; a value a plain type cannot hold is
//! refused with `InvalidArgument`.

use std::os::raw::c_char;

use hypha_node as node;
use hypha_node::HyphaNode;

use crate::HyphaStatus;
use crate::boundary::flag;

/// Silence and stagnation limits of one supervised input, in nanoseconds.
/// Zero turns that check off.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HyphaSupervisionLimits {
    /// Time without an accepted sample before the input is silent.
    pub silence_nanos: i64,
    /// Time without an alive change before the input is stagnant.
    pub stagnation_nanos: i64,
}

/// The settings of a cycle that drives `/clock` for a simulator.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HyphaClockDriverOptions {
    /// The first `/clock` value, in nanoseconds, sent with no step. Zero or more, and below 2^32 seconds: `/clock` carries seconds in 32 bits.
    pub start_nanos: i64,
    /// A required participant silent this long fails the run. Positive.
    pub timeout_nanos: u64,
    /// Simulated seconds per host second. Zero steps as fast as the participants allow;
    /// otherwise positive and finite.
    pub real_time_factor: f64,
}

/// The supervision state of one input binding.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HyphaSupervisionReport {
    /// Bit mask of `HYPHA_FAULT_*`. Zero when unsupervised.
    pub faults: u32,
}

/// How one cycle input binding consumes retained samples.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HyphaCycleInputMode {
    /// Select the newest accepted sample.
    Latest = 0,
    /// Consume retained samples with an independent cursor.
    Queued = 1,
    /// Queued, newest only: a step examines the newest pending sample and drops the older
    /// ones as work-limit drops. A trigger in this mode steps on the newest of the samples
    /// due together and passes the older ones, counted the same way: on host time every
    /// sample pending in a turn, under simulated time the samples of one stamp
    /// (execution-model.md §6.6). `max_samples_per_iteration` is the queue the binding
    /// keeps between steps.
    Newest = 2,
}

/// Capture policy for one cycle input binding.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HyphaCycleBindingOptions {
    /// Latest or queued capture, a `HyphaCycleInputMode`. Another value is
    /// `HYPHA_STATUS_INVALID_ARGUMENT`.
    pub mode: u32,
    /// Queued samples examined per iteration. Must be nonzero for queued mode. A queued
    /// binding with more pending samples than its share drops the oldest of them. In
    /// newest mode, nonzero too: the samples the binding keeps pending between steps; a
    /// step examines one.
    pub max_samples_per_iteration: usize,
    /// 1 excludes the binding from node health, 0 keeps it in. A disabled input is never
    /// judged. Any other value is `HYPHA_STATUS_INVALID_ARGUMENT`.
    pub optional: u8,
}

/// Time observed for one cycle iteration.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HyphaCycleTime {
    /// The time the timer was scheduled to fire: simulated time under simulated time, else
    /// the monotonic host clock. Not a wall-clock stamp.
    pub scheduled_nanos: i64,
    /// Framework time at entry to the SDK callback, which every frame the step sends
    /// carries. A replay step under simulated time takes its deadline.
    pub callback_start_nanos: i64,
    /// Host monotonic time used to evaluate binding ages.
    pub capture_steady_nanos: i64,
    /// Time between the previous step and this one: the monotonic clock's difference on host
    /// time, the simulated clock's under simulated time.
    pub elapsed_nanos: i64,
    /// Periods that passed since the previous step without a step: 0 when the step is on
    /// time, in a replay step and in a triggered step.
    pub missed_periods: u64,
    /// Nonzero when elapsed time is present.
    pub has_elapsed: u8,
    /// Nonzero when a triggered step runs at the deadline the cycle asked for: no sample, and
    /// no trigger reads stale because of it.
    pub at_deadline: u8,
    /// Header stamp of this iteration, in nanoseconds since the Unix epoch.
    /// Framework time under simulated time, otherwise wall time.
    pub message_stamp_nanos: i64,
    /// Nonzero when a `RosTime` can hold the stamp. Zero also when the wall clock reads
    /// before the Unix epoch; the step still runs, so the caller checks the flag.
    pub message_stamp_valid: u8,
}

/// Borrowed payload selected for one binding during the cycle callback.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HyphaCycleSampleView {
    /// ROS wire payload bytes.
    pub payload: *const u8,
    /// Payload byte count.
    pub payload_len: usize,
    /// Host monotonic transport send time.
    pub transport_sent_nanos: u64,
    /// The sample's sequence in its source, for `hypha_cycle_image_reject_sample`.
    pub sequence: u64,
    /// The publisher instance that sent the frame.
    pub publisher_id: u64,
    /// The send sequence of that publisher, from the frame header. Wraps.
    pub publisher_sequence: u64,
}

/// The held sample facts of one input binding: the newest usable sample it captured.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HyphaCycleHeldReport {
    /// Samples the source had accepted at capture. Wraps.
    pub received_total: u64,
    /// Nonzero when a held sample exists.
    pub has_held: u8,
    /// Sequence of the held sample. Zero when `has_held` is zero.
    pub held_sequence: u64,
}

/// Capture result for one input binding.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HyphaCycleBindingReport {
    /// One of the `HYPHA_CYCLE_VERDICT_*` values.
    pub verdict: u32,
    /// Usable samples selected for this iteration.
    pub sample_count: usize,
    /// Queued retained samples still pending through the high-water mark. Zero for a
    /// latest binding.
    pub backlog_samples: usize,
    /// The oldest excess pending samples discarded in this step, and the samples a
    /// newest-only trigger passed for a newer one since its last step.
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

/// Cumulative cycle outcomes.
#[repr(C)]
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
    /// The longest step callback since the commit, in host monotonic time; zero before
    /// the first.
    pub max_step_nanos: u64,
    /// Steps longer than the period, on host time only; zero for a triggered cycle and
    /// under simulated time.
    pub overruns: u64,
}

/// The head of `hypha_cycle_state`: the number of inputs of the cycle and its cumulative
/// outcomes as of the last finished step. The caller owns the struct, which holds no pointer
/// and needs no destroy.
///
/// `size` is `sizeof(HyphaCycleState)` of the caller's header, set by the caller; it must
/// equal the library's, or the call is `HYPHA_STATUS_INVALID_ARGUMENT`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HyphaCycleState {
    /// Set by the caller to `sizeof(HyphaCycleState)`; the library checks it exactly.
    pub size: u32,
    /// The number of inputs of the cycle: the entries `hypha_cycle_state` fills, one per
    /// binding, in binding order. Set also when the call is `HYPHA_STATUS_TOO_LARGE`.
    pub input_count: u32,
    /// The cycle's counters.
    pub health: HyphaCycleHealth,
}

/// `sizeof(HyphaCycleState)`, as the caller must pass it in `size`.
pub(crate) const CYCLE_STATE_SIZE: u32 = {
    let size = size_of::<HyphaCycleState>();
    assert!(size <= u32::MAX as usize);
    #[expect(clippy::cast_possible_truncation, reason = "checked on the line above")]
    {
        size as u32
    }
};

/// Cumulative outcomes for one input binding. Every count wraps.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HyphaCycleBindingHealth {
    /// Most recent image report.
    pub capture: HyphaCycleBindingReport,
    /// Cumulative history losses and, for a queued binding, transport sequence gaps; a
    /// latest binding counts neither.
    pub overrun_total: u64,
    /// Cumulative samples intentionally discarded by queued work policies, newest-only
    /// passes included.
    pub work_limit_drops_total: u64,
    /// Cumulative age rejections.
    pub age_rejections_total: u64,
    /// Latest iterations with no usable value.
    pub latest_unavailable_iterations: u64,
    /// Transitions from usable to stale latest value.
    pub usable_to_stale_transitions: u64,
}

/// Everything one input binding reports: in a step from the image
/// (`hypha_cycle_image_binding`), or from the snapshot of the last finished step
/// (`hypha_cycle_binding`, from any thread).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HyphaCycleBindingView {
    /// The cumulative counts, with the capture of the step the view describes.
    pub health: HyphaCycleBindingHealth,
    /// The held sample facts at that capture.
    pub held: HyphaCycleHeldReport,
    /// The supervision faults at that capture. Zero for an unsupervised binding.
    pub supervision: HyphaSupervisionReport,
    /// 1 when the binding is ok for its node: unwired, advisory (`optional`), or usable
    /// and not stagnant.
    pub ok: u8,
    /// The age the verdict compared with the silence limit, on the capture clock: of
    /// the newest admitted sample, or, before any sample, the time since the first capture.
    pub age_nanos: u64,
}

/// What one input's supervision binding reads: the port table, the checks the code
/// It is read for the call only.
///
/// `silence_ms` is required on an enabled input, advisory or not, unless `unsupervised`
/// is set, and refused with it; `silence_ms = 0` is an input with no time limit, as the
/// tag is. `stagnation_ms` is read when `check_stagnation` is set. A limit is 1 ms to one
/// hour. A key the request does not allow and a limit out of range are `InvalidArgument`;
/// a declared limit that is missing is `NotAvailable`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HyphaInputSupervisionRequest {
    /// The node whose parameter file holds `ports.inputs.<name>`. Not null.
    pub node: *const HyphaNode,
    /// The port name, `name_len` UTF-8 bytes. Empty for an unnamed port, which
    /// accepts no declared check.
    pub name: *const c_char,
    /// The byte length of `name`.
    pub name_len: usize,
    /// 1 when the port is tagged `unsupervised`: it runs without `silence_ms`. Else 0.
    pub unsupervised: u8,
    /// 1 when the port reads `stagnation_ms` (it has an alive counter). Else 0.
    pub check_stagnation: u8,
    /// 1 when the port reads its topic from the table, so a `topic` key is allowed. Else 0.
    pub takes_topic: u8,
}

/// What the binding attached.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HyphaInputSupervisionResult {
    /// Nonzero when limits attached: the input is supervised.
    pub attached: u8,
    /// The limits that attached, in nanoseconds; zero when `attached` is zero.
    pub limits: HyphaSupervisionLimits,
}

impl TryFrom<u32> for HyphaCycleInputMode {
    type Error = HyphaStatus;

    fn try_from(value: u32) -> Result<Self, HyphaStatus> {
        match value {
            0 => Ok(Self::Latest),
            1 => Ok(Self::Queued),
            2 => Ok(Self::Newest),
            _ => Err(HyphaStatus::InvalidArgument),
        }
    }
}

impl From<HyphaCycleInputMode> for node::HyphaCycleInputMode {
    fn from(mode: HyphaCycleInputMode) -> Self {
        match mode {
            HyphaCycleInputMode::Latest => Self::Latest,
            HyphaCycleInputMode::Queued => Self::Queued,
            HyphaCycleInputMode::Newest => Self::Newest,
        }
    }
}

impl TryFrom<HyphaCycleBindingOptions> for node::HyphaCycleBindingOptions {
    type Error = HyphaStatus;

    /// `InvalidArgument` for a mode that is none of `HyphaCycleInputMode`, or an `optional` that
    /// is not 0 or 1.
    fn try_from(options: HyphaCycleBindingOptions) -> Result<Self, HyphaStatus> {
        Ok(Self {
            mode: HyphaCycleInputMode::try_from(options.mode)?.into(),
            max_samples_per_iteration: options.max_samples_per_iteration,
            optional: flag(options.optional, "options.optional")?,
        })
    }
}

impl From<HyphaClockDriverOptions> for node::HyphaClockDriverOptions {
    fn from(options: HyphaClockDriverOptions) -> Self {
        Self {
            start_nanos: options.start_nanos,
            timeout_nanos: options.timeout_nanos,
            real_time_factor: options.real_time_factor,
        }
    }
}

impl TryFrom<HyphaInputSupervisionRequest> for node::HyphaInputSupervisionRequest {
    type Error = HyphaStatus;

    /// `InvalidArgument` for a flag that is not 0 or 1.
    fn try_from(request: HyphaInputSupervisionRequest) -> Result<Self, HyphaStatus> {
        Ok(Self {
            unsupervised: flag(request.unsupervised, "request.unsupervised")?,
            check_stagnation: flag(request.check_stagnation, "request.check_stagnation")?,
            takes_topic: flag(request.takes_topic, "request.takes_topic")?,
        })
    }
}

impl From<node::HyphaSupervisionLimits> for HyphaSupervisionLimits {
    fn from(limits: node::HyphaSupervisionLimits) -> Self {
        Self { silence_nanos: limits.silence_nanos, stagnation_nanos: limits.stagnation_nanos }
    }
}

/// What the binding attached: `None` when nothing did.
impl From<Option<node::HyphaSupervisionLimits>> for HyphaInputSupervisionResult {
    fn from(limits: Option<node::HyphaSupervisionLimits>) -> Self {
        Self { attached: u8::from(limits.is_some()), limits: limits.unwrap_or_default().into() }
    }
}

impl From<node::HyphaCycleTime> for HyphaCycleTime {
    fn from(time: node::HyphaCycleTime) -> Self {
        Self {
            scheduled_nanos: time.scheduled_nanos,
            callback_start_nanos: time.callback_start_nanos,
            capture_steady_nanos: time.capture_steady_nanos,
            elapsed_nanos: time.elapsed_nanos,
            missed_periods: time.missed_periods,
            has_elapsed: u8::from(time.has_elapsed),
            at_deadline: u8::from(time.at_deadline),
            message_stamp_nanos: time.message_stamp_nanos,
            message_stamp_valid: u8::from(time.message_stamp_valid),
        }
    }
}

impl From<&node::safe::HistorySample> for HyphaCycleSampleView {
    fn from(sample: &node::safe::HistorySample) -> Self {
        // Valid for the step: bytes read in place move only between steps.
        let (payload, payload_len) = sample.payload.raw_parts();
        Self {
            payload,
            payload_len,
            transport_sent_nanos: sample.transport_sent_nanos,
            sequence: sample.sequence,
            publisher_id: sample.origin.publisher_id,
            publisher_sequence: sample.origin.sequence,
        }
    }
}

impl From<node::CycleHealth> for HyphaCycleHealth {
    fn from(health: node::CycleHealth) -> Self {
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

/// The C view of one input: the capture of its last step beside its counts. An input that
/// has not captured yet reads as never arrived.
impl From<node::InputState> for HyphaCycleBindingView {
    fn from(state: node::InputState) -> Self {
        let capture = state.capture.unwrap_or_default();
        Self {
            health: HyphaCycleBindingHealth {
                capture: HyphaCycleBindingReport {
                    verdict: u32::from(capture.verdict.code()),
                    sample_count: capture.sample_count,
                    backlog_samples: capture.backlog_samples,
                    work_limit_drops: capture.work_limit_drops,
                    lost_since_capture: capture.lost_since_capture,
                    lost_total: state.loss.overflow,
                    stale_since_capture: capture.stale_since_capture,
                    stale_total: state.age_rejections,
                },
                overrun_total: state.loss.overflow.wrapping_add(state.loss.sequence),
                work_limit_drops_total: state.loss.work_limit,
                age_rejections_total: state.age_rejections,
                latest_unavailable_iterations: state.latest_unavailable_iterations,
                usable_to_stale_transitions: state.usable_to_stale_transitions,
            },
            held: HyphaCycleHeldReport {
                received_total: capture.received_total,
                has_held: u8::from(capture.held_sequence.is_some()),
                held_sequence: capture.held_sequence.unwrap_or(0),
            },
            supervision: HyphaSupervisionReport { faults: capture.faults() },
            ok: u8::from(capture.ok),
            age_nanos: capture.age_nanos,
        }
    }
}
