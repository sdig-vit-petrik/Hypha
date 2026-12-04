//! The C ABI wrappers of `hypha_node::cycle::image`.

use crate::boundary::try_guard;
use crate::boundary::{handle_mut, handle_ref, require_non_null, write_out};
use hypha_node::safe::{
    EmissionView, ImageView, emission_commit, emission_lend, emission_reserve, emission_return,
    emission_send, emission_set_deadline, image_alive, image_binding, image_held,
    image_reject_sample, image_sample,
};
use hypha_node::status::HyphaStatus;
use hypha_node::{
    HyphaCycleBindingView, HyphaCycleEmission, HyphaCycleImage, HyphaCycleSampleView,
};

/// Read sample `sample_index` of binding `binding_index` from the current image: a
/// borrowed view, valid only during the callback. `InvalidArgument` for a null pointer or
/// an unknown binding; `NotAvailable` for an index past the samples of the step.
///
/// # Safety
/// `image` and `out` must be callback-live pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_image_sample(
    image: *const HyphaCycleImage,
    binding_index: u32,
    sample_index: usize,
    out: *mut HyphaCycleSampleView,
) -> HyphaStatus {
    try_guard(|| {
        // SAFETY: `image.cast::<ImageView<'_>>()` is null or a live handle that nothing writes
        // during the call (`# Safety` of this function).
        let view = unsafe { handle_ref(image.cast::<ImageView<'_>>()) }?;
        require_non_null(out)?;
        let sample = HyphaCycleSampleView::from(image_sample(view, binding_index, sample_index)?);
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, sample) }
    })
}

/// Reserve a transport loan of `len` payload bytes for one message of `output_index`. On
/// `HYPHA_STATUS_OK`, `*out` is exactly `len` writable bytes, owned by the library until
/// `hypha_cycle_emission_commit` or the end of the step. The bytes are unspecified until
/// written: the caller writes every byte of the message. A null `*out` with
/// `HYPHA_STATUS_OK` means the message was dropped: write nothing and do not commit. An
/// unknown index, a `len` above the payload limit, a message past the per-step count, an
/// allocation failure or a reserve while one is open is latched and returned. A null
/// `emission` or `out` is `InvalidArgument` and latches nothing.
/// # Safety
/// `emission` must be valid for the current callback. `out` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_emission_reserve(
    emission: *mut HyphaCycleEmission,
    output_index: u32,
    len: usize,
    out: *mut *mut u8,
) -> HyphaStatus {
    try_guard(|| {
        // SAFETY: `emission.cast::<EmissionView<'_` is null or a live handle that nothing else
        // touches during the call (`# Safety` of this function).
        let view = unsafe { handle_mut(emission.cast::<EmissionView<'_, '_>>()) }?;
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, std::ptr::null_mut()) }?;
        let payload = emission_reserve(view, output_index, len)?;
        match payload {
            // SAFETY: `out` is null or writable storage for one value (`# Safety` of this
            // function).
            Some(buffer) => unsafe { write_out(out, buffer.as_mut_ptr()) },
            None => Ok(()),
        }
    })
}

/// Seal the reservation of the last `hypha_cycle_emission_reserve` for dispatch after
/// the step. `HYPHA_STATUS_INVALID_STATE`, latched, when no reservation is open. A
/// reservation still open when the step returns fails the step.
///
/// # Safety
/// `emission` must be valid for the current callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_emission_commit(
    emission: *mut HyphaCycleEmission,
) -> HyphaStatus {
    try_guard(|| {
        // SAFETY: `emission.cast::<EmissionView<'_` is null or a live handle that nothing else
        // touches during the call (`# Safety` of this function).
        let view = unsafe { handle_mut(emission.cast::<EmissionView<'_, '_>>()) }?;
        Ok(emission_commit(view)?)
    })
}

/// Ask that the triggered cycle runs a step with no sample at framework time `at_nanos`, in
/// nanoseconds on the clock of the step's `HyphaCycleTime` (simulated time, else wall time), or with
/// `armed` zero drop the request and ignore `at_nanos`. A request replaces the earlier one;
/// the step at it clears it, a sample before it leaves it, and an instant not after the
/// current step runs on the next turn. `InvalidState` in the step of a rate cycle, nothing
/// else is latched; `InvalidArgument` for a null `emission`.
///
/// # Safety
/// `emission` must be valid for the current callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_emission_set_deadline(
    emission: *mut HyphaCycleEmission,
    at_nanos: i64,
    armed: u8,
) -> HyphaStatus {
    try_guard(|| {
        // SAFETY: `emission.cast::<EmissionView<'_` is null or a live handle that nothing else
        // touches during the call (`# Safety` of this function).
        let view = unsafe { handle_mut(emission.cast::<EmissionView<'_, '_>>()) }?;
        Ok(emission_set_deadline(view, (armed != 0).then_some(at_nanos))?)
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
/// `emission` must be valid for the current callback. `out` and `token` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_emission_lend(
    emission: *mut HyphaCycleEmission,
    output_index: u32,
    capacity: usize,
    out: *mut *mut u8,
    token: *mut u64,
) -> HyphaStatus {
    try_guard(|| {
        // SAFETY: `emission.cast::<EmissionView<'_` is null or a live handle that nothing else
        // touches during the call (`# Safety` of this function).
        let view = unsafe { handle_mut(emission.cast::<EmissionView<'_, '_>>()) }?;
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, std::ptr::null_mut()) }?;
        // SAFETY: `token` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(token, 0) }?;
        let (lent, buffer) = emission_lend(view, output_index, capacity)?;
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, buffer.as_mut_ptr()) }?;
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
/// `emission` must be valid for the current callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_emission_send(
    emission: *mut HyphaCycleEmission,
    token: u64,
    len: usize,
) -> HyphaStatus {
    try_guard(|| {
        // SAFETY: `emission.cast::<EmissionView<'_` is null or a live handle that nothing else
        // touches during the call (`# Safety` of this function).
        let view = unsafe { handle_mut(emission.cast::<EmissionView<'_, '_>>()) }?;
        Ok(emission_send(view, token, len)?)
    })
}

/// Return the loan `token` unsent: its slot goes back to the pool and it no longer counts
/// against the output's per-step count. `InvalidArgument` for a token the step does not
/// hold.
/// # Safety
/// `emission` must be valid for the current callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_emission_return(
    emission: *mut HyphaCycleEmission,
    token: u64,
) -> HyphaStatus {
    try_guard(|| {
        // SAFETY: `emission.cast::<EmissionView<'_` is null or a live handle that nothing else
        // touches during the call (`# Safety` of this function).
        let view = unsafe { handle_mut(emission.cast::<EmissionView<'_, '_>>()) }?;
        Ok(emission_return(view, token)?)
    })
}

/// Read the held sample of one image binding: the newest usable sample it captured. The
/// payload is valid only during the callback. `NotAvailable` while `has_held` is zero;
/// `InvalidArgument` for a null pointer or an unknown binding.
///
/// # Safety
/// `image` and `view` must be callback-live pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_image_held(
    image: *const HyphaCycleImage,
    binding_index: u32,
    view: *mut HyphaCycleSampleView,
) -> HyphaStatus {
    try_guard(|| {
        // SAFETY: `image.cast::<ImageView<'_>>()` is null or a live handle that nothing writes
        // during the call (`# Safety` of this function).
        let image_view = unsafe { handle_ref(image.cast::<ImageView<'_>>()) }?;
        require_non_null(view)?;
        let sample = HyphaCycleSampleView::from(&*image_held(image_view, binding_index)?);
        // SAFETY: `view` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(view, sample) }
    })
}

/// Report the alive counter of the newest sample this callback read, applied after the
/// step. Valid only during the step callback; the last value per binding counts.
/// `InvalidArgument` for a null `image` or an unknown binding.
///
/// # Safety
/// `image` must be a callback-live pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_image_alive(
    image: *const HyphaCycleImage,
    binding_index: u32,
    value: u64,
) -> HyphaStatus {
    try_guard(|| {
        // SAFETY: `image.cast::<ImageView<'_>>()` is null or a live handle that nothing writes
        // during the call (`# Safety` of this function).
        let view = unsafe { handle_ref(image.cast::<ImageView<'_>>()) }?;
        Ok(image_alive(view, binding_index, value)?)
    })
}

/// Fill `out` with the health, held sample and supervision of binding `binding_index`
/// at this step. `InvalidArgument` for a null pointer or an index past the last binding;
/// `out` is unchanged on an error.
///
/// # Safety
/// `image` and `out` must be callback-live pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_image_binding(
    image: *const HyphaCycleImage,
    binding_index: u32,
    out: *mut HyphaCycleBindingView,
) -> HyphaStatus {
    try_guard(|| {
        // SAFETY: `image.cast::<ImageView<'_>>()` is null or a live handle that nothing writes
        // during the call (`# Safety` of this function).
        let view = unsafe { handle_ref(image.cast::<ImageView<'_>>()) }?;
        require_non_null(out)?;
        let binding = image_binding(view, binding_index)?;
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, binding) }
    })
}

/// Report that the sample `sequence` of binding `binding_index` did not decode.
///
/// Valid only in the step callback, for a sample this capture selected. No binding
/// selects it again; the binding is judged again without it and `out` receives that
/// view. `InvalidArgument`: null `image` or `out`, an index past the last binding.
/// `NotAvailable`: a sequence the capture did not select. Calling it twice is harmless.
///
/// # Safety
/// `image` and `out` must be callback-live pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_image_reject_sample(
    image: *const HyphaCycleImage,
    binding_index: u32,
    sequence: u64,
    out: *mut HyphaCycleBindingView,
) -> HyphaStatus {
    try_guard(|| {
        // SAFETY: `image.cast::<ImageView<'_>>()` is null or a live handle that nothing writes
        // during the call (`# Safety` of this function).
        let view = unsafe { handle_ref(image.cast::<ImageView<'_>>()) }?;
        require_non_null(out)?;
        let binding = image_reject_sample(view, binding_index, sequence)?;
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, binding) }
    })
}
