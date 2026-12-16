//! Cycle registration: creation, binding, commit and destruction.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::source::HyphaInputSource;
pub(crate) use super::state::{Cycle, CycleOutput, CycleStep};
use super::state::{CycleId, CycleSnapshots};
use super::types::{HyphaCycleBindingOptions, HyphaCycleInputMode};

use crate::publisher::HyphaPublisher;
use crate::status::Error;
use crate::waitset::HyphaWaitSet;

/// Creates an uncommitted cycle `name`, owned by `set`, with rate `period_nanos`
/// (0: a triggered cycle), and returns its id. The steps of the cycle come out of the run as
/// work items.
///
/// # Errors
/// `InvalidArgument` for an empty name, a name another cycle of `set` holds or a period
/// above `i64::MAX`.
pub fn cycle_create(set: &HyphaWaitSet, name: &str, period_nanos: u64) -> Result<CycleId, Error> {
    crate::last_error::clear();
    let period_nanos = i64::try_from(period_nanos).map_err(|_| Error::InvalidArgument)?;
    if name.is_empty() {
        return Err(Error::InvalidArgument);
    }
    let mut cycles = set.cycles_mut()?;
    if cycles.iter().any(|cycle| cycle.name() == name) {
        return Err(Error::InvalidArgument);
    }
    let id = set.take_cycle_id()?;
    let snapshots =
        Arc::new(CycleSnapshots { name: name.to_owned(), period_nanos, ..Default::default() });
    let step = CycleStep::default();
    let listed = set.node().cycle_list.add(&snapshots);
    let cycle = Cycle { id, snapshots, step: RefCell::new(step), _listed: listed };
    cycles.push(cycle);
    Ok(id)
}

/// What any thread may read of the cycle `cycle` of `set`.
///
/// # Errors
/// `InvalidArgument` for a cycle `set` does not hold.
pub fn cycle_snapshots(set: &HyphaWaitSet, cycle: CycleId) -> Result<Arc<CycleSnapshots>, Error> {
    Ok(Arc::clone(&set.cycle(cycle)?.snapshots))
}

/// The capture options of one binding.
pub(super) fn capture_options(
    selected: &HyphaCycleBindingOptions,
) -> Result<hypha_cycle::BindingOptions, Error> {
    let share = selected.max_samples_per_iteration;
    let (mode, share) = match selected.mode {
        HyphaCycleInputMode::Latest => (hypha_cycle::CaptureMode::Latest, share),
        HyphaCycleInputMode::Queued => (hypha_cycle::CaptureMode::Queued, share),
        // Newest only: a share of one; the older pending samples are work-limit drops. A
        // trigger takes one sample per step whatever its share; the schedule passes the
        // older ones.
        HyphaCycleInputMode::Newest if share > 0 => (hypha_cycle::CaptureMode::Queued, 1),
        HyphaCycleInputMode::Newest => return Err(Error::InvalidArgument),
    };
    Ok(hypha_cycle::BindingOptions {
        mode,
        // The silence limit comes from the port's supervision, never from here.
        silence_nanos: 0,
        max_samples_per_iteration: share,
        overflow_policy: hypha_cycle::QueueOverflowPolicy::DropOldest,
    })
}

/// Binds `source` to the uncommitted cycle `cycle` of `set` with `options`; returns the
/// binding index.
///
/// # Errors
/// `InvalidArgument` for a cycle `set` does not hold, a source of another `WaitSet` or
/// an unknown mode; `InvalidState` for a committed cycle; a
/// refusal of the cycle runtime.
pub fn cycle_bind_input(
    set: &HyphaWaitSet,
    cycle: CycleId,
    input: &HyphaInputSource,
    selected: &HyphaCycleBindingOptions,
) -> Result<u32, Error> {
    let cycle = set.cycle(cycle)?;
    bind_input(set, &cycle, input, selected)
}

pub(crate) fn bind_input(
    set: &HyphaWaitSet,
    cycle: &Cycle,
    input: &HyphaInputSource,
    selected: &HyphaCycleBindingOptions,
) -> Result<u32, Error> {
    let selected = *selected;
    let mut registration = cycle.configurable()?;
    if !Cycle::owns_source(set, &input.inner) {
        return Err(Error::InvalidArgument);
    }
    let options = capture_options(&selected)?;
    if options.mode == hypha_cycle::CaptureMode::Queued {
        input.inner.queued_bindings.fetch_add(1, Ordering::AcqRel);
        input.inner.reserve_arrivals(selected.max_samples_per_iteration);
    } else {
        input.inner.latest_bindings.fetch_add(1, Ordering::AcqRel);
    }
    let binding = match input.inner.history.as_ref() {
        Some(history) => registration.runtime.add_binding(Arc::clone(history), options),
        None => registration.runtime.add_disabled_binding(options),
    };
    let index = binding.map_err(Error::from)?;
    registration.inputs.push(Arc::clone(&input.inner));
    let subscriber = input.inner.subscriber.as_deref();
    crate::locked(&cycle.snapshots.last_step).inputs.push(super::InputState {
        topic: input.inner.topic.clone(),
        data_type: subscriber.map(|subscriber| subscriber.data_type.clone()).unwrap_or_default(),
        md5: subscriber.map(|subscriber| subscriber.md5.clone()).unwrap_or_default(),
        required: subscriber.is_some() && !selected.optional,
        ..super::InputState::default()
    });
    registration.input_options.push(selected);
    registration.port_names.push(String::new());
    Ok(index)
}

/// Binds the publisher `owned` to the uncommitted cycle `cycle` of `set`; returns the
/// binding index. The cycle owns the publisher from then on. A refusal gives the
/// publisher back with the error.
///
/// # Errors
/// `InvalidArgument` for a cycle `set` does not hold, a zero message count or a publisher
/// of another node; `ResourceLimit` for a publisher with fewer loans than the count;
/// `InvalidState` for a publisher another cycle owns or a committed cycle; a refusal of the
/// cycle runtime.
pub fn cycle_bind_output(
    set: &HyphaWaitSet,
    cycle: CycleId,
    owned: Box<HyphaPublisher>,
    max_messages_per_step: u32,
) -> Result<u32, (Error, Box<HyphaPublisher>)> {
    let cycle = match set.cycle(cycle) {
        Ok(cycle) => cycle,
        Err(error) => return Err((error, owned)),
    };
    let cycle: &Cycle = &cycle;
    let slot = match reserve_output(set, cycle, &owned, max_messages_per_step) {
        Ok(slot) => slot,
        Err(error) => return Err((error, owned)),
    };
    let OutputSlot { mut registration, index } = slot;
    registration.outputs.push(CycleOutput::Publisher(owned));
    Ok(index)
}

struct OutputSlot<'cycle> {
    registration: std::cell::RefMut<'cycle, CycleStep>,
    index: u32,
}

fn reserve_output<'cycle>(
    set: &HyphaWaitSet,
    cycle: &'cycle Cycle,
    endpoint: &HyphaPublisher,
    max_messages_per_step: u32,
) -> Result<OutputSlot<'cycle>, Error> {
    let mut registration = cycle.configurable()?;

    if max_messages_per_step == 0 {
        return Err(Error::InvalidArgument);
    }
    if endpoint.owner_node != Some(set.node_id()) {
        return Err(Error::InvalidArgument);
    }
    // A step may reserve up to `max_messages_per_step` loans at once.
    let holds_enough_loans = endpoint.loaned_samples >= hypha_cycle::widen(max_messages_per_step);
    if !holds_enough_loans {
        return Err(Error::ResourceLimit);
    }
    if endpoint.cycle_owned.swap(true, Ordering::AcqRel) {
        return Err(Error::InvalidState);
    }
    let added = registration.runtime.add_output(endpoint.max_payload_bytes, max_messages_per_step);
    // COVERAGE: `add_output` refuses only a count of zero, which `max_messages_per_step`
    // above excluded, or a 2^32nd output, which memory cannot hold; the closure frees the
    // publisher for another cycle and returns the status.
    let index = added.map_err(|status| {
        endpoint.cycle_owned.store(false, Ordering::Release);
        Error::from(status)
    })?;
    Ok(OutputSlot { registration, index })
}

/// Adds the queued input `binding_index` to the triggers of the uncommitted, period-less
/// cycle `cycle` of `set`: the cycle runs one step per sample of any trigger. A repeat
/// adds nothing.
///
/// # Errors
/// `InvalidArgument` for a cycle `set` does not hold, an unknown, latest or unwired
/// binding, or one whose history another trigger reads; `ResourceLimit` past the most
/// triggers a cycle has; `InvalidState` for a committed cycle.
pub fn cycle_set_trigger(
    set: &HyphaWaitSet,
    cycle: CycleId,
    binding_index: u32,
) -> Result<(), Error> {
    let cycle = set.cycle(cycle)?;
    let mut registration = cycle.configurable()?;
    let index = hypha_cycle::widen(binding_index);
    registration.runtime.set_trigger(index).map_err(Error::from)
}

/// A cycle's bell, which the application's own thread rings to run a step of the cycle.
/// Opaque to callers.
///
/// The caller owns the handle and frees it with `hypha_bell_destroy`, also after the
/// destruction of the node or the cycle: a ring is then refused with `Disconnected`. A ring is
/// safe from any thread. Clones share one bell.
#[derive(Debug, Clone)]
pub struct HyphaBell {
    bell: crate::backend::Bell,
}

impl HyphaBell {
    /// Ring the bell: the cycle runs one step at its next turn, a bell step. Rings before
    /// that step merge into one. It never blocks.
    ///
    /// # Errors
    /// `Disconnected` after the cycle or its `WaitSet` is gone, or when the wake-up cannot
    /// be sent.
    pub fn ring(&self) -> Result<(), Error> {
        self.bell.ring().map_err(|_| {
            crate::last_error::record(
                Error::Disconnected,
                "the bell cannot ring: its cycle or its node is gone",
            )
        })
    }
}

/// Adds a bell to the uncommitted, period-less cycle `cycle` of `set`, and returns it. The
/// cycle runs one step per ring, beside its trigger samples, and may have no trigger.
/// `silence_ms` is the bell's silence limit as a trigger port has one: after it without a
/// ring or another trigger a fallback step runs; zero is no limit. The bell closes with the
/// cycle.
///
/// # Errors
/// `InvalidArgument` for a cycle `set` does not hold, a rate cycle or a `silence_ms` that
/// is not 0 or 1 ms to one hour; `InvalidState` for a cycle that has a bell or is committed.
pub fn cycle_add_bell(
    set: &HyphaWaitSet,
    cycle: CycleId,
    silence_ms: u32,
) -> Result<HyphaBell, Error> {
    crate::last_error::clear();
    let cycle = set.cycle(cycle)?;
    let mut registration = cycle.configurable()?;
    let refuse = |status, reason: &str| {
        let name = cycle.name();
        crate::last_error::refuse(status, &format!("cycle '{name}' is refused a bell: {reason}"))
    };
    if cycle.period_nanos() != 0 {
        return Err(refuse(Error::InvalidArgument, "a rate and a bell exclude each other"));
    }
    if registration.bell.is_some() {
        return Err(refuse(Error::InvalidState, "it has a bell"));
    }
    let silence = hypha_cycle::port_limits::limit_nanos(i64::from(silence_ms))
        .and_then(|nanos| i64::try_from(nanos).ok())
        .ok_or_else(|| {
            refuse(Error::InvalidArgument, "its silence limit is not 0 or 1 ms to 1 h")
        })?;
    let bell = set.native_bell()?;
    registration.bell =
        Some(super::state::CycleBell { bell: bell.clone(), silence_nanos: silence });
    Ok(HyphaBell { bell })
}

/// Marks the cycle `cycle` of `set` class-based, so its `[cycle]` and input tables
/// override code defaults.
///
/// # Errors
/// `InvalidArgument` for a cycle `set` does not hold; `InvalidState` for a committed
/// cycle or a running `WaitSet`.
pub fn cycle_set_class_based(
    set: &HyphaWaitSet,
    cycle: CycleId,
    class_based: bool,
) -> Result<(), Error> {
    set.cycle(cycle)?.configurable()?.class_based = class_based;
    Ok(())
}

/// Commits the cycle `cycle` of `set`: attaches its timer, triggers or clock driver. A
/// refusal with a reason records it for `hypha_last_error`.
///
/// # Errors
/// `InvalidState` for a cycle on a CLI tool node, a second clock owner, a committed
/// cycle or a running `WaitSet`; `InvalidArgument` for a cycle `set` does not hold, a
/// refused `[cycle]` key or a rate and trigger combination; an attach error.
pub fn cycle_commit(set: &HyphaWaitSet, cycle: CycleId) -> Result<(), Error> {
    crate::last_error::clear();
    let cycle = set.cycle(cycle)?;
    let cycle: &Cycle = &cycle;
    let mut registration = cycle.configurable()?;
    let node = set.node();
    // A cycle reports its replay progress under the node name, which every
    // process of a CLI tool holds.
    if node.kind == hypha_core::port::NodeKind::CliTool {
        return Err(crate::last_error::refuse(
            Error::InvalidState,
            &format!(
                "cycle '{}' is refused: the CLI tool node '{}' runs no cycle",
                cycle.name(),
                node.name
            ),
        ));
    }
    if registration.class_based {
        check_cycle_config(node)?;
    }
    let silences = trigger_silences(cycle, &registration)?;
    let driver = registration.driver.is_some();
    check_clock_owner(node, cycle, driver)?;
    // A downstream can see a replay cycle wait for its first clock, and the cycle cuts
    // its inputs by stamp.
    if node.on_sim_time() {
        node.timeline.commit(node)?;
        for source in &registration.inputs {
            source.replayed.store(true, Ordering::Release);
        }
    }
    let step: &mut CycleStep = &mut registration;
    step.supervision.resize_with(step.inputs.len(), RefCell::default);
    // The step must not be borrowed across the attach.
    let attach = match silences {
        None if driver => Attach::Driver(registration.driver.clone().ok_or(Error::InvalidState)?),
        Some(silences) => Attach::Triggered {
            silences,
            newest: newest_triggers(step)?,
            listeners: trigger_listeners(step)?,
            bell: step.bell.as_ref().map(|held| (held.bell.clone(), held.silence_nanos)),
        },
        None => Attach::Timer,
    };
    drop(registration);
    let attached = match attach {
        Attach::Driver(setup) => {
            crate::waitset::attach_driver_cycle(set, cycle, &setup).map(|id| (id, Vec::new()))
        }
        Attach::Triggered { silences, newest, listeners, bell } => {
            crate::waitset::attach_triggered_cycle(set, cycle, silences, newest, listeners, bell)
        }
        Attach::Timer => crate::waitset::attach_cycle_timer(set, cycle).map(|id| (id, Vec::new())),
    };
    let (attachment, trigger_attachments) = attached?;
    let mut registration = cycle.step_mut()?;
    registration.attachment = attachment;
    registration.trigger_attachments = trigger_attachments;
    node.committed_cycles.fetch_add(1, Ordering::AcqRel);
    node.drives_clock.fetch_or(driver, Ordering::AcqRel);
    cycle.snapshots.committed.store(true, Ordering::Release);
    Ok(())
}

enum Attach {
    Timer,
    Triggered {
        silences: Vec<i64>,
        newest: hypha_cycle::TriggerPorts,
        listeners: Vec<Vec<crate::backend::Listener>>,
        /// The cycle's bell and its silence limit in nanoseconds.
        bell: Option<(crate::backend::Bell, i64)>,
    },
    Driver(super::DriverSetup),
}

/// The listeners of each trigger of `registration`, in port order: one per stream it
/// reads.
fn trigger_listeners(
    registration: &CycleStep,
) -> Result<Vec<Vec<crate::backend::Listener>>, Error> {
    registration
        .runtime
        .triggers()
        .iter()
        .map(|&index| {
            let source = registration.inputs.get(index);
            let subscriber = source.and_then(|source| source.subscriber.as_deref());
            subscriber.ok_or(Error::InvalidState)?.port.open_listeners().map_err(Error::from)
        })
        .collect()
}

/// Refuse a commit that would put two clocks in play: a driver in a process already on
/// simulated time or on a node with other cycles, and any cycle on a node with a driver.
fn check_clock_owner(
    node: &crate::node::HyphaNode,
    registration: &Cycle,
    driver: bool,
) -> Result<(), Error> {
    let reason = if driver && node.on_sim_time() {
        "the process already runs on simulated time"
    } else if driver && node.committed_cycles.load(Ordering::Acquire) > 0 {
        "its node already runs another cycle"
    } else if node.drives_clock.load(Ordering::Acquire) {
        "its node drives /clock and runs no other cycle"
    } else {
        return Ok(());
    };
    Err(crate::last_error::refuse(
        Error::InvalidState,
        &format!("cycle '{}' is refused: {reason}", registration.name()),
    ))
}

/// The silence limit of each trigger in nanoseconds, in port order, for a triggered
/// cycle, zero for an untimed trigger (`silence_ms = 0` or `unsupervised`), which runs no
/// fallback of its own; `None` for a rate cycle. A cycle with both a rate and a trigger,
/// or with neither a trigger nor a bell, is refused.
fn trigger_silences(cycle: &Cycle, registration: &CycleStep) -> Result<Option<Vec<i64>>, Error> {
    let name = cycle.name();
    let refuse = |reason: &str| {
        crate::last_error::refuse(
            Error::InvalidArgument,
            &format!("cycle '{name}' is refused: {reason}"),
        )
    };
    let triggers = registration.runtime.triggers();
    if triggers.is_empty() && registration.bell.is_none() {
        if cycle.period_nanos() == 0 {
            return Err(refuse("it has neither a rate nor a trigger"));
        }
        return Ok(None);
    }
    if cycle.period_nanos() != 0 {
        return Err(refuse("a rate and a trigger exclude each other"));
    }
    let silence_of = |index: usize| {
        let capture = registration.runtime.binding_capture(index);
        let silence = capture
            .and_then(hypha_cycle::BindingCapture::supervision)
            .map_or(0, |supervision| supervision.limits().silence_nanos);
        // COVERAGE: a silence limit is at most one hour (`supervise` refuses more), which fits
        // an i64; the cycle would refuse the commit and name the input if it did not.
        i64::try_from(silence).map_err(|_| {
            let topic = registration.inputs.get(index).map_or("", |source| source.topic.as_str());
            let input = match registration.port_names.get(index).filter(|port| !port.is_empty()) {
                Some(port) => format!("'{port}'"),
                None => format!("({topic})"),
            };
            refuse(&format!("its trigger input {input} has a silence limit past i64"))
        })
    };
    triggers.iter().map(|&index| silence_of(index)).collect::<Result<_, _>>().map(Some)
}

/// The trigger ports of `registration` bound newest only, by port.
fn newest_triggers(registration: &CycleStep) -> Result<hypha_cycle::TriggerPorts, Error> {
    let newest = |index: &usize| {
        registration
            .input_options
            .get(*index)
            .is_some_and(|options| options.mode == HyphaCycleInputMode::Newest)
    };
    let triggers = registration.runtime.triggers().iter().enumerate();
    let ports = triggers.filter(|(_, index)| newest(index)).map(|(port, _)| port);
    hypha_cycle::TriggerPorts::of(ports).ok_or(Error::InvalidState)
}

/// Check the `[cycle]` table of a class-based cycle. Its one key, `rate_hz`, is only
/// checked here: the SDK passes the period to `hypha_cycle_create`.
fn check_cycle_config(node: &crate::node::HyphaNode) -> Result<(), Error> {
    use hypha_core::parameters::ParamValue;

    for key in node.parameters.names() {
        let Some(suffix) = key.strip_prefix("cycle.") else {
            continue;
        };
        let Some(value) = node.parameters.value(key) else {
            // COVERAGE: `names` lists the keys of the same map `value` reads, so a name it
            // gave always has a value.
            return Err(Error::InvalidArgument);
        };
        if suffix != "rate_hz" {
            return Err(refuse_cycle_key(key, value, "is not a cycle key; the key is rate_hz"));
        }
        let positive = match value {
            ParamValue::Int(rate) => *rate > 0,
            ParamValue::Float(rate) => rate.is_finite() && *rate > 0.0,
            _ => false,
        };
        if !positive {
            return Err(refuse_cycle_key(key, value, "must be a positive number"));
        }
    }
    Ok(())
}

/// Log and record the refused `[cycle]` key `key`, and return the status.
fn refuse_cycle_key(key: &str, value: &hypha_core::parameters::ParamValue, reason: &str) -> Error {
    crate::last_error::refuse(
        Error::InvalidArgument,
        &format!("the key {key} has value {value}, which {reason}"),
    )
}

/// Gives up the cycle `cycle` of `set`: it is destroyed now, or, while the caller works on
/// one of its steps or another claim blocks the call, at the next safe point of the holder
/// of `set` (the start of a `waitset_next`, the end of a `waitset_done` or of a run).
/// Returns whether it is destroyed already. It never fails: an id the `WaitSet` does not
/// hold counts as destroyed.
pub fn cycle_release(set: &HyphaWaitSet, cycle: CycleId) -> bool {
    match cycle_destroy(set, cycle) {
        Ok(()) | Err(Error::InvalidArgument) => true,
        Err(_) => {
            set.shared.defer_cycle_destroy(cycle);
            false
        }
    }
}

/// Destroys the cycle `cycle` of `set`. The id names no cycle afterwards.
///
/// # Errors
/// `InvalidState` while the caller works on a step of the cycle; `InvalidArgument` for a cycle the `WaitSet`
/// does not hold; a detach error. During a run the cycle's work stops at the next `next`.
pub fn cycle_destroy(set: &HyphaWaitSet, cycle: CycleId) -> Result<(), Error> {
    // The caller may hold the step's loans, which the cycle owns.
    if crate::waitset::run::step_is_out(set, cycle) {
        return Err(Error::InvalidState);
    }
    // Every refusal comes before the first change, so no cycle is left without its timer.
    drop(set.cycles_mut()?);
    let (attachments, committed_driver) = {
        let held = set.cycle(cycle)?;
        let step = held.step_ref()?;
        let listeners = step.trigger_attachments.iter().copied();
        let attachments: Vec<_> = std::iter::once(step.attachment).chain(listeners).collect();
        (attachments, step.driver.is_some())
    };
    // Each detached registration leaves the record, so a refused destroy can be repeated.
    for attachment in attachments.into_iter().filter(|id| *id != 0) {
        crate::waitset::waitset_detach(set, attachment)?;
        let held = set.cycle(cycle)?;
        // COVERAGE: the step is not borrowed here: the `step_ref` above refused an open step.
        if let Ok(mut step) = held.step_mut() {
            if step.attachment == attachment {
                step.attachment = 0;
            } else {
                step.trigger_attachments.retain(|id| *id != attachment);
            }
        }
    }
    if set.cycle(cycle)?.is_committed() {
        let node = set.node();
        node.committed_cycles.fetch_sub(1, Ordering::AcqRel);
        if committed_driver {
            node.drives_clock.store(false, Ordering::Release);
        }
    }
    // The cycle leaves the list before its drop releases its context.
    let removed = {
        let mut cycles = set.cycles_mut()?;
        let index =
            cycles.iter().position(|held| held.id == cycle).ok_or(Error::InvalidArgument)?;
        cycles.remove(index)
    };
    drop(removed);
    Ok(())
}
