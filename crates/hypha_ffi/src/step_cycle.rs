//! The C ABI of a headless step cycle (`hypha::testing::StepHarness`), thin wrappers over
//! `hypha_node::safe::HyphaStepCycle`. The default-on `testing` feature holds the harness.
//! Without it, as in a vehicle build (`--no-default-features`), each function still links
//! and refuses with `NotAvailable` before it reads an argument: one header serves both.

use std::os::raw::c_char;

use crate::HyphaStatus;
use crate::cycle::HyphaCycleBindingOptions;
use crate::endpoint_types::{HyphaInputState, INPUT_STATE_SIZE};
use hypha_node::safe::{
    HyphaConfig, HyphaStepCycle, StepInputSpec, StepOutputSpec, step_cycle_create,
};

use crate::boundary::{
    borrow_bytes, borrow_slice, borrow_str, flag, handle_mut, handle_ref, read_in, require_size,
    take_box, try_guard, write_out,
};
use crate::cycle::close_steps_of_harness;
use hypha_node::last_error::refuse;

/// Refuse every call of a library built without the step harness (the `testing` feature),
/// and say why.
pub(crate) fn harness() -> Result<(), HyphaStatus> {
    if cfg!(feature = "testing") {
        Ok(())
    } else {
        // COVERAGE: `cfg!(feature = "testing")` is fixed when the library is built, and every test build enables it, so the refusal of a library built without it never runs in a test.
        Err(hypha_node::last_error::refuse(
            HyphaStatus::NotAvailable,
            "the step harness is refused: this library is built without the testing feature",
        ))
    }
}

/// Write the index and the enabled flag of a bind to its two outputs.
///
/// # Safety
/// Each output is null or writable storage for one value.
unsafe fn write_pair(
    out_index: *mut u32,
    out_enabled: *mut u8,
    index: u32,
    enabled: u8,
) -> Result<(), HyphaStatus> {
    // SAFETY: as the caller guarantees.
    unsafe { write_out(out_index, index) }?;
    // SAFETY: as above.
    unsafe { write_out(out_enabled, enabled) }
}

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
    /// 1 when the port reads its topic from `[ports.inputs.<name>]`, else 0.
    pub from_param: u8,
    /// 1 when the port is tagged `optionalTopic`, else 0.
    pub optional_topic: u8,
    /// 1 when the port is tagged `unsupervised`, else 0.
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
    /// 1 when the output reads its topic from `[ports.outputs.<name>]`, else 0.
    pub from_param: u8,
    /// 1 when the output is tagged `optionalTopic`, else 0.
    pub optional_topic: u8,
}

/// Create a headless cycle for a step test, with no node and no bus. `config` is null or a
/// live configuration handle. `triggered` is 1 for a triggered cycle (which allows
/// `setDeadline()`) and 0 for a rate cycle; any other value is `InvalidArgument`.
///
/// `*out` (null on refusal) is owned by the caller and freed with `hypha_step_cycle_destroy`.
/// `InvalidArgument`: null `out`, or a `triggered` that is not 0 or 1.
///
/// # Safety
/// `config` is null or live for the call. `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_step_cycle_create(
    config: *const HyphaConfig,
    triggered: u8,
    out: *mut *mut HyphaStepCycle,
) -> HyphaStatus {
    try_guard("hypha_step_cycle_create", || {
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, std::ptr::null_mut()) }?;
        harness()?;
        // SAFETY: `config` is null or a live handle that nothing writes during the call (`# Safety`
        // of this function).
        let config = if config.is_null() { None } else { Some(unsafe { handle_ref(config) }?) };
        let created = Box::new(step_cycle_create(config, flag(triggered, "triggered")?));
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, Box::into_raw(created)) }
    })
}

/// Destroy `cycle` and all its fed inputs and outputs; a step it has open ends with it. Null
/// does nothing. A destroy never fails. A library built without the `testing` feature hands out
/// no handle, so a non-null `cycle` is never valid there.
///
/// # Safety
/// `cycle` is null or a live handle that no thread uses during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_step_cycle_destroy(cycle: *mut HyphaStepCycle) {
    close_steps_of_harness(cycle);
    // SAFETY: `cycle` is null or a handle this library made with `Box::into_raw`, and the
    // caller gives it up here (`# Safety` of this function).
    drop(unsafe { take_box(cycle) });
}

/// Bind an input port described by `spec` to `cycle`. `*out_index` receives its binding index;
/// `*out_enabled` receives 1 when enabled and 0 when switched off by `optionalTopic`.
///
/// `InvalidArgument`, `InvalidTopic`, or `InvalidSchema` for a malformed optional port table
/// (with reason recorded in `hypha_last_error`). `InvalidArgument` also for a flag of `spec`,
/// or its `options.optional`, that is not 0 or 1.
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
    try_guard("hypha_step_cycle_bind_input", || {
        harness()?;
        // SAFETY: both outputs are null or writable (`# Safety` of this function).
        unsafe { write_pair(out_index, out_enabled, 0, 0) }?;
        // SAFETY: `cycle` is null or a live handle that nothing else touches during the call (`#
        // Safety` of this function).
        let cycle = unsafe { handle_mut(cycle) }?;
        // SAFETY: `spec` is null or points to an initialised value (`# Safety` of this function).
        let raw = unsafe { read_in(spec) }?;
        // SAFETY: `spec` is readable with its name bytes: `port_name` points to
        // `port_name_len` bytes (`# Safety` of this function).
        let port_name = unsafe { borrow_str(raw.port_name, raw.port_name_len) }?;
        let (index, enabled) = cycle.bind_input(StepInputSpec {
            options: raw.options.try_into()?,
            port_name,
            from_param: flag(raw.from_param, "spec.from_param")?,
            optional_topic: flag(raw.optional_topic, "spec.optional_topic")?,
            unsupervised: flag(raw.unsupervised, "spec.unsupervised")?,
        })?;
        // SAFETY: as above.
        unsafe { write_pair(out_index, out_enabled, index, u8::from(enabled)) }
    })
}

/// Bind an output port described by `spec` to `cycle`. `*out_index` receives its output index;
/// `*out_enabled` receives 1 when enabled and 0 when switched off by `optionalTopic`.
/// `InvalidArgument` for a flag of `spec` that is not 0 or 1.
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
    try_guard("hypha_step_cycle_bind_output", || {
        harness()?;
        // SAFETY: both outputs are null or writable (`# Safety` of this function).
        unsafe { write_pair(out_index, out_enabled, 0, 0) }?;
        // SAFETY: `cycle` is null or a live handle that nothing else touches during the call (`#
        // Safety` of this function).
        let cycle = unsafe { handle_mut(cycle) }?;
        // SAFETY: `spec` is null or points to an initialised value (`# Safety` of this function).
        let raw = unsafe { read_in(spec) }?;
        // SAFETY: `spec` is readable with its name bytes: `port_name` points to
        // `port_name_len` bytes (`# Safety` of this function).
        let port_name = unsafe { borrow_str(raw.port_name, raw.port_name_len) }?;
        let (index, enabled) = cycle.bind_output(StepOutputSpec {
            max_messages_per_step: raw.max_messages_per_step,
            port_name,
            from_param: flag(raw.from_param, "spec.from_param")?,
            optional_topic: flag(raw.optional_topic, "spec.optional_topic")?,
        })?;
        // SAFETY: as above.
        unsafe { write_pair(out_index, out_enabled, index, u8::from(enabled)) }
    })
}

/// The payloads `output` sent in the last step of `cycle`. `InvalidArgument` for a null
/// `cycle` or an unknown `output`.
///
/// # Safety
/// `cycle` is null or a live handle that nothing writes while the result lives.
unsafe fn sent_of<'a>(
    cycle: *const HyphaStepCycle,
    output: u32,
) -> Result<&'a [Vec<u8>], HyphaStatus> {
    harness()?;
    // SAFETY: as the caller guarantees.
    let handle = unsafe { handle_ref(cycle) }?;
    handle
        .sent_outputs(output)
        .map_err(|error| refuse(HyphaStatus::from(error), "the output is unknown"))
}

/// How many encoded payloads output `output` sent in the last step, to `*out` (zero first).
/// `InvalidArgument`: a null `cycle` or `out`, or an unknown `output`.
///
/// # Safety
/// `cycle` is a live handle. `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_step_cycle_sent_count(
    cycle: *const HyphaStepCycle,
    output: u32,
    out: *mut usize,
) -> HyphaStatus {
    try_guard("hypha_step_cycle_sent_count", || {
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, 0) }?;
        // SAFETY: `cycle` is a live handle (`# Safety` of this function).
        let sent = unsafe { sent_of(cycle, output) }?;
        // SAFETY: as above.
        unsafe { write_out(out, sent.len()) }
    })
}

/// The encoded payload number `index` that output `output` sent in the last step, in send
/// order, as a `HyphaStepPayload` in `*out` (cleared first). The bytes belong to the harness
/// and stay valid until the next `hypha_step_cycle_begin` or `hypha_step_cycle_destroy`; an
/// empty payload has a null `data` and a zero `len`. `InvalidArgument`: a null `cycle` or
/// `out`, an unknown `output`, or an `index` past the count.
///
/// # Safety
/// `cycle` is a live handle. `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_step_cycle_sent_message(
    cycle: *const HyphaStepCycle,
    output: u32,
    index: usize,
    out: *mut HyphaStepPayload,
) -> HyphaStatus {
    try_guard("hypha_step_cycle_sent_message", || {
        let none = HyphaStepPayload { data: std::ptr::null(), len: 0 };
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, none) }?;
        // SAFETY: `cycle` is a live handle (`# Safety` of this function).
        let sent = unsafe { sent_of(cycle, output) }?;
        let bytes = sent
            .get(index)
            .ok_or_else(|| refuse(HyphaStatus::InvalidArgument, "the index is past the count"))?;
        let data = if bytes.is_empty() { std::ptr::null() } else { bytes.as_ptr() };
        // SAFETY: as above.
        unsafe { write_out(out, HyphaStepPayload { data, len: bytes.len() }) }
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
    try_guard("hypha_step_cycle_deadline", || {
        harness()?;
        // SAFETY: `cycle` is null or a live handle that nothing writes during the call (`# Safety`
        // of this function).
        let cycle = unsafe { handle_ref(cycle) }?;
        let (armed, nanos) = match cycle.deadline() {
            Some(at) => (1u8, at),
            None => (0u8, 0i64),
        };
        // SAFETY: `out_armed` is null or writable storage for one value (`# Safety` of this
        // function).
        unsafe { write_out(out_armed, armed) }?;
        // SAFETY: `out_nanos` is null or writable storage for one value (`# Safety` of this
        // function).
        unsafe { write_out(out_nanos, nanos) }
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
/// `InvalidArgument` for a null `payloads` with a `count`, or a `count` no slice can have.
///
/// # Safety
/// `payloads` must point to `count` valid `HyphaStepPayload` entries when `count > 0`.
unsafe fn borrow_payloads<'a>(
    payloads: *const HyphaStepPayload,
    count: usize,
) -> Result<Vec<&'a [u8]>, HyphaStatus> {
    // SAFETY: Caller guarantees `payloads` points to `count` initialized entries.
    let items = unsafe { borrow_slice(payloads, count) }?;
    let mut borrowed = Vec::with_capacity(items.len());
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
    try_guard("hypha_step_cycle_input_silence", || {
        harness()?;
        // SAFETY: `out_silence_nanos` is null or writable storage for one value (`# Safety` of this
        // function).
        unsafe { write_out(out_silence_nanos, 0) }?;
        // SAFETY: `cycle` is null or a live handle that nothing writes during the call (`# Safety`
        // of this function).
        let cycle = unsafe { handle_ref(cycle) }?;
        let nanos = cycle.input_silence_nanos(binding)?;
        // SAFETY: `out_silence_nanos` is null or writable storage for one value (`# Safety` of this
        // function).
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
    try_guard("hypha_step_cycle_deliver_input", || {
        harness()?;
        if !out_silence_nanos.is_null() {
            // SAFETY: `out_silence_nanos` is null or writable storage for one value (`# Safety` of
            // this function).
            unsafe { write_out(out_silence_nanos, 0) }?;
        }
        // SAFETY: `cycle` is null or a live handle that nothing else touches during the call (`#
        // Safety` of this function).
        let cycle = unsafe { handle_mut(cycle) }?;
        // SAFETY: `payloads` holds `count` valid payload slices (`# Safety` of this function).
        let slices = unsafe { borrow_payloads(payloads, count)? };
        let nanos = cycle.deliver_input(binding, &slices, sent_nanos)?;
        if !out_silence_nanos.is_null() {
            // SAFETY: `out_silence_nanos` is null or writable storage for one value (`# Safety` of
            // this function).
            unsafe { write_out(out_silence_nanos, nanos) }?;
        }
        Ok(())
    })
}

/// Apply one direct input state action (`HYPHA_STEP_SET_*`) to input `binding` and write the
/// resulting state of the binding to `*out_state`, as `hypha_cycle_image_binding` writes it,
/// when `out_state` is not null. The caller owns `*out_state` and sets its `size` to
/// `sizeof(HyphaInputState)`; a wrong `size` is `InvalidArgument` and the action is not
/// applied. `payloads` / `count` are read only for `HYPHA_STEP_SET_USABLE`.
///
/// # Safety
/// `cycle` is live; `payloads` holds `count` valid entries for `HYPHA_STEP_SET_USABLE`;
/// `out_state` is null or one writable `HyphaInputState` whose `size` is initialised.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_step_cycle_set_input(
    cycle: *mut HyphaStepCycle,
    binding: u32,
    action: u32,
    payloads: *const HyphaStepPayload,
    count: usize,
    out_state: *mut HyphaInputState,
) -> HyphaStatus {
    try_guard("hypha_step_cycle_set_input", || {
        harness()?;
        if !out_state.is_null() {
            // SAFETY: `out_state` is readable for its `size` (`# Safety` of this function).
            unsafe { require_size(out_state, INPUT_STATE_SIZE) }?;
        }
        // SAFETY: `cycle` is null or a live handle that nothing else touches during the call (`#
        // Safety` of this function).
        let cycle = unsafe { handle_mut(cycle) }?;
        let view = match action {
            HYPHA_STEP_SET_USABLE => {
                // SAFETY: `payloads` holds `count` valid entries for `HYPHA_STEP_SET_USABLE`
                // (`# Safety` of this function).
                let slices = unsafe { borrow_payloads(payloads, count)? };
                cycle.set_input_usable(binding, &slices)?
            }
            HYPHA_STEP_SET_STALE => cycle.set_input_stale(binding)?,
            HYPHA_STEP_SET_NEVER_ARRIVED => cycle.set_input_never_arrived(binding)?,
            HYPHA_STEP_SET_STAGNANT => cycle.set_input_stagnant(binding, true)?,
            HYPHA_STEP_SET_NOT_STAGNANT => cycle.set_input_stagnant(binding, false)?,
            _ => return Err(HyphaStatus::InvalidArgument),
        };
        if !out_state.is_null() {
            // SAFETY: `out_state` is non-null and writable (`# Safety` of this function).
            unsafe { write_out(out_state, view.into()) }?;
        }
        Ok(())
    })
}
