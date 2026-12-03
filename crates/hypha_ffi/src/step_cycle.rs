//! The C ABI of a headless step cycle (`hypha::testing::StepHarness`), thin wrappers over
//! `hypha_node::safe::HyphaStepCycle`. Gated behind the default-on `testing` Cargo feature, which needs `services`: the
//! minimal build (`--no-default-features`) exports no test-only symbols.

use std::os::raw::{c_char, c_void};

use hypha_node::safe::{
    HyphaConfig, HyphaStepCycle, StepInputSpec, StepOutputSpec, step_cycle_create,
};
use hypha_node::status::{Error, HyphaStatus};
use hypha_node::{
    HyphaCycleBindingOptions, HyphaCycleBindingView, HyphaCycleEmission, HyphaCycleImage,
};

use crate::boundary::{
    borrow_bytes, borrow_str, handle_mut, handle_ref, read_in, take_box, try_guard, write_out,
};

mod services;

pub use services::{
    HYPHA_STEP_REQUEST_DEFERRED, HYPHA_STEP_REQUEST_FAILED, HYPHA_STEP_REQUEST_QUEUED,
    HYPHA_STEP_REQUEST_REFUSED, HYPHA_STEP_REQUEST_REPLIED, HyphaStepRequestState,
    HyphaStepRequestStateCallback, HyphaStepSentCallback, hypha_step_cycle_bind_service,
    hypha_step_cycle_deliver_request, hypha_step_cycle_feed_call, hypha_step_cycle_request_state,
    hypha_step_cycle_sent_calls,
};

/// One encoded payload slice passed into a headless step input.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct HyphaStepPayload {
    /// Serialized ROS 1 payload bytes; may be null only when `len` is 0.
    pub data: *const u8,
    /// Byte length of `data`.
    pub len: usize,
}

/// Declaration of one input binding of a [`HyphaStepCycle`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct HyphaStepInputSpec {
    /// Capture options (mode, max samples per step, advisory/optional health flag).
    pub options: HyphaCycleBindingOptions,
    /// Table name under `[ports.inputs.<name>]`, `port_name_len` UTF-8 bytes; empty for none.
    pub port_name: *const c_char,
    /// Byte length of `port_name`.
    pub port_name_len: usize,
    /// Nonzero when the port reads its topic from `[ports.inputs.<name>]`.
    pub from_param: u8,
    /// Nonzero when the port is tagged `optionalTopic`.
    pub optional_topic: u8,
    /// Nonzero when the port is tagged `unsupervised`.
    pub unsupervised: u8,
}

/// Declaration of one output binding of a [`HyphaStepCycle`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct HyphaStepOutputSpec {
    /// Maximum messages the output may send in one step (`perStep`).
    pub max_messages_per_step: u32,
    /// Table name under `[ports.outputs.<name>]`, `port_name_len` UTF-8 bytes; empty for none.
    pub port_name: *const c_char,
    /// Byte length of `port_name`.
    pub port_name_len: usize,
    /// Nonzero when the output reads its topic from `[ports.outputs.<name>]`.
    pub from_param: u8,
    /// Nonzero when the output is tagged `optionalTopic`.
    pub optional_topic: u8,
}

/// One step of a headless test: run it with `image`, `emission`, `at_deadline` and `context`;
/// return 1 when it succeeded, 0 when it threw or failed.
pub type HyphaStepCycleStep = Option<
    extern "C" fn(
        image: *const HyphaCycleImage,
        emission: *mut HyphaCycleEmission,
        at_deadline: u8,
        context: *mut c_void,
    ) -> u8,
>;

/// Receives one encoded output payload from the last headless step, borrowed for the callback.
pub type HyphaStepBytesCallback =
    Option<extern "C" fn(bytes: *const u8, len: usize, context: *mut c_void)>;

/// Create a headless cycle named `cycle_name` (`cycle_name_len` UTF-8 bytes) for a step test,
/// with no node and no bus. `config` is null or a live configuration handle. `triggered` is
/// nonzero for a triggered cycle (which allows `setDeadline()`).
///
/// `*out` (null on refusal) is owned by the caller and freed with `hypha_step_cycle_destroy`.
/// `InvalidArgument`: null `out`, non-UTF-8 name.
///
/// # Safety
/// `config` is null or live for the call. `cycle_name` holds `cycle_name_len` bytes.
/// `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_step_cycle_create(
    config: *const HyphaConfig,
    cycle_name: *const c_char,
    cycle_name_len: usize,
    triggered: u8,
    out: *mut *mut HyphaStepCycle,
) -> HyphaStatus {
    try_guard(|| {
        unsafe { write_out(out, std::ptr::null_mut()) }?;
        let config = if config.is_null() { None } else { Some(unsafe { handle_ref(config) }?) };
        let cycle = unsafe { borrow_str(cycle_name, cycle_name_len) }?;
        let created = Box::new(step_cycle_create(config, cycle, triggered != 0));
        unsafe { write_out(out, Box::into_raw(created)) }
    })
}

/// Destroy `cycle` and all its fed inputs, outputs and services. Null is accepted.
///
/// # Safety
/// `cycle` is null or a live handle that no thread uses during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_step_cycle_destroy(cycle: *mut HyphaStepCycle) -> HyphaStatus {
    try_guard(|| {
        drop(unsafe { take_box(cycle) });
        Ok(())
    })
}

/// Bind an input port described by `spec` to `cycle`. `*out_index` receives its binding index;
/// `*out_enabled` receives 1 when enabled and 0 when switched off by `optionalTopic`.
///
/// `InvalidArgument`, `InvalidTopic`, or `InvalidSchema` for a malformed optional port table
/// (with reason recorded in `hypha_last_error`).
///
/// # Safety
/// `cycle` is live; `spec` is readable with its name bytes; `out_index` and `out_enabled` are
/// writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_step_cycle_bind_input(
    cycle: *mut HyphaStepCycle,
    spec: *const HyphaStepInputSpec,
    out_index: *mut u32,
    out_enabled: *mut u8,
) -> HyphaStatus {
    try_guard(|| {
        unsafe {
            write_out(out_index, 0)?;
            write_out(out_enabled, 0)?;
        }
        let cycle = unsafe { handle_mut(cycle) }?;
        let raw = unsafe { read_in(spec) }?;
        let port_name = unsafe { borrow_str(raw.port_name, raw.port_name_len) }?;
        let (index, enabled) = cycle.bind_input(StepInputSpec {
            options: raw.options,
            port_name,
            from_param: raw.from_param != 0,
            optional_topic: raw.optional_topic != 0,
            unsupervised: raw.unsupervised != 0,
        })?;
        unsafe {
            write_out(out_index, index)?;
            write_out(out_enabled, u8::from(enabled))
        }
    })
}

/// Bind an output port described by `spec` to `cycle`. `*out_index` receives its output index;
/// `*out_enabled` receives 1 when enabled and 0 when switched off by `optionalTopic`.
///
/// # Safety
/// `cycle` is live; `spec` is readable with its name bytes; `out_index` and `out_enabled` are
/// writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_step_cycle_bind_output(
    cycle: *mut HyphaStepCycle,
    spec: *const HyphaStepOutputSpec,
    out_index: *mut u32,
    out_enabled: *mut u8,
) -> HyphaStatus {
    try_guard(|| {
        unsafe {
            write_out(out_index, 0)?;
            write_out(out_enabled, 0)?;
        }
        let cycle = unsafe { handle_mut(cycle) }?;
        let raw = unsafe { read_in(spec) }?;
        let port_name = unsafe { borrow_str(raw.port_name, raw.port_name_len) }?;
        let (index, enabled) = cycle.bind_output(StepOutputSpec {
            max_messages_per_step: raw.max_messages_per_step,
            port_name,
            from_param: raw.from_param != 0,
            optional_topic: raw.optional_topic != 0,
        })?;
        unsafe {
            write_out(out_index, index)?;
            write_out(out_enabled, u8::from(enabled))
        }
    })
}

/// Run one headless step at framework time `now_nanos`. `step` receives the frozen
/// `HyphaCycleImage`, mutable `HyphaCycleEmission`, `at_deadline` flag and `context`, and
/// returns 1 on success or 0 on failure.
///
/// Returns any latched emission error (such as `ResourceLimit` past `perStep`), even if `step`
/// caught it and returned 1. `InvalidArgument` for null `cycle` or null `step`.
///
/// # Safety
/// `cycle` is live; `step` is callable with `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_step_cycle_step(
    cycle: *mut HyphaStepCycle,
    now_nanos: i64,
    step: HyphaStepCycleStep,
    context: *mut c_void,
) -> HyphaStatus {
    try_guard(|| {
        let cycle = unsafe { handle_mut(cycle) }?;
        let step = step.ok_or(Error::InvalidArgument)?;
        cycle.step(now_nanos, |image, emission, at_deadline| {
            let image_ptr = std::ptr::from_ref(image).cast::<HyphaCycleImage>();
            let emission_ptr = std::ptr::from_mut(emission).cast::<HyphaCycleEmission>();
            step(image_ptr, emission_ptr, u8::from(at_deadline), context) != 0
        })?;
        Ok(())
    })
}

/// Call `on_message` for each encoded payload that output `output` sent in the last step, in
/// send order. Bytes are borrowed for the callback only.
///
/// `InvalidArgument`: null `cycle`, null `on_message`, or unknown `output`.
///
/// # Safety
/// `cycle` is live; `on_message` is callable with `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_step_cycle_sent_outputs(
    cycle: *const HyphaStepCycle,
    output: u32,
    on_message: HyphaStepBytesCallback,
    context: *mut c_void,
) -> HyphaStatus {
    try_guard(|| {
        let cycle = unsafe { handle_ref(cycle) }?;
        let on_message = on_message.ok_or(Error::InvalidArgument)?;
        for bytes in cycle.sent_outputs(output)? {
            let ptr = if bytes.is_empty() { std::ptr::null() } else { bytes.as_ptr() };
            on_message(ptr, bytes.len(), context);
        }
        Ok(())
    })
}

/// Read the armed wake-up deadline of `cycle`: `*out_armed` is 1 and `*out_nanos` holds the
/// instant when armed, else `*out_armed` is 0 and `*out_nanos` is 0.
///
/// # Safety
/// `cycle` is live; `out_armed` and `out_nanos` are writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_step_cycle_deadline(
    cycle: *const HyphaStepCycle,
    out_armed: *mut u8,
    out_nanos: *mut i64,
) -> HyphaStatus {
    try_guard(|| {
        let cycle = unsafe { handle_ref(cycle) }?;
        let (armed, nanos) = match cycle.deadline() {
            Some(at) => (1u8, at),
            None => (0u8, 0i64),
        };
        unsafe {
            write_out(out_armed, armed)?;
            write_out(out_nanos, nanos)
        }
    })
}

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
