//! A headless cycle for step tests (`hypha::testing::StepHarness`): runs the real
//! [`hypha_cycle::CycleRuntime`] and [`crate::service::CycleServices`] with fed inputs,
//! in-memory outputs and fed services, with no node and no bus.
//!
//! Every rule of a cycle (optional topic enablement, `silence_ms` parsing, capture verdicts,
//! age checks, held/fresh state, `received_total`, `perStep` output limits, deadlines, and
//! deterministic service request/outcome delivery) runs once, here and below.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};
use std::sync::{Arc, Mutex, Weak};

use hypha_cycle::{
    BindingCapture, BindingOptions, CaptureMode, CycleHistory, CycleRuntime, CycleTime,
    EmissionBudget, OutputError, QueueOverflowPolicy, StagedMessage,
};
use hypha_support::ReplayFidelity;
use hypha_support::port_limits::{MISSING_SILENCE, Port, PortError, read_silence};

use super::image::{
    CycleOutputs, EmissionView, ImageView, LentMessage, OutputBuffer, SupervisionCopy,
};
use super::source::CycleInputSource;
use super::tick::binding_view;
use super::types::{
    DeadlineRequest, HyphaCycleBindingOptions, HyphaCycleBindingView, HyphaCycleInputMode,
};
use crate::config::HyphaConfig;
use crate::param_topic::{HYPHA_PORT_INPUT, HYPHA_PORT_OUTPUT, optional_enabled};
use crate::service::{CallOutcome, CycleServices, FED_PEER, FedAnswer, FedCall, ServiceDecl, Slot};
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

/// A headless cycle for step tests: real capture, outputs, deadlines and services with no bus.
pub struct HyphaStepCycle {
    cycle: String,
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
    services: CycleServices,
    sent_calls: Vec<Vec<FedCall>>,
    deadline: Option<i64>,
}

/// Create a headless cycle named `cycle` for a step test, with no node and no bus.
#[must_use]
pub fn step_cycle_create(
    config: Option<&HyphaConfig>,
    cycle: &str,
    triggered: bool,
) -> HyphaStepCycle {
    let mut services = CycleServices::default();
    services.set_reporters(vec![FED_PEER]);
    let cycle = if cycle.is_empty() { "(step test)" } else { cycle };
    HyphaStepCycle {
        cycle: cycle.to_owned(),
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
        services,
        sent_calls: Vec::new(),
        deadline: None,
    }
}

fn headless_source(history: Option<Arc<Mutex<CycleHistory>>>) -> Arc<CycleInputSource> {
    Arc::new(CycleInputSource {
        waitset: Weak::new(),
        node: 0,
        subscriber: None,
        history,
        topic: String::new(),
        fidelity: Mutex::new(ReplayFidelity::default()),
        queued_bindings: AtomicUsize::new(0),
        replayed: AtomicBool::new(false),
        open_loop: false,
        undecodable: AtomicU64::new(0),
        undecodable_logged: Mutex::new(None),
        sim_drain_limit: 0,
        visible_before: Arc::new(AtomicU64::new(0)),
        held: Mutex::new(VecDeque::new()),
        latest_bindings: AtomicUsize::new(0),
        pins: Mutex::new(hypha_cycle::PinLedger::default()),
        pins_copied: AtomicU64::new(0),
        pins_copied_logged: Mutex::new(None),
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

fn capture_options(selected: HyphaCycleBindingOptions) -> Result<(BindingOptions, bool), Error> {
    let (mode, share, queued) = match HyphaCycleInputMode::try_from(selected.mode) {
        Ok(HyphaCycleInputMode::Latest) => {
            (CaptureMode::Latest, selected.max_samples_per_iteration, false)
        }
        Ok(HyphaCycleInputMode::Queued) => {
            (CaptureMode::Queued, selected.max_samples_per_iteration, true)
        }
        Ok(HyphaCycleInputMode::Newest) if selected.max_samples_per_iteration > 0 => {
            (CaptureMode::Queued, 1, true)
        }
        Ok(HyphaCycleInputMode::Newest) | Err(()) => return Err(Error::InvalidArgument),
    };
    let options = BindingOptions {
        mode,
        silence_nanos: 0,
        max_samples_per_iteration: share,
        overflow_policy: QueueOverflowPolicy::DropOldest,
    };
    Ok((options, queued))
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
        let (options, queued) = capture_options(spec.options)?;
        let capacity = options.max_samples_per_iteration.max(32);
        let (history, index) = if enabled {
            let history = CycleHistory::new(capacity)
                .map(|history| Arc::new(Mutex::new(history)))
                .ok_or(Error::InvalidArgument)?;
            let index = self
                .runtime
                .add_binding(Arc::clone(&history), options)
                .map_err(Error::from_code)?;
            (Some(history), index)
        } else {
            let index = self.runtime.add_disabled_binding(options).map_err(Error::from_code)?;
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
            .map_err(Error::from_code)?;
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
        self.runtime.set_binding_silence(index, silence_u64).map_err(Error::from_code)?;
        if queued {
            self.runtime.discard_pending_arrivals(index).map_err(Error::from_code)?;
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
            self.runtime.skip_pending_arrivals(index).map_err(Error::from_code)?;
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
        self.runtime.set_binding_silence(index, 0).map_err(Error::from_code)?;
        if queued {
            self.runtime.discard_pending_arrivals(index).map_err(Error::from_code)?;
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
            self.runtime.skip_pending_arrivals(index).map_err(Error::from_code)?;
        }
        self.runtime.preview_binding_usable(index, held).map_err(Error::from_code)?;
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
        self.runtime.force_binding_stale(index).map_err(Error::from_code)?;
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
        self.runtime.reset_binding(index).map_err(Error::from_code)?;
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
        self.runtime.set_binding_stagnant(index, stagnant).map_err(Error::from_code)?;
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

    /// Run one step at framework time `now_nanos`: captures inputs through `CycleRuntime`,
    /// invokes `body` with the real `ImageView`, `EmissionView` and `at_deadline` flag,
    /// records admitted outputs, applies supervision/deadline updates, and finishes services.
    ///
    /// # Errors
    /// Returns any latched emission error (such as `ResourceLimit` past `perStep`) even if
    /// `body` caught the exception and returned `true`. `InvalidArgument` for a `now_nanos`
    /// before the epoch: no capture is taken and `body` does not run.
    pub fn step(
        &mut self,
        now_nanos: i64,
        body: impl FnOnce(&ImageView<'_>, &mut EmissionView<'_, '_>, bool) -> bool,
    ) -> Result<(), Error> {
        let at_deadline = if self.deadline.is_some_and(|at| now_nanos >= at) {
            self.deadline = None;
            true
        } else {
            false
        };
        for bucket in &mut self.sent_outputs {
            bucket.clear();
        }
        let before = now_nanos.saturating_sub(1);
        for server in 0..self.services.server_count() {
            let _ = self.services.with_fed_server(server, |fed| fed.stamp_unstamped(before));
        }
        self.services.begin(now_nanos, Some(now_nanos), None);

        let timing = CycleTime {
            scheduled_nanos: now_nanos,
            capture_steady_nanos: now_nanos,
            replay_cut_nanos: None,
            ..CycleTime::default()
        };
        let output_count = self.output_enabled.len();
        let triggered = self.triggered;
        let inputs = &self.inputs;
        let input_options = &self.input_options;
        let supervision = &mut self.supervision;
        let services = &mut self.services;
        let lent = &mut self.lent;
        let output_enabled = &self.output_enabled;
        let sent_outputs = &mut self.sent_outputs;
        let mut deadline_req = DeadlineRequest::Keep;
        let mut supervised = false;
        let mut body_ok = false;
        let mut latched: Option<Error> = None;

        let ran = self.runtime.run_iteration_with_emissions(
            timing,
            || now_nanos,
            Some(now_nanos),
            &mut self.emissions,
            |captures: &[BindingCapture], _time, emissions, budget: &mut EmissionBudget<'_>| {
                let mut emission = EmissionView::new(
                    emissions,
                    CycleOutputs::Fed { count: output_count },
                    budget,
                    services,
                    lent,
                );
                emission.triggered = triggered;
                let image = ImageView::new(captures, inputs, input_options, supervision, false);
                body_ok = body(&image, &mut emission, at_deadline);
                deadline_req = emission.deadline;
                supervised = image.supervised.get();
                if emission.open && emission.error.is_none() {
                    emission.error = Some(Error::InvalidState);
                }
                latched = emission.error;
                emission.lent.clear();
                // Keep admitted messages sent before a throw or perStep refusal, as StepHarness documents.
                for staged in emission.emissions.drain(..) {
                    let out_idx = hypha_cycle::widen(staged.output);
                    let keep = output_enabled.get(out_idx).copied().unwrap_or(false);
                    if keep
                        && let Some(bytes) = staged.value.and_then(OutputBuffer::into_bytes)
                        && let Some(bucket) = sent_outputs.get_mut(out_idx)
                    {
                        bucket.push(bytes);
                    }
                }
                Ok(())
            },
            |_index, _value| Ok::<(), OutputError>(()),
        );

        let succeeded = body_ok && latched.is_none();
        self.apply_post_step(supervised, deadline_req, succeeded);
        // The step latches its own failure; without one, a capture that failed ran no step.
        match latched {
            Some(error) => Err(error),
            None => ran.map_err(Error::from_code),
        }
    }

    fn apply_post_step(
        &mut self,
        supervised: bool,
        deadline_req: DeadlineRequest,
        succeeded: bool,
    ) {
        if supervised {
            for (index, copy) in self.supervision.iter_mut().enumerate() {
                let copy = copy.get_mut();
                let (rejected, _) = copy.take_rejected();
                for seq in rejected {
                    self.runtime.reject_sample(index, seq);
                }
                let update = std::mem::take(&mut copy.update);
                if let Some(alive) = update.alive {
                    self.runtime.apply_alive(index, alive);
                }
                if let Some(ignored) = update.ignored {
                    self.runtime.set_ignored(index, ignored);
                }
            }
        }
        match deadline_req {
            DeadlineRequest::Keep => {}
            DeadlineRequest::Set(at) => self.deadline = Some(at),
            DeadlineRequest::Clear => self.deadline = None,
        }
        self.services.finish(succeeded, &self.cycle);
        for client in 0..self.services.client_count() {
            let sent = self.services.with_fed_client(client, crate::service::FedClient::take_sent);
            let index = hypha_cycle::widen(client);
            if let (Ok(sent), Some(slot)) = (sent, self.sent_calls.get_mut(index)) {
                *slot = sent;
            }
        }
    }
}

/// What became of a request a test delivered to a headless server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestState {
    /// No step read it yet.
    Queued,
    /// A step read it and deferred it; no answer was given yet.
    Deferred,
    /// The answer, stamped with the time of the step it left after.
    Answered(FedAnswer, i64),
}

impl HyphaStepCycle {
    /// Bind a service server to this headless cycle; returns its index.
    ///
    /// # Errors
    /// `InvalidArgument` for a malformed table or invalid policy.
    pub fn bind_server(&mut self, decl: &ServiceDecl<'_>) -> Result<u32, Error> {
        crate::last_error::clear();
        self.services.add_fed_server(self.config.as_ref(), decl)
    }

    /// Bind a service client to this headless cycle; returns its index.
    ///
    /// # Errors
    /// `InvalidArgument` for a malformed table or invalid policy.
    pub fn bind_client(&mut self, decl: &ServiceDecl<'_>) -> Result<u32, Error> {
        crate::last_error::clear();
        let index = self.services.add_fed_client(self.config.as_ref(), decl)?;
        self.sent_calls.push(Vec::new());
        Ok(index)
    }

    /// Deliver a service request to server `server`; returns the request id.
    ///
    /// # Errors
    /// `InvalidArgument` for an unknown server.
    pub fn deliver_request(
        &mut self,
        server: u32,
        request: &[u8],
        client: &str,
        stamp: Option<i64>,
    ) -> Result<u64, Error> {
        self.services.with_fed_server(server, |fed| fed.deliver(request.to_vec(), client, stamp))
    }

    /// Finish the oldest in-flight call of client `client` with `outcome`.
    ///
    /// # Errors
    /// `InvalidArgument` for an unknown client; `InvalidState` with no call in flight.
    pub fn feed_call(
        &mut self,
        client: u32,
        outcome: CallOutcome,
        stamp: Option<i64>,
    ) -> Result<(), Error> {
        let fed = self.services.with_fed_client(client, |fed| fed.finish_oldest(outcome, stamp))?;
        if fed { Ok(()) } else { Err(Error::InvalidState) }
    }

    /// What became of request `id` on server `server`.
    ///
    /// # Errors
    /// `InvalidArgument` for an unknown server or request id.
    pub fn request_state(&self, server: u32, id: u64) -> Result<RequestState, Error> {
        let queued = self.services.queues(server, Slot::Fed(id));
        self.services.with_fed_server(server, |fed| {
            if queued || fed.holds(id) {
                return Ok(RequestState::Queued);
            }
            match fed.answer_of(id) {
                Ok(Some((answer, stamp))) => Ok(RequestState::Answered(answer.clone(), *stamp)),
                Ok(None) => Ok(RequestState::Deferred),
                Err(_) => Err(Error::InvalidArgument),
            }
        })?
    }

    /// Calls sent by client `client` in the last step, in call order.
    ///
    /// # Errors
    /// `InvalidArgument` for an unknown client.
    pub fn sent_calls(&self, client: u32) -> Result<&[FedCall], Error> {
        let index = hypha_cycle::widen(client);
        self.sent_calls.get(index).map(Vec::as_slice).ok_or(Error::InvalidArgument)
    }
}
