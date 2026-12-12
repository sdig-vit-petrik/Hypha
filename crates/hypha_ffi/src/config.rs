//! The C ABI wrappers of `hypha_node::config`, parameter reads, topics and constraints.

use std::os::raw::c_char;
use std::ptr;

use crate::HyphaStatus;
use crate::boundary::{
    borrow_str, guard, handle_ref, require_non_null, take_box, try_guard, write_out, write_text,
};
use hypha_core::parameter_constraints::{NumberConstraint, nonempty};
use hypha_core::parameters::ParamValue;
use hypha_node::safe::{
    HyphaConfig, HyphaNode, ParamRead, config_check_unread, config_create, config_ignore,
    config_key_hint, config_list_len, config_list_value, config_resolve_key, config_unread_keys,
    config_value, node_config, param_topic,
};

use crate::abi::{
    HYPHA_CONFIG_VALUE_BOOL, HYPHA_CONFIG_VALUE_FLOAT, HYPHA_CONFIG_VALUE_INT,
    HYPHA_CONFIG_VALUE_TEXT,
};
use crate::value_types::{HyphaConfigValue, HyphaNumberConstraint};

/// Load a parameter file without joining the bus; a zero `parameter_file_len` creates
/// an empty configuration. On success the caller owns `*out` and releases it with
/// `hypha_config_destroy`.
///
/// # Safety
/// `parameter_file` holds `parameter_file_len` bytes when that is nonzero. `out` points
/// to one writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_config_create(
    parameter_file: *const c_char,
    parameter_file_len: usize,
    out: *mut *mut HyphaConfig,
) -> HyphaStatus {
    try_guard("hypha_config_create", || {
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, ptr::null_mut()) }?;
        let parameter_file = if parameter_file_len == 0 {
            None
        } else {
            // SAFETY: `parameter_file` is null or points to `parameter_file_len` readable bytes (`#
            // Safety` of this function).
            Some(unsafe { borrow_str(parameter_file, parameter_file_len) }?)
        };
        let config = Box::new(config_create(parameter_file)?);
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, Box::into_raw(config)) }
    })
}

/// Release a configuration handle. Passing null is allowed and does nothing.
///
/// # Safety
/// `config` must come from `hypha_config_create` and must not be used afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_config_destroy(config: *mut HyphaConfig) {
    // SAFETY: `config` is null or a handle this library made with `Box::into_raw`, and the caller
    // gives it up here (`# Safety` of this function).
    drop(unsafe { take_box(config) });
}

/// Borrow the configuration of `node`. The pointer lives as long as `node` and
/// must not be passed to `hypha_config_destroy`. Returns null when `node` is null.
///
/// # Safety
/// `node` must come from `hypha_node_create`, or be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_node_config(node: *const HyphaNode) -> *const HyphaConfig {
    hypha_node::last_error::clear();
    // SAFETY: `node` is null or a live handle that nothing writes during the call (`# Safety` of
    // this function).
    unsafe { handle_ref(node) }
        .map_or(ptr::null(), |session| std::ptr::from_ref(node_config(session)))
}

/// Write the unread keys of `config` under `prefix` (all for a zero `prefix_len`),
/// joined by `'\n'`, to `out`; `node.name` and the keys `hypha_config_ignore` or the
/// file's `unused` list ignore are excluded. `TooLarge` when `out_capacity`
/// is too small; `out_len` then holds the byte length.
///
/// # Safety
/// `config` is live. `prefix` holds `prefix_len` bytes when that is nonzero. `out` is
/// null or `out_capacity` writable bytes. `out_len` points to a writable `usize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_config_unread_keys(
    config: *const HyphaConfig,
    prefix: *const c_char,
    prefix_len: usize,
    out: *mut c_char,
    out_capacity: usize,
    out_len: *mut usize,
) -> HyphaStatus {
    try_guard("hypha_config_unread_keys", || {
        // SAFETY: `config` is null or a live handle that nothing writes during the call (`# Safety`
        // of this function).
        let handle = unsafe { handle_ref(config) }?;
        let prefix_str =
            // SAFETY: `prefix` is null or points to `prefix_len` readable bytes (`# Safety` of this
            // function).
            if prefix_len == 0 { "" } else { unsafe { borrow_str(prefix, prefix_len) }? };
        let joined = config_unread_keys(handle, prefix_str);
        // SAFETY: `out` is null or `out_capacity` writable bytes, and `out_len` is null or a
        // writable `usize` (`# Safety` of this function).
        unsafe { write_text(&joined, out, out_capacity, out_len) }
    })
}

/// Check that every key of `config` was read or ignored. `Ok` when it was. `InvalidArgument`
/// when a key was not, or `config` is null; `hypha_last_error` then holds `unread parameter(s):
/// a, b`, the unread keys sorted, as `hypha_config_unread_keys` lists them (`node.name` and
/// ignored keys are not unread). That reason is recorded and not logged: the caller logs the
/// failure, as `hypha_lifecycle_end` does. Nothing is marked as read. The caller keeps
/// `config`; nothing is allocated or returned to free.
///
/// # Safety
/// `config` is live or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_config_check_unread(config: *const HyphaConfig) -> HyphaStatus {
    try_guard("hypha_config_check_unread", || {
        // SAFETY: the caller passes a live configuration or null, which is refused.
        let handle = unsafe { handle_ref(config) }?;
        config_check_unread(handle)
            .map_err(|reason| hypha_node::last_error::record(HyphaStatus::InvalidArgument, &reason))
    })
}

/// Write to `out` where `key`, which `config` does not set, is set instead: the nearest
/// scopes that set the same last name, as `found in [height_filter]` or `found at the top
/// level`. Empty text when `key` is set or no scope sets that name. Nothing is marked as
/// read. `TooLarge` when `out_capacity` is too small; `out_len` then holds the byte length.
///
/// `InvalidArgument`: a null `config` or `out_len`, a null `key`, or a `key`
/// that is not UTF-8.
///
/// # Safety
/// `config` is live. `key` holds `key_len` bytes. `out` is null or `out_capacity` writable
/// bytes. `out_len` points to a writable `usize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_config_key_hint(
    config: *const HyphaConfig,
    key: *const c_char,
    key_len: usize,
    out: *mut c_char,
    out_capacity: usize,
    out_len: *mut usize,
) -> HyphaStatus {
    try_guard("hypha_config_key_hint", || {
        // SAFETY: `config` is null or a live handle that nothing writes during the call (`# Safety`
        // of this function).
        let handle = unsafe { handle_ref(config) }?;
        // SAFETY: `key` is null or points to `key_len` readable bytes (`# Safety` of this
        // function).
        let key_str = unsafe { borrow_str(key, key_len) }?;
        let hint = config_key_hint(handle, key_str);
        // SAFETY: `out` is null or `out_capacity` writable bytes, and `out_len` is null or a
        // writable `usize` (`# Safety` of this function).
        unsafe { write_text(&hint, out, out_capacity, out_len) }
    })
}

/// Mark `key`, a key, a table or a list entry (`sensors[0].rate`), as set on purpose and
/// not read, for `reason`: it and every key under it leave `hypha_config_unread_keys`,
/// logged once at info. A key `config` does not set is accepted; a second call for the
/// same key keeps the first reason and returns `Ok`. Both texts are UTF-8, read for the
/// call only and copied; nothing is returned to free.
///
/// `InvalidArgument`: a null `config`, a zero `key_len` or `reason_len`, a null text with
/// a nonzero length, or text that is not UTF-8.
///
/// # Safety
/// `config` is live or null. `key` holds `key_len` bytes and `reason` holds `reason_len`
/// bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_config_ignore(
    config: *const HyphaConfig,
    key: *const c_char,
    key_len: usize,
    reason: *const c_char,
    reason_len: usize,
) -> HyphaStatus {
    try_guard("hypha_config_ignore", || {
        // SAFETY: the caller passes a live configuration or null, which is refused.
        let handle = unsafe { handle_ref(config) }?;
        // SAFETY: the caller passes `key_len` readable bytes at `key`.
        let key = unsafe { borrow_str(key, key_len) }?;
        // SAFETY: the caller passes `reason_len` readable bytes at `reason`.
        let reason = unsafe { borrow_str(reason, reason_len) }?;
        config_ignore(handle, key, reason)?;
        Ok(())
    })
}

/// Resolve the file name that the text parameter `key` holds against the directory of
/// the file that wrote `key`, and write it to `out`. An absolute name, or any name when
/// `config` was loaded from no file, stays as it is. Marks `key` as read.
///
/// `InvalidArgument`: a null `config` or `out_len`, or `key` names no text value or an
/// empty one. `TooLarge`: `out_capacity` is too small; `out_len` then holds the byte
/// length. `out` may be null only with `out_capacity` 0.
///
/// # Safety
/// `config` is live. `key` holds `key_len` bytes. `out` is null or `out_capacity`
/// writable bytes. `out_len` points to a writable `usize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_config_resolve_key(
    config: *const HyphaConfig,
    key: *const c_char,
    key_len: usize,
    out: *mut c_char,
    out_capacity: usize,
    out_len: *mut usize,
) -> HyphaStatus {
    try_guard("hypha_config_resolve_key", || {
        // SAFETY: `config` is null or a live handle that nothing writes during the call (`# Safety`
        // of this function).
        let handle = unsafe { handle_ref(config) }?;
        // SAFETY: `key` is null or points to `key_len` readable bytes (`# Safety` of this
        // function).
        let key = unsafe { borrow_str(key, key_len) }?;
        require_non_null(out_len)?;
        let text = config_resolve_key(handle, key)?;
        // SAFETY: `out` is null or `out_capacity` writable bytes, and `out_len` is null or a
        // writable `usize` (`# Safety` of this function).
        unsafe { write_text(&text, out, out_capacity, out_len) }
    })
}

/// Read the topic of port `name`, as written, from the parameter file of `node` into
/// `out`. `direction` is a `HYPHA_PORT_*` value. `rule` `HYPHA_PORT_TOPIC_REQUIRED`
/// refuses an unset topic with `NotAvailable` and `topic = ""` with `InvalidArgument`;
/// `HYPHA_PORT_TOPIC_OPTIONAL` gives length 0 for both. `InvalidArgument`: another
/// direction or rule, an empty name or an entry that is not a table with a text `topic`.
/// `InvalidTopic`: an invalid topic or a subscription pattern (`/*/state`). `TooLarge`: a
/// short buffer.
///
/// # Safety
/// `node` is live. `name` holds `name_len` bytes. `out` is null or `out_capacity`
/// writable bytes. `out_len` points to a writable `size_t`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_param_topic(
    node: *const HyphaNode,
    direction: u32,
    name: *const c_char,
    name_len: usize,
    rule: u32,
    out: *mut c_char,
    out_capacity: usize,
    out_len: *mut usize,
) -> HyphaStatus {
    try_guard("hypha_param_topic", || {
        // SAFETY: `node` is null or a live handle that nothing writes during the call (`# Safety`
        // of this function).
        let session = unsafe { handle_ref(node) }?;
        require_non_null(out_len)?;
        // SAFETY: `name` is null or points to `name_len` readable bytes (`# Safety` of this
        // function).
        let name_str = unsafe { borrow_str(name, name_len) }?;
        let topic = match param_topic(session, direction, name_str, rule) {
            Ok(topic) => topic,
            Err(error) => {
                // SAFETY: `out_len` is null or writable storage for one value (`# Safety` of this
                // function).
                unsafe { write_out(out_len, 0) }?;
                return Err(HyphaStatus::from(error));
            }
        };
        // SAFETY: `out` is null or `out_capacity` writable bytes, and `out_len` is null or a
        // writable `usize` (`# Safety` of this function).
        unsafe { write_text(&topic, out, out_capacity, out_len) }
    })
}

/// Read the scalar parameter `name` of `config` into `out`, unconverted.
///
/// `NotAvailable`: no scalar has that name. `InvalidArgument`: `name` is a list, a null
/// pointer, or not UTF-8; the reason in `hypha_last_error` tells which. `out` is written
/// only on `Ok`; a text value borrows `config`.
///
/// # Safety
/// `config` is live. `name` holds `name_len` bytes. `out` points to one writable
/// `HyphaConfigValue`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_config_value(
    config: *const HyphaConfig,
    name: *const c_char,
    name_len: usize,
    out: *mut HyphaConfigValue,
) -> HyphaStatus {
    try_guard("hypha_config_value", || {
        // SAFETY: `config` is null or a live handle that nothing writes during the call (`# Safety`
        // of this function).
        let handle = unsafe { handle_ref(config) }?;
        // SAFETY: `name` is null or points to `name_len` readable bytes (`# Safety` of this
        // function).
        let name = unsafe { borrow_str(name, name_len) }?;
        require_non_null(out)?;
        let value = match config_value(handle, name) {
            ParamRead::Found(value) => value,
            ParamRead::Absent => return Err(absent(name)),
            ParamRead::Malformed => return Err(malformed(name)),
        };
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, config_value_of(value)) }?;
        Ok(())
    })
}

/// Write the number of elements of the list `name` in `config` to `out_len`.
/// `NotAvailable`: no list has that name. `InvalidArgument`: a scalar, a null pointer, or a
/// non-UTF-8 `name`; the reason in `hypha_last_error` tells which. `out_len` is written only
/// on `Ok`.
///
/// # Safety
/// `config` is live. `name` holds `name_len` bytes. `out_len` points to a writable `usize`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_config_list_len(
    config: *const HyphaConfig,
    name: *const c_char,
    name_len: usize,
    out_len: *mut usize,
) -> HyphaStatus {
    try_guard("hypha_config_list_len", || {
        // SAFETY: `config` is null or a live handle that nothing writes during the call (`# Safety`
        // of this function).
        let handle = unsafe { handle_ref(config) }?;
        // SAFETY: `name` is null or points to `name_len` readable bytes (`# Safety` of this
        // function).
        let list = unsafe { borrow_str(name, name_len) }?;
        require_non_null(out_len)?;
        let len = match config_list_len(handle, list) {
            ParamRead::Found(len) => len,
            ParamRead::Absent => return Err(absent(list)),
            ParamRead::Malformed => return Err(malformed(list)),
        };
        // SAFETY: `out_len` is null or writable storage for one value (`# Safety` of this
        // function).
        unsafe { write_out(out_len, len) }?;
        Ok(())
    })
}

/// Read element `index` of the list `name` in `config`, or its `field` when the element
/// is a table (empty `field`: the element itself), into `out`. `NotAvailable`: no such list,
/// index or field. `InvalidArgument`: a table with an empty `field`, a null pointer or a
/// non-UTF-8 name; the reason in `hypha_last_error` tells which. `out` is written only on
/// `Ok`; a text value borrows `config`.
///
/// # Safety
/// `config` is live. `name` and `field` hold `name_len` and `field_len` bytes. `out`
/// points to one writable `HyphaConfigValue`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_config_list_value(
    config: *const HyphaConfig,
    name: *const c_char,
    name_len: usize,
    index: usize,
    field: *const c_char,
    field_len: usize,
    out: *mut HyphaConfigValue,
) -> HyphaStatus {
    try_guard("hypha_config_list_value", || {
        // SAFETY: `config` is null or a live handle that nothing writes during the call (`# Safety`
        // of this function).
        let handle = unsafe { handle_ref(config) }?;
        // SAFETY: `name` is null or points to `name_len` readable bytes (`# Safety` of this
        // function).
        let list = unsafe { borrow_str(name, name_len) }?;
        // SAFETY: `field` is null or points to `field_len` readable bytes (`# Safety` of this
        // function).
        let field = unsafe { borrow_str(field, field_len) }?;
        require_non_null(out)?;
        let value = match config_list_value(handle, list, index, field) {
            ParamRead::Found(value) => value,
            ParamRead::Absent => return Err(absent(list)),
            ParamRead::Malformed => return Err(malformed(list)),
        };
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, config_value_of(value)) }?;
        Ok(())
    })
}

/// Validate a numeric value against a `HyphaNumberConstraint` (any other value:
/// `InvalidArgument`). Bounds are read only for `Range`, inclusive. NaN and infinity
/// are always refused.
#[unsafe(no_mangle)]
pub extern "C" fn hypha_param_validate_number(
    value: f64,
    constraint: u32,
    minimum: f64,
    maximum: f64,
) -> HyphaStatus {
    guard("hypha_param_validate_number", || {
        let check = match constraint {
            c if c == HyphaNumberConstraint::Finite as u32 => NumberConstraint::Finite,
            c if c == HyphaNumberConstraint::Positive as u32 => NumberConstraint::Positive,
            c if c == HyphaNumberConstraint::NonNegative as u32 => NumberConstraint::NonNegative,
            c if c == HyphaNumberConstraint::Negative as u32 => NumberConstraint::Negative,
            c if c == HyphaNumberConstraint::NonPositive as u32 => NumberConstraint::NonPositive,
            c if c == HyphaNumberConstraint::Range as u32 => {
                NumberConstraint::Range { minimum, maximum }
            }
            _ => return HyphaStatus::InvalidArgument,
        };
        if check.accepts(value) { HyphaStatus::Ok } else { HyphaStatus::InvalidArgument }
    })
}

/// Require at least one byte of UTF-8 text: `InvalidArgument` for a null pointer, a
/// zero length or text that is not UTF-8, else `Ok`.
///
/// # Safety
/// `value` must point to `value_len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_param_validate_nonempty(
    value: *const c_char,
    value_len: usize,
) -> HyphaStatus {
    try_guard("hypha_param_validate_nonempty", || {
        // SAFETY: `value` is null or points to `value_len` readable bytes (`# Safety` of this
        // function).
        let value = unsafe { borrow_str(value, value_len) }?;
        if nonempty(value) { Ok(()) } else { Err(HyphaStatus::InvalidArgument) }
    })
}

fn config_value_of(value: &ParamValue) -> HyphaConfigValue {
    match value {
        ParamValue::Bool(flag) => HyphaConfigValue {
            bool_value: u8::from(*flag),
            ..HyphaConfigValue::empty(HYPHA_CONFIG_VALUE_BOOL)
        },
        ParamValue::Int(number) => HyphaConfigValue {
            int_value: *number,
            ..HyphaConfigValue::empty(HYPHA_CONFIG_VALUE_INT)
        },
        ParamValue::Float(number) => HyphaConfigValue {
            float_value: *number,
            ..HyphaConfigValue::empty(HYPHA_CONFIG_VALUE_FLOAT)
        },
        ParamValue::Text(text) => HyphaConfigValue {
            text: text.as_ptr().cast::<c_char>(),
            text_len: text.len(),
            ..HyphaConfigValue::empty(HYPHA_CONFIG_VALUE_TEXT)
        },
    }
}

/// The reason of a read of a name that nothing sets. Not logged: an optional key is read as a
/// matter of course.
fn absent(name: &str) -> HyphaStatus {
    hypha_node::last_error::record(
        HyphaStatus::NotAvailable,
        &format!("parameter '{name}' is not set"),
    )
}

/// The reason of a read of a value that has another shape than the read asked for.
fn malformed(name: &str) -> HyphaStatus {
    hypha_node::last_error::record(
        HyphaStatus::InvalidArgument,
        &format!(
            "parameter '{name}' is not a value this read returns: a list read as a scalar, a scalar as a list, or a table as a value"
        ),
    )
}
