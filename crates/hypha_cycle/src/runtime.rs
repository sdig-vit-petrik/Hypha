//! Production cycle capture, emission validation, and output failure policy.

use std::fmt;
use std::sync::{Arc, Mutex};

mod emission;
#[cfg(feature = "testing")]
mod headless;
mod triggers;
pub use emission::EmissionBudget;
mod helpers;
use helpers::{message_stamp_fits_ros_time, settle_history};

use super::{
    BindingCapture, BindingOptions, CaptureClock, CycleHistory, Supervision, SupervisionLimits,
    TriggerStep,
};

/// Why the cycle runtime refused a call or failed an iteration on its own account. A
/// failure of the step or of a send is the caller's error type, which takes these through
/// `From<CycleError>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CycleError {
    /// An index named no binding or output, or a value did not fit the cycle.
    InvalidArgument,
    /// A step staged more messages on an output than its count allows, or the cycle has no
    /// room for another trigger.
    ResourceLimit,
    /// A step staged a message larger than its output's payload limit.
    TooLarge,
}

impl fmt::Display for CycleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidArgument => "an index or value the cycle does not hold",
            Self::ResourceLimit => "more messages than the output allows in one step",
            Self::TooLarge => "a message larger than the output carries",
        })
    }
}

impl std::error::Error for CycleError {}
const NANOS_PER_SECOND: i64 = 1_000_000_000;

/// Timing of one cycle iteration.
///
///
/// The caller sets `scheduled_nanos`, `capture_steady_nanos`, `missed_periods`,
/// `replay_cut_nanos` and `trigger_step`; the runtime derives the rest.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CycleTime {
    /// Framework time the timer was scheduled to fire. Set by the caller.
    pub scheduled_nanos: i64,
    /// Framework time at entry to the SDK callback. Derived.
    pub callback_start_nanos: i64,
    /// Host monotonic time used to evaluate binding ages. Set by the caller.
    pub capture_steady_nanos: i64,
    /// Time between the previous step and this one, on the monotonic clock on host time
    /// or the framework clock under simulated time; `None` before a previous step. Derived.
    pub elapsed_nanos: Option<i64>,
    /// Periods that passed since the previous step without a step. Set by the caller.
    pub missed_periods: u64,
    /// Header stamp in nanoseconds since the Unix epoch; `None` without a stamp. Derived.
    pub message_stamp_nanos: Option<i64>,
    /// True when the message stamp is present and a `RosTime` can hold it. Derived.
    pub message_stamp_valid: bool,
    /// The data-time cut of a replay step, in framework nanoseconds: only samples stamped
    /// before it are admitted, or at it in a step of a triggered cycle, and ages count from
    /// it. `None` judges in host time.
    pub replay_cut_nanos: Option<u64>,
    /// What the trigger ports hold in a step of a triggered cycle; `None` for a rate cycle.
    /// Under a replay cut every input of such a step admits its samples through the cut.
    pub trigger_step: Option<TriggerStep>,
}

/// Cumulative cycle counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CycleHealth {
    /// Steps that succeeded and whose messages kept the limits of their outputs.
    pub iterations: u64,
    /// Cumulative missed timer periods.
    pub missed_periods: u64,
    /// Iterations that failed in the capture, the step or the check of its messages.
    pub callback_failures: u64,
    /// Output send attempts.
    pub output_attempts: u64,
    /// Successful output sends.
    pub output_successes: u64,
    /// Failed output sends.
    pub output_failures: u64,
    /// Framework time read after the latest capture.
    pub observed_framework_nanos: i64,
    /// Host steady time of the latest capture.
    pub observed_steady_nanos: i64,
    /// Step callbacks that returned, failed ones included.
    pub steps: u64,
    /// Host monotonic duration of the last step callback. Zero before the first.
    pub last_step_nanos: u64,
    /// The longest step callback since the cycle was committed.
    pub max_step_nanos: u64,
    /// Steps longer than the cycle period, counted on host time only.
    pub overruns: u64,
}

/// One message a step registered, held until the step has finished.
///
/// `T` is whatever the caller stages the payload in: a byte buffer or a filled loan.
#[derive(Debug)]
pub struct StagedMessage<T> {
    /// The output the message goes to.
    pub output: u32,
    /// The payload length in bytes.
    pub len: usize,
    /// The staged payload, handed to the send callback in order.
    pub value: T,
}

/// An iteration between [`CycleRuntime::begin_iteration`] and [`CycleRuntime::end_iteration`].
///
/// It owns what the step needs of the begin: the step's time. The output counts the step
/// spends are the runtime's ([`CycleRuntime::open_parts`]).
#[must_use = "an open iteration is closed by `end_iteration`"]
#[derive(Debug)]
pub struct OpenIteration {
    time: CycleTime,
}

impl OpenIteration {
    /// The time of the step, with the fields the runtime derives.
    #[must_use]
    pub const fn time(&self) -> CycleTime {
        self.time
    }
}

/// One binding of a cycle: the capture a step reads and what the runtime keeps to refresh it.
pub struct BindingSlot {
    capture: BindingCapture,
    /// `None` for a disabled source, which has no history to read.
    history: Option<Arc<Mutex<CycleHistory>>>,
    options: BindingOptions,
    /// Set by headless step tests (`force_binding_stale`) until the next delivery or reset.
    forced_stale: bool,
}

impl BindingSlot {
    /// What the binding captured for the open step.
    #[must_use]
    pub const fn capture(&self) -> &BindingCapture {
        &self.capture
    }
}

/// Owns the production capture and output-policy state for one cycle.
///
/// The FFI adapter and the deterministic Rust driver share
/// [`CycleRuntime::run_iteration_with_emissions`].
pub struct CycleRuntime {
    bindings: Vec<BindingSlot>,
    outputs: Vec<OutputBinding>,
    output_counts: Vec<u32>,
    /// The framework time of the previous step's entry, for `elapsed_nanos` under simulated time.
    last_callback_start: Option<i64>,
    /// The monotonic capture time of the previous step, for `elapsed_nanos` on host time.
    last_capture_steady: Option<i64>,
    health: CycleHealth,
    /// The trigger bindings of a triggered cycle, in binding order. A trigger port is named
    /// by its position here.
    triggers: Vec<usize>,
}

struct OutputBinding {
    max_payload_bytes: usize,
    max_messages_per_iteration: u32,
}

impl CycleRuntime {
    /// Create an empty runtime.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            bindings: Vec::new(),
            outputs: Vec::new(),
            output_counts: Vec::new(),
            last_callback_start: None,
            last_capture_steady: None,
            health: CycleHealth {
                iterations: 0,
                missed_periods: 0,
                callback_failures: 0,
                output_attempts: 0,
                output_successes: 0,
                output_failures: 0,
                observed_framework_nanos: 0,
                observed_steady_nanos: 0,
                steps: 0,
                last_step_nanos: 0,
                max_step_nanos: 0,
                overruns: 0,
            },
            triggers: Vec::new(),
        }
    }

    /// Add a live source binding, starting its cursor at current retained data.
    ///
    /// # Errors
    ///
    /// Returns an error status code if the capture cannot be created, or the maximum
    /// number of bindings is exceeded.
    pub fn add_binding(
        &mut self,
        history: Arc<Mutex<CycleHistory>>,
        options: BindingOptions,
    ) -> Result<u32, CycleError> {
        let held = crate::locked(&history);
        let capture = BindingCapture::new(&held, options.mode, options.max_samples_per_iteration)
            .ok_or(CycleError::InvalidArgument)?;
        drop(held);
        self.push_binding(Some(history), capture, options)
    }

    /// Add an optional source that was not wired; it never receives a sample.
    ///
    /// # Errors
    ///
    /// Returns an error status code if the binding options are invalid or the
    /// maximum number of bindings is exceeded.
    pub fn add_disabled_binding(&mut self, options: BindingOptions) -> Result<u32, CycleError> {
        let capture = BindingCapture::absent(options.mode, options.max_samples_per_iteration)
            .ok_or(CycleError::InvalidArgument)?;
        self.push_binding(None, capture, options)
    }

    fn push_binding(
        &mut self,
        history: Option<Arc<Mutex<CycleHistory>>>,
        capture: BindingCapture,
        options: BindingOptions,
    ) -> Result<u32, CycleError> {
        let index = u32::try_from(self.bindings.len()).map_err(|_| CycleError::ResourceLimit)?;
        self.bindings.push(BindingSlot { capture, history, options, forced_stale: false });
        Ok(index)
    }

    /// Add an output and return its declaration-order index. Every publication refusal
    /// of an output fails the owning `WaitSet`.
    ///
    /// # Errors
    ///
    /// Returns `CycleError::InvalidArgument` for an output that admits no message.
    pub fn add_output(
        &mut self,
        max_payload_bytes: usize,
        max_messages_per_iteration: u32,
    ) -> Result<u32, CycleError> {
        if max_messages_per_iteration == 0 {
            return Err(CycleError::InvalidArgument);
        }
        let index = u32::try_from(self.outputs.len()).map_err(|_| CycleError::ResourceLimit)?;
        self.outputs.push(OutputBinding { max_payload_bytes, max_messages_per_iteration });
        Ok(index)
    }

    /// Capture inputs, read the clock through `callback_start` (at most once,
    /// after capture), set the message stamp, invoke `step`, and send.
    /// `emissions` is caller-owned staging. A failed step or validation drops every staged
    /// value unsent, so a loan in `T` is released; otherwise `send` receives them in order.
    ///
    /// This is [`CycleRuntime::begin_iteration`], `step`, and [`CycleRuntime::end_iteration`]
    /// in one call, for a driver that runs the step inside it.
    ///
    /// # Errors
    ///
    /// Returns the status that failed the iteration: capture, step, emission validation, or
    /// the first output send that fails. The messages after it are not sent.
    pub fn run_iteration_with_emissions<ReadClock, S, D, T, E>(
        &mut self,
        time: CycleTime,
        callback_start: ReadClock,
        message_stamp: Option<i64>,
        emissions: &mut Vec<StagedMessage<T>>,
        step: S,
        send: D,
    ) -> Result<(), E>
    where
        ReadClock: FnOnce() -> i64,
        S: FnOnce(
            &[BindingSlot],
            CycleTime,
            &mut Vec<StagedMessage<T>>,
            &mut EmissionBudget<'_>,
        ) -> Result<(), E>,
        D: FnMut(u32, T) -> Result<(), E>,
        E: From<CycleError>,
    {
        let open = self.begin_iteration(time, callback_start, message_stamp, emissions)?;
        let (captures, mut budget) = self.open_parts(&open);
        let result = step(captures, open.time, emissions, &mut budget);
        self.end_iteration(open, result, emissions, send)
    }

    /// The first half of an iteration: capture inputs, read the clock through
    /// `callback_start` (at most once, after capture), derive the step's time, set the
    /// message stamp, clear `emissions` and zero the output counts. The step runs on the
    /// [`OpenIteration`] ([`CycleRuntime::open_parts`]) and the driver closes it with
    /// [`CycleRuntime::end_iteration`].
    ///
    /// # Errors
    ///
    /// Returns the status that failed the capture. The iteration is then counted as failed
    /// and nothing is open: the step does not run and there is no `end_iteration`.
    pub fn begin_iteration<ReadClock, T>(
        &mut self,
        mut time: CycleTime,
        callback_start: ReadClock,
        message_stamp: Option<i64>,
        emissions: &mut Vec<StagedMessage<T>>,
    ) -> Result<OpenIteration, CycleError>
    where
        ReadClock: FnOnce() -> i64,
    {
        let Ok(capture_steady_u64) = u64::try_from(time.capture_steady_nanos) else {
            return Err(self.failed(CycleError::InvalidArgument));
        };
        let triggered = time.trigger_step.is_some();
        let clock = CaptureClock::of_step(time.replay_cut_nanos, triggered, capture_steady_u64);
        let sent_through = self.firing_sent_nanos(clock, time);
        if let Err(error) = self.capture_bindings(clock, sent_through, time) {
            return Err(self.failed(error));
        }
        let callback_start_nanos = callback_start();
        // Host time measures the gap on the monotonic clock, so a wall step cannot make it negative.
        let host_step = time.replay_cut_nanos.is_none();
        let elapsed = if host_step {
            self.last_capture_steady
                .and_then(|previous| time.capture_steady_nanos.checked_sub(previous))
        } else {
            self.last_callback_start.and_then(|previous| callback_start_nanos.checked_sub(previous))
        };
        self.last_callback_start = Some(callback_start_nanos);
        self.last_capture_steady = Some(time.capture_steady_nanos);
        self.health.observed_framework_nanos = callback_start_nanos;
        self.health.observed_steady_nanos = time.capture_steady_nanos;
        self.health.missed_periods = self.health.missed_periods.wrapping_add(time.missed_periods);
        time.callback_start_nanos = callback_start_nanos;
        time.elapsed_nanos = elapsed;
        time.message_stamp_nanos = message_stamp;
        time.message_stamp_valid = message_stamp.is_some_and(message_stamp_fits_ros_time);

        emissions.clear();
        // The step starts with no message counted.
        EmissionBudget::reset(&self.outputs, &mut self.output_counts);
        Ok(OpenIteration { time })
    }

    /// What the step of the open iteration `open` reads and may stage: the bindings it
    /// sees, each with its capture, and the output budget as the step has left it. Asking
    /// again after earlier messages keeps their counts.
    pub fn open_parts(&mut self, _open: &OpenIteration) -> (&[BindingSlot], EmissionBudget<'_>) {
        (&self.bindings, EmissionBudget::resume(&self.outputs, &mut self.output_counts))
    }

    /// The second half of an iteration: close `open` with the `result` of its step, then
    /// send what the step staged. A failed step or validation drops every staged value
    /// unsent, so a loan in `T` is released; otherwise `send` receives them in order.
    ///
    /// # Errors
    ///
    /// Returns the status that failed the iteration: step, emission validation, or the
    /// first output send that fails. The messages after it are not sent.
    pub fn end_iteration<T, D, E>(
        &mut self,
        open: OpenIteration,
        result: Result<(), E>,
        emissions: &mut Vec<StagedMessage<T>>,
        send: D,
    ) -> Result<(), E>
    where
        D: FnMut(u32, T) -> Result<(), E>,
        E: From<CycleError>,
    {
        drop(open);
        // A failed step drops what it staged unsent, so no staged loan outlives it.
        if let Err(error) = result {
            emissions.clear();
            self.count_failure();
            return Err(error);
        }

        self.dispatch_emissions(emissions, send)
    }

    fn dispatch_emissions<T, D, E>(
        &mut self,
        emissions: &mut Vec<StagedMessage<T>>,
        mut send: D,
    ) -> Result<(), E>
    where
        D: FnMut(u32, T) -> Result<(), E>,
        E: From<CycleError>,
    {
        if let Err(error) = self.validate_emissions(emissions) {
            emissions.clear();
            return Err(self.failed(error).into());
        }

        self.health.iterations = self.health.iterations.wrapping_add(1);
        for staged in emissions.drain(..) {
            let index = staged.output;
            self.health.output_attempts = self.health.output_attempts.wrapping_add(1);
            let Err(error) = send(index, staged.value) else {
                self.health.output_successes = self.health.output_successes.wrapping_add(1);
                continue;
            };
            self.health.output_failures = self.health.output_failures.wrapping_add(1);
            return Err(error);
        }
        Ok(())
    }

    /// Check every staged message against its output's count and payload limit.
    fn validate_emissions<T>(&mut self, emissions: &[StagedMessage<T>]) -> Result<(), CycleError> {
        let mut budget = EmissionBudget::new(&self.outputs, &mut self.output_counts);
        emissions.iter().try_for_each(|staged| budget.admit(staged.output, staged.len))
    }

    /// Host monotonic send time of the sample a trigger step on host time fires on; `None`
    /// for a fallback, a rate step and a replay step.
    ///
    /// It bounds what the step's queued inputs that are no trigger take: the samples sent
    /// up to it. One sent after it belongs to a later step, so the trigger samples drained
    /// in one turn each find their own arrivals, as they do under a replay cut. A sample
    /// sent with the firing one, by one step of one upstream cycle, carries the same send
    /// time and is taken.
    fn firing_sent_nanos(&self, clock: CaptureClock, time: CycleTime) -> Option<u64> {
        let (CaptureClock::Host { .. }, Some(TriggerStep::Sample { port })) =
            (clock, time.trigger_step)
        else {
            return None;
        };
        let index = *self.triggers.get(port)?;
        let slot = self.bindings.get(index)?;
        slot.capture.next_transport_sent_nanos(&crate::locked(slot.history.as_ref()?))
    }

    /// Capture every binding. A shared history is locked once, so all read one snapshot.
    /// With `sent_through`, the queued inputs that are no trigger take the samples sent up
    /// to it ([`Self::firing_sent_nanos`]).
    fn capture_bindings(
        &mut self,
        clock: CaptureClock,
        sent_through: Option<u64>,
        time: CycleTime,
    ) -> Result<(), CycleError> {
        for first in 0..self.bindings.len() {
            let (earlier, rest) = self.bindings.split_at_mut(first);
            let Some((head, later)) = rest.split_first_mut() else {
                // COVERAGE: `first` is below the length, so `rest` is not empty.
                break;
            };
            let Some(history) = head.history.clone() else {
                head.capture.capture_absent(head.options, clock);
                head.capture.supervise(time.scheduled_nanos);
                continue;
            };
            let reads = |slot: &BindingSlot| {
                slot.history.as_ref().is_some_and(|other| Arc::ptr_eq(other, &history))
            };
            if earlier.iter().any(reads) {
                continue;
            }
            let mut guard = crate::locked(&history);
            settle_history(&mut guard, clock);
            let group = std::iter::once(head).chain(later).enumerate();
            for (offset, other) in group.filter(|(_, slot)| reads(slot)) {
                let index = first.saturating_add(offset);
                let options = other.options;
                let capture = &mut other.capture;
                if let Some(port) = self.triggers.iter().position(|&trigger| trigger == index) {
                    let step = time.trigger_step.ok_or(CycleError::InvalidArgument)?;
                    capture.capture_trigger(&guard, options, step.fires(port), clock);
                    // The schedule found the port silent; the capture clock may read a
                    // little earlier than the schedule's.
                    if step.is_due(port) {
                        capture.mark_stale(options.silence_nanos);
                    }
                } else if options.mode == super::CaptureMode::Queued {
                    capture.capture_arrivals(&guard, options, clock, sent_through);
                } else {
                    capture.capture_on(&guard, options, clock);
                }
                if other.forced_stale {
                    other.capture.force_stale();
                }
                other.capture.supervise(time.scheduled_nanos);
            }
        }
        Ok(())
    }

    /// Supervise one binding with `limits`, replacing any earlier state.
    ///
    /// # Errors
    ///
    /// Returns `CycleError::InvalidArgument` if `index` names no binding.
    pub fn set_supervision(
        &mut self,
        index: usize,
        limits: SupervisionLimits,
    ) -> Result<(), CycleError> {
        let slot = self.bindings.get_mut(index).ok_or(CycleError::InvalidArgument)?;
        slot.options.silence_nanos = limits.silence_nanos;
        slot.capture.set_supervision(Some(Supervision::new(limits)));
        Ok(())
    }

    /// Report the alive counter of a binding's newest accepted sample.
    /// Ignored when the index is unknown or the binding is not supervised.
    pub fn apply_alive(&mut self, index: usize, value: u64) {
        if let Some(supervision) = self.supervision_mut(index) {
            supervision.on_alive(value);
        }
    }

    /// The judgement change of a binding since the last call, if any.
    pub fn take_judgement_event(&mut self, index: usize) -> Option<crate::JudgementEvent> {
        let silence_nanos = self.bindings.get(index).map_or(0, |slot| slot.options.silence_nanos);
        self.bindings.get_mut(index)?.capture.take_judgement_event(silence_nanos)
    }

    /// Record one step callback that returned after `duration_nanos` of host time. It
    /// is an overrun when `period_nanos` is nonzero and the step took longer.
    pub fn record_step(&mut self, duration_nanos: u64, period_nanos: u64) {
        self.health.steps = self.health.steps.wrapping_add(1);
        self.health.last_step_nanos = duration_nanos;
        self.health.max_step_nanos = self.health.max_step_nanos.max(duration_nanos);
        let overran = period_nanos != 0 && duration_nanos > period_nanos;
        if overran {
            self.health.overruns = self.health.overruns.wrapping_add(1);
        }
    }

    /// Re-judge binding `index` after the step rejected its sample `sequence` as
    /// undecodable. Ignored for an unknown index or a binding without a source.
    pub fn reject_sample(&mut self, index: usize, sequence: u64) {
        let Some(slot) = self.bindings.get_mut(index) else {
            return;
        };
        let Some(history) = slot.history.as_ref() else {
            return;
        };
        slot.capture.reject(&crate::locked(history), sequence);
    }

    /// Current cycle diagnostics.
    #[must_use]
    pub const fn health(&self) -> CycleHealth {
        self.health
    }

    /// What binding `index` captured last.
    #[must_use]
    pub fn binding_capture(&self, index: usize) -> Option<&BindingCapture> {
        self.bindings.get(index).map(BindingSlot::capture)
    }

    fn supervision_mut(&mut self, index: usize) -> Option<&mut Supervision> {
        self.bindings.get_mut(index)?.capture.supervision_mut()
    }

    /// Count one failed iteration.
    fn count_failure(&mut self) {
        self.health.callback_failures = self.health.callback_failures.wrapping_add(1);
    }

    /// Count one failed iteration and return its error.
    fn failed(&mut self, error: CycleError) -> CycleError {
        self.count_failure();
        error
    }
}

impl Default for CycleRuntime {
    fn default() -> Self {
        Self::new()
    }
}
