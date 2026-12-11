//! The C ABI wrappers of `hypha_node::fieldbus`: the fieldbus gateway's route manifest
//! and translation plans.
//!
//! The text of each info struct points into the manifest or plan that filled it, is not
//! NUL-terminated, and is valid until that handle is destroyed.

use std::os::raw::c_char;

use crate::HyphaStatus;
use hypha_node::safe::{
    HyphaFieldbusManifest, HyphaFieldbusPlan, HyphaNode, fieldbus_endpoint_param_info,
    fieldbus_execute_rx, fieldbus_execute_tx, fieldbus_field_info, fieldbus_manifest_info,
    fieldbus_manifest_load, fieldbus_plan_compile, fieldbus_plan_health, fieldbus_plan_info,
    fieldbus_route_info,
};

use crate::fieldbus_types::{
    HyphaFieldbusEndpointParamInfo, HyphaFieldbusFieldInfo, HyphaFieldbusManifestInfo,
    HyphaFieldbusPlanInfo, HyphaFieldbusRouteInfo,
};

use crate::boundary::{
    borrow_bytes, borrow_bytes_mut, borrow_str, handle_mut, handle_ref, require_disjoint,
    require_non_null, take_box, try_guard, write_out,
};

/// Read and check the route manifest at `path` (`path_len` bytes of UTF-8, no
/// terminator). `NotAvailable` when the file cannot be read, `InvalidArgument` when it is
/// not a valid manifest or an argument is null; `hypha_last_error` gives the reason.
///
/// # Safety
/// `path` is null or `path_len` readable bytes. `out` is null or writable. The caller
/// releases the manifest with `hypha_fieldbus_manifest_destroy`; plans compiled from it
/// stay valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_fieldbus_manifest_load(
    path: *const c_char,
    path_len: usize,
    out: *mut *mut HyphaFieldbusManifest,
) -> HyphaStatus {
    try_guard("hypha_fieldbus_manifest_load", || {
        require_non_null(out)?;
        // SAFETY: `path` is null or `path_len` readable bytes (`# Safety` of this function).
        let path = unsafe { borrow_str(path, path_len) }?;
        let manifest = fieldbus_manifest_load(path)?;
        // SAFETY: `out` is null or writable storage for one pointer (`# Safety`).
        unsafe { write_out(out, Box::into_raw(Box::new(manifest))) }
    })
}

/// Release a manifest. Null is allowed and does nothing. A plan compiled from it stays
/// valid.
///
/// # Safety
/// `manifest` comes from `hypha_fieldbus_manifest_load` and is not used afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_fieldbus_manifest_destroy(manifest: *mut HyphaFieldbusManifest) {
    // SAFETY: null or a handle made with `Box::into_raw`, given up here (`# Safety`).
    drop(unsafe { take_box(manifest) });
}

/// Write the manifest-wide settings to `out`. `InvalidArgument` for a null argument.
///
/// # Safety
/// `manifest` is null or a live manifest. `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_fieldbus_manifest_info(
    manifest: *const HyphaFieldbusManifest,
    out: *mut HyphaFieldbusManifestInfo,
) -> HyphaStatus {
    try_guard("hypha_fieldbus_manifest_info", || {
        // SAFETY: null or a live manifest that nothing writes during the call (`# Safety`).
        let manifest = unsafe { handle_ref(manifest) }?;
        // SAFETY: `out` is null or writable (`# Safety` of this function).
        unsafe { write_out(out, fieldbus_manifest_info(manifest).into()) }
    })
}

/// Write the settings of route `route` to `out`. `InvalidArgument` for a null argument or
/// an index past the last route.
///
/// # Safety
/// `manifest` is null or a live manifest. `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_fieldbus_route_info(
    manifest: *const HyphaFieldbusManifest,
    route: usize,
    out: *mut HyphaFieldbusRouteInfo,
) -> HyphaStatus {
    try_guard("hypha_fieldbus_route_info", || {
        // SAFETY: null or a live manifest that nothing writes during the call (`# Safety`).
        let manifest = unsafe { handle_ref(manifest) }?;
        let info = fieldbus_route_info(manifest, route)?.into();
        // SAFETY: `out` is null or writable (`# Safety` of this function).
        unsafe { write_out(out, info) }
    })
}

/// Write endpoint parameter `param` of route `route` to `out`. `InvalidArgument` for a
/// null argument or an index past the last route or parameter.
///
/// # Safety
/// `manifest` is null or a live manifest. `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_fieldbus_endpoint_param_info(
    manifest: *const HyphaFieldbusManifest,
    route: usize,
    param: usize,
    out: *mut HyphaFieldbusEndpointParamInfo,
) -> HyphaStatus {
    try_guard("hypha_fieldbus_endpoint_param_info", || {
        // SAFETY: null or a live manifest that nothing writes during the call (`# Safety`).
        let manifest = unsafe { handle_ref(manifest) }?;
        let info = fieldbus_endpoint_param_info(manifest, route, param)?.into();
        // SAFETY: `out` is null or writable (`# Safety` of this function).
        unsafe { write_out(out, info) }
    })
}

/// Write field `field` of route `route` to `out`. `InvalidArgument` for a null argument or
/// an index past the last route or field.
///
/// # Safety
/// `manifest` is null or a live manifest. `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_fieldbus_field_info(
    manifest: *const HyphaFieldbusManifest,
    route: usize,
    field: usize,
    out: *mut HyphaFieldbusFieldInfo,
) -> HyphaStatus {
    try_guard("hypha_fieldbus_field_info", || {
        // SAFETY: null or a live manifest that nothing writes during the call (`# Safety`).
        let manifest = unsafe { handle_ref(manifest) }?;
        let info = fieldbus_field_info(manifest, route, field)?.into();
        // SAFETY: `out` is null or writable (`# Safety` of this function).
        unsafe { write_out(out, info) }
    })
}

/// Compile route `route` of `manifest` on `node` against the schema of the topic's live
/// stream. `InvalidArgument` for a null argument, an index past the last route or a route
/// the schema refuses; `InvalidSchema` for a topic of two schemas; `NotAvailable` when no
/// live stream has opened the topic yet; `InvalidState` inside a `WaitSet` run.
/// `hypha_last_error` gives the reason.
///
/// # Safety
/// `node` and `manifest` are null or live handles. `out` is null or writable. The caller
/// releases the plan with `hypha_fieldbus_plan_destroy`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_fieldbus_plan_compile(
    node: *const HyphaNode,
    manifest: *const HyphaFieldbusManifest,
    route: usize,
    out: *mut *mut HyphaFieldbusPlan,
) -> HyphaStatus {
    try_guard("hypha_fieldbus_plan_compile", || {
        // SAFETY: null or a live node that nothing writes during the call (`# Safety`).
        let node = unsafe { handle_ref(node) }?;
        // SAFETY: null or a live manifest that nothing writes during the call (`# Safety`).
        let manifest = unsafe { handle_ref(manifest) }?;
        require_non_null(out)?;
        let plan = fieldbus_plan_compile(node, manifest, route)?;
        // SAFETY: `out` is null or writable storage for one pointer (`# Safety`).
        unsafe { write_out(out, Box::into_raw(Box::new(plan))) }
    })
}

/// Release a plan. Null is allowed and does nothing.
///
/// # Safety
/// `plan` comes from `hypha_fieldbus_plan_compile` and is not used afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_fieldbus_plan_destroy(plan: *mut HyphaFieldbusPlan) {
    // SAFETY: null or a handle made with `Box::into_raw`, given up here (`# Safety`).
    drop(unsafe { take_box(plan) });
}

/// Write the plan's ROS type and sizes to `out`. `InvalidArgument` for a null argument.
///
/// # Safety
/// `plan` is null or a live plan. `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_fieldbus_plan_info(
    plan: *const HyphaFieldbusPlan,
    out: *mut HyphaFieldbusPlanInfo,
) -> HyphaStatus {
    try_guard("hypha_fieldbus_plan_info", || {
        // SAFETY: null or a live plan that nothing writes during the call (`# Safety`).
        let plan = unsafe { handle_ref(plan) }?;
        // SAFETY: `out` is null or writable (`# Safety` of this function).
        unsafe { write_out(out, fieldbus_plan_info(plan).into()) }
    })
}

/// Translate the fieldbus bytes `input` (`input_len`) into one ROS 1 message in `out`
/// (`out_capacity` bytes, at least `message_len` of the plan info); `*written` receives
/// its length. `InvalidFrame` for a dataset of the wrong size or a value out of range,
/// `CorruptPayload` for a failed integrity check, `TooLarge` for a small `out`,
/// `InvalidArgument` for a null argument or for an `out` that overlaps `input`. Nothing in
/// `out` is valid after a refusal.
///
/// # Safety
/// `plan` is null or a live plan. `input` is null or `input_len` readable bytes; `out` is
/// null or `out_capacity` writable bytes. The two ranges must not overlap: the call refuses
/// an overlap before it reads. `written` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_fieldbus_execute_rx(
    plan: *const HyphaFieldbusPlan,
    input: *const u8,
    input_len: usize,
    out: *mut u8,
    out_capacity: usize,
    written: *mut usize,
) -> HyphaStatus {
    try_guard("hypha_fieldbus_execute_rx", || {
        // SAFETY: null or a live plan that nothing writes during the call (`# Safety`).
        let plan = unsafe { handle_ref(plan) }?;
        require_non_null(written)?;
        require_disjoint(input, input_len, out, out_capacity)?;
        // SAFETY: `input` is null or `input_len` readable bytes (`# Safety`).
        let input = unsafe { borrow_bytes(input, input_len) }?;
        // SAFETY: `out` is null or `out_capacity` writable bytes, disjoint from `input` by the
        // check above.
        let out = unsafe { borrow_bytes_mut(out, out_capacity) }?;
        let length = fieldbus_execute_rx(plan, input, out)?;
        // SAFETY: `written` is null or writable (`# Safety` of this function).
        unsafe { write_out(written, length) }
    })
}

/// Translate the ROS 1 message `input` (`input_len`) into the dataset `out`
/// (`out_capacity` bytes, at least `dataset_size` of the plan info); `*written` receives
/// its length. The message counts as an arrival of the route's bus input at the
/// framework clock's now (`hypha_fieldbus_plan_health`). `InvalidFrame` for a message
/// that is not one of the type or holds a value out of range, `TooLarge` for a small
/// `out`, `InvalidArgument` for a null argument or for an `out` that overlaps `input`.
///
/// # Safety
/// `plan` is null or a live plan no other thread uses during the call. `input` is null or
/// `input_len` readable bytes; `out` is null or `out_capacity` writable bytes. The two
/// ranges must not overlap: the call refuses an overlap before it reads. `written` is null
/// or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_fieldbus_execute_tx(
    plan: *mut HyphaFieldbusPlan,
    input: *const u8,
    input_len: usize,
    out: *mut u8,
    out_capacity: usize,
    written: *mut usize,
) -> HyphaStatus {
    try_guard("hypha_fieldbus_execute_tx", || {
        // SAFETY: null or a live plan that nothing else touches during the call (`# Safety`).
        let plan = unsafe { handle_mut(plan) }?;
        require_non_null(written)?;
        require_disjoint(input, input_len, out, out_capacity)?;
        // SAFETY: `input` is null or `input_len` readable bytes (`# Safety`).
        let input = unsafe { borrow_bytes(input, input_len) }?;
        // SAFETY: `out` is null or `out_capacity` writable bytes, disjoint from `input` by the
        // check above.
        let out = unsafe { borrow_bytes_mut(out, out_capacity) }?;
        let length = fieldbus_execute_tx(plan, input, out)?;
        // SAFETY: `written` is null or writable (`# Safety` of this function).
        unsafe { write_out(written, length) }
    })
}

/// Write the health of the route's bus input at the framework clock's now, as a cycle input's
/// capture reports it: the verdict to `*verdict`, and the flags `*stagnant` and `*late`.
/// The verdict is one of the `HYPHA_CYCLE_VERDICT_*` values: never arrived while no
/// message was accepted, stale when the last one is older than the manifest's
/// `silence_ms`, else usable. `*late` is 1 exactly when the verdict is stale (an input that
/// never arrived is not late). `*stagnant` is 1 when the alive field kept one value for longer
/// than `stagnation_ms`, whatever the verdict. A flag is 0 or 1. `Ok` means all three outputs
/// are written. A null argument is `InvalidArgument` and nothing is written.
///
/// # Safety
/// `plan` is null or a live plan no other thread writes during the call. `verdict` is null
/// or writable storage for one `uint32_t`, `stagnant` and `late` for one `uint8_t` each;
/// the caller owns all three, and the plan keeps no pointer to them.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_fieldbus_plan_health(
    plan: *const HyphaFieldbusPlan,
    verdict: *mut u32,
    stagnant: *mut u8,
    late: *mut u8,
) -> HyphaStatus {
    try_guard("hypha_fieldbus_plan_health", || {
        // SAFETY: null or a live plan that nothing writes during the call (`# Safety`).
        let plan = unsafe { handle_ref(plan) }?;
        require_non_null(verdict)?;
        require_non_null(stagnant)?;
        require_non_null(late)?;
        let health = fieldbus_plan_health(plan);
        // SAFETY: `verdict` is non-null and writable (`# Safety` of this function).
        unsafe { write_out(verdict, u32::from(health.verdict.code())) }?;
        // SAFETY: `stagnant` is non-null and writable (`# Safety` of this function).
        unsafe { write_out(stagnant, u8::from(health.stagnant)) }?;
        // SAFETY: `late` is non-null and writable (`# Safety` of this function).
        unsafe { write_out(late, u8::from(health.late)) }
    })
}
