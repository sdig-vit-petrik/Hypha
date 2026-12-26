//! The C ABI wrappers of `hypha_node::cycle::image`, the registry of the open steps they read
//! through, and the calls that open and end a step of the headless harness.
//!
//! The caller names the step it works on by its token (`HyphaStep`), never by a pointer. Each
//! call finds the step of the token on this thread and builds the views of its image and
//! emission again for the call alone: the step keeps what the views latched between calls.

use std::cell::RefCell;

use crate::HyphaStatus;
#[cfg(feature = "testing")]
use crate::boundary::handle_mut;
use crate::boundary::{flag, require_non_null, require_size, try_guard, write_out};
#[cfg(feature = "testing")]
use crate::step_cycle::HyphaStepCycle;
use crate::waitset::waitset_here;
use hypha_node::HyphaStep;
use hypha_node::last_error::refuse;
use hypha_node::safe::{
    CycleId, EmissionView, HyphaWaitSet, ImageView, WaitSetId, cycle_step_access, emission_commit,
    emission_lend, emission_reserve, emission_return, emission_send, emission_set_deadline,
    image_alive, image_binding, image_held, image_reject_sample, image_sample, token_was_minted,
};
#[cfg(feature = "testing")]
use hypha_node::safe::{Error, mint_token};

use super::types::HyphaCycleSampleView;
use crate::endpoint_types::{HyphaInputState, INPUT_STATE_SIZE};

/// Where the views of an open step come from.
#[derive(Clone, Copy)]
pub(crate) enum OpenStep {
    /// A `HYPHA_WORK_STEP` item of a `WaitSet`: the cycle holds the open step, and each call
    /// builds the views from it. `set` is the one pointer to a library object that this
    /// registry holds. Only a call on the thread that holds the item dereferences it, after it
    /// claims the `WaitSet`, and only while the step is open: the entry leaves at
    /// `hypha_waitset_done`, at the end of the run and at `hypha_cycle_destroy`. `id` is the
    /// identity of that `WaitSet`, checked against the one `set` names.
    WaitSet { set: *const HyphaWaitSet, id: WaitSetId, cycle: CycleId },
    /// A step of a headless harness, which the caller owns. It is dereferenced only by a call
    /// on the thread that began the step, and only while the step is open: the entry leaves
    /// at `hypha_step_cycle_end` and at `hypha_step_cycle_destroy`.
    #[cfg(feature = "testing")]
    Harness { cycle: *mut HyphaStepCycle },
}

thread_local! {
    /// The steps this thread works on, by token. A token that another thread holds, or that
    /// is done, is not here.
    static OPEN_STEPS: RefCell<Vec<(HyphaStep, OpenStep)>> = const { RefCell::new(Vec::new()) };
}

/// Record that this thread works on the step `token`.
pub(crate) fn open_step(token: HyphaStep, step: OpenStep) {
    OPEN_STEPS.with_borrow_mut(|open| open.push((token, step)));
}

/// The step `token` is no longer open.
pub(crate) fn close_step(token: HyphaStep) {
    OPEN_STEPS.with_borrow_mut(|open| open.retain(|(held, _)| *held != token));
}

/// The harness step `token` ends on `cycle`: it leaves the registry. `InvalidState` for a
/// token that was handed out and is not open here, `InvalidArgument` for one that never was or
/// that began on another harness.
#[cfg(feature = "testing")]
pub(crate) fn close_harness_step(
    token: HyphaStep,
    cycle: *const HyphaStepCycle,
) -> Result<(), HyphaStatus> {
    OPEN_STEPS.with_borrow_mut(|open| {
        let at = open.iter().position(|(held, _)| *held == token);
        let Some(at) = at else {
            let status = if token_was_minted(token) {
                HyphaStatus::InvalidState
            } else {
                HyphaStatus::InvalidArgument
            };
            return Err(refuse(status, "no step with this token is open on this thread"));
        };
        let ours = open
            .get(at)
            .is_some_and(|(_, step)| matches!(step, OpenStep::Harness { cycle: held } if std::ptr::eq(*held, cycle)));
        if !ours {
            return Err(refuse(HyphaStatus::InvalidArgument, "the step began on another cycle"));
        }
        open.swap_remove(at);
        Ok(())
    })
}

/// No step of the headless harness `cycle` is open: it is destroyed.
#[cfg(feature = "testing")]
pub(crate) fn close_steps_of_harness(cycle: *const HyphaStepCycle) {
    OPEN_STEPS.with_borrow_mut(|open| {
        open.retain(|(_, step)| {
            !matches!(step, OpenStep::Harness { cycle: held } if std::ptr::eq(*held, cycle))
        });
    });
}

/// No step of the `WaitSet` `id` is open on this thread: its run is over.
pub(crate) fn close_steps_of(id: WaitSetId) {
    OPEN_STEPS.with_borrow_mut(|open| {
        open.retain(|(_, step)| !matches!(step, OpenStep::WaitSet { id: held, .. } if *held == id));
    });
}

/// No step of the cycle `cycle` of the `WaitSet` `id` is open on this thread.
pub(crate) fn close_steps_of_cycle(id: WaitSetId, cycle: CycleId) {
    // COVERAGE: the closure runs once per open step of this thread, and no test destroys a
    // cycle while one is open.
    OPEN_STEPS.with_borrow_mut(|open| {
        open.retain(|(_, step)| {
            !matches!(step, OpenStep::WaitSet { id: held, cycle: of, .. } if *held == id && *of == cycle)
        });
    });
}

/// Call `body` on the image and emission of the step `token`, which this thread works on.
/// `InvalidState` for a token that was handed out and is not open on this thread (done, ended
/// with its run, or held by another thread); `InvalidArgument` for a token that never was.
pub(crate) fn with_step<R>(
    token: HyphaStep,
    body: impl FnOnce(&ImageView<'_>, &mut EmissionView<'_, '_>) -> R,
) -> Result<R, HyphaStatus> {
    let found = OPEN_STEPS
        .with_borrow(|open| open.iter().find(|(held, _)| *held == token).map(|(_, step)| *step));
    let Some(step) = found else {
        let status = if token_was_minted(token) {
            HyphaStatus::InvalidState
        } else {
            HyphaStatus::InvalidArgument
        };
        return Err(refuse(status, "no step with this token is open on this thread"));
    };
    match step {
        OpenStep::WaitSet { set, id, cycle } => {
            // SAFETY: the contract of `OpenStep::WaitSet`: this thread holds the item, and its
            // caller destroys no node under an open item.
            let claimed = unsafe { waitset_here(set) }?;
            if claimed.id() != id {
                // COVERAGE: a WaitSet keeps its id for life, and the step of a destroyed one
                // leaves the list with its run.
                return Err(refuse(HyphaStatus::InvalidState, "the WaitSet of the step is gone"));
            }
            Ok(cycle_step_access(&claimed, cycle, body)?)
        }
        #[cfg(feature = "testing")]
        OpenStep::Harness { cycle } => {
            // SAFETY: the contract of `OpenStep::Harness`: the handle is live and nothing else
            // touches it during this call.
            let cycle = unsafe { &mut *cycle };
            Ok(cycle.access(body)?)
        }
    }
}

/// Read sample `sample_index` of binding `binding_index` from the image of `step`: a
/// borrowed view, valid until the step is done. `InvalidArgument` for an unknown binding or
/// token; `InvalidState` for a token that is not open on this thread; `NotAvailable` for an
/// index past the samples of the step.
///
/// # Safety
/// `out` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_image_sample(
    step: HyphaStep,
    binding_index: u32,
    sample_index: usize,
    out: *mut HyphaCycleSampleView,
) -> HyphaStatus {
    try_guard("hypha_cycle_image_sample", || {
        require_non_null(out)?;
        let sample = with_step(step, |image, _| {
            image_sample(image, binding_index, sample_index).map(HyphaCycleSampleView::from)
        })??;
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, sample) }
    })
}

/// Reserve a transport loan of `len` payload bytes for one message of `output_index`. On
/// `HYPHA_STATUS_OK`, `*out` is exactly `len` writable bytes, owned by the library until
/// `hypha_cycle_emission_commit` or the end of the step. The bytes are unspecified until
/// written: the caller writes every byte of the message. `HYPHA_STATUS_POOL_EXHAUSTED` means
/// the message was dropped, because no loan was free (or the output holds all its loans):
/// `*out` is null, write nothing and do not commit; the step goes on and its run fails at
/// dispatch. An unknown index, a `len` above the payload limit, a message past the per-step
/// count, an allocation failure or a reserve while one is open is latched and returned. A
/// null `out` is `InvalidArgument` and latches nothing; so is a token that names no open
/// step.
/// # Safety
/// `out` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_emission_reserve(
    step: HyphaStep,
    output_index: u32,
    len: usize,
    out: *mut *mut u8,
) -> HyphaStatus {
    try_guard("hypha_cycle_emission_reserve", || {
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, std::ptr::null_mut()) }?;
        let payload = with_step(step, |_, emission| {
            emission_reserve(emission, output_index, len)
                .map(|payload| payload.map(<[u8]>::as_mut_ptr))
        })??;
        match payload {
            // SAFETY: `out` is null or writable storage for one value (`# Safety` of this
            // function).
            Some(buffer) => unsafe { write_out(out, buffer) },
            None => Err(hypha_node::last_error::record(
                HyphaStatus::PoolExhausted,
                "the output has no free loan: the message is dropped",
            )),
        }
    })
}

/// Seal the reservation of the last `hypha_cycle_emission_reserve` for dispatch after
/// the step. `HYPHA_STATUS_INVALID_STATE`, latched, when no reservation is open. A
/// reservation still open when the step is done fails the step.
///
/// # Safety
/// Always safe to call; the token is checked.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_emission_commit(step: HyphaStep) -> HyphaStatus {
    try_guard("hypha_cycle_emission_commit", || {
        Ok(with_step(step, |_, emission| emission_commit(emission))??)
    })
}

/// Ask that the triggered cycle runs a step with no sample at framework time `at_nanos`, in
/// nanoseconds on the clock of the step's `HyphaCycleTime` (simulated time, else wall time), or with
/// `armed` 0 drop the request and ignore `at_nanos`. `armed` is 0 or 1; any other value is
/// `InvalidArgument`. A request replaces the earlier one;
/// the step at it clears it, a sample before it leaves it, and an instant not after the
/// current step runs on the next turn. `InvalidState` in the step of a rate cycle, nothing
/// else is latched; `InvalidArgument` for a token that names no step.
///
/// # Safety
/// Always safe to call; the token is checked.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_emission_set_deadline(
    step: HyphaStep,
    at_nanos: i64,
    armed: u8,
) -> HyphaStatus {
    try_guard("hypha_cycle_emission_set_deadline", || {
        let armed = flag(armed, "armed")?.then_some(at_nanos);
        Ok(with_step(step, |_, emission| emission_set_deadline(emission, armed))??)
    })
}

/// Lend `capacity` payload bytes of output `output_index` for one message the step writes
/// in place, as `hypha_publisher_reserve_frame` does for a publisher. On `Ok`, `*out` points
/// to `capacity` writable bytes, zeros, never an earlier frame's, and `*token` names the loan
/// for `hypha_cycle_emission_send` or `hypha_cycle_emission_return`; the bytes are valid
/// until one of them or the end of the step, which returns the loan unsent. A step may hold
/// several loans, of any outputs, beside a reserve. The message counts against the output's
/// per-step count from here. Nothing latches: `PoolExhausted` and `LoanLimit` when no loan is
/// free (a refusal is no lost message and counts nothing), `ResourceLimit` past the count,
/// `TooLarge` past the payload limit, `InvalidArgument` for an unknown output or a null
/// pointer; `*out` is null and `*token` zero on any of them. The latched error of the step
/// is returned as such.
/// # Safety
/// `out` and `token` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_emission_lend(
    step: HyphaStep,
    output_index: u32,
    capacity: usize,
    out: *mut *mut u8,
    token: *mut u64,
) -> HyphaStatus {
    try_guard("hypha_cycle_emission_lend", || {
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, std::ptr::null_mut()) }?;
        // SAFETY: `token` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(token, 0) }?;
        let (lent, buffer) = with_step(step, |_, emission| {
            emission_lend(emission, output_index, capacity)
                .map(|(lent, buffer)| (lent, buffer.as_mut_ptr()))
        })??;
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, buffer) }?;
        // SAFETY: `token` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(token, lent) }
    })
}

/// Stage the loan `token` for dispatch after the step with its first `len` bytes: the
/// message is sent shrunk to them, in the order of the step's sends and commits, after a
/// successful step. The loan is consumed either way. `InvalidArgument`, nothing staged, for
/// a token the step does not hold (sent, returned, or of another step) or a `len` past the
/// loan; the latched error of the step as such.
/// # Safety
/// Always safe to call; the step is checked.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_emission_send(
    step: HyphaStep,
    token: u64,
    len: usize,
) -> HyphaStatus {
    try_guard("hypha_cycle_emission_send", || {
        Ok(with_step(step, |_, emission| emission_send(emission, token, len))??)
    })
}

/// Return the loan `token` unsent: its slot goes back to the pool and it no longer counts
/// against the output's per-step count. `InvalidArgument` for a token the step does not
/// hold.
/// # Safety
/// Always safe to call; the step is checked.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_emission_return(step: HyphaStep, token: u64) -> HyphaStatus {
    try_guard("hypha_cycle_emission_return", || {
        Ok(with_step(step, |_, emission| emission_return(emission, token))??)
    })
}

/// Read the held sample of one image binding: the newest usable sample it captured. The
/// payload is valid until the step is done. `NotAvailable` while `has_held` is zero;
/// `InvalidArgument` for a null pointer, an unknown binding or a token that names no step.
///
/// # Safety
/// `view` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_image_held(
    step: HyphaStep,
    binding_index: u32,
    view: *mut HyphaCycleSampleView,
) -> HyphaStatus {
    try_guard("hypha_cycle_image_held", || {
        require_non_null(view)?;
        let sample = with_step(step, |image, _| {
            image_held(image, binding_index).map(|held| HyphaCycleSampleView::from(&*held))
        })??;
        // SAFETY: `view` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(view, sample) }
    })
}

/// Report the alive counter of the newest sample this step read, applied after the step; the
/// last value per binding counts. `InvalidArgument` for an unknown binding or a token that
/// names no step.
///
/// # Safety
/// Always safe to call; the step is checked.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_image_alive(
    step: HyphaStep,
    binding_index: u32,
    value: u64,
) -> HyphaStatus {
    try_guard("hypha_cycle_image_alive", || {
        Ok(with_step(step, |image, _| image_alive(image, binding_index, value))??)
    })
}

/// Fill `*out` with the state of binding `binding_index` at this step: its capture (verdict,
/// flags, age, held sample, sample count), its loss and age rejections, and the counters of
/// its subscriber as of this call. `has_capture` is always 1. The caller owns `*out`, which
/// holds no pointer and needs no destroy; it sets `out->size` to `sizeof(HyphaInputState)`
/// and nothing else.
///
/// `InvalidArgument`, with `*out` unchanged: a null `out`, a `size` that is not the library's
/// exactly, an index past the last binding, a token that names no step.
///
/// # Safety
/// `out` is null or one writable `HyphaInputState` whose `size` is initialised.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_image_binding(
    step: HyphaStep,
    binding_index: u32,
    out: *mut HyphaInputState,
) -> HyphaStatus {
    try_guard("hypha_cycle_image_binding", || {
        // SAFETY: `out` is null or readable for its `size` (`# Safety` of this function).
        unsafe { require_size(out, INPUT_STATE_SIZE) }?;
        let binding = with_step(step, |image, _| image_binding(image, binding_index))??;
        // SAFETY: `out` is non-null and writable (`# Safety` of this function).
        unsafe { write_out(out, binding.into()) }
    })
}

/// Report that the sample `sequence` of binding `binding_index` did not decode.
///
/// For a sample this capture selected. No binding selects it again; the binding is judged
/// again without it and `*out` receives its state, as `hypha_cycle_image_binding` writes it.
/// The caller sets `out->size` to `sizeof(HyphaInputState)` and nothing else. `InvalidArgument`:
/// null `out`, a wrong `size`, an index past the last binding, a token that names no step.
/// `NotAvailable`: a sequence the capture did not select. Calling it twice is harmless.
///
/// # Safety
/// `out` is null or one writable `HyphaInputState` whose `size` is initialised.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_image_reject_sample(
    step: HyphaStep,
    binding_index: u32,
    sequence: u64,
    out: *mut HyphaInputState,
) -> HyphaStatus {
    try_guard("hypha_cycle_image_reject_sample", || {
        // SAFETY: `out` is null or readable for its `size` (`# Safety` of this function).
        unsafe { require_size(out, INPUT_STATE_SIZE) }?;
        let binding =
            with_step(step, |image, _| image_reject_sample(image, binding_index, sequence))??;
        // SAFETY: `out` is non-null and writable (`# Safety` of this function).
        unsafe { write_out(out, binding.into()) }
    })
}

/// Begin one headless step at framework time `now_nanos`: capture the inputs and open the
/// step. `*out_step` receives the token that names the step in the image and emission calls
/// until `hypha_step_cycle_end`, and `*out_at_deadline` is 1 when the step runs at the
/// deadline it asked for, else 0. Both are zero first, and stay zero on a refusal.
///
/// `InvalidArgument`: a null `cycle`, `out_step` or `out_at_deadline`, or a `now_nanos` before
/// the epoch (nothing is open). `InvalidState`: a step is open already.
///
/// # Safety
/// `cycle` is a live handle that no other thread uses. `out_step` and `out_at_deadline` are
/// null or writable.
#[cfg(feature = "testing")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_step_cycle_begin(
    cycle: *mut HyphaStepCycle,
    now_nanos: i64,
    out_step: *mut HyphaStep,
    out_at_deadline: *mut u8,
) -> HyphaStatus {
    try_guard("hypha_step_cycle_begin", || {
        // SAFETY: the outputs are null or writable storage for one value (`# Safety` above).
        unsafe { write_out(out_step, 0) }.map_err(|s| refuse(s, "the step output is null"))?;
        // SAFETY: as above.
        unsafe { write_out(out_at_deadline, 0) }
            .map_err(|s| refuse(s, "the deadline output is null"))?;
        // SAFETY: `cycle` is null or a live handle that nothing else touches during the call (`#
        // Safety` of this function).
        let handle = unsafe { handle_mut(cycle) }?;
        let at_deadline = handle
            .begin(now_nanos)
            .map_err(|error| refuse(HyphaStatus::from(error), "the harness refused the step"))?;
        let token = mint_token();
        open_step(token, OpenStep::Harness { cycle });
        // SAFETY: as above.
        unsafe { write_out(out_step, token) }?;
        // SAFETY: as above.
        unsafe { write_out(out_at_deadline, u8::from(at_deadline)) }
    })
}

/// End the step `step` that `hypha_step_cycle_begin` opened, which the caller worked on.
///
/// `status` is a `HyphaStatus` value, what the caller's step came to. `HYPHA_STATUS_OK` keeps
/// what the step sent on the outputs that are enabled; any other status sends nothing, as a
/// failed step of a run does. Returns any latched emission error (such as `ResourceLimit`
/// past `perStep`), even if the caller caught it, and else `status` when it is not `Ok`. A
/// `status` that is no status value ends the step too, sends nothing, and the call returns
/// `InvalidArgument`.
///
/// `InvalidArgument`: a null `cycle`, a `step` that never was handed out or began on another
/// cycle. `InvalidState`: a `step` that is already ended or began on another thread.
///
/// # Safety
/// `cycle` is a live handle that no other thread uses.
#[cfg(feature = "testing")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_step_cycle_end(
    cycle: *mut HyphaStepCycle,
    step: HyphaStep,
    status: i32,
) -> HyphaStatus {
    try_guard("hypha_step_cycle_end", || {
        // SAFETY: `cycle` is null or a live handle that nothing else touches during the call (`#
        // Safety` of this function).
        let handle = unsafe { handle_mut(cycle) }?;
        close_harness_step(step, cycle)?;
        let valid = HyphaStatus::is_status(status);
        let answer = match HyphaStatus::from_i32(status) {
            _ if !valid => Err(Error::InvalidArgument),
            HyphaStatus::Ok => Ok(()),
            failed => Err(Error::from(failed)),
        };
        let ended = handle.end(answer);
        if !valid {
            return Err(refuse(HyphaStatus::InvalidArgument, "the status is no status value"));
        }
        ended.map_err(|error| refuse(HyphaStatus::from(error), "the step left a failure"))
    })
}
