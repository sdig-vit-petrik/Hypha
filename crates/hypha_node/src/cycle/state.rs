//! One cycle: the snapshots any thread may read, around the step state one tick borrows.

use std::cell::{Ref, RefCell, RefMut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use hypha_cycle::{CycleRuntime, StagedMessage};
use hypha_support::clock_barrier::check_clock_value;
use hypha_support::introspection::Supervision;

use super::image::{EmissionView, ImageView, OutputBuffer};
use super::source::CycleInputSource;
use super::types::{
    HyphaClockDriverOptions, HyphaCycleBindingOptions, HyphaCycleBindingView, HyphaCycleHealth,
    HyphaCycleTime,
};
use crate::introspection::{IntrospectionRow, input_mode};
use crate::publisher::HyphaPublisher;
use crate::status::Error;
use crate::waitset::{HyphaAttachmentId, HyphaWaitSet};

/// Names one cycle of a `WaitSet`: never zero, and never the id of another cycle of
/// that `WaitSet`, live or destroyed.
pub type CycleId = u64;

/// The step of a cycle and its context, owned by the cycle until its destruction. Its
/// drop releases the context, once, after no step can run again.
pub trait CycleStepHandler: Send {
    /// Run one step on the frozen `image`, at `time`, staging its messages in `emission`.
    fn step(
        &mut self,
        image: &ImageView<'_>,
        time: &HyphaCycleTime,
        emission: &mut EmissionView<'_, '_>,
    ) -> crate::status::CallbackAction;
}

/// What any thread may read of one cycle, while a step runs too. `hypha_cycle_health`
/// and `hypha_cycle_binding` read it without the `WaitSet`.
#[derive(Default)]
pub struct CycleSnapshots {
    pub(crate) name: String,
    pub(crate) period_nanos: i64,
    pub(crate) committed: AtomicBool,
    /// The health and binding views of the last finished step, written once per step.
    pub(crate) last_step: Mutex<LastStep>,
    /// The distribution of the step durations, which `~/state` reports.
    pub(crate) step_times: Mutex<hypha_cycle::StepTimes>,
}

/// What a cycle reports of its last finished step, under one lock.
#[derive(Default)]
pub(crate) struct LastStep {
    pub(crate) health: HyphaCycleHealth,
    pub(crate) bindings: Vec<HyphaCycleBindingView>,
    /// The source counters of each input, in binding order.
    pub(crate) input_counts: Vec<InputCounts>,
}

impl CycleSnapshots {
    /// Count a step of `duration_nanos` whose capture began at host monotonic `steady_nanos`.
    pub(crate) fn record_step_time(&self, duration_nanos: u64, steady_nanos: i64) {
        let steady = u64::try_from(steady_nanos).unwrap_or(0);
        crate::locked(&self.step_times).record(duration_nanos, steady);
    }
}

// Another thread reads it during a run (`hypha_cycle_health`, `hypha_cycle_binding`).
const _: () = {
    const fn shared_across_threads<T: Send + Sync>() {}
    shared_across_threads::<CycleSnapshots>();
};

/// One cycle of a `WaitSet`, which owns it and names it by [`CycleId`].
///
/// Everything a step mutates is in `step`, borrowed for the step: a call that lands
/// inside a step finds it borrowed and returns `InvalidState`. What another thread may
/// read is in `snapshots`.
pub(crate) struct Cycle {
    /// Names this cycle in its `WaitSet`'s registrations.
    pub(crate) id: CycleId,
    pub(crate) snapshots: Arc<CycleSnapshots>,
    /// The cycle row of the node introspection, removed with this cycle.
    pub(crate) introspection: IntrospectionRow,
    pub(crate) step: RefCell<CycleStep>,
}

/// The counters of one input's source that `~/state` reports.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct InputCounts {
    /// Frames its subscriber refused.
    pub(crate) rejected: u64,
    /// Samples a port could not decode.
    pub(crate) undecodable: u64,
}

/// The state one step reads and writes.
#[derive(Default)]
pub(crate) struct CycleStep {
    pub(crate) attachment: HyphaAttachmentId,
    /// The listener registrations that wake a triggered cycle, one per trigger topic that
    /// has a listener (a wildcard has none). Empty for a rate cycle.
    pub(crate) trigger_attachments: Vec<HyphaAttachmentId>,
    /// The step callback with its context. `None` only while the cycle drops.
    pub(crate) callback: Option<Box<dyn CycleStepHandler>>,
    pub(crate) runtime: hypha_cycle::CycleRuntime,
    pub(crate) inputs: Vec<Arc<CycleInputSource>>,
    pub(crate) input_options: Vec<HyphaCycleBindingOptions>,
    /// One role row per declaration, including disabled sources.
    pub(crate) input_rows: Vec<IntrospectionRow>,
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
    /// The cycle's servers (`Requests` ports) and clients (`Calls` ports).
    #[cfg(feature = "services")]
    pub(crate) services: crate::service::CycleServices,
    /// What the last step asked of its wake-up instant. The dispatcher takes it after the step.
    pub(crate) deadline_request: super::types::DeadlineRequest,
}

impl Cycle {
    pub(crate) fn name(&self) -> &str {
        &self.snapshots.name
    }

    /// The period of this cycle in nanoseconds, zero for a triggered cycle.
    pub(crate) fn period_nanos(&self) -> i64 {
        self.snapshots.period_nanos
    }

    pub(crate) fn is_committed(&self) -> bool {
        self.snapshots.committed.load(Ordering::Acquire)
    }

    /// Whether `source` was created on `set`, this cycle's `WaitSet`.
    pub(crate) fn owns_source(set: &HyphaWaitSet, source: &CycleInputSource) -> bool {
        source.created_on(set) && source.node == set.node_address()
    }

    /// The step state, for a call that may change it: `InvalidState` once committed,
    /// while `set` runs, or inside a step.
    pub(crate) fn configurable(&self, set: &HyphaWaitSet) -> Result<RefMut<'_, CycleStep>, Error> {
        if set.is_running() || self.is_committed() {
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

/// A publisher exclusively owned by one cycle output binding.
pub(crate) struct CycleOutput {
    pub(crate) publisher: Box<HyphaPublisher>,
}

impl Drop for Cycle {
    /// Releases the callback context once, before the rest of the cycle goes.
    fn drop(&mut self) {
        drop(self.step.get_mut().callback.take());
    }
}

/// The driver settings of an uncommitted cycle.
#[derive(Debug, Clone)]
pub(crate) struct DriverSetup {
    pub(crate) options: HyphaClockDriverOptions,
    pub(crate) expected: Vec<String>,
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
    let mut registration = cycle.configurable(set)?;
    let factor = options.real_time_factor;
    if let Err(reason) = check_clock_value(options.start_nanos) {
        return Err(crate::last_error::refuse(Error::InvalidArgument, &reason));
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
    let mut registration = cycle.configurable(set)?;
    if name.is_empty() {
        return Err(Error::InvalidArgument);
    }
    let setup = registration.driver.as_mut().ok_or(Error::InvalidArgument)?;
    if !setup.expected.iter().any(|known| known == name) {
        setup.expected.push(name.to_owned());
    }
    Ok(())
}

/// The health counters of the cycle of `snapshots` now.
#[must_use]
pub fn cycle_health(snapshots: &CycleSnapshots) -> HyphaCycleHealth {
    crate::locked(&snapshots.last_step).health
}

/// The view of input `binding_index` of the cycle of `snapshots` after its last step.
///
/// # Errors
/// `InvalidArgument` for an unknown binding.
pub fn cycle_binding(
    snapshots: &CycleSnapshots,
    binding_index: u32,
) -> Result<HyphaCycleBindingView, Error> {
    let index = hypha_cycle::widen(binding_index);
    let last_step = crate::locked(&snapshots.last_step);
    last_step.bindings.get(index).copied().ok_or(Error::InvalidArgument)
}

/// Copy the capture options and the current supervision of input `index` into its row.
pub(super) fn refresh_input_row(
    rows: &[IntrospectionRow],
    options: &[HyphaCycleBindingOptions],
    runtime: &CycleRuntime,
    index: usize,
) {
    let Some((row, selected)) = rows.get(index).zip(options.get(index)) else {
        return;
    };
    row.set_input_capture(input_mode(selected));
    let supervision = runtime.binding_capture(index).and_then(|capture| capture.supervision());
    let facts = supervision.map(|supervision| {
        let limits = supervision.limits();
        Supervision {
            silence_nanos: limits.silence_nanos,
            stagnation_nanos: limits.stagnation_nanos,
            ignored: supervision.ignored(),
        }
    });
    row.set_input_supervision(facts);
}
