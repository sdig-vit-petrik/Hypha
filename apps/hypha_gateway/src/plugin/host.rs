//! What a table function calls into the gateway: it writes a reason or a check, reads a
//! route and its endpoint parameters, and uses the endpoint manager. Every function
//! tolerates a null pointer: it does nothing, or answers false or `INVALID_ARGUMENT`.

use std::ffi::c_char;

use hypha_fieldbus::field::Endianness;
use hypha_fieldbus::manifest::Direction;
use hypha_fieldbus::{InputVerdict, Route};

use super::{
    HyphaGatewayText, INVALID_ARGUMENT, OK, REFUSED, STAGNANT, STALE, WAITING, bytes, status_of,
    text,
};
use crate::endpoints::{EndpointManager, PublishError, RouteCounters, RouteId};
use crate::health::{Check, Level};
use crate::params::EndpointParams;
use crate::{Cause, Refused};

/// The endpoint manager, for the duration of one table call.
#[repr(C)]
pub struct HyphaGatewayHost {
    _opaque: [u8; 0],
}

/// One route of the manifest, for the duration of one add call.
#[repr(C)]
pub struct HyphaGatewayRoute {
    _opaque: [u8; 0],
}

/// Where a table function writes the reason of its refusal.
#[repr(C)]
pub struct HyphaGatewayReason {
    _opaque: [u8; 0],
}

/// Where a bridge writes its health.
#[repr(C)]
pub struct HyphaGatewayCheck {
    _opaque: [u8; 0],
}

/// The strict reader of a route's endpoint parameters.
pub struct HyphaGatewayParams {
    reader: EndpointParams<'static>,
}

/// `route` as the interface lends it to a table function.
pub(super) const fn route_handle(route: &Route) -> *const HyphaGatewayRoute {
    std::ptr::from_ref(route).cast()
}

/// `endpoints` as the interface lends it to a table function.
pub(super) const fn host_handle(endpoints: &mut EndpointManager<'_>) -> *mut HyphaGatewayHost {
    std::ptr::from_mut(endpoints).cast()
}

/// `reason` as the interface lends it to a table function.
pub(super) const fn reason_handle(reason: &mut String) -> *mut HyphaGatewayReason {
    std::ptr::from_mut(reason).cast()
}

/// `check` as the interface lends it to a bridge.
pub(super) const fn check_handle(check: &mut Check) -> *mut HyphaGatewayCheck {
    std::ptr::from_mut(check).cast()
}

/// The route behind a handle.
///
/// # Safety
/// `route` is null or a handle of [`route_handle`] whose route lives for `'a`.
unsafe fn route_of<'a>(route: *const HyphaGatewayRoute) -> Option<&'a Route> {
    // SAFETY: a non-null handle points to a live `Route` (`# Safety`).
    unsafe { route.cast::<Route>().as_ref() }
}

/// The endpoint manager behind a handle.
///
/// # Safety
/// `host` is null or a handle of [`host_handle`], inside the table call that received it,
/// and no other reference to the manager is in use.
unsafe fn host_of<'a, 'bus>(host: *mut HyphaGatewayHost) -> Option<&'a mut EndpointManager<'bus>> {
    // SAFETY: a non-null handle points to the manager lent for this call (`# Safety`).
    unsafe { host.cast::<EndpointManager<'bus>>().as_mut() }
}

/// The reason behind a handle.
///
/// # Safety
/// `reason` is null or a handle of [`reason_handle`], inside the call that received it.
unsafe fn reason_of<'a>(reason: *mut HyphaGatewayReason) -> Option<&'a mut String> {
    // SAFETY: a non-null handle points to the `String` lent for this call (`# Safety`).
    unsafe { reason.cast::<String>().as_mut() }
}

fn id_of(id: u64) -> RouteId {
    RouteId::try_from(id).unwrap_or(RouteId::MAX)
}

/// Write a refusal to `reason` and give its status.
///
/// # Safety
/// As for [`reason_of`].
unsafe fn refuse(reason: *mut HyphaGatewayReason, refused: Refused) -> i32 {
    // SAFETY: the caller upholds the contract of `reason_of`.
    if let Some(reason) = unsafe { reason_of(reason) } {
        *reason = refused.reason;
    }
    status_of(refused.cause)
}

/// Write the reason of a refusal. A second call replaces the first.
///
/// # Safety
/// `reason` is null or the handle the calling table function received. `data` is null or
/// `size` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_gateway_reason_set(
    reason: *mut HyphaGatewayReason,
    data: *const c_char,
    size: usize,
) {
    // SAFETY: `reason` is null or the handle of this call (`# Safety`).
    if let Some(reason) = unsafe { reason_of(reason) } {
        // SAFETY: `data` is null or `size` readable bytes (`# Safety`).
        *reason = unsafe { text(data, size) };
    }
}

/// Write the reason "route `name`: text".
///
/// # Safety
/// `route` and `reason` are null or the handles the calling table function received.
/// `data` is null or `size` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_gateway_route_refuse(
    route: *const HyphaGatewayRoute,
    reason: *mut HyphaGatewayReason,
    data: *const c_char,
    size: usize,
) {
    // SAFETY: `route` is null or the handle of this call (`# Safety`).
    let Some(route) = (unsafe { route_of(route) }) else {
        return;
    };
    // SAFETY: `data` is null or `size` readable bytes (`# Safety`).
    let said = unsafe { text(data, size) };
    // SAFETY: `reason` is null or the handle of this call (`# Safety`).
    _ = unsafe { refuse(reason, Refused::of_route(route, Cause::Config, &said)) };
}

/// Write a bridge's health. A level this interface does not name reads as an error.
///
/// # Safety
/// `check` is null or the handle the calling health function received. `name` and
/// `message` are null or as many readable bytes as their sizes say.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_gateway_check_set(
    check: *mut HyphaGatewayCheck,
    level: u8,
    name: *const c_char,
    name_size: usize,
    message: *const c_char,
    message_size: usize,
) {
    // SAFETY: a non-null handle points to the `Check` lent for this call (`# Safety`).
    let Some(check) = (unsafe { check.cast::<Check>().as_mut() }) else {
        return;
    };
    check.level = match level {
        0 => Level::Ok,
        1 => Level::Warn,
        3 => Level::Stale,
        _ => Level::Error,
    };
    // SAFETY: `name` is null or `name_size` readable bytes (`# Safety`).
    check.name = unsafe { text(name, name_size) };
    // SAFETY: `message` is null or `message_size` readable bytes (`# Safety`).
    check.message = unsafe { text(message, message_size) };
}

/// The settings of a route, `HyphaGatewayRouteInfo`.
#[repr(C)]
pub struct HyphaGatewayRouteInfo {
    name: HyphaGatewayText,
    topic: HyphaGatewayText,
    kind: HyphaGatewayText,
    direction: u8,
    big_endian: bool,
    dataset_size: usize,
    min_len: usize,
    field_count: usize,
}

/// The route's settings. False for a null pointer.
///
/// # Safety
/// `route` is null or the handle the calling table function received. `info` is null or
/// points to a writable `HyphaGatewayRouteInfo`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_gateway_route_info(
    route: *const HyphaGatewayRoute,
    info: *mut HyphaGatewayRouteInfo,
) -> bool {
    // SAFETY: `route` is null or the handle of this call (`# Safety`).
    let Some(route) = (unsafe { route_of(route) }) else {
        return false;
    };
    if info.is_null() {
        return false;
    }
    let read = HyphaGatewayRouteInfo {
        name: HyphaGatewayText::of(&route.name),
        topic: HyphaGatewayText::of(&route.shm_topic),
        kind: HyphaGatewayText::of(&route.endpoint.kind),
        direction: u8::from(route.direction == Direction::Out),
        big_endian: route.endianness == Endianness::Big,
        dataset_size: route.dataset_size,
        min_len: route.min_len.unwrap_or(0),
        field_count: route.fields.len(),
    };
    // SAFETY: `info` is not null and points to a writable record (`# Safety`).
    unsafe { info.write(read) };
    true
}

/// One field of a route, `HyphaGatewayFieldInfo`.
#[repr(C)]
pub struct HyphaGatewayFieldInfo {
    msg: HyphaGatewayText,
    address: HyphaGatewayText,
    offset: usize,
    size: usize,
    bit: u32,
    bits: u32,
}

/// Field `index` of the route. False for a null pointer or an index past the last field.
///
/// # Safety
/// `route` is null or the handle the calling table function received. `field` is null or
/// points to a writable `HyphaGatewayFieldInfo`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_gateway_route_field(
    route: *const HyphaGatewayRoute,
    index: usize,
    field: *mut HyphaGatewayFieldInfo,
) -> bool {
    // SAFETY: `route` is null or the handle of this call (`# Safety`).
    let found = unsafe { route_of(route) }.and_then(|route| route.fields.get(index));
    let Some(found) = found.filter(|_| !field.is_null()) else {
        return false;
    };
    let read = HyphaGatewayFieldInfo {
        msg: HyphaGatewayText::of(&found.msg),
        address: found.address.as_deref().map_or(HyphaGatewayText::NONE, HyphaGatewayText::of),
        offset: found.codec.offset,
        size: found.codec.scalar.width(),
        bit: found.codec.bits.map_or(0, |range| range.bit),
        bits: found.codec.bits.map_or(0, |range| range.bits),
    };
    // SAFETY: `field` is not null and points to a writable record (`# Safety`).
    unsafe { field.write(read) };
    true
}

/// Open the strict reader of the route's endpoint parameters, for the bridge of `kind`.
/// Null for a null route.
///
/// # Safety
/// `route` is null or the handle the calling add function received; the reader is
/// finished before that function returns. `kind` is null or `kind_size` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_gateway_params_open(
    route: *const HyphaGatewayRoute,
    kind: *const c_char,
    kind_size: usize,
) -> *mut HyphaGatewayParams {
    // SAFETY: `route` is null or the handle of this call, and it outlives the reader, which
    // is finished before the add call returns (`# Safety`).
    let Some(route) = (unsafe { route_of::<'static>(route) }) else {
        return std::ptr::null_mut();
    };
    // SAFETY: `kind` is null or `kind_size` readable bytes (`# Safety`).
    let kind = unsafe { text(kind, kind_size) };
    Box::into_raw(Box::new(HyphaGatewayParams { reader: EndpointParams::new(route, &kind) }))
}

/// The reader behind `params` and the key it is asked for.
///
/// # Safety
/// `params` is null or a reader of [`hypha_gateway_params_open`] that is not finished.
/// `key` is null or `key_size` readable bytes.
unsafe fn reader_and_key<'a>(
    params: *mut HyphaGatewayParams,
    key: *const c_char,
    key_size: usize,
) -> Option<(&'a mut EndpointParams<'static>, String)> {
    // SAFETY: a non-null `params` is a live reader that no other call uses (`# Safety`).
    let params = unsafe { params.as_mut() }?;
    // SAFETY: `key` is null or `key_size` readable bytes (`# Safety`).
    Some((&mut params.reader, unsafe { text(key, key_size) }))
}

/// Write `found` to `value`; whether a value was written.
///
/// # Safety
/// `value` is null or points to a writable `T`.
unsafe fn give<T>(found: Option<T>, value: *mut T) -> bool {
    match found {
        Some(found) if !value.is_null() => {
            // SAFETY: `value` is not null and points to a writable `T` (`# Safety`).
            unsafe { value.write(found) };
            true
        }
        _ => false,
    }
}

/// The string `key`. False when it is absent or refused.
///
/// # Safety
/// `params` is a reader that is not finished, or null. `key` is null or `key_size`
/// readable bytes. `value` is null or points to a writable `HyphaGatewayText`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_gateway_params_string(
    params: *mut HyphaGatewayParams,
    key: *const c_char,
    key_size: usize,
    required: bool,
    value: *mut HyphaGatewayText,
) -> bool {
    // SAFETY: the caller upholds the contract of `reader_and_key` (`# Safety`).
    let Some((reader, key)) = (unsafe { reader_and_key(params, key, key_size) }) else {
        return false;
    };
    let found = reader.optional_string(&key);
    if required && found.is_none() {
        // The reader keeps the refusal of a missing key.
        let _missing = reader.required_string(&key);
    }
    // SAFETY: `value` is null or points to a writable text (`# Safety`).
    unsafe { give(found.map(HyphaGatewayText::of), value) }
}

/// The integer `key` in `min..=max`. False when it is absent or refused.
///
/// # Safety
/// As [`hypha_gateway_params_string`], with `value` a writable `int64_t`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_gateway_params_int(
    params: *mut HyphaGatewayParams,
    key: *const c_char,
    key_size: usize,
    min: i64,
    max: i64,
    required: bool,
    value: *mut i64,
) -> bool {
    // SAFETY: the caller upholds the contract of `reader_and_key` (`# Safety`).
    let Some((reader, key)) = (unsafe { reader_and_key(params, key, key_size) }) else {
        return false;
    };
    let found = reader.optional_int(&key, min, max);
    if required && found.is_none() {
        // The reader keeps the refusal of a missing key.
        let _missing = reader.required_int(&key, min, max);
    }
    // SAFETY: `value` is null or points to a writable integer (`# Safety`).
    unsafe { give(found, value) }
}

/// The number `key`; an integer is a number too. False when it is absent or refused.
///
/// # Safety
/// As [`hypha_gateway_params_string`], with `value` a writable `double`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_gateway_params_float(
    params: *mut HyphaGatewayParams,
    key: *const c_char,
    key_size: usize,
    value: *mut f64,
) -> bool {
    // SAFETY: the caller upholds the contract of `reader_and_key` (`# Safety`).
    let Some((reader, key)) = (unsafe { reader_and_key(params, key, key_size) }) else {
        return false;
    };
    // SAFETY: `value` is null or points to a writable number (`# Safety`).
    unsafe { give(reader.optional_float(&key), value) }
}

/// The boolean `key`. False when it is absent or refused.
///
/// # Safety
/// As [`hypha_gateway_params_string`], with `value` a writable `bool`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_gateway_params_bool(
    params: *mut HyphaGatewayParams,
    key: *const c_char,
    key_size: usize,
    value: *mut bool,
) -> bool {
    // SAFETY: the caller upholds the contract of `reader_and_key` (`# Safety`).
    let Some((reader, key)) = (unsafe { reader_and_key(params, key, key_size) }) else {
        return false;
    };
    // SAFETY: `value` is null or points to a writable boolean (`# Safety`).
    unsafe { give(reader.optional_bool(&key), value) }
}

/// Finish and free the reader: `OK`, or `CONFIG` with the first refusal or an unread key.
///
/// # Safety
/// `params` is null or a reader of [`hypha_gateway_params_open`], finished here and never
/// used again. `reason` is null or the handle the calling add function received.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_gateway_params_finish(
    params: *mut HyphaGatewayParams,
    reason: *mut HyphaGatewayReason,
) -> i32 {
    if params.is_null() {
        return INVALID_ARGUMENT;
    }
    // SAFETY: `params` came from `Box::into_raw` in `hypha_gateway_params_open` and is
    // finished once (`# Safety`).
    let params = unsafe { Box::from_raw(params) };
    match params.reader.finish() {
        Ok(()) => OK,
        // SAFETY: `reason` is null or the handle of this call (`# Safety`).
        Err(refused) => unsafe { refuse(reason, refused) },
    }
}

/// Compile the route and open its bus endpoint: `OK` and the id, or the status of the
/// refusal with its reason written.
///
/// # Safety
/// `host`, `route` and `reason` are null or the handles the calling add function
/// received. `id` is null or points to a writable `uint64_t`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_gateway_endpoint_open(
    host: *mut HyphaGatewayHost,
    route: *const HyphaGatewayRoute,
    id: *mut u64,
    reason: *mut HyphaGatewayReason,
) -> i32 {
    // SAFETY: `host` is null or the handle of this call (`# Safety`).
    let host = unsafe { host_of(host) };
    // SAFETY: `route` is null or the handle of this call (`# Safety`).
    let route = unsafe { route_of(route) };
    let (Some(host), Some(route)) = (host, route) else {
        return INVALID_ARGUMENT;
    };
    if id.is_null() {
        return INVALID_ARGUMENT;
    }
    match host.add(route) {
        Ok(opened) => {
            // SAFETY: `id` is not null and points to a writable integer (`# Safety`).
            unsafe { id.write(u64::try_from(opened).unwrap_or(u64::MAX)) };
            OK
        }
        // SAFETY: `reason` is null or the handle of this call (`# Safety`).
        Err(refused) => unsafe { refuse(reason, refused) },
    }
}

/// Close the route's bus endpoint. False for an unknown id.
///
/// # Safety
/// `host` is null or the handle the calling table function received.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_gateway_endpoint_close(
    host: *mut HyphaGatewayHost,
    id: u64,
) -> bool {
    // SAFETY: `host` is null or the handle of this call (`# Safety`).
    unsafe { host_of(host) }.is_some_and(|host| host.remove(id_of(id)))
}

/// The bytes of the route's dataset, 0 for an unknown id.
///
/// # Safety
/// `host` is null or the handle the calling table function received.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_gateway_endpoint_dataset_size(
    host: *const HyphaGatewayHost,
    id: u64,
) -> usize {
    // SAFETY: `host` is null or the handle of this call (`# Safety`).
    unsafe { host_of(host.cast_mut()) }.map_or(0, |host| host.dataset_size(id_of(id)))
}

/// Incoming route: translate the dataset into one message and publish it.
///
/// # Safety
/// `host` is null or the handle the calling table function received. `dataset` is null or
/// `size` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_gateway_endpoint_publish(
    host: *mut HyphaGatewayHost,
    id: u64,
    dataset: *const u8,
    size: usize,
) -> i32 {
    // SAFETY: `host` is null or the handle of this call (`# Safety`).
    let host = unsafe { host_of(host) };
    // SAFETY: `dataset` is null or `size` readable bytes (`# Safety`).
    let dataset = unsafe { bytes(dataset, size) };
    let (Some(host), Some(dataset)) = (host, dataset) else {
        return INVALID_ARGUMENT;
    };
    match host.publish(id_of(id), dataset) {
        Ok(()) => OK,
        Err(PublishError::NotIncoming) => INVALID_ARGUMENT,
        Err(PublishError::Dataset(_)) => REFUSED,
        Err(PublishError::Transport) => super::BACKEND,
    }
}

/// Outgoing route: the dataset of the newest bus message, valid until the next call into
/// the gateway: `OK`, or `WAITING`, `STALE` or `STAGNANT`.
///
/// # Safety
/// `host` is null or the handle the calling table function received. `dataset` and `size`
/// are null or point to a writable pointer and a writable `size_t`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_gateway_endpoint_output(
    host: *mut HyphaGatewayHost,
    id: u64,
    dataset: *mut *const u8,
    size: *mut usize,
) -> i32 {
    // SAFETY: `host` is null or the handle of this call (`# Safety`).
    let Some(host) = (unsafe { host_of(host) }) else {
        return INVALID_ARGUMENT;
    };
    if dataset.is_null() || size.is_null() {
        return INVALID_ARGUMENT;
    }
    match host.output(id_of(id)) {
        Ok(output) => {
            // SAFETY: `dataset` is not null and points to a writable pointer (`# Safety`).
            unsafe { dataset.write(output.as_ptr()) };
            // SAFETY: `size` is not null and points to a writable `size_t` (`# Safety`).
            unsafe { size.write(output.len()) };
            OK
        }
        Err(health) => match health.verdict {
            InputVerdict::Stale => STALE,
            InputVerdict::Usable if health.stagnant => STAGNANT,
            InputVerdict::NeverArrived | InputVerdict::Usable => WAITING,
        },
    }
}

/// Outgoing route: drop the cached dataset, so output waits for a new message.
///
/// # Safety
/// `host` is null or the handle the calling table function received.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_gateway_endpoint_invalidate(host: *mut HyphaGatewayHost, id: u64) {
    // SAFETY: `host` is null or the handle of this call (`# Safety`).
    if let Some(host) = unsafe { host_of(host) } {
        host.invalidate(id_of(id));
    }
}

/// Add one to a counter of the route: 0 forwarded, 1 refused, 2 stale.
///
/// # Safety
/// `host` is null or the handle the calling table function received.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_gateway_endpoint_count(
    host: *mut HyphaGatewayHost,
    id: u64,
    counter: u32,
) {
    // SAFETY: `host` is null or the handle of this call (`# Safety`).
    let Some(host) = (unsafe { host_of(host) }) else {
        return;
    };
    match counter {
        0 => host.count_forwarded(id_of(id)),
        1 => host.count_refused(id_of(id)),
        2 => host.count_stale(id_of(id)),
        _ => {}
    }
}

/// The counters of the route. False for an unknown id.
///
/// # Safety
/// `host` is null or the handle the calling table function received. `counters` is null
/// or points to a writable `HyphaGatewayCounters`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_gateway_endpoint_counters(
    host: *const HyphaGatewayHost,
    id: u64,
    counters: *mut RouteCounters,
) -> bool {
    // SAFETY: `host` is null or the handle of this call (`# Safety`).
    let Some(host) = (unsafe { host_of(host.cast_mut()) }) else {
        return false;
    };
    if host.route(id_of(id)).is_none() || counters.is_null() {
        return false;
    }
    // SAFETY: `counters` is not null and points to a writable record (`# Safety`).
    unsafe { counters.write(host.counters(id_of(id))) };
    true
}
