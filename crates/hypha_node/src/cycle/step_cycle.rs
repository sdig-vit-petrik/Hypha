//! A step cycle for step tests (`hypha::testing::StepHarness`): the node's own cycle path
//! (`begin_step`, `step_access`, `end_step`) over inputs fed from memory and outputs kept in
//! memory, with no node and no bus. This file only feeds it: it binds the ports, queues the
//! samples a test delivers, moves its own clock and keeps the wake-up a step asked for.
//!
//! Every rule of a cycle (optional topic enablement, `silence_ms` parsing, capture verdicts,
//! age checks, held/fresh state, `received_total`, `perStep` output limits and deadlines)
//! runs once, below.

use std::cell::RefCell;
use std::sync::{Arc, Mutex};

use hypha_cycle::port_limits::{MISSING_SILENCE, Port, PortError, read_silence};
use hypha_cycle::trigger_schedule::{TriggerAdmit, TriggerClock, TriggerEvent, TriggerSchedule};
use hypha_cycle::{CycleHistory, TriggerPorts, TriggerStep};

use super::registration::capture_options;
use super::source::{CycleInputSource, DrainClock, MemoryQueue, SourceLinks};
use super::state::{CycleOutput, CycleSnapshots, CycleStep, binding_state};
use super::tick::{Losses, StepEnv, begin_step, end_step, step_access};
use super::types::{
    DeadlineRequest, HyphaCycleBindingOptions, HyphaCycleInputMode, InputState, StepCall,
};
use crate::config::HyphaConfig;
use crate::param_topic::{HYPHA_PORT_INPUT, HYPHA_PORT_OUTPUT, optional_enabled};
use crate::status::{CallbackAction, Error};
use crate::timeline::ManualClock;

use super::image::{EmissionView, ImageView};

/// The maximum payload bytes an in-memory output accepts: unbounded in memory tests.
const HEADLESS_MAX_PAYLOAD: usize = usize::MAX;

/// Declaration of one input binding on a [`HyphaStepCycle`].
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

/// Declaration of one output binding on a [`HyphaStepCycle`].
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

/// A headless cycle for step tests: real capture, outputs and deadlines with no bus.
pub struct HyphaStepCycle {
    config: Option<HyphaConfig>,
    /// The cycle the steps run on, as a node's cycle keeps it.
    step: CycleStep,
    /// Whether each input is tagged `unsupervised`, in binding order.
    unsupervised: Vec<bool>,
    /// Where the steps store their health; nothing reads it.
    snapshots: CycleSnapshots,
    /// The time of the step: it reads no other clock.
    clock: ManualClock,
    /// The wake-up of a triggered cycle, as a node runs it; `None` for a rate cycle.
    schedule: Option<TriggerSchedule>,
    /// Holds the step's time on this thread from its begin to its end.
    time: Option<hypha_time::StepTimeGuard>,
}

/// Create a step cycle for a step test, with no node and no bus.
#[must_use]
pub fn step_cycle_create(config: Option<&HyphaConfig>, triggered: bool) -> HyphaStepCycle {
    HyphaStepCycle {
        config: config.cloned(),
        step: CycleStep::default(),
        unsupervised: Vec::new(),
        snapshots: CycleSnapshots { name: "step harness".to_owned(), ..CycleSnapshots::default() },
        clock: ManualClock::new(),
        // One trigger port with no silence limit: only the requested deadline wakes the cycle.
        // COVERAGE: a schedule of one port with no limit always exists.
        schedule: triggered.then(|| TriggerSchedule::new(&[0])).flatten(),
        time: None,
    }
}

fn resolve_enabled(
    config: Option<&HyphaConfig>,
    direction: u32,
    port_name: &str,
    from_param: bool,
    optional_topic: bool,
) -> Result<bool, Error> {
    if !from_param || !optional_topic {
        return Ok(true);
    }
    let Some(config) = config else {
        return Ok(false);
    };
    optional_enabled(&config.parameters, direction, port_name)
}

/// What a step of the harness reads of its environment: its own clock, and no run around it.
fn step_env<'a>(
    clock: &'a ManualClock,
    snapshots: &'a CycleSnapshots,
    drain: DrainClock,
) -> StepEnv<'a> {
    StepEnv {
        clock,
        sim_time: false,
        drain,
        snapshots,
        failure_requested: false,
        losses: Losses::Fail,
    }
}

impl HyphaStepCycle {
    /// Bind an input port to this cycle; returns `(binding_index, enabled)`.
    ///
    /// # Errors
    /// `InvalidArgument`, `InvalidTopic` or `InvalidSchema` for a malformed optional port table.
    pub fn bind_input(&mut self, spec: StepInputSpec<'_>) -> Result<(u32, bool), Error> {
        crate::last_error::clear();
        let enabled = resolve_enabled(
            self.config.as_ref(),
            HYPHA_PORT_INPUT,
            spec.port_name,
            spec.from_param,
            spec.optional_topic,
        )?;
        let options = capture_options(&spec.options)?;
        let capacity = options.max_samples_per_iteration.max(32);
        let runtime = &mut self.step.runtime;
        let (history, index) = if enabled {
            let history = CycleHistory::new(capacity)
                .map(|history| Arc::new(Mutex::new(history)))
                .ok_or(Error::InvalidArgument)?;
            let index = runtime.add_binding(Arc::clone(&history), options).map_err(Error::from)?;
            (Some(history), index)
        } else {
            (None, runtime.add_disabled_binding(options).map_err(Error::from)?)
        };
        let queue = enabled.then(MemoryQueue::default);
        let source =
            CycleInputSource::new(SourceLinks::detached(), None, queue, history, String::new());
        self.step.inputs.push(Arc::new(source));
        self.step.input_options.push(spec.options);
        self.step.port_names.push(spec.port_name.to_owned());
        self.step.supervision.push(RefCell::default());
        self.unsupervised.push(spec.unsupervised);
        Ok((index, enabled))
    }

    /// Bind an output port to this cycle; returns `(output_index, enabled)`.
    ///
    /// # Errors
    /// `InvalidArgument`, `InvalidTopic` or `InvalidSchema` for a malformed optional port table.
    pub fn bind_output(&mut self, spec: StepOutputSpec<'_>) -> Result<(u32, bool), Error> {
        crate::last_error::clear();
        let enabled = resolve_enabled(
            self.config.as_ref(),
            HYPHA_PORT_OUTPUT,
            spec.port_name,
            spec.from_param,
            spec.optional_topic,
        )?;
        let index = self
            .step
            .runtime
            .add_output(HEADLESS_MAX_PAYLOAD, spec.max_messages_per_step)
            .map_err(Error::from)?;
        self.step.outputs.push(CycleOutput::Memory { enabled, sent: Vec::new() });
        Ok((index, enabled))
    }

    /// Resolve the `silence_ms` limit of input `binding` in nanoseconds (0 for untimed).
    ///
    /// # Errors
    /// `InvalidArgument` for an unknown binding or an out-of-range / wrong-type `silence_ms`;
    /// `InvalidState` when the port reads a table and no configuration is loaded;
    /// `NotAvailable` when `silence_ms` is missing from the table.
    pub fn input_silence_nanos(&self, binding: u32) -> Result<i64, Error> {
        crate::last_error::clear();
        let index = hypha_cycle::widen(binding);
        let unsupervised = self.unsupervised.get(index).ok_or(Error::InvalidArgument)?;
        let port_name = self.step.port_names.get(index).ok_or(Error::InvalidArgument)?;
        if port_name.is_empty() || *unsupervised {
            return Ok(0);
        }
        let Some(config) = self.config.as_ref() else {
            return Err(crate::last_error::refuse(
                Error::InvalidState,
                &format!(
                    "input '{port_name}' reads its silence_ms and needs a loaded configuration: a Node or a ConfigContext"
                ),
            ));
        };
        let entry = format!("ports.inputs.{port_name}");
        let port = Port { parameters: &config.parameters, entry: &entry };
        match read_silence(port) {
            Ok(nanos) => i64::try_from(nanos).map_err(|_| Error::InvalidArgument),
            Err(PortError::Missing(_)) => Err(crate::last_error::refuse(
                Error::NotAvailable,
                &format!("parameter '{entry}.silence_ms': {MISSING_SILENCE}"),
            )),
            Err(PortError::Invalid(detail)) => Err(crate::last_error::refuse(
                Error::InvalidArgument,
                &format!("parameter '{entry}.silence_ms': {detail}"),
            )),
        }
    }

    /// The source of enabled input `index`, and whether its binding is queued.
    ///
    /// # Errors
    /// `InvalidArgument` for an unknown binding; `InvalidState` for a disabled input.
    fn enabled_input(&self, index: usize) -> Result<(Arc<CycleInputSource>, bool), Error> {
        let source = Arc::clone(self.step.inputs.get(index).ok_or(Error::InvalidArgument)?);
        if source.history.is_none() {
            return Err(Error::InvalidState);
        }
        let options = self.step.input_options.get(index).ok_or(Error::InvalidArgument)?;
        Ok((source, options.mode != HyphaCycleInputMode::Latest))
    }

    /// Drop what a test delivered to input `index` and no step has taken: a state it sets
    /// replaces it.
    fn drop_queued(&self, index: usize) {
        if let Some(queue) = self.step.inputs.get(index).and_then(|source| source.queue()) {
            queue.clear();
        }
    }

    /// Queue `payloads` for input `index`, stamped `sent_nanos`, on the binding that
    /// `silence_nanos` limits. A queued binding takes them in place of the batch no step has
    /// read. Whether a step reads them is up to its time: a sample waits until it reaches the
    /// stamp.
    fn feed(
        &mut self,
        index: usize,
        payloads: &[&[u8]],
        sent_nanos: u64,
        silence_nanos: u64,
    ) -> Result<(), Error> {
        let (source, queued) = self.enabled_input(index)?;
        let queue = source.queue().ok_or(Error::InvalidState)?;
        let history = source.history.as_ref().ok_or(Error::InvalidState)?;
        self.step.runtime.set_binding_silence(index, silence_nanos).map_err(Error::from)?;
        if queued {
            self.step.runtime.discard_pending_arrivals(index).map_err(Error::from)?;
            queue.clear();
        }
        crate::locked(history).ensure_capacity(payloads.len().max(1));
        if payloads.is_empty() && queued {
            // An empty queued delivery states when the last (already consumed) sample arrived.
            crate::locked(history).push(&[], sent_nanos, sent_nanos);
            self.step.runtime.skip_pending_arrivals(index).map_err(Error::from)?;
        }
        for payload in payloads {
            queue.push(payload, sent_nanos);
        }
        Ok(())
    }

    /// Deliver `payloads` to input `binding`, sent at `sent_nanos`, judged on the next step
    /// by the port's `silence_ms`. Returns the resolved `silence_nanos`.
    ///
    /// # Errors
    /// `InvalidState` for a disabled input or missing configuration; `NotAvailable` or
    /// `InvalidArgument` for a missing or invalid `silence_ms`.
    pub fn deliver_input(
        &mut self,
        binding: u32,
        payloads: &[&[u8]],
        sent_nanos: i64,
    ) -> Result<i64, Error> {
        let index = hypha_cycle::widen(binding);
        self.enabled_input(index)?;
        let silence_nanos = self.input_silence_nanos(binding)?;
        let silence_u64 = u64::try_from(silence_nanos).map_err(|_| Error::InvalidArgument)?;
        // A test may state a send time before the epoch ("ten hours before now"): it reads as 0.
        let sent_u64 = u64::try_from(sent_nanos).unwrap_or(0);
        self.feed(index, payloads, sent_u64, silence_u64)?;
        Ok(silence_nanos)
    }

    /// Set input `binding` usable with `payloads` (no age expiry) and return its immediate
    /// view for pre-step inspection; `received_total` advances on the next `step()`.
    ///
    /// # Errors
    /// `InvalidArgument` for an unknown binding; `InvalidState` for a disabled input.
    pub fn set_input_usable(
        &mut self,
        binding: u32,
        payloads: &[&[u8]],
    ) -> Result<InputState, Error> {
        let index = hypha_cycle::widen(binding);
        let (source, queued) = self.enabled_input(index)?;
        self.drop_queued(index);
        self.feed(index, payloads, 0, 0)?;
        // Stamped at the epoch, the samples are due at once: the view shows them.
        source.drain(DrainClock::Step(0))?;
        let history = source.history.as_ref().ok_or(Error::InvalidState)?;
        let held = (!queued).then(|| crate::locked(history).samples().back().cloned()).flatten();
        self.step.runtime.preview_binding_usable(index, held).map_err(Error::from)?;
        self.binding_view_of(index)
    }

    /// Force input `binding` stale (preserving any held value on `Latest`) and return its view.
    ///
    /// # Errors
    /// `InvalidArgument` for an unknown binding; `InvalidState` for a disabled input.
    pub fn set_input_stale(&mut self, binding: u32) -> Result<InputState, Error> {
        let index = hypha_cycle::widen(binding);
        self.enabled_input(index)?;
        self.drop_queued(index);
        self.step.runtime.force_binding_stale(index).map_err(Error::from)?;
        self.binding_view_of(index)
    }

    /// Reset input `binding` to `NeverArrived` with zero counters (allowed when disabled).
    ///
    /// # Errors
    /// `InvalidArgument` for an unknown binding.
    pub fn set_input_never_arrived(&mut self, binding: u32) -> Result<InputState, Error> {
        let index = hypha_cycle::widen(binding);
        if index >= self.step.inputs.len() {
            return Err(Error::InvalidArgument);
        }
        self.drop_queued(index);
        self.step.runtime.reset_binding(index).map_err(Error::from)?;
        self.binding_view_of(index)
    }

    /// Force or clear the stagnant fault of input `binding` and return its view.
    ///
    /// # Errors
    /// `InvalidArgument` for an unknown binding; `InvalidState` for a disabled input.
    pub fn set_input_stagnant(
        &mut self,
        binding: u32,
        stagnant: bool,
    ) -> Result<InputState, Error> {
        let index = hypha_cycle::widen(binding);
        self.enabled_input(index)?;
        self.step.runtime.set_binding_stagnant(index, stagnant).map_err(Error::from)?;
        self.binding_view_of(index)
    }

    /// Current binding view of input `index`.
    fn binding_view_of(&self, index: usize) -> Result<InputState, Error> {
        let capture = self.step.runtime.binding_capture(index).ok_or(Error::InvalidArgument)?;
        let input = self.step.inputs.get(index).map(Arc::as_ref);
        let options = self.step.input_options.get(index);
        Ok(binding_state(capture, input, options, false, capture.supervision()))
    }

    /// Encoded messages sent on output `output` in the last step, in send order.
    ///
    /// # Errors
    /// `InvalidArgument` for an unknown output.
    pub fn sent_outputs(&self, output: u32) -> Result<&[Vec<u8>], Error> {
        match self.step.outputs.get(hypha_cycle::widen(output)) {
            Some(CycleOutput::Memory { sent, .. }) => Ok(sent),
            _ => Err(Error::InvalidArgument),
        }
    }

    /// The armed wake-up deadline of a triggered cycle, or `None`.
    #[must_use]
    pub fn deadline(&self) -> Option<i64> {
        self.schedule.as_ref().and_then(TriggerSchedule::next_wake)
    }

    /// Whether the wake-up deadline is due at `now_nanos`: the schedule runs the step at it
    /// and clears the request.
    fn deadline_due(&mut self, now_nanos: i64) -> Result<bool, Error> {
        let Some(schedule) = self.schedule.as_mut() else {
            return Ok(false);
        };
        let clock = TriggerClock::Sim { now: hypha_time::Time::from_nanos(now_nanos) };
        let mut events = Vec::new();
        match schedule.admit(&[Vec::new()], clock, &mut events)? {
            TriggerAdmit::Run => {}
            // COVERAGE: no trigger sample is pending, so none is out of order.
            TriggerAdmit::OutOfOrder { .. } => return Err(Error::InvalidState),
        }
        Ok(events.iter().any(|event| matches!(event, TriggerEvent::Deadline { .. })))
    }

    /// Begin one step at framework time `now_nanos`: queued samples stamped up to it enter
    /// the inputs, `CycleRuntime` captures them and the step opens. Returns whether the step
    /// runs at the deadline it asked for. Reach the views with [`HyphaStepCycle::access`] and
    /// end the step with [`HyphaStepCycle::end`].
    ///
    /// # Errors
    /// `InvalidState` while a step is open. `InvalidArgument` for a `now_nanos` before the
    /// epoch: no capture is taken and nothing is open.
    pub fn begin(&mut self, now_nanos: i64) -> Result<bool, Error> {
        if self.step.open.is_some() {
            return Err(Error::InvalidState);
        }
        let now = u64::try_from(now_nanos).map_err(|_| Error::InvalidArgument)?;
        self.clock.set(now_nanos)?;
        let at_deadline = self.deadline_due(now_nanos)?;
        for output in &mut self.step.outputs {
            if let CycleOutput::Memory { sent, .. } = output {
                sent.clear();
            }
        }
        let drain = DrainClock::Step(now);
        let call = if self.schedule.is_some() {
            // A triggered step finds its inputs drained by its caller. The cycle has no
            // trigger port, so a step that is not at its deadline has no port due.
            super::source::drain_sources(&self.step.inputs, drain)?;
            let trigger = if at_deadline {
                TriggerStep::Deadline
            } else {
                TriggerStep::Fallback { due: TriggerPorts::default() }
            };
            StepCall::Triggered { time_nanos: now_nanos, trigger, cut: false }
        } else {
            StepCall::Host { scheduled_nanos: now_nanos, missed_periods: 0 }
        };
        let env = step_env(&self.clock, &self.snapshots, drain);
        let start = begin_step(&env, &mut self.step, call)
            .map_err(|action| action.failure().unwrap_or(Error::InvalidState))?;
        if start.time.is_none() {
            // The capture failed: no step runs. Close it and report why.
            return Err(match end_step(&env, &mut self.step, None) {
                CallbackAction::Fail(error) => error,
                _ => Error::InvalidState,
            });
        }
        self.time = Some(hypha_time::StepTimeGuard::hold(start.step_nanos));
        Ok(at_deadline)
    }

    /// Call `body` with the image and the emission view of the open step; what the views
    /// latched stays in the step.
    ///
    /// # Errors
    /// `InvalidState` when no step is open.
    pub fn access<R>(
        &mut self,
        body: impl FnOnce(&ImageView<'_>, &mut EmissionView<'_, '_>) -> R,
    ) -> Result<R, Error> {
        step_access(&mut self.step, body).ok_or(Error::InvalidState)
    }

    /// End the open step, which the caller answered with `answer`: a success keeps what the
    /// step sent on the outputs that are enabled, a failure sends nothing, as in a run. The
    /// step's supervision and wake-up update either way.
    ///
    /// # Errors
    /// `InvalidState` when no step is open. The failure the step ended with: any latched
    /// emission error (such as `ResourceLimit` past `perStep`), even if the caller caught it,
    /// and else the caller's own failure.
    pub fn end(&mut self, answer: Result<(), Error>) -> Result<(), Error> {
        if self.step.open.is_none() {
            return Err(Error::InvalidState);
        }
        let answer = answer.map_or_else(CallbackAction::Fail, |()| CallbackAction::Continue);
        let ended = end_step(
            &step_env(&self.clock, &self.snapshots, DrainClock::Step(0)),
            &mut self.step,
            Some(answer),
        );
        self.time = None;
        // The wake-up the step asked for, on the schedule's clock.
        let request = std::mem::take(&mut self.step.deadline_request);
        let passed = match (self.schedule.as_mut(), request) {
            (Some(schedule), request) => {
                crate::waitset::triggered::pass_deadline(request, &self.clock, schedule, true)
            }
            (None, DeadlineRequest::Keep) => Ok(()),
            // COVERAGE: a rate cycle's step may not ask for a wake-up.
            (None, _) => Err(Error::InvalidState),
        };
        match ended {
            CallbackAction::Fail(error) => Err(error),
            _ => passed,
        }
    }
}
