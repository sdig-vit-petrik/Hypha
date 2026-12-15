//! The C ABI wrappers of `hypha_node::cycle`: handle access, clock driver, health and tick.

use std::mem::offset_of;
#[cfg(feature = "replay")]
use std::os::raw::c_char;
use std::sync::{Arc, Weak};

use crate::HyphaStatus;
#[cfg(feature = "replay")]
use crate::boundary::{borrow_str, read_in};
use crate::boundary::{require_size, try_guard, write_out};
use crate::endpoint_types::{HyphaInputState, INPUT_STATE_SIZE};
use crate::waitset::{ClaimedWaitSet, waitset_here};
use hypha_node::HyphaStep;
use hypha_node::last_error::{record, refuse};
use hypha_node::safe::{
    CallbackAction, CycleId, CycleSnapshots, Error, HyphaWaitSet, StepStart, WaitSetShared,
    cycle_release, cycle_state, cycle_step_close, cycle_step_open, mint_token,
};
#[cfg(feature = "replay")]
use hypha_node::safe::{cycle_expect_participant, cycle_set_clock_driver};

mod image;
mod registration;
mod types;

#[cfg(feature = "testing")]
pub(crate) use image::close_steps_of_harness;
pub(crate) use image::{OpenStep, close_step, close_steps_of, close_steps_of_cycle, open_step};

pub use image::{
    hypha_cycle_emission_commit, hypha_cycle_emission_lend, hypha_cycle_emission_reserve,
    hypha_cycle_emission_return, hypha_cycle_emission_send, hypha_cycle_emission_set_deadline,
    hypha_cycle_image_alive, hypha_cycle_image_binding, hypha_cycle_image_held,
    hypha_cycle_image_reject_sample, hypha_cycle_image_sample,
};
#[cfg(feature = "testing")]
pub use image::{hypha_step_cycle_begin, hypha_step_cycle_end};
pub use registration::{
    hypha_bell_destroy, hypha_bell_ring, hypha_cycle_add_bell, hypha_cycle_bind_input,
    hypha_cycle_bind_input_supervision, hypha_cycle_bind_output, hypha_cycle_commit,
    hypha_cycle_create, hypha_cycle_destroy, hypha_cycle_set_class_based, hypha_cycle_set_trigger,
    hypha_input_source_create, hypha_input_source_destroy,
};
pub(crate) use types::CYCLE_STATE_SIZE;
#[cfg(feature = "replay")]
pub use types::HyphaClockDriverOptions;
pub use types::{
    HyphaCycleBindingOptions, HyphaCycleHealth, HyphaCycleInputMode, HyphaCycleSampleView,
    HyphaCycleState, HyphaCycleTime, HyphaInputSupervisionRequest, HyphaInputSupervisionResult,
    HyphaSupervisionLimits,
};
#[cfg(feature = "testing")]
pub use types::{HyphaStepInputSpec, HyphaStepOutputSpec, HyphaStepPayload};

/// One cycle registration. Opaque to callers.
///
/// The caller owns the handle and frees it with `hypha_cycle_destroy`, also after the
/// destruction of the node: the cycle is gone with its `WaitSet` then, and the destroy only
/// frees the handle.
pub struct HyphaCycle {
    /// The `WaitSet` that holds the cycle. Read only while `alive` upgrades.
    waitset: *const HyphaWaitSet,
    /// Upgrades while that `WaitSet` lives.
    alive: Weak<WaitSetShared>,
    /// The cycle in that `WaitSet`.
    id: CycleId,
    /// What any thread may read of the cycle.
    snapshots: Arc<CycleSnapshots>,
}

impl HyphaCycle {
    /// The handle of cycle `id` of `set`, which the caller owns from here.
    pub(crate) fn new(set: &HyphaWaitSet, id: CycleId, snapshots: Arc<CycleSnapshots>) -> Self {
        let alive = Arc::downgrade(&set.shared);
        Self { waitset: std::ptr::from_ref(set), alive, id, snapshots }
    }
}

/// The snapshots of the cycle behind `cycle`, reached without a reference to the
/// handle (not `Sync`). Any thread may call it while the `WaitSet` runs.
/// `InvalidArgument` for null.
///
/// # Safety
/// `cycle` must be null or a live cycle handle, live for `'a`.
pub(crate) unsafe fn snapshots_of<'a>(
    cycle: *const HyphaCycle,
) -> Result<&'a CycleSnapshots, HyphaStatus> {
    if cycle.is_null() {
        return Err(HyphaStatus::InvalidArgument);
    }
    // SAFETY: non-null by the check and live by the caller; a place projection borrows
    // only this field, written only when the handle is built, and the `Arc` is `Sync`.
    let snapshots: &Arc<CycleSnapshots> = unsafe { &(*cycle).snapshots };
    Ok(snapshots)
}

/// The `WaitSet` and the id that a cycle handle names, read from the handle.
pub(crate) struct CycleTarget {
    waitset: *const HyphaWaitSet,
    alive: Weak<WaitSetShared>,
    id: CycleId,
}

impl CycleTarget {
    /// What the handle `cycle` names. `InvalidArgument` for null.
    ///
    /// # Safety
    /// `cycle` must be null or a live cycle handle.
    pub(crate) unsafe fn of(cycle: *const HyphaCycle) -> Result<Self, HyphaStatus> {
        if cycle.is_null() {
            return Err(HyphaStatus::InvalidArgument);
        }
        // SAFETY: non-null by the check and live by the caller; a place read of a field
        // written only when the handle is built.
        let waitset = unsafe { (*cycle).waitset };
        // SAFETY: as above, for the other fields.
        let alive = unsafe { (*cycle).alive.clone() };
        // SAFETY: as above.
        let id = unsafe { (*cycle).id };
        Ok(Self { waitset, alive, id })
    }

    /// Whether the `WaitSet` of the cycle still lives.
    pub(crate) fn is_alive(&self) -> bool {
        self.alive.strong_count() > 0
    }

    /// Give the cycle up: it leaves its `WaitSet` now, or, while another thread uses the
    /// `WaitSet` or the caller works on a step of the cycle, at the next safe point of the
    /// holder of the `WaitSet`. Nothing is left to do when the `WaitSet` is gone.
    ///
    /// # Safety
    /// The handle this target was read from must still be live; the caller frees it after.
    pub(crate) unsafe fn release(self) {
        let Some(shared) = self.alive.upgrade() else {
            return;
        };
        let Some(claim) = shared.try_claim() else {
            shared.defer_cycle_destroy(self.id);
            return;
        };
        // SAFETY: the `WaitSet` lives, as the upgrade just showed, and this thread holds its
        // claim, as `waitset_here` does before it forms the reference.
        let Ok(set) = (unsafe { crate::boundary::handle_ref(self.waitset) }) else {
            // COVERAGE: `waitset` is the handle of the live WaitSet that `alive` just upgraded,
            // so it is never null.
            return;
        };
        if cycle_release(set, self.id) {
            close_steps_of_cycle(set.id(), self.id);
        }
        drop(claim);
    }

    /// The `WaitSet` of the cycle, claimed for the call, and its id. `InvalidState` when the
    /// `WaitSet` is gone, or while another thread is inside a call or a run on it.
    ///
    /// # Safety
    /// The handle this target was read from must still be live for `'a`.
    pub(crate) unsafe fn waitset<'a>(self) -> Result<(ClaimedWaitSet<'a>, CycleId), HyphaStatus> {
        if !self.is_alive() {
            return Err(refuse(HyphaStatus::InvalidState, "the WaitSet of the cycle is gone"));
        }
        // SAFETY: the `WaitSet` lives, as `alive` just showed; the rest is the caller's.
        let set = unsafe { waitset_here(self.waitset) }?;
        Ok((set, self.id))
    }
}

/// Make an uncommitted rate cycle drive `/clock`; its period is the clock step. Commit
/// enables process-wide simulated time at `start_nanos`. The driver publishes
/// `/clock = start_nanos` with no step; its first step runs at `start_nanos` plus one
/// period. `options` is read for the call only. `InvalidArgument`: null pointer, a
/// start below zero or of 2^32 seconds or more (`/clock` carries seconds in 32 bits; the
/// reason is then `hypha_last_error`), a zero timeout, a factor that is negative or not finite, a cycle
/// without a rate, or a triggered cycle.
/// `InvalidState`: committed cycle.
///
/// # Safety
/// `cycle` is null or a live handle; `options` is null or readable.
#[cfg(feature = "replay")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_set_clock_driver(
    cycle: *mut HyphaCycle,
    options: *const HyphaClockDriverOptions,
) -> HyphaStatus {
    try_guard("hypha_cycle_set_clock_driver", || {
        // SAFETY: `options` is null or points to an initialised value (`# Safety` of this
        // function).
        let options = unsafe { read_in(options) }?.into();
        // SAFETY: `cycle` is null or a live cycle handle (`# Safety` of this function).
        let target = unsafe { CycleTarget::of(cycle) }?;
        // SAFETY: the handle `cycle` was read from stays live for the call (`# Safety` of this
        // function).
        let (set, cycle) = unsafe { target.waitset() }?;
        Ok(cycle_set_clock_driver(&set, cycle, options)?)
    })
}

/// Add the node `name` to the participants that must acknowledge a driver cycle's start
/// value before its first step. `name` points to `name_len` UTF-8 bytes, read for the call only.
/// `InvalidArgument`: null cycle, empty or non-UTF-8 name, a cycle without
/// `hypha_cycle_set_clock_driver`. `InvalidState`: committed cycle.
///
/// # Safety
/// `cycle` is null or a live handle; `name` is null or points to `name_len` bytes.
#[cfg(feature = "replay")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_expect_participant(
    cycle: *mut HyphaCycle,
    name: *const c_char,
    name_len: usize,
) -> HyphaStatus {
    try_guard("hypha_cycle_expect_participant", || {
        // SAFETY: `cycle` is null or a live cycle handle (`# Safety` of this function).
        let cycle = unsafe { CycleTarget::of(cycle) }?;
        // SAFETY: `name` is null or points to `name_len` readable bytes (`# Safety` of this
        // function).
        let name = unsafe { borrow_str(name, name_len) }?;
        // SAFETY: the handle `cycle` was read from stays live for the call (`# Safety` of this
        // function).
        let (set, cycle) = unsafe { cycle.waitset() }?;
        Ok(cycle_expect_participant(&set, cycle, name)?)
    })
}

/// Write the state of `cycle` as of its last finished step: its counters and the count of its
/// inputs into `*head`, and one `HyphaInputState` per input, in binding order, into `inputs`.
/// `inputs[i]` is the input the caller bound with index `i`; it carries no name (`~/state`
/// does). Before the first step the counters are zero and an input has no capture. Any thread
/// may call it, while the cycle runs too.
///
/// The caller owns `*head` and `inputs`; nothing is allocated and nothing is destroyed. The
/// caller sets `head->size` to `sizeof(HyphaCycleState)` and the `size` of each of the first
/// `head->input_count` entries of `inputs` to `sizeof(HyphaInputState)`, and nothing else.
/// The library checks every size exactly: any other value is `InvalidArgument`, and nothing
/// is written. A null `cycle` or `head`, or a null `inputs` with a `capacity` above zero, is
/// `InvalidArgument` too. `inputs` may be null with a `capacity` of 0, to ask for the count.
///
/// `Ok` fills `*head` and the first `head->input_count` entries. When `capacity` is less than
/// the count, `TooLarge` is returned, `head->input_count` holds the count, and nothing else is
/// written: call again with room for that many. Entries past the count are not touched.
///
/// # Safety
/// `cycle` is null or a live cycle handle. `head` is null or one writable
/// `HyphaCycleState` whose `size` is initialised. `inputs` is null or `capacity` writable
/// `HyphaInputState`, each with an initialised `size`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_state(
    cycle: *const HyphaCycle,
    head: *mut HyphaCycleState,
    inputs: *mut HyphaInputState,
    capacity: usize,
) -> HyphaStatus {
    try_guard("hypha_cycle_state", || {
        // SAFETY: `cycle` is null or a live cycle handle (`# Safety` of this function).
        let snapshots = unsafe { snapshots_of(cycle) }?;
        // SAFETY: `head` is null or readable for its `size` (`# Safety` of this function).
        unsafe { require_size(head, CYCLE_STATE_SIZE) }?;
        if inputs.is_null() && capacity != 0 {
            return Err(refuse(HyphaStatus::InvalidArgument, "inputs is null: capacity is not 0"));
        }
        let state = cycle_state(snapshots);
        let count = state.inputs.len();
        let input_count = u32::try_from(count).map_err(|_| HyphaStatus::ResourceLimit)?;
        if capacity < count {
            let field = head.wrapping_byte_add(offset_of!(HyphaCycleState, input_count));
            // SAFETY: `head` is non-null and writable (`# Safety` of this function), and
            // `field` is its `input_count`.
            unsafe { write_out(field.cast::<u32>(), input_count) }?;
            // The answer to a count query, which every reader asks first: recorded, not logged.
            return Err(record(
                HyphaStatus::TooLarge,
                &format!("capacity is {capacity}: the cycle has {count} inputs"),
            ));
        }
        for index in 0..count {
            // SAFETY: `index < count <= capacity` writable entries (`# Safety` of this function).
            unsafe { require_size(inputs.wrapping_add(index), INPUT_STATE_SIZE) }?;
        }
        for (index, input) in state.inputs.into_iter().enumerate() {
            // SAFETY: as in the loop above, and every entry's size passed the check.
            unsafe { write_out(inputs.wrapping_add(index), input.into()) }?;
        }
        let head_value =
            HyphaCycleState { size: CYCLE_STATE_SIZE, input_count, health: state.health.into() };
        // SAFETY: `head` is non-null and writable (`# Safety` of this function).
        unsafe { write_out(head, head_value) }
    })
}

/// Begin one host step of the committed cycle behind `cycle`, as its timer does, without a
/// `WaitSet` run, and return the token that names it for the image and emission calls. Not
/// part of the C ABI: for tests and `benches/cycle.rs`. End it with [`cycle_tick_close`].
///
/// # Errors
/// `InvalidState` for a null handle, a `WaitSet` running on another thread or one that is gone;
/// the status of a step that does not begin.
///
/// # Safety
/// `cycle` must be null or a live cycle handle.
#[doc(hidden)]
pub unsafe fn cycle_tick_open(
    cycle: *mut HyphaCycle,
    missed_periods: u64,
) -> Result<(HyphaStep, StepStart), HyphaStatus> {
    // SAFETY: null or a live handle by the caller, whose `WaitSet` is then live too.
    let target = unsafe { CycleTarget::of(cycle.cast_const()) }?;
    // SAFETY: the handle stays live for the call, as above.
    let (set, id) = unsafe { target.waitset() }?;
    let start = cycle_step_open(&set, id, missed_periods).map_err(|action| match action {
        // COVERAGE: `cycle_step_open` refuses a step with `Fail` for a cycle the set does not
        // hold; a live handle's cycle is held, and the destroy of its node ends the handle first.
        CallbackAction::Fail(error) => HyphaStatus::from(error),
        _ => HyphaStatus::InvalidState,
    })?; // COVERAGE: the error return of the call above
    let token = mint_token();
    if start.time.is_some() {
        let held = OpenStep::WaitSet {
            set: std::ptr::from_ref::<HyphaWaitSet>(&set),
            id: set.id(),
            cycle: id,
        };
        open_step(token, held);
    }
    Ok((token, start))
}

/// End the step `token` of the cycle behind `cycle` with `result` (`Ok` sends what the step
/// staged, a status returns its loans unsent) and return the status the step gives the run.
/// Not part of the C ABI: see [`cycle_tick_open`].
///
/// # Safety
/// `cycle` must be null or a live cycle handle.
#[doc(hidden)]
pub unsafe fn cycle_tick_close(
    cycle: *mut HyphaCycle,
    token: HyphaStep,
    result: HyphaStatus,
) -> HyphaStatus {
    close_step(token);
    // SAFETY: null or a live handle by the caller, whose `WaitSet` is then live too.
    let Ok(target) = (unsafe { CycleTarget::of(cycle.cast_const()) }) else {
        return HyphaStatus::InvalidArgument;
    };
    // SAFETY: the handle stays live for the call, as above.
    let Ok((set, id)) = (unsafe { target.waitset() }) else {
        return HyphaStatus::InvalidState;
    };
    let answer = match result {
        HyphaStatus::Ok => CallbackAction::Continue,
        status => CallbackAction::Fail(Error::from(status)),
    };
    match cycle_step_close(&set, id, answer) {
        CallbackAction::Fail(error) => HyphaStatus::from(error),
        _ => HyphaStatus::Ok,
    }
}
