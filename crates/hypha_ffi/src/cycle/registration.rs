//! The C ABI wrappers of `hypha_node::cycle` registration, inputs and supervision.

use std::os::raw::c_char;
use std::sync::Arc;

use super::{CycleTarget, HyphaCycle};
use crate::HyphaStatus;
use crate::boundary::{
    borrow_str, flag, handle_ref, read_in, take_box, try_guard, write_out, write_text,
};
use crate::waitset::waitset_here;
use hypha_node::last_error::refuse;
use hypha_node::safe::{
    HyphaPublisher, HyphaSubscriber, HyphaWaitSet, cycle_bind_input, cycle_bind_input_supervision,
    cycle_bind_output, cycle_commit, cycle_create, cycle_set_class_based, cycle_set_trigger,
    cycle_snapshots, publisher_cycle_owned,
};

use super::types::{
    HyphaCycleBindingOptions, HyphaInputSupervisionRequest, HyphaInputSupervisionResult,
};

/// Create an uncommitted cycle registration in `waitset`, and write its handle to `out` and
/// its id to `out_id`, both zero first so that a refusal leaves zero. The caller owns the
/// handle and frees it with `hypha_cycle_destroy`, also after the node's destruction. The id
/// is the `cycle` of the `HYPHA_WORK_STEP` items of the cycle. The steps of a committed cycle
/// come out of `hypha_waitset_next`.
///
/// `period_nanos` is at most `i64::MAX`; zero makes a triggered cycle, which needs
/// `hypha_cycle_set_trigger` before `hypha_cycle_commit`. `InvalidArgument`: a null
/// `waitset`, `name`, `out` or `out_id`, an empty name or one another cycle of the `WaitSet`
/// holds. `InvalidState`: another thread inside a call or a run on the `WaitSet`.
///
/// # Safety
/// `waitset` is null or a live `WaitSet` handle. `name` is null or points to `name_len`
/// readable bytes. `out` and `out_id` are null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_create(
    waitset: *mut HyphaWaitSet,
    name: *const c_char,
    name_len: usize,
    period_nanos: u64,
    out: *mut *mut HyphaCycle,
    out_id: *mut u64,
) -> HyphaStatus {
    try_guard("hypha_cycle_create", || {
        // SAFETY: `out` and `out_id` are null or writable storage for one value (`# Safety` of
        // this function).
        unsafe { write_out(out, std::ptr::null_mut()) }
            .map_err(|status| refuse(status, "the handle output is null"))?;
        // SAFETY: as above.
        unsafe { write_out(out_id, 0) }
            .map_err(|status| refuse(status, "the id output is null"))?;
        // SAFETY: `name` is null or points to `name_len` readable bytes (`# Safety` of this
        // function).
        let name = unsafe { borrow_str(name, name_len) }
            .map_err(|status| refuse(status, "the name is null or not UTF-8"))?;
        // SAFETY: `waitset` is null or a live `WaitSet` handle, live for the call (`# Safety`
        // of this function).
        let set = unsafe { waitset_here(waitset) }
            .map_err(|status| refuse(status, "the WaitSet is null or in use on another thread"))?;
        let created = cycle_create(&set, name, period_nanos)
            .and_then(|id| cycle_snapshots(&set, id).map(|snapshots| (id, snapshots)))
            .map_err(|error| refuse(HyphaStatus::from(error), "the WaitSet refused the cycle"))?;
        let handle = Box::into_raw(Box::new(HyphaCycle::new(&set, created.0, created.1)));
        // SAFETY: as above.
        unsafe { write_out(out, handle) }?;
        // SAFETY: as above.
        unsafe { write_out(out_id, created.0) }
    })
}

/// Bind an input to an uncommitted cycle with `options`, read for the call, and write its
/// index to `out_index` (from zero in declaration order, apart from outputs; zero first, so
/// that a refusal leaves zero). The input alone drains `subscriber` into a bounded history. A
/// null `subscriber` binds an unwired input, which captures as `NeverArrived`. The cycle
/// shares the subscriber until its destruction; the caller's `hypha_subscriber_destroy` frees
/// only its own handle, and the caller keeps the handle whatever the result.
///
/// `InvalidArgument`: a null `cycle`, `options` or `out_index`, a subscriber of another node,
/// an unknown mode, a queued input that takes no sample a step, or an `optional` that is not 0
/// or 1. `InvalidOperation`: a subscriber that a cycle input or a registration took, also when
/// it is gone by now, or that an owning receive claimed. `InvalidState`: a committed cycle, or
/// another thread inside a call or a run on the `WaitSet`.
///
/// # Safety
/// `cycle` is live. `subscriber` is null or a live handle from `hypha_subscribe_typed`.
/// `options` points to an initialised value, and `out_index` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_bind_input(
    cycle: *mut HyphaCycle,
    subscriber: *mut HyphaSubscriber,
    options: *const HyphaCycleBindingOptions,
    out_index: *mut u32,
) -> HyphaStatus {
    try_guard("hypha_cycle_bind_input", || {
        // SAFETY: `cycle` is null or a live cycle handle (`# Safety` of this function).
        let cycle = unsafe { CycleTarget::of(cycle) }?;
        // SAFETY: `options` is null or points to an initialised value (`# Safety` of this
        // function).
        let selected = unsafe { read_in(options) }?;
        // SAFETY: `out_index` is null or writable storage for one value (`# Safety` of this
        // function).
        unsafe { write_out(out_index, 0) }?;
        let selected = selected.try_into()?;
        // SAFETY: the handle `cycle` was read from stays live for the call (`# Safety` of this
        // function).
        let (set, cycle) = unsafe { cycle.waitset() }?;
        let shared = (!subscriber.is_null()).then(|| {
            // SAFETY: `subscriber` is a live handle from `hypha_subscribe_typed`, an
            // `Arc::into_raw` (`# Safety` of this function); the input takes one more owner,
            // which a refused bind drops.
            unsafe { Arc::increment_strong_count(subscriber) };
            // SAFETY: the increment above gives the returned `Arc` its own strong count.
            unsafe { Arc::from_raw(subscriber.cast_const()) }
        });
        let index = cycle_bind_input(&set, cycle, shared, &selected)?;
        // SAFETY: `out_index` is null or writable storage for one value (`# Safety` of this
        // function).
        unsafe { write_out(out_index, index) }
    })
}

/// Check, read and attach the supervision of input `binding_index` in one call.
///
/// A disabled input reads its keys and attaches nothing. `out` receives what attached,
/// and a refusal writes its cause to `detail` (`detail_capacity` bytes; `detail_len`
/// receives the length; a short buffer returns `TooLarge`). `InvalidState`: the cycle is
/// committed or its `WaitSet` runs. `InvalidArgument` for a request flag that is not 0 or 1.
/// # Safety
/// `cycle` is live; `request`, `out` and `detail_len` are non-null; the request's
/// `name` holds `name_len` bytes. `detail` is null or `detail_capacity`
/// writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_bind_input_supervision(
    cycle: *mut HyphaCycle,
    binding_index: u32,
    request: *const HyphaInputSupervisionRequest,
    out: *mut HyphaInputSupervisionResult,
    detail: *mut c_char,
    detail_capacity: usize,
    detail_len: *mut usize,
) -> HyphaStatus {
    try_guard("hypha_cycle_bind_input_supervision", || {
        // SAFETY: `cycle` is null or a live cycle handle (`# Safety` of this function).
        let cycle = unsafe { CycleTarget::of(cycle) }?;
        // SAFETY: `request` is null or points to an initialised value (`# Safety` of this
        // function).
        let request = unsafe { read_in(request) }?;
        let checks = request.try_into()?;
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, HyphaInputSupervisionResult::default()) }?;
        // SAFETY: `detail_len` is null or writable storage for one value (`# Safety` of this
        // function).
        unsafe { write_out(detail_len, 0) }?;
        // SAFETY: `request.name` is null or points to `request.name_len` readable bytes (`# Safety`
        // of this function).
        let port_name = unsafe { borrow_str(request.name, request.name_len) }?;
        // SAFETY: the handle `cycle` was read from stays live for the call (`# Safety` of this
        // function).
        let (set, cycle) = unsafe { cycle.waitset() }?;
        let bound = cycle_bind_input_supervision(&set, cycle, &checks, port_name, binding_index);
        let (status, detail_text, result) = match bound {
            Ok(Some(result)) => (Ok(()), String::new(), Some(Some(result).into())),
            Ok(None) => (Ok(()), String::new(), None),
            Err((error, text)) => (Err(HyphaStatus::from(error)), text, None),
        };
        // SAFETY: `detail` is null or `detail_capacity` writable bytes, and `detail_len` is null or
        // a writable `usize` (`# Safety` of this function).
        unsafe { write_text(&detail_text, detail, detail_capacity, detail_len) }?;
        if let Some(result) = result {
            // SAFETY: `out` is null or writable storage for one value (`# Safety` of this
            // function).
            unsafe { write_out(out, result) }?;
        }
        status
    })
}

/// Bind and take exclusive ownership of one publisher, as an output that sends at most
/// `max_messages_per_step` messages a step; a refused send fails the run.
/// `out_index` counts outputs from zero, apart from inputs.
///
/// The call consumes `publisher` whatever it returns, as `hypha_loan_send` does its loan: the
/// caller must not destroy it afterwards. On `Ok` the cycle owns it until
/// `hypha_cycle_destroy`, and the caller may still read it with
/// `hypha_publisher_subscriber_count`. A refused bind destroys it. The one exception is a
/// publisher a cycle already owns, which is refused and stays that cycle's.
/// `InvalidArgument`: a null pointer, a zero count, a publisher of another node.
/// `ResourceLimit`: fewer loans than the count. `InvalidState`: a publisher a cycle owns, a
/// committed cycle or a running `WaitSet`.
///
/// # Safety
/// `cycle` is null or a live cycle handle. `publisher` is null, or a handle of
/// `hypha_publish` that the caller has not destroyed. `out_index` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_bind_output(
    cycle: *mut HyphaCycle,
    publisher: *mut HyphaPublisher,
    max_messages_per_step: u32,
    out_index: *mut u32,
) -> HyphaStatus {
    try_guard("hypha_cycle_bind_output", || {
        // SAFETY: `publisher` is null or a live handle that nothing writes during the call (`#
        // Safety` of this function).
        if publisher_cycle_owned(unsafe { handle_ref(publisher) }?) {
            return Err(refuse(HyphaStatus::InvalidState, "a cycle owns the publisher"));
        }
        // Taken first, so that every refusal from here on drops it.
        // SAFETY: `publisher` is a handle this library made with `Box::into_raw`, no cycle owns
        // it, and the caller gives it up here (`# Safety` of this function).
        let owned = unsafe { take_box(publisher) }.ok_or(HyphaStatus::InvalidArgument)?;
        // SAFETY: `cycle` is null or a live cycle handle (`# Safety` of this function).
        let cycle = unsafe { CycleTarget::of(cycle) }?;
        // SAFETY: `out_index` is null or writable storage for one value (`# Safety` of this
        // function).
        unsafe { write_out(out_index, 0) }?;
        // SAFETY: the handle `cycle` was read from stays live for the call (`# Safety` of this
        // function).
        let (set, cycle) = unsafe { cycle.waitset() }?;
        match cycle_bind_output(&set, cycle, owned, max_messages_per_step) {
            // SAFETY: `out_index` is null or writable storage for one value (`# Safety` of this
            // function).
            Ok(index) => unsafe { write_out(out_index, index) },
            Err((error, _destroyed)) => Err(HyphaStatus::from(error)),
        }
    })
}

/// Add the queued, wired input `binding_index` to the triggers of an uncommitted cycle
/// created with `period_nanos == 0`: the cycle runs one step per sample of any trigger,
/// in send-stamp order, a tie in binding order. Each call adds one trigger, a repeat adds
/// nothing, and the order of the calls has no meaning; a trigger drops no arrival.
/// Commit requires each trigger's silence limit to be positive; after the shortest limit
/// without a step a fallback step runs. `InvalidArgument`: null cycle, or an unknown, latest or
/// unwired binding. `ResourceLimit`: more than 64 triggers. `InvalidState`: committed cycle.
///
/// # Safety
/// `cycle` is null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_set_trigger(
    cycle: *mut HyphaCycle,
    binding_index: u32,
) -> HyphaStatus {
    try_guard("hypha_cycle_set_trigger", || {
        // SAFETY: `cycle` is null or a live cycle handle (`# Safety` of this function).
        let target = unsafe { CycleTarget::of(cycle) }?;
        // SAFETY: the handle `cycle` was read from stays live for the call (`# Safety` of this
        // function).
        let (set, cycle) = unsafe { target.waitset() }?;
        Ok(cycle_set_trigger(&set, cycle, binding_index)?)
    })
}

/// Mark a class-based cycle so its `[cycle]` and input tables may override code
/// defaults. The commit reads the `[cycle]` key `rate_hz`; any other key refuses the
/// commit. `InvalidArgument`: a `class_based` that is not 0 or 1. `InvalidState`: a committed
/// cycle.
///
/// # Safety
/// `cycle` must be a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_set_class_based(
    cycle: *mut HyphaCycle,
    class_based: u8,
) -> HyphaStatus {
    try_guard("hypha_cycle_set_class_based", || {
        // SAFETY: `cycle` is null or a live cycle handle (`# Safety` of this function).
        let cycle = unsafe { CycleTarget::of(cycle) }?;
        let class_based = flag(class_based, "class_based")?;
        // SAFETY: the handle `cycle` was read from stays live for the call (`# Safety` of this
        // function).
        let (set, cycle) = unsafe { cycle.waitset() }?;
        Ok(cycle_set_class_based(&set, cycle, class_based)?)
    })
}

/// Atomically attach the cycle timer, triggers or clock driver after all bindings; an
/// uncommitted cycle never runs. `InvalidArgument`: neither a period nor a trigger, both,
/// or a refused `[cycle]` key. A trigger binding without a silence limit is untimed: it
/// runs no fallback of its own, and a cycle of untimed triggers runs no fallback.
/// `InvalidState`: a committed cycle, any cycle on a CLI tool node
/// or on a node with a clock driver, and a driver in a process already on simulated
/// time, on a node with another cycle, or while another process publishes `/clock`. A
/// driver commit enables simulated time. A refusal reason goes to `hypha_last_error`.
/// # Safety
/// `cycle` must be a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_commit(cycle: *mut HyphaCycle) -> HyphaStatus {
    try_guard("hypha_cycle_commit", || {
        // SAFETY: `cycle` is null or a live cycle handle (`# Safety` of this function).
        let cycle = unsafe { CycleTarget::of(cycle) }?;
        // SAFETY: the handle `cycle` was read from stays live for the call (`# Safety` of this
        // function).
        let (set, cycle) = unsafe { cycle.waitset() }?;
        Ok(cycle_commit(&set, cycle)?)
    })
}

/// Destroy a cycle: free the handle now, and release its publishers and its shares of the
/// bound subscribers, and drop its open step, if any. Null does nothing. A destroy never fails
/// and the handle is never valid afterwards. When the `WaitSet` is free the cycle leaves it at
/// once. When another thread is inside a call or a run on the `WaitSet`, or the caller works on
/// a step of the cycle (an open item, between `hypha_waitset_next` and `hypha_waitset_done`),
/// the cycle leaves it at the next safe point of the thread that holds the `WaitSet`: the start
/// of its next `hypha_waitset_next`, the end of its `hypha_waitset_done`, or the end of its run.
/// Until then a step the caller works on stays valid, and that thread's `hypha_waitset_next`
/// hands out no further step of the cycle. After the node's destruction the cycle is gone
/// already, and this frees the handle alone. Destroying a clock driver turns process simulated time off.
///
/// # Safety
/// `cycle` is null or a handle from `hypha_cycle_create` that is not destroyed yet.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_destroy(cycle: *mut HyphaCycle) {
    // SAFETY: `cycle` is null or a live cycle handle (`# Safety` of this function).
    if let Ok(target) = unsafe { CycleTarget::of(cycle) } {
        // SAFETY: the handle stays live until the free below (`# Safety` of this function).
        unsafe { target.release() };
    }
    // SAFETY: null, or from `Box::into_raw` in `hypha_cycle_create`, and the caller uses it no
    // more.
    drop(unsafe { take_box(cycle) });
}
