//! The cycle step driver: capture, step, validate and dispatch.
//!
//! The live cycle and the headless one (`step_cycle`) share the step call
//! ([`call_step`]) and the post-step handling ([`apply_supervision`]). They differ only in
//! where outputs go ([`CycleOutputs`]) and where time comes from.

use std::cell::RefCell;
use std::sync::Arc;
use std::time::Instant;

use hypha_cycle::{
    BindingCapture, CycleRuntime, CycleTime, EmissionBudget, OpenIteration, OutputError,
    StagedMessage, counts_losses, is_short_history,
};

use super::image::{
    CycleOutputs, EmissionView, ImageView, LentMessage, OutputBuffer, SupervisionCopy,
    begin_supervision, binding_report,
};
use super::registration::{Cycle, CycleOutput, CycleStep};
use super::source::{CycleInputSource, DrainClock};
use super::types::{
    DeadlineRequest, HyphaCycleBindingHealth, HyphaCycleBindingView, HyphaCycleHealth,
    HyphaCycleHeldReport, HyphaCycleTime, HyphaSupervisionReport, StepCall,
};
use crate::loan::take_sequence;
use crate::status::CallbackAction;
use crate::status::{Error, HyphaStatus};

/// The state of a cycle that one step reads and changes, live or headless.
pub(super) struct StepFrame<'a> {
    pub(super) inputs: &'a [Arc<CycleInputSource>],
    pub(super) input_options: &'a [super::HyphaCycleBindingOptions],
    pub(super) supervision: &'a mut [RefCell<SupervisionCopy>],
    /// The loans the step holds, by token (`emission_lend`); empty between steps.
    pub(super) lent: &'a mut Vec<Option<LentMessage>>,
    pub(super) is_replay: bool,
    /// Whether the step is a triggered cycle's.
    pub(super) triggered: bool,
}

/// What one step left for its driver.
pub(super) struct StepEnd<R> {
    /// What the step body returned.
    pub(super) answer: R,
    /// The latched emission error; a reservation the step did not commit is `InvalidState`.
    pub(super) error: Option<Error>,
    /// The wake-up the step asked for ([`EmissionView::deadline`]).
    pub(super) deadline: DeadlineRequest,
    /// Whether the step changed the supervision of an input ([`ImageView::supervised`]).
    pub(super) supervised: bool,
}

/// What a step has latched through its views so far: the part of [`EmissionView`] and
/// [`ImageView`] that outlives one access. The views themselves borrow, so each access
/// builds them again from the owned state and saves what they changed.
#[derive(Default)]
struct StepLatch {
    /// A reserve with no commit yet.
    open: bool,
    /// The first emission error of the step.
    error: Option<Error>,
    /// What the step asked of its wake-up.
    deadline: DeadlineRequest,
    /// Whether the step changed the supervision of an input.
    supervised: bool,
}

impl StepLatch {
    /// Call `body` with the image of `captures` and an emission view onto `outputs`, and
    /// keep what it latched.
    fn access<R>(
        &mut self,
        frame: &mut StepFrame<'_>,
        captures: &[BindingCapture],
        emissions: &mut Vec<StagedMessage<Option<OutputBuffer>>>,
        outputs: CycleOutputs<'_>,
        budget: &mut EmissionBudget<'_>,
        body: impl FnOnce(&ImageView<'_>, &mut EmissionView<'_, '_>) -> R,
    ) -> R {
        let mut emission = EmissionView::new(emissions, outputs, budget, &mut *frame.lent);
        emission.triggered = frame.triggered;
        emission.open = self.open;
        emission.error = self.error;
        emission.deadline = self.deadline;
        let image = ImageView::new(
            captures,
            frame.inputs,
            frame.input_options,
            &*frame.supervision,
            frame.is_replay,
        );
        image.supervised.set(self.supervised);
        let answer = body(&image, &mut emission);
        *self = Self {
            open: emission.open,
            error: emission.error,
            deadline: emission.deadline,
            supervised: image.supervised.get(),
        };
        answer
    }

    /// Close the step: a reservation it did not commit latches `InvalidState`, and a loan
    /// it did not send goes back unsent.
    fn close<R>(self, answer: R, lent: &mut Vec<Option<LentMessage>>) -> StepEnd<R> {
        let error = match self.error {
            None if self.open => Some(Error::InvalidState),
            error => error,
        };
        lent.clear();
        StepEnd { answer, error, deadline: self.deadline, supervised: self.supervised }
    }
}

/// A step between its begin and its end, held in the step state of its cycle.
///
/// It owns what its phases share: the iteration of `hypha_cycle`, the latch of the views,
/// the step's time, and what the handler left. The time of the step is held on the thread
/// by each phase for its own length, so nothing else that runs between two phases sees it.
pub(super) struct OpenStep {
    /// The iteration `begin_iteration` opened, or the status that failed its capture, in
    /// which case no step runs.
    iteration: Result<OpenIteration, i32>,
    /// The timing the caller asked for, before the runtime derived the rest.
    timing: CycleTime,
    /// The framework time of the step.
    step_nanos: i64,
    /// Whether the step is a replay step.
    is_replay: bool,
    /// Whether the step is a triggered cycle's.
    triggered: bool,
    latch: StepLatch,
    /// What the handler returned and the host monotonic duration of its call; `None` when
    /// it did not run.
    answer: Option<(CallbackAction, u64)>,
    /// The host monotonic reading when the handler returned: the transport stamp of the
    /// step's outputs.
    returned_at: Option<i64>,
}

/// One step of a committed cycle, as `call` asks. `set` is the `WaitSet` that owns `cycle`.
pub(crate) fn cycle_timer_tick(
    cycle: &Cycle,
    set: &crate::waitset::HyphaWaitSet,
    call: StepCall,
) -> CallbackAction {
    if let Err(action) = step_begin(cycle, call) {
        return action;
    }
    step_run(cycle);
    step_end(cycle, set)
}

/// The first phase of a step of `cycle`, which is open from here until [`step_end`].
///
/// # Errors
/// The action that fails the run, when the step does not begin: nothing is open then.
pub(crate) fn step_begin(cycle: &Cycle, call: StepCall) -> Result<(), CallbackAction> {
    // A tick inside a tick, or inside a configuration call, is an invalid state.
    let Ok(mut state) = cycle.step_mut() else {
        // COVERAGE: the step is borrowed only while a tick runs, and a second tick of the
        // same cycle can come only from inside its step callback, which is given neither the
        // `WaitSet` nor the cycle id it would tick through.
        return Err(CallbackAction::Fail(Error::InvalidState));
    };
    begin_step(&mut state, call)
}

/// The middle phase of the step open on `cycle`: call the SDK step.
pub(crate) fn step_run(cycle: &Cycle) {
    if let Ok(mut state) = cycle.step_mut() {
        run_handler(&mut state);
    }
    // COVERAGE: the step is borrowed only while a tick runs, so the borrow succeeds; a step
    // that did not run answers `InvalidState` at its end.
}

/// The last phase of the step open on `cycle` of `set`: what the step answers.
pub(crate) fn step_end(cycle: &Cycle, set: &crate::waitset::HyphaWaitSet) -> CallbackAction {
    let Ok(mut state) = cycle.step_mut() else {
        // COVERAGE: see `step_begin`; nothing holds the step between its phases.
        return CallbackAction::Fail(Error::InvalidState);
    };
    end_step(cycle, set, &mut state)
}

/// The first half of a step: drain the inputs, capture, and open the step in `state`.
///
/// # Errors
/// The action that fails the run, when the step does not begin: nothing is open then.
fn begin_step(state: &mut CycleStep, call: StepCall) -> Result<(), CallbackAction> {
    if state.callback.is_none() {
        // COVERAGE: the callback is `None` only while its cycle drops (`Drop for Cycle`), and
        // nothing ticks a cycle that is dropping.
        return Err(CallbackAction::Fail(Error::InvalidState));
    }
    let replay_cut = call.replay_cut();
    // A replay or triggered step finds its inputs drained by the dispatcher.
    let trigger_step = call.trigger_step();
    let missed_periods = call.missed_periods();
    if matches!(call, StepCall::Host { .. })
        && let Err(status) = super::source::drain_sources(&state.inputs, DrainClock::Host)
    {
        // COVERAGE: a host drain fails only on a transport receive fault (`CycleInputSource`
        // drain), which no test can cause; the step does not run and the run fails.
        return Err(CallbackAction::Fail(status));
    }
    let is_replay = replay_cut.is_some();
    let Ok(replay_cut_nanos) = replay_cut.map(u64::try_from).transpose() else {
        // COVERAGE: a replay cut is a simulated-time reading, and simulated time is never
        // negative (`clock_set_sim_time` refuses it and a `/clock` frame carries unsigned
        // seconds), so the conversion cannot fail.
        return Err(CallbackAction::Fail(Error::InvalidState));
    };
    // One reading of the clock for the whole step. A replay step reads its deadline,
    // because the clock has not moved while the catch-up steps run.
    let stamp = replay_cut.or_else(|| message_stamp(hypha_time::is_sim_time()));
    // A wall clock before the Unix epoch gives no stamp, and the step's stamp is invalid
    // (`HyphaCycleTime::message_stamp_valid`, and the step still runs). Framework time is then
    // the clock's own reading, which `hypha_time` clamps to zero for such a clock: the zero is
    // the clock's value, not a stand-in.
    let step_nanos = stamp.unwrap_or_else(|| hypha_time::wall_now().nanos());
    // A step left open by an unwound tick drops its time guard before this one is held.
    state.open = None;
    // Every line about this step carries the step's time.
    let _step_time = hypha_time::StepTimeGuard::hold(step_nanos);
    let timing = CycleTime {
        scheduled_nanos: call.scheduled_nanos(),
        capture_steady_nanos: hypha_time::steady_now().nanos(),
        missed_periods,
        replay_cut_nanos,
        trigger_step,
        ..CycleTime::default()
    };
    let iteration =
        state.runtime.begin_iteration(timing, || step_nanos, stamp, &mut state.emissions);
    if let Ok(open) = &iteration {
        let (captures, _) = state.runtime.open_parts(open);
        begin_supervision(&mut state.supervision, captures);
    }
    state.open = Some(OpenStep {
        iteration,
        timing,
        step_nanos,
        is_replay,
        triggered: trigger_step.is_some(),
        latch: StepLatch::default(),
        answer: None,
        returned_at: None,
    });
    Ok(())
}

/// The middle of a step: call the SDK step on the views of the open step, if its capture
/// succeeded. What it latched stays in the open step for [`end_step`].
fn run_handler(state: &mut CycleStep) {
    let CycleStep {
        callback,
        runtime,
        inputs,
        input_options,
        supervision,
        outputs,
        emissions,
        lent,
        open,
        ..
    } = state;
    let Some(open) = open.as_mut() else {
        // COVERAGE: `begin_step` opened the step just before and nothing took it.
        return;
    };
    let Ok(iteration) = &open.iteration else {
        return;
    };
    let _step_time = hypha_time::StepTimeGuard::hold(open.step_nanos);
    let Some(step) = callback.as_deref_mut() else {
        // COVERAGE: `begin_step` found the callback; nothing takes it in between.
        return;
    };
    let abi_time = abi_time(iteration.time());
    let (captures, mut budget) = runtime.open_parts(iteration);
    let mut frame = StepFrame {
        inputs,
        input_options,
        supervision,
        lent,
        is_replay: open.is_replay,
        triggered: open.triggered,
    };
    let returned_at = &mut open.returned_at;
    let answer = open.latch.access(
        &mut frame,
        captures,
        emissions,
        CycleOutputs::Live(outputs),
        &mut budget,
        |image, emission| {
            let called_at = hypha_time::steady_now().nanos();
            let answer = step.step(image, &abi_time, emission);
            let returned = hypha_time::steady_now().nanos();
            *returned_at = Some(returned);
            // The monotonic clock never runs back, so the difference is never negative.
            (answer, u64::try_from(returned.saturating_sub(called_at)).unwrap_or(0))
        },
    );
    open.answer = Some(answer);
}

/// The last half of a step: close the step, send what it staged, apply what it changed in
/// the supervision, and store the health.
fn end_step(
    cycle: &Cycle,
    set: &crate::waitset::HyphaWaitSet,
    state: &mut CycleStep,
) -> CallbackAction {
    let CycleStep {
        runtime,
        inputs,
        input_options,
        supervision,
        outputs,
        emissions,
        lent,
        open,
        port_names,
        deadline_request,
        ..
    } = state;
    let Some(OpenStep {
        iteration, timing, step_nanos, is_replay, latch, answer, returned_at, ..
    }) = open.take()
    else {
        // COVERAGE: `begin_step` opens the step before every `end_step`.
        return CallbackAction::Fail(Error::InvalidState);
    };
    let _step_time = hypha_time::StepTimeGuard::hold(step_nanos);
    let replay_cut_nanos = timing.replay_cut_nanos;
    let step_outcome = answer.map(|answer| latch.close(answer, lent));
    let result = match iteration {
        Err(status) => Err(status),
        Ok(iteration) => {
            let stepped = step_result(set, emissions, step_outcome.as_ref());
            let mut send_stamps: Option<(u64, u64)> = None;
            runtime.end_iteration(iteration, stepped, emissions, |index, loan| {
                send_output(outputs, index, loan, (returned_at, step_nanos), &mut send_stamps)
            })
        }
    };
    *deadline_request = step_outcome.as_ref().map_or(DeadlineRequest::Keep, |end| end.deadline);

    // A replay step that lost samples is not faithful, so it fails, after its
    // supervision and health are applied. Outside the lockstep nothing paces the inputs,
    // and a loss is only warned of, as in a ROS playback.
    let fidelity = match (replay_cut_nanos, replay_losses(timing, set)) {
        (Some(cut), Some(losses)) => {
            report_replay_fidelity(inputs, input_options, runtime, cut, losses)
        }
        _ => Ok(()),
    };
    let cycle_name = cycle.name();
    // A step that changed no supervision left nothing to apply.
    if step_outcome.as_ref().is_some_and(|end| end.supervised) {
        apply_supervision(runtime, supervision, |index, newly| {
            note_undecodable(cycle_name, inputs, port_names, index, newly);
        });
    }
    if let Some(StepEnd { answer: (_, duration_nanos), .. }) = step_outcome {
        // An overrun is a host-time fact: under simulated time a slow step slows the clock.
        let host_rate = !hypha_time::is_sim_time() && !is_replay;
        let period = if host_rate { u64::try_from(cycle.period_nanos()).unwrap_or(0) } else { 0 };
        runtime.record_step(duration_nanos, period);
    }
    log_judgement_events(cycle_name, inputs, port_names, input_options, runtime);
    store_health(cycle, inputs, input_options, runtime, is_replay);
    match (result, fidelity) {
        (Err(status), _) => CallbackAction::Fail(Error::from_code(status)),
        (Ok(()), Err(status)) => CallbackAction::Fail(status),
        (Ok(()), Ok(())) => step_outcome.map_or(CallbackAction::Continue, |end| end.answer.0),
    }
}

/// What the finished step means for its iteration: Ok to send what it staged, or the status
/// that fails the iteration.
///
/// A latched emission error wins over a successful callback result. A callback
/// that stops the run or continues with a status authorizes no publication.
fn step_result(
    set: &crate::waitset::HyphaWaitSet,
    emissions: &mut Vec<StagedMessage<Option<OutputBuffer>>>,
    end: Option<&StepEnd<(CallbackAction, u64)>>,
) -> Result<(), i32> {
    let Some(end) = end else {
        // COVERAGE: the handler runs whenever the capture succeeded, and `begin_step`
        // checked the callback; a step that did not run is not a success.
        return Err(HyphaStatus::InvalidState as i32);
    };
    if set.failure_requested() {
        emissions.clear();
        return Err(HyphaStatus::ApplicationFailed as i32);
    }
    if let Some(error) = end.error {
        return Err(error as i32);
    }
    // An unknown action of a C step is refused where it returns ([`CallbackAction::of_step`]).
    match end.answer.0 {
        CallbackAction::Continue => Ok(()),
        CallbackAction::ContinueAfter(_) | CallbackAction::Stop | CallbackAction::StopAfter(_) => {
            emissions.clear();
            Ok(())
        }
        CallbackAction::Fail(error) => Err(error as i32),
    }
}

/// One tick of the committed cycle `cycle` of `set`, without a `WaitSet` run. Not part
/// of the C ABI: `hypha_ffi` wraps it for its tests and its cycle benchmark.
#[doc(hidden)]
pub fn cycle_tick(
    set: &crate::waitset::HyphaWaitSet,
    cycle: super::CycleId,
    missed_periods: u64,
) -> CallbackAction {
    let Ok(held) = set.cycle(cycle) else {
        return CallbackAction::Fail(Error::InvalidState);
    };
    // Outside a run there is no deadline: the step sees 0, as before its first run-loop step.
    cycle_timer_tick(&held, set, StepCall::Host { scheduled_nanos: 0, missed_periods })
}

/// Call `body` with the image of `captures` and an emission view onto `outputs`, then
/// close the step: a reservation it did not commit latches `InvalidState`, and a loan it did
/// not send goes back unsent. The staged messages stay in `emissions` for the driver.
pub(super) fn call_step<R>(
    frame: &mut StepFrame<'_>,
    captures: &[BindingCapture],
    emissions: &mut Vec<StagedMessage<Option<OutputBuffer>>>,
    outputs: CycleOutputs<'_>,
    budget: &mut EmissionBudget<'_>,
    body: impl FnOnce(&ImageView<'_>, &mut EmissionView<'_, '_>) -> R,
) -> StepEnd<R> {
    begin_supervision(&mut *frame.supervision, captures);
    let mut latch = StepLatch::default();
    let answer = latch.access(frame, captures, emissions, outputs, budget, body);
    latch.close(answer, &mut *frame.lent)
}

/// Apply what the finished step changed in the supervision of its inputs: the samples it
/// rejected as undecodable, then its alive updates. `rejected` hears each input
/// that rejected a sample, with how many no other port of its source had rejected before.
pub(super) fn apply_supervision(
    runtime: &mut CycleRuntime,
    copies: &mut [RefCell<SupervisionCopy>],
    mut rejected: impl FnMut(usize, u64),
) {
    for (index, copy) in copies.iter_mut().enumerate() {
        let copy = copy.get_mut();
        let (sequences, newly) = copy.take_rejected();
        if !sequences.is_empty() {
            for sequence in sequences {
                runtime.reject_sample(index, sequence);
            }
            rejected(index, newly);
        }
        let update = std::mem::take(&mut copy.update);
        if let Some(value) = update.alive {
            runtime.apply_alive(index, value);
        }
    }
}

/// Count the `newly` undecodable samples of live input `index`, and log the undecodable
/// line for the first such sample of an input, then at most once per 10 s.
fn note_undecodable(
    cycle_name: &str,
    inputs: &[Arc<CycleInputSource>],
    port_names: &[String],
    index: usize,
    newly: u64,
) {
    let Some(source) = inputs.get(index) else {
        // COVERAGE: `index` counts the supervision copies, which a cycle keeps one per input,
        // so it always names an input.
        return;
    };
    let count = source.undecodable.fetch_add(newly, std::sync::atomic::Ordering::AcqRel);
    let count = count.wrapping_add(newly);
    let mut logged = crate::locked(&source.undecodable_logged);
    let now = std::time::Instant::now();
    let due = logged.is_none_or(|at| now.duration_since(at) >= UNDECODABLE_LOG_INTERVAL);
    if newly == 0 || !due {
        return;
    }
    *logged = Some(now);
    drop(logged);
    let port = port_names.get(index).map_or("", String::as_str);
    let subject = input_subject(cycle_name, port, &source.topic);
    let data_type = source.subscriber.as_deref().map_or("", |s| s.data_type.as_str());
    log::warn!(target: "hypha", "hypha: {subject}: a sample did not decode as {data_type}; dropped ({count} so far)");
}

/// The least time between two undecodable lines of one input.
const UNDECODABLE_LOG_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);

/// The name of one input in a log line.
pub(super) fn input_subject(cycle_name: &str, port: &str, topic: &str) -> String {
    if port.is_empty() {
        format!("cycle '{cycle_name}' input ({topic})")
    } else {
        format!("cycle '{cycle_name}' input '{port}' ({topic})")
    }
}

/// Log each judgement change of a wired input in the finished step, once.
fn log_judgement_events(
    cycle_name: &str,
    inputs: &[Arc<CycleInputSource>],
    port_names: &[String],
    input_options: &[super::HyphaCycleBindingOptions],
    runtime: &mut CycleRuntime,
) {
    for (index, source) in inputs.iter().enumerate() {
        let Some(event) = runtime.take_judgement_event(index) else {
            continue;
        };
        if source.subscriber.is_none() {
            // COVERAGE: an input without a subscriber is unwired and never judged: it has no
            // silence limit, so it stays waiting, and waiting raises no event.
            continue;
        }
        let port = port_names.get(index).map_or("", String::as_str);
        let subject = input_subject(cycle_name, port, &source.topic);
        let advisory = input_options.get(index).is_some_and(|options| options.optional != 0);
        let (level, text) = hypha_cycle::judgement_line(&subject, event, advisory);
        log::log!(target: "hypha", level, "hypha: {text}");
    }
}

/// Report the replay losses of one finished step, one line per topic, and fail
/// the step when it lost any sample and `losses` says so.
///
/// A transport sequence gap counts once per source, however many cycles read it. The
/// failure does not wait for the rate-limited log line.
fn report_replay_fidelity(
    inputs: &[Arc<CycleInputSource>],
    input_options: &[super::types::HyphaCycleBindingOptions],
    runtime: &CycleRuntime,
    cut_nanos: u64,
    losses: Losses,
) -> Result<(), Error> {
    let now = Instant::now();
    let mut lost_any = false;
    for (index, source) in inputs.iter().enumerate() {
        let capture = runtime.binding_capture(index);
        let lost = capture.map_or(0, |capture| capture.lost_since_capture);
        let missing_total = source.missing_sequences();
        let mut fidelity = crate::locked(&source.fidelity);
        let (new_losses, line) = fidelity.record(&source.topic, lost, missing_total, now);
        // A queued input with nothing new before the cut is a sparse input: only a
        // latest binding is warned of.
        let latest = input_options.get(index).is_some_and(|options| {
            options.mode == super::types::HyphaCycleInputMode::Latest as u32
        });
        let history = source.history.as_ref().filter(|_| latest);
        let short_warning = history.and_then(|history| {
            let history = crate::locked(history);
            let samples = history.samples();
            let sent = samples.iter().map(|sample| sample.framework_sent_nanos);
            is_short_history(history.newest_evicted_sent_nanos(), sent, cut_nanos)
                .then(|| {
                    fidelity.record_short_history(&source.topic, samples.len(), cut_nanos, now)
                })
                .flatten()
        });
        drop(fidelity);
        // An advisory input does not count for the node (#402): its losses are warned of,
        // as a TF input's are, whose buffer keeps the newest transforms anyway.
        let advisory = input_options.get(index).is_some_and(|options| options.optional != 0);
        lost_any |= new_losses > 0 && !advisory;
        match (line, losses) {
            (Some(text), Losses::Fail) if advisory => {
                log::warn!(target: "hypha", "hypha: {text}; the input is advisory, so the run goes on");
            }
            (Some(text), Losses::Fail) => log::error!(target: "hypha", "hypha: {text}"),
            (Some(text), Losses::Warn) => {
                log::warn!(target: "hypha", "hypha: {text}; outside the replay lockstep the run goes on");
            }
            (None, _) => {}
        }
        if let Some(text) = short_warning {
            log::warn!(target: "hypha", "hypha: {text}");
        }
    }
    if lost_any && losses == Losses::Fail { Err(Error::SequenceGap) } else { Ok(()) }
}

/// What lost input samples do to the run of a step at `time` of a cycle of `set`: none
/// for a step that is no replay step.
fn replay_losses(time: CycleTime, set: &crate::waitset::HyphaWaitSet) -> Option<Losses> {
    time.replay_cut_nanos?;
    Some(if set.node().open_loop() { Losses::Warn } else { Losses::Fail })
}

/// What a replay step's lost input samples do to its run.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Losses {
    /// In the replay lockstep: the step is not faithful and fails the run, unless only
    /// advisory inputs lost samples.
    Fail,
    /// In an open-loop playback (`HYPHA_OPEN_LOOP=1`): warned of.
    Warn,
}

/// Warn, rate-limited per topic, when a replay step cannot admit samples stamped more
/// than `bound_nanos` past `cut_nanos`.
pub(crate) fn report_time_base(cycle: &Cycle, cut_nanos: i64, bound_nanos: u64) {
    let Ok(cut) = u64::try_from(cut_nanos) else {
        // COVERAGE: the cut is a counted deadline of a simulated clock, which is never
        // negative; a negative cut would report nothing.
        return;
    };
    let Ok(step) = cycle.step_ref() else {
        // COVERAGE: the replay timer reports between steps of the cycle, never inside one, so
        // the step is not borrowed for a change.
        return;
    };
    let now = Instant::now();
    for source in &step.inputs {
        let Some(history) = source.history.as_ref() else {
            continue;
        };
        let ahead = crate::locked(history).stamped_beyond(cut, bound_nanos);
        let mut fidelity = crate::locked(&source.fidelity);
        let line = fidelity.record_time_base(&source.topic, ahead, bound_nanos, now);
        drop(fidelity);
        if let Some(text) = line {
            // COVERAGE: the line only writes the text of `record_time_base`, which hypha_cycle
            // tests; seeing it needs a log sink, and one process takes one `[log]` table.
            log::warn!(target: "hypha", "hypha: {text}");
        }
    }
}

/// Send one staged message on its output, in dispatch order.
///
/// The frame takes its sequence number when it is sent, so a message that is never
/// dispatched leaves no gap. A message whose loan was refused at reserve takes its
/// sequence number here, and the subscriber counts that loss. `times` holds the host
/// monotonic reading when the step returned, if it ran, and the step's framework time.
fn send_output(
    outputs: &[CycleOutput],
    index: u32,
    loan: Option<OutputBuffer>,
    times: (Option<i64>, i64),
    stamps: &mut Option<(u64, u64)>,
) -> Result<(), OutputError> {
    let (returned_at, step_nanos) = times;
    let output = outputs
        .get(hypha_cycle::widen(index))
        .ok_or(OutputError::Failure(HyphaStatus::InvalidArgument as i32))?;
    let Some(mut loan) = loan.and_then(OutputBuffer::into_loan) else {
        take_sequence(&output.publisher.next_sequence);
        return Err(OutputError::PoolExhausted);
    };
    let (steady_stamp, framework_stamp) = if let Some(cached) = *stamps {
        cached
    } else {
        let steady = returned_at.unwrap_or_else(|| hypha_time::steady_now().nanos());
        let steady = u64::try_from(steady)
            .map_err(|_| OutputError::Failure(HyphaStatus::InvalidState as i32))?;
        // A replay cut is refused before the step when negative; the clock reading is not.
        let framework = u64::try_from(step_nanos)
            .map_err(|_| OutputError::Failure(HyphaStatus::InvalidState as i32))?;
        let resolved = (steady, framework);
        *stamps = Some(resolved);
        resolved
    };
    loan.stamp_transport_sent(steady_stamp);
    loan.stamp_framework_sent(framework_stamp);
    loan.send_frame().map_err(|error| classify_output_error(HyphaStatus::from(error)))
}

fn classify_output_error(status: HyphaStatus) -> OutputError {
    if status == HyphaStatus::PoolExhausted {
        // COVERAGE: a full pool is found at the loan. A send reports it only for a loan taken
        // before a growth of the pool, when the larger port has no slot to move the frame to.
        OutputError::PoolExhausted
    } else {
        OutputError::Failure(status as i32)
    }
}

/// Framework time under simulated time, else Unix wall time. `None` when the
/// wall clock reads before the Unix epoch.
fn message_stamp(simulated_time: bool) -> Option<i64> {
    if simulated_time {
        Some(hypha_time::now().nanos())
    } else {
        hypha_time::try_wall_now().map(hypha_time::Time::nanos)
    }
}

/// The C form of a step's time: an absent gap or stamp is 0 with its flag cleared, as
/// `HyphaCycleTime` documents.
fn abi_time(time: CycleTime) -> HyphaCycleTime {
    HyphaCycleTime {
        scheduled_nanos: time.scheduled_nanos,
        callback_start_nanos: time.callback_start_nanos,
        capture_steady_nanos: time.capture_steady_nanos,
        elapsed_nanos: time.elapsed_nanos.unwrap_or(0),
        missed_periods: time.missed_periods,
        has_elapsed: u8::from(time.elapsed_nanos.is_some()),
        at_deadline: u8::from(time.trigger_step.is_some_and(hypha_cycle::TriggerStep::is_deadline)),
        message_stamp_nanos: time.message_stamp_nanos.unwrap_or(0),
        message_stamp_valid: u8::from(time.message_stamp_valid),
    }
}

fn store_health(
    cycle: &Cycle,
    inputs: &[Arc<CycleInputSource>],
    input_options: &[super::HyphaCycleBindingOptions],
    runtime: &CycleRuntime,
    is_replay: bool,
) {
    let mut last_step = crate::locked(&cycle.snapshots.last_step);
    let last_step = &mut *last_step;
    last_step.health = HyphaCycleHealth::from(runtime.health());
    last_step.input_counts.clear();
    for input in inputs {
        let subscriber = input.subscriber.as_deref();
        last_step.input_counts.push(super::state::InputCounts {
            rejected: subscriber.map_or(0, crate::subscriber::HyphaSubscriber::rejected_frames),
            undecodable: input.undecodable.load(std::sync::atomic::Ordering::Acquire),
        });
    }
    for (index, item) in last_step.bindings.iter_mut().enumerate() {
        let Some(capture) = runtime.binding_capture(index) else {
            // COVERAGE: the view list holds one view per binding, pushed with the binding, so
            // the runtime has a capture for every index.
            continue;
        };
        let input = inputs.get(index).map(Arc::as_ref);
        let options = input_options.get(index);
        *item = binding_view(capture, input, options, is_replay, capture.supervision());
    }
}

/// Everything one binding reports at its latest capture. `supervision` is the state
/// to report: the runtime's after a step, the step's own copy inside it.
pub(super) fn binding_view(
    capture: &BindingCapture,
    input: Option<&CycleInputSource>,
    options: Option<&super::HyphaCycleBindingOptions>,
    is_replay: bool,
    supervision: Option<&hypha_cycle::Supervision>,
) -> HyphaCycleBindingView {
    let wired = input.is_some_and(|source| source.history.is_some());
    let advisory = options.is_some_and(|options| options.optional != 0);
    let counts = wired && !advisory;
    // A transport gap is a lost sample only for a binding that needs every one,
    // or any binding in replay.
    let transport_gaps = if counts_losses(capture.mode(), is_replay) {
        input.map_or(0, CycleInputSource::missing_sequences)
    } else {
        0
    };
    let held = hypha_cycle::held_report(capture);
    HyphaCycleBindingView {
        health: HyphaCycleBindingHealth {
            capture: binding_report(capture),
            overrun_total: capture.counters.overrun_total.wrapping_add(transport_gaps),
            work_limit_drops_total: capture.counters.work_limit_drops_total,
            age_rejections_total: capture.counters.age_rejections_total,
            latest_unavailable_iterations: capture.counters.latest_unavailable_iterations,
            usable_to_stale_transitions: capture.counters.usable_to_stale_transitions,
        },
        held: HyphaCycleHeldReport {
            received_total: held.received_total,
            has_held: u8::from(held.held_sequence.is_some()),
            held_sequence: held.held_sequence.unwrap_or(0),
        },
        supervision: supervision.map_or_else(HyphaSupervisionReport::default, |state| {
            HyphaSupervisionReport { faults: state.faults() }
        }),
        ok: u8::from(capture.ok(counts, supervision)),
        age_nanos: capture.age_nanos,
    }
}
