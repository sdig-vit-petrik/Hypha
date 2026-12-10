//! The C ABI wrappers of `hypha_node::cycle`: handle access, clock driver, health and tick.

use std::os::raw::c_char;
use std::sync::{Arc, Weak};

use crate::HyphaStatus;
use crate::boundary::{borrow_str, read_in, try_guard, write_out};
use crate::replay::{cycle_expect_participant, cycle_set_clock_driver};
use crate::waitset::{ClaimedWaitSet, waitset_here};
use hypha_node::HyphaStep;
use hypha_node::last_error::refuse;
use hypha_node::safe::{
    CallbackAction, CycleId, CycleSnapshots, Error, HyphaWaitSet, StepStart, WaitSetShared,
    cycle_binding, cycle_health, cycle_release, cycle_step_close, cycle_step_open, mint_token,
};

mod image;
mod registration;
mod types;

pub(crate) use image::{
    OpenStep, close_step, close_steps_of, close_steps_of_cycle, close_steps_of_harness, open_step,
};

pub use image::{
    hypha_cycle_emission_commit, hypha_cycle_emission_lend, hypha_cycle_emission_reserve,
    hypha_cycle_emission_return, hypha_cycle_emission_send, hypha_cycle_emission_set_deadline,
    hypha_cycle_image_alive, hypha_cycle_image_binding, hypha_cycle_image_held,
    hypha_cycle_image_reject_sample, hypha_cycle_image_sample, hypha_step_cycle_begin,
    hypha_step_cycle_end,
};
pub use registration::{
    hypha_cycle_bind_input, hypha_cycle_bind_input_supervision, hypha_cycle_bind_output,
    hypha_cycle_commit, hypha_cycle_create, hypha_cycle_destroy, hypha_cycle_set_class_based,
    hypha_cycle_set_trigger, hypha_input_source_create, hypha_input_source_destroy,
};
pub use types::{
    HyphaClockDriverOptions, HyphaCycleBindingHealth, HyphaCycleBindingOptions,
    HyphaCycleBindingReport, HyphaCycleBindingView, HyphaCycleHealth, HyphaCycleHeldReport,
    HyphaCycleInputMode, HyphaCycleSampleView, HyphaCycleTime, HyphaInputSupervisionRequest,
    HyphaInputSupervisionResult, HyphaSupervisionLimits, HyphaSupervisionReport,
};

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

/// Read cumulative cycle health as of the last finished step. Counts wrap.
///
/// # Safety
/// `cycle` and `out` must be live pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_health(
    cycle: *const HyphaCycle,
    out: *mut HyphaCycleHealth,
) -> HyphaStatus {
    try_guard("hypha_cycle_health", || {
        // SAFETY: `cycle` is null or a live cycle handle (`# Safety` of this function).
        let snapshots = unsafe { snapshots_of(cycle) }?;
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, cycle_health(snapshots).into()) }
    })
}

/// Fill `out` with the health, held sample and supervision of binding `binding_index`
/// as of the last finished step; zero before the first step. `InvalidArgument` for a
/// null pointer or an unknown binding.
///
/// # Safety
/// `cycle` and `out` must be live pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_binding(
    cycle: *const HyphaCycle,
    binding_index: u32,
    out: *mut HyphaCycleBindingView,
) -> HyphaStatus {
    try_guard("hypha_cycle_binding", || {
        // SAFETY: `cycle` is null or a live cycle handle (`# Safety` of this function).
        let snapshots = unsafe { snapshots_of(cycle) }?;
        let snapshot = cycle_binding(snapshots, binding_index)?;
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, snapshot.into()) }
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
        CallbackAction::Fail(error) => HyphaStatus::from(error),
        _ => HyphaStatus::InvalidState,
    })?;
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
