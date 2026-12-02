//! Input delivery, silence queries and direct state setters for `HyphaStepCycle`.

use hypha_node::HyphaCycleBindingView;
use hypha_node::safe::HyphaStepCycle;
use hypha_node::status::HyphaStatus;

use super::HyphaStepPayload;
use crate::boundary::{borrow_bytes, handle_mut, handle_ref, write_out};
use crate::status::try_guard;

/// Set an input usable with the given payloads (`StepHarness::set`).
pub const HYPHA_STEP_SET_USABLE: u32 = 0;
/// Force an input stale (`StepHarness::setStale`).
pub const HYPHA_STEP_SET_STALE: u32 = 1;
/// Reset an input to never arrived with zero counters (`StepHarness::setNeverArrived`).
pub const HYPHA_STEP_SET_NEVER_ARRIVED: u32 = 2;
/// Force an input stagnant (`StepHarness::setStagnant(port, true)`).
pub const HYPHA_STEP_SET_STAGNANT: u32 = 3;
/// Clear forced stagnation (`StepHarness::setStagnant(port, false)`).
pub const HYPHA_STEP_SET_NOT_STAGNANT: u32 = 4;

/// Borrow `count` payload slices from `payloads` (may be null when `count` is 0).
///
/// # Safety
/// `payloads` must point to `count` valid `HyphaStepPayload` entries when `count > 0`.
unsafe fn borrow_payloads<'a>(
    payloads: *const HyphaStepPayload,
    count: usize,
) -> Result<Vec<&'a [u8]>, HyphaStatus> {
    if count == 0 {
        return Ok(Vec::new());
    }
    if payloads.is_null() {
        return Err(HyphaStatus::InvalidArgument);
    }
    // SAFETY: Caller guarantees `payloads` points to `count` initialized entries.
    let items = unsafe { std::slice::from_raw_parts(payloads, count) };
    let mut borrowed = Vec::with_capacity(count);
    for item in items {
        let bytes = if item.len == 0 {
            &[][..]
        } else {
            // SAFETY: Caller guarantees `item.data` holds `item.len` readable bytes.
            unsafe { borrow_bytes(item.data, item.len)? }
        };
        borrowed.push(bytes);
    }
    Ok(borrowed)
}

/// Resolve the `silence_ms` limit of input `binding` in nanoseconds (0 for untimed).
///
/// `InvalidState` when the port reads a table and no configuration is loaded; `NotAvailable`
/// when `silence_ms` is missing; `InvalidArgument` for an unknown binding or an invalid limit.
///
/// # Safety
/// `cycle` is live; `out_silence_nanos` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_step_cycle_input_silence(
    cycle: *const HyphaStepCycle,
    binding: u32,
    out_silence_nanos: *mut i64,
) -> HyphaStatus {
    try_guard(|| {
        unsafe { write_out(out_silence_nanos, 0) }?;
        let cycle = unsafe { handle_ref(cycle) }?;
        let nanos = cycle.input_silence_nanos(binding)?;
        unsafe { write_out(out_silence_nanos, nanos) }
    })
}

/// Deliver `count` encoded `payloads` to input `binding`, sent at `sent_nanos`, judged on the
/// next step by the port's `silence_ms`. When `out_silence_nanos` is non-null it receives the
/// resolved silence limit in nanoseconds.
///
/// `InvalidState`: disabled input or missing configuration. `NotAvailable` / `InvalidArgument`:
/// missing or invalid `silence_ms`, null `cycle`, null `payloads` with `count > 0`.
///
/// # Safety
/// `cycle` is live; `payloads` holds `count` valid payload slices; `out_silence_nanos` is null
/// or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_step_cycle_deliver_input(
    cycle: *mut HyphaStepCycle,
    binding: u32,
    payloads: *const HyphaStepPayload,
    count: usize,
    sent_nanos: i64,
    out_silence_nanos: *mut i64,
) -> HyphaStatus {
    try_guard(|| {
        if !out_silence_nanos.is_null() {
            unsafe { write_out(out_silence_nanos, 0) }?;
        }
        let cycle = unsafe { handle_mut(cycle) }?;
        let slices = unsafe { borrow_payloads(payloads, count)? };
        let nanos = cycle.deliver_input(binding, &slices, sent_nanos)?;
        if !out_silence_nanos.is_null() {
            unsafe { write_out(out_silence_nanos, nanos) }?;
        }
        Ok(())
    })
}

/// Apply one direct input state action (`HYPHA_STEP_SET_*`) to input `binding` and write the
/// resulting binding view to `out_view` (when non-null). `payloads` / `count` are read only
/// for `HYPHA_STEP_SET_USABLE`.
///
/// # Safety
/// `cycle` is live; `payloads` holds `count` valid entries for `HYPHA_STEP_SET_USABLE`;
/// `out_view` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_step_cycle_set_input(
    cycle: *mut HyphaStepCycle,
    binding: u32,
    action: u32,
    payloads: *const HyphaStepPayload,
    count: usize,
    out_view: *mut HyphaCycleBindingView,
) -> HyphaStatus {
    try_guard(|| {
        let cycle = unsafe { handle_mut(cycle) }?;
        let view = match action {
            HYPHA_STEP_SET_USABLE => {
                let slices = unsafe { borrow_payloads(payloads, count)? };
                cycle.set_input_usable(binding, &slices)?
            }
            HYPHA_STEP_SET_STALE => cycle.set_input_stale(binding)?,
            HYPHA_STEP_SET_NEVER_ARRIVED => cycle.set_input_never_arrived(binding)?,
            HYPHA_STEP_SET_STAGNANT => cycle.set_input_stagnant(binding, true)?,
            HYPHA_STEP_SET_NOT_STAGNANT => cycle.set_input_stagnant(binding, false)?,
            _ => return Err(HyphaStatus::InvalidArgument),
        };
        if !out_view.is_null() {
            unsafe { write_out(out_view, view) }?;
        }
        Ok(())
    })
}
