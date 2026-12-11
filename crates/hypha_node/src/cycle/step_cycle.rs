//! A headless cycle for step tests (`hypha::testing::StepHarness`): runs the real
//! [`hypha_cycle::CycleRuntime`] with fed inputs and in-memory outputs, with no node and no
//! bus.
//!
//! Every rule of a cycle (optional topic enablement, `silence_ms` parsing, capture verdicts,
//! age checks, held/fresh state, `received_total`, `perStep` output limits and deadlines)
//! runs once, here and below.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};
use std::sync::{Arc, Mutex, Weak};

use hypha_cycle::port_limits::{MISSING_SILENCE, Port, PortError, read_silence};
use hypha_cycle::{
    CaptureMode, CycleHistory, CycleRuntime, CycleTime, OpenIteration, ReplayFidelity,
    StagedMessage,
};

use super::image::{
    CycleOutputs, EmissionView, ImageView, LentMessage, OutputBuffer, SupervisionCopy,
    begin_supervision,
};
use super::registration::capture_options;
use super::source::CycleInputSource;
use super::tick::{StepFrame, StepLatch, apply_supervision, binding_view};
use super::types::{DeadlineRequest, HyphaCycleBindingOptions, HyphaCycleBindingView};
use crate::config::HyphaConfig;
use crate::param_topic::{HYPHA_PORT_INPUT, HYPHA_PORT_OUTPUT, optional_enabled};
use crate::status::Error;

/// The maximum payload bytes a headless output accepts: unbounded in memory tests.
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

/// Metadata retained for one headless input binding.
struct StepInputMeta {
    port_name: String,
    unsupervised: bool,
    queued: bool,
    enabled: bool,
}

/// A headless cycle for step tests: real capture, outputs and deadlines with no bus.
pub struct HyphaStepCycle {
    triggered: bool,
    config: Option<HyphaConfig>,
    runtime: CycleRuntime,
    inputs: Vec<Arc<CycleInputSource>>,
    input_options: Vec<HyphaCycleBindingOptions>,
    input_meta: Vec<StepInputMeta>,
    supervision: Vec<RefCell<SupervisionCopy>>,
    output_enabled: Vec<bool>,
    emissions: Vec<StagedMessage<Option<OutputBuffer>>>,
    lent: Vec<Option<LentMessage>>,
    sent_outputs: Vec<Vec<Vec<u8>>>,
    deadline: Option<i64>,
    /// The step that has begun and not ended.
    open: Option<OpenStep>,
}

/// Create a headless cycle for a step test, with no node and no bus.
#[must_use]
pub fn step_cycle_create(config: Option<&HyphaConfig>, triggered: bool) -> HyphaStepCycle {
    HyphaStepCycle {
        triggered,
        config: config.cloned(),
        runtime: CycleRuntime::new(),
        inputs: Vec::new(),
        input_options: Vec::new(),
        input_meta: Vec::new(),
        supervision: Vec::new(),
        output_enabled: Vec::new(),
        emissions: Vec::new(),
        lent: Vec::new(),
        sent_outputs: Vec::new(),
        deadline: None,
        open: None,
    }
}

fn headless_source(history: Option<Arc<Mutex<CycleHistory>>>) -> Arc<CycleInputSource> {
    Arc::new(CycleInputSource {
        waitset: Weak::new(),
        // A fresh identity: no WaitSet owns a headless source.
        created_on: crate::waitset::WaitSetId::next(),
        // No node, so the operating system's clocks.
        clock: &crate::timeline::SystemClock,
        subscriber: None,
        history,
        topic: String::new(),
        fidelity: Mutex::new(ReplayFidelity::default()),
        queued_bindings: AtomicUsize::new(0),
        replayed: AtomicBool::new(false),
        open_loop: false,
        undecodable: AtomicU64::new(0),
        undecodable_logged: hypha_time::Throttle::new(super::source::LOG_INTERVAL_NANOS),
        visible_before: Arc::new(AtomicU64::new(0)),
        held: Mutex::new(VecDeque::new()),
        latest_bindings: AtomicUsize::new(0),
        pins: Mutex::new(hypha_cycle::PinLedger::default()),
        pins_copied: AtomicU64::new(0),
        pins_copied_logged: hypha_time::Throttle::new(super::source::LOG_INTERVAL_NANOS),
    })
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

impl HyphaStepCycle {
    /// Bind an input port to this headless cycle; returns `(binding_index, enabled)`.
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
        let queued = options.mode == CaptureMode::Queued;
        let capacity = options.max_samples_per_iteration.max(32);
        let (history, index) = if enabled {
            let history = CycleHistory::new(capacity)
                .map(|history| Arc::new(Mutex::new(history)))
                .ok_or(Error::InvalidArgument)?;
            let index =
                self.runtime.add_binding(Arc::clone(&history), options).map_err(Error::from)?;
            (Some(history), index)
        } else {
            let index = self.runtime.add_disabled_binding(options).map_err(Error::from)?;
            (None, index)
        };
        self.inputs.push(headless_source(history));
        self.input_options.push(spec.options);
        self.input_meta.push(StepInputMeta {
            port_name: spec.port_name.to_owned(),
            unsupervised: spec.unsupervised,
            queued,
            enabled,
        });
        self.supervision.push(RefCell::new(SupervisionCopy::default()));
        Ok((index, enabled))
    }

    /// Bind an output port to this headless cycle; returns `(output_index, enabled)`.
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
            .runtime
            .add_output(HEADLESS_MAX_PAYLOAD, spec.max_messages_per_step)
            .map_err(Error::from)?;
        self.output_enabled.push(enabled);
        self.sent_outputs.push(Vec::new());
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
        let meta = self.input_meta.get(index).ok_or(Error::InvalidArgument)?;
        if meta.port_name.is_empty() || meta.unsupervised {
            return Ok(0);
        }
        let Some(config) = self.config.as_ref() else {
            return Err(crate::last_error::refuse(
                Error::InvalidState,
                &format!(
                    "input '{}' reads its silence_ms and needs a loaded configuration: a Node or a ConfigContext",
                    meta.port_name
                ),
            ));
        };
        let entry = format!("ports.inputs.{}", meta.port_name);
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
        let meta = self.input_meta.get(index).ok_or(Error::InvalidArgument)?;
        if !meta.enabled {
            return Err(Error::InvalidState);
        }
        let queued = meta.queued;
        let silence_nanos = self.input_silence_nanos(binding)?;
        let silence_u64 = u64::try_from(silence_nanos).map_err(|_| Error::InvalidArgument)?;
        // A test may state a send time before the epoch ("ten hours before now"): it reads as 0.
        let sent_u64 = u64::try_from(sent_nanos).unwrap_or(0);
        self.runtime.set_binding_silence(index, silence_u64).map_err(Error::from)?;
        if queued {
            self.runtime.discard_pending_arrivals(index).map_err(Error::from)?;
        }
        let history = self
            .inputs
            .get(index)
            .and_then(|source| source.history.as_ref())
            .ok_or(Error::InvalidState)?;
        let mut guard = crate::locked(history);
        guard.ensure_capacity(payloads.len().max(1));
        if payloads.is_empty() && queued {
            // An empty queued delivery states when the last (already consumed) sample arrived.
            guard.push(&[], sent_u64, sent_u64);
        } else {
            for payload in payloads {
                guard.push(payload, sent_u64, sent_u64);
            }
        }
        drop(guard);
        if payloads.is_empty() && queued {
            self.runtime.skip_pending_arrivals(index).map_err(Error::from)?;
        }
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
    ) -> Result<HyphaCycleBindingView, Error> {
        let index = hypha_cycle::widen(binding);
        let meta = self.input_meta.get(index).ok_or(Error::InvalidArgument)?;
        if !meta.enabled {
            return Err(Error::InvalidState);
        }
        let queued = meta.queued;
        self.runtime.set_binding_silence(index, 0).map_err(Error::from)?;
        if queued {
            self.runtime.discard_pending_arrivals(index).map_err(Error::from)?;
        }
        let history = self
            .inputs
            .get(index)
            .and_then(|source| source.history.as_ref())
            .ok_or(Error::InvalidState)?;
        let mut guard = crate::locked(history);
        guard.ensure_capacity(payloads.len().max(1));
        if payloads.is_empty() && queued {
            guard.push(&[], 0, 0);
        } else {
            for payload in payloads {
                guard.push(payload, 0, 0);
            }
        }
        let held = (!queued).then(|| guard.samples().back().cloned()).flatten();
        drop(guard);
        if payloads.is_empty() && queued {
            self.runtime.skip_pending_arrivals(index).map_err(Error::from)?;
        }
        self.runtime.preview_binding_usable(index, held).map_err(Error::from)?;
        self.binding_view_of(index)
    }

    /// Force input `binding` stale (preserving any held value on `Latest`) and return its view.
    ///
    /// # Errors
    /// `InvalidArgument` for an unknown binding; `InvalidState` for a disabled input.
    pub fn set_input_stale(&mut self, binding: u32) -> Result<HyphaCycleBindingView, Error> {
        let index = hypha_cycle::widen(binding);
        let meta = self.input_meta.get(index).ok_or(Error::InvalidArgument)?;
        if !meta.enabled {
            return Err(Error::InvalidState);
        }
        self.runtime.force_binding_stale(index).map_err(Error::from)?;
        self.binding_view_of(index)
    }

    /// Reset input `binding` to `NeverArrived` with zero counters (allowed when disabled).
    ///
    /// # Errors
    /// `InvalidArgument` for an unknown binding.
    pub fn set_input_never_arrived(
        &mut self,
        binding: u32,
    ) -> Result<HyphaCycleBindingView, Error> {
        let index = hypha_cycle::widen(binding);
        if index >= self.input_meta.len() {
            return Err(Error::InvalidArgument);
        }
        self.runtime.reset_binding(index).map_err(Error::from)?;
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
    ) -> Result<HyphaCycleBindingView, Error> {
        let index = hypha_cycle::widen(binding);
        let meta = self.input_meta.get(index).ok_or(Error::InvalidArgument)?;
        if !meta.enabled {
            return Err(Error::InvalidState);
        }
        self.runtime.set_binding_stagnant(index, stagnant).map_err(Error::from)?;
        self.binding_view_of(index)
    }

    /// Current binding view of input `index`.
    fn binding_view_of(&self, index: usize) -> Result<HyphaCycleBindingView, Error> {
        let capture = self.runtime.binding_capture(index).ok_or(Error::InvalidArgument)?;
        let input = self.inputs.get(index).map(Arc::as_ref);
        let options = self.input_options.get(index);
        Ok(binding_view(capture, input, options, false, capture.supervision()))
    }

    /// Encoded messages sent on output `output` in the last step, in send order.
    ///
    /// # Errors
    /// `InvalidArgument` for an unknown output.
    pub fn sent_outputs(&self, output: u32) -> Result<&[Vec<u8>], Error> {
        let index = hypha_cycle::widen(output);
        self.sent_outputs.get(index).map(Vec::as_slice).ok_or(Error::InvalidArgument)
    }

    /// The armed wake-up deadline of a triggered cycle, or `None`.
    #[must_use]
    pub const fn deadline(&self) -> Option<i64> {
        self.deadline
    }

    /// Begin one step at framework time `now_nanos`: capture the inputs through
    /// `CycleRuntime` and open the step. Returns whether the step runs at the deadline it
    /// asked for. Reach the views with [`HyphaStepCycle::access`] and end the step with
    /// [`HyphaStepCycle::end`].
    ///
    /// # Errors
    /// `InvalidState` while a step is open. `InvalidArgument` for a `now_nanos` before the
    /// epoch: no capture is taken and nothing is open.
    pub fn begin(&mut self, now_nanos: i64) -> Result<bool, Error> {
        if self.open.is_some() {
            return Err(Error::InvalidState);
        }
        let at_deadline = self.deadline.is_some_and(|at| now_nanos >= at);
        if at_deadline {
            self.deadline = None;
        }
        for bucket in &mut self.sent_outputs {
            bucket.clear();
        }
        let timing = CycleTime {
            scheduled_nanos: now_nanos,
            capture_steady_nanos: now_nanos,
            replay_cut_nanos: None,
            ..CycleTime::default()
        };
        let iteration = self
            .runtime
            .begin_iteration(timing, || now_nanos, Some(now_nanos), &mut self.emissions)
            .map_err(Error::from)?;
        let (bindings, _) = self.runtime.open_parts(&iteration);
        begin_supervision(&mut self.supervision, bindings);
        self.open = Some(OpenStep { iteration, latch: StepLatch::default() });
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
        let open = self.open.as_mut().ok_or(Error::InvalidState)?;
        let (bindings, mut budget) = self.runtime.open_parts(&open.iteration);
        let mut frame = StepFrame {
            inputs: &self.inputs,
            input_options: &self.input_options,
            supervision: &mut self.supervision,
            lent: &mut self.lent,
            is_replay: false,
            triggered: self.triggered,
        };
        let outputs = CycleOutputs::Fed { count: self.output_enabled.len() };
        let views = open.latch.access(
            &mut frame,
            bindings,
            &mut self.emissions,
            outputs,
            &mut budget,
            body,
        );
        Ok(views)
    }

    /// End the open step: keep what it staged on the outputs that are enabled, whether the
    /// caller's work succeeded or not, and apply its supervision and deadline updates.
    ///
    /// # Errors
    /// `InvalidState` when no step is open. Any latched emission error (such as
    /// `ResourceLimit` past `perStep`), even if the caller caught it.
    pub fn end(&mut self) -> Result<(), Error> {
        let OpenStep { iteration, latch } = self.open.take().ok_or(Error::InvalidState)?;
        let end = latch.close((), &mut self.lent);
        // A headless step keeps what it sent, as `StepHarness` documents.
        for staged in self.emissions.drain(..) {
            let out_idx = hypha_cycle::widen(staged.output);
            let keep = self.output_enabled.get(out_idx).copied().unwrap_or(false);
            if keep
                && let Some(bytes) = staged.value.and_then(OutputBuffer::into_bytes)
                && let Some(bucket) = self.sent_outputs.get_mut(out_idx)
            {
                bucket.push(bytes);
            }
        }
        // COVERAGE: the drain above leaves nothing staged, so the sink receives no message.
        let ended = self.runtime.end_iteration(
            iteration,
            Ok(()),
            &mut self.emissions,
            |_index, _value: Option<OutputBuffer>| Ok::<(), Error>(()),
        );
        if end.supervised {
            apply_supervision(&mut self.runtime, &mut self.supervision, |_, _| {});
        }
        match end.deadline {
            DeadlineRequest::Keep => {}
            DeadlineRequest::Set(at) => self.deadline = Some(at),
            DeadlineRequest::Clear => self.deadline = None,
        }
        // The step latches its own failure.
        end.error.map_or(ended, Err)
    }
}

/// The step a headless cycle has begun and not ended.
struct OpenStep {
    iteration: OpenIteration,
    latch: StepLatch,
}
