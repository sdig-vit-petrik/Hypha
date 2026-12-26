//! One cycle: the snapshots any thread may read, around the step state one tick borrows.

use std::cell::{Ref, RefCell, RefMut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use hypha_cycle::{BindingCapture, StagedMessage, counts_losses};
use hypha_wire::ros_time::check_clock_value;

use super::image::OutputBuffer;
use super::source::CycleInputSource;
use super::types::{
    CycleHealth, CycleState, HyphaClockDriverOptions, HyphaCycleBindingOptions, InputCapture,
    InputState, Loss,
};
use crate::node_state::ReportedState;
use crate::publisher::HyphaPublisher;
use crate::status::Error;
use crate::waitset::{HyphaAttachmentId, HyphaWaitSet};

/// Names one cycle of a `WaitSet`: never zero, and never the id of another cycle of
/// that `WaitSet`, live or destroyed.
pub type CycleId = u64;

/// What any thread may read of one cycle, while a step runs too. `hypha_cycle_state`
/// reads it without the `WaitSet`.
#[derive(Default)]
pub struct CycleSnapshots {
    pub(crate) name: String,
    pub(crate) period_nanos: i64,
    pub(crate) committed: AtomicBool,
    /// The steps that ran to their end: what an `EveryStep` check counts.
    pub(crate) completed_steps: std::sync::atomic::AtomicU64,
    /// The health and input states of the last finished step, written once per step.
    pub(crate) last_step: Mutex<LastStep>,
}

/// What a cycle reports of its last finished step, under one lock.
#[derive(Default)]
pub(crate) struct LastStep {
    pub(crate) health: CycleHealth,
    /// One state per input binding, in binding order.
    pub(crate) inputs: Vec<InputState>,
    /// What the last completed step said of the node.
    pub(crate) reported: ReportedState,
    /// When that step ended, on the node's event clock.
    pub(crate) stepped_at_nanos: Option<i64>,
    /// [`CycleState::due_nanos`], fixed at commit.
    pub(crate) due_nanos: Option<i64>,
}

// Another thread reads it during a run (`hypha_cycle_state`).
const _: () = {
    // COVERAGE: the compiler evaluates this function to check the bound and no test calls it;
    // the check fails the build, not a run.
    const fn shared_across_threads<T: Send + Sync>() {}
    shared_across_threads::<CycleSnapshots>();
};

/// One cycle of a `WaitSet`, which owns it and names it by [`CycleId`].
///
/// Everything a step mutates is in `step`, borrowed for the step: a call that lands
/// inside a step finds it borrowed and returns `InvalidState`. What another thread may
/// read is in `snapshots`.
pub struct Cycle {
    /// Names this cycle in its `WaitSet`'s registrations.
    pub(crate) id: CycleId,
    pub(crate) snapshots: Arc<CycleSnapshots>,
    pub(crate) step: RefCell<CycleStep>,
    /// Keeps the snapshots in the node's list while this cycle lives.
    pub(crate) _listed: Listed,
}

/// The snapshots of the cycles of a node, by name: what `~/state` reads. The node owns
/// the list, so reading it needs neither the `WaitSet` slot (lent to a Rust owner) nor
/// the `WaitSet`'s cycle list (borrowed by a configuration call).
#[derive(Default)]
pub(crate) struct CycleList(Mutex<Vec<Weak<CycleSnapshots>>>);

impl CycleList {
    /// List `snapshots` until the result drops.
    pub(crate) fn add(self: &Arc<Self>, snapshots: &Arc<CycleSnapshots>) -> Listed {
        let weak = Arc::downgrade(snapshots);
        crate::locked(&self.0).push(weak.clone());
        Listed { list: Arc::clone(self), snapshots: weak }
    }

    /// Whether the node has no cycle.
    pub(crate) fn is_empty(&self) -> bool {
        crate::locked(&self.0).is_empty()
    }

    /// The snapshots of every cycle listed, in creation order.
    pub(crate) fn all(&self) -> Vec<Arc<CycleSnapshots>> {
        crate::locked(&self.0).iter().filter_map(Weak::upgrade).collect()
    }
}

/// One cycle's place in the node's [`CycleList`], released when it drops.
pub(crate) struct Listed {
    list: Arc<CycleList>,
    snapshots: Weak<CycleSnapshots>,
}

impl Drop for Listed {
    fn drop(&mut self) {
        crate::locked(&self.list.0).retain(|held| !Weak::ptr_eq(held, &self.snapshots));
    }
}

/// The state one step reads and writes.
#[derive(Default)]
pub(crate) struct CycleStep {
    pub(crate) attachment: HyphaAttachmentId,
    /// The listener registrations that wake the cycle: one per trigger stream of a triggered
    /// cycle, those of the acknowledgements for a clock driver. Empty for a rate cycle.
    pub(crate) wake_attachments: Vec<HyphaAttachmentId>,
    pub(crate) runtime: hypha_cycle::CycleRuntime,
    pub(crate) inputs: Vec<CycleInputSource>,
    pub(crate) input_options: Vec<HyphaCycleBindingOptions>,
    /// The port name of each input, in binding order, empty for a port without a table.
    pub(crate) port_names: Vec<String>,
    pub(crate) outputs: Vec<CycleOutput>,
    /// Per-tick emission staging, retained between timer firings. `None` is a dropped message.
    pub(crate) emissions: Vec<StagedMessage<Option<OutputBuffer>>>,
    /// The loans of the step's outputs, by token, retained between steps and empty there.
    pub(crate) lent: Vec<Option<super::image::LentMessage>>,
    /// Callback supervision scratch, allocated once at commit.
    pub(super) supervision: Vec<RefCell<super::image::SupervisionCopy>>,
    pub(crate) class_based: bool,
    /// The `/clock` driver settings of a simulator cycle. `None` for any other cycle.
    pub(crate) driver: Option<super::DriverSetup>,
    /// What the last step asked of its wake-up instant. The dispatcher takes it after the step.
    pub(crate) deadline_request: super::types::DeadlineRequest,
    /// What the open step says of the node; its buffer is kept between steps.
    pub(crate) reported: ReportedState,
    /// The step that has begun and not ended: `Some` only inside a tick.
    pub(super) open: Option<super::tick::OpenStep>,
}

impl Cycle {
    /// The cycle's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.snapshots.name
    }

    /// The period of this cycle in nanoseconds, zero for a triggered cycle.
    #[must_use]
    pub fn period_nanos(&self) -> i64 {
        self.snapshots.period_nanos
    }

    pub(crate) fn is_committed(&self) -> bool {
        self.snapshots.committed.load(Ordering::Acquire)
    }

    /// The step state, for a call that may change it: `InvalidState` once committed or
    /// inside a step.
    pub(crate) fn configurable(&self) -> Result<RefMut<'_, CycleStep>, Error> {
        if self.is_committed() {
            return Err(Error::InvalidState);
        }
        self.step_mut()
    }

    /// The step state, mutable. `InvalidState` inside a step.
    pub(crate) fn step_mut(&self) -> Result<RefMut<'_, CycleStep>, Error> {
        self.step.try_borrow_mut().map_err(|_| Error::InvalidState)
    }

    /// The step state, shared. `InvalidState` inside a step.
    pub(crate) fn step_ref(&self) -> Result<Ref<'_, CycleStep>, Error> {
        self.step.try_borrow().map_err(|_| Error::InvalidState)
    }
}

/// One output binding of a cycle.
pub(crate) enum CycleOutput {
    /// A publisher exclusively owned by the binding.
    Publisher(Box<HyphaPublisher>),
    /// An output in process memory, with no bus (the step harness): `sent` holds the
    /// payloads of the last step, and nothing is kept while the port is switched off.
    #[cfg(feature = "testing")]
    Memory { enabled: bool, sent: Vec<Vec<u8>> },
}

/// The driver settings of an uncommitted cycle.
#[derive(Debug, Clone)]
pub struct DriverSetup {
    /// The start value, the acknowledgement timeout and the real-time factor.
    pub options: HyphaClockDriverOptions,
    /// The participants the driver waits for, by node name.
    pub expected: Vec<String>,
}

/// Makes the uncommitted rate cycle `cycle` of `set` drive `/clock` with `options`.
///
/// # Errors
/// `InvalidArgument` for a cycle `set` does not hold, a start `/clock` cannot carry (negative,
/// or 2^32 seconds or more: the reason is then the thread's `hypha_last_error`), a zero
/// timeout, a negative or non-finite factor, a triggered cycle; `InvalidState` for a committed
/// cycle or a running `WaitSet`.
pub fn cycle_set_clock_driver(
    set: &HyphaWaitSet,
    cycle: CycleId,
    options: HyphaClockDriverOptions,
) -> Result<(), Error> {
    let cycle = set.cycle(cycle)?;
    let mut registration = cycle.configurable()?;
    let factor = options.real_time_factor;
    if let Err(reason) = check_clock_value(options.start_nanos) {
        return Err(crate::last_error::refuse(Error::InvalidArgument, &reason.to_string()));
    }
    let refused = options.timeout_nanos == 0
        || !factor.is_finite()
        || factor < 0.0
        || cycle.period_nanos() == 0
        || !registration.runtime.triggers().is_empty();
    if refused {
        return Err(Error::InvalidArgument);
    }
    let expected = registration.driver.take().map(|setup| setup.expected).unwrap_or_default();
    registration.driver = Some(DriverSetup { options, expected });
    Ok(())
}

/// Adds `name` to the participants the clock driver of the cycle `cycle` of `set` waits for.
///
/// # Errors
/// `InvalidArgument` for a cycle `set` does not hold, an empty name or a cycle that
/// drives no clock; `InvalidState`
/// for a committed cycle or a running `WaitSet`.
pub fn cycle_expect_participant(
    set: &HyphaWaitSet,
    cycle: CycleId,
    name: &str,
) -> Result<(), Error> {
    let cycle = set.cycle(cycle)?;
    let mut registration = cycle.configurable()?;
    if name.is_empty() {
        return Err(Error::InvalidArgument);
    }
    let setup = registration.driver.as_mut().ok_or(Error::InvalidArgument)?;
    if !setup.expected.iter().any(|known| known == name) {
        setup.expected.push(name.to_owned());
    }
    Ok(())
}

/// The state of the cycle of `snapshots` after its last step: its health and every input.
#[must_use]
pub fn cycle_state(snapshots: &CycleSnapshots) -> CycleState {
    let last_step = crate::locked(&snapshots.last_step);
    CycleState {
        name: snapshots.name.clone(),
        health: last_step.health,
        reported: last_step.reported.clone(),
        steps: snapshots.completed_steps.load(Ordering::Acquire),
        stepped_at_nanos: last_step.stepped_at_nanos,
        due_nanos: last_step.due_nanos,
        inputs: last_step.inputs.clone(),
    }
}

/// Store what the finished step of `runtime` leaves for other threads: the health of the cycle,
/// the state of each input and, for a step that `completed`, what it said of the node and when.
pub(super) fn store_step(
    snapshots: &CycleSnapshots,
    inputs: &[CycleInputSource],
    runtime: &hypha_cycle::CycleRuntime,
    is_replay: bool,
    completed: Option<(&mut ReportedState, i64)>,
) {
    let mut last_step = crate::locked(&snapshots.last_step);
    let last_step = &mut *last_step;
    last_step.health = runtime.health();
    if let Some((reported, at_nanos)) = completed {
        // The buffers change places, so a step allocates no text.
        std::mem::swap(&mut last_step.reported, reported);
        last_step.stepped_at_nanos = Some(at_nanos);
    }
    for (index, item) in last_step.inputs.iter_mut().enumerate() {
        let input = inputs.get(index);
        if let Some(input) = input {
            read_source(item, input);
        }
        let Some(capture) = runtime.binding_capture(index) else {
            // COVERAGE: the state list holds one state per binding, pushed with the binding, so
            // the runtime has a capture for every index.
            continue;
        };
        fill_input(item, capture, input, is_replay, capture.supervision());
    }
}

/// The state of one binding at `capture`, with no identity: what a step's image reports.
pub(super) fn binding_state(
    capture: &BindingCapture,
    input: Option<&CycleInputSource>,
    options: Option<&super::HyphaCycleBindingOptions>,
    is_replay: bool,
    supervision: Option<&hypha_cycle::Supervision>,
) -> InputState {
    let wired = input.is_some_and(|source| source.history.is_some());
    let advisory = options.is_some_and(|options| options.optional);
    let mut state = InputState { required: wired && !advisory, ..InputState::default() };
    if let Some(input) = input {
        read_source(&mut state, input);
    }
    fill_input(&mut state, capture, input, is_replay, supervision);
    state
}

/// Writes the counts of the source of an input into `state`: what its port could not decode
/// and what its subscriber counted.
fn read_source(state: &mut InputState, input: &CycleInputSource) {
    state.undecodable = input.undecodable.load(Ordering::Acquire);
    if let Some(subscriber) = input.subscriber.as_deref() {
        state.transport = crate::subscriber::subscriber_counters(subscriber);
    }
}

/// Writes what `capture` says into `state`. `supervision` is the state to report: the
/// runtime's after a step, the step's own copy inside it.
fn fill_input(
    state: &mut InputState,
    capture: &BindingCapture,
    input: Option<&CycleInputSource>,
    is_replay: bool,
    supervision: Option<&hypha_cycle::Supervision>,
) {
    // A transport gap is a lost sample only for a binding that needs every one,
    // or any binding in replay.
    let sequence = if counts_losses(capture.mode(), is_replay) {
        input.map_or(0, CycleInputSource::missing_sequences)
    } else {
        0
    };
    let counters = capture.counters;
    state.loss = Loss {
        overflow: counters.overrun_total,
        work_limit: counters.work_limit_drops_total,
        sequence,
    };
    state.age_rejections = counters.age_rejections_total;
    let faults = supervision.map_or(0, hypha_cycle::Supervision::faults);
    let held = hypha_cycle::held_report(capture);
    state.capture = Some(InputCapture {
        verdict: capture.verdict,
        stagnant: faults & hypha_cycle::FAULT_STAGNANT != 0,
        late: faults & hypha_cycle::FAULT_STALE != 0,
        ok: capture.ok(state.required, supervision),
        age_nanos: capture.age_nanos,
        received_total: held.received_total,
        held_sequence: held.held_sequence,
        sample_count: capture.samples.len(),
        work_limit_drops: capture.work_limit_drops,
    });
}
