//! The C ABI wrappers of `hypha_node::cycle` registration, input sources and supervision.

use std::os::raw::c_char;
use std::sync::Arc;

use super::{CycleTarget, HyphaCycle};
use crate::HyphaStatus;
use crate::boundary::{
    borrow_str, flag, handle_ref, read_in, require_non_null, take_box, try_guard, write_out,
    write_text,
};
use crate::waitset::waitset_here;
use hypha_node::last_error::refuse;
use hypha_node::safe::{
    HyphaBell, HyphaInputSource, HyphaPublisher, HyphaSubscriber, HyphaWaitSet, cycle_add_bell,
    cycle_bind_input, cycle_bind_input_supervision, cycle_bind_output, cycle_commit, cycle_create,
    cycle_set_class_based, cycle_set_trigger, cycle_snapshots, input_source_create,
    input_source_release,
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

/// Bind one source to an uncommitted cycle with `options`, read for the call, and write
/// its input index to `out_index` (from zero in declaration order, apart from outputs).
/// The cycle keeps the source's subscriber and history until it is destroyed; the caller
/// keeps and destroys the handle. `InvalidArgument`: a source of another `WaitSet`, an
/// unknown mode, or an `optional` that is not 0 or 1. `InvalidState`: a committed cycle.
///
/// # Safety
/// `cycle`, `source`, `options`, and `out_index` must be live pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_bind_input(
    cycle: *mut HyphaCycle,
    source: *mut HyphaInputSource,
    options: *const HyphaCycleBindingOptions,
    out_index: *mut u32,
) -> HyphaStatus {
    try_guard("hypha_cycle_bind_input", || {
        // SAFETY: `cycle` is null or a live cycle handle (`# Safety` of this function).
        let cycle = unsafe { CycleTarget::of(cycle) }?;
        // SAFETY: `source` is null or a live handle that nothing writes during the call (`# Safety`
        // of this function).
        let input = unsafe { handle_ref(source) }?;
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
        let index = cycle_bind_input(&set, cycle, input, &selected)?;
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
/// `cycle` is live; `request`, `out` and `detail_len` are non-null; the request's `node`
/// is live and `name` holds `name_len` bytes. `detail` is null or `detail_capacity`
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
        // SAFETY: `request.node` is null or a live handle that nothing writes during the call (`#
        // Safety` of this function).
        let session = unsafe { handle_ref(request.node) }?;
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
        let bound =
            cycle_bind_input_supervision(&set, cycle, session, &checks, port_name, binding_index);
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
/// `out_index` counts outputs from zero, apart from inputs. On `Ok` the cycle owns
/// `publisher` until `hypha_cycle_destroy`: the caller must not destroy it, but may read
/// it with `hypha_publisher_subscriber_count`. A refused bind leaves it to the caller.
/// `InvalidArgument`: a zero count, a publisher of another node. `ResourceLimit`: fewer loans than the count. `InvalidState`: a publisher another
/// cycle owns, a committed cycle or a running `WaitSet`.
///
/// # Safety
/// `cycle`, `publisher`, and `out_index` must be live pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_bind_output(
    cycle: *mut HyphaCycle,
    publisher: *mut HyphaPublisher,
    max_messages_per_step: u32,
    out_index: *mut u32,
) -> HyphaStatus {
    try_guard("hypha_cycle_bind_output", || {
        // SAFETY: `cycle` is null or a live cycle handle (`# Safety` of this function).
        let cycle = unsafe { CycleTarget::of(cycle) }?;
        // SAFETY: `publisher` is null or a live handle that nothing writes during the call (`#
        // Safety` of this function).
        unsafe { handle_ref(publisher) }?;
        // SAFETY: `out_index` is null or writable storage for one value (`# Safety` of this
        // function).
        unsafe { write_out(out_index, 0) }?;
        // SAFETY: the handle `cycle` was read from stays live for the call (`# Safety` of this
        // function).
        let (set, cycle) = unsafe { cycle.waitset() }?;
        // SAFETY: `publisher` is null or a handle this library made with `Box::into_raw`, and the
        // caller gives it up here (`# Safety` of this function).
        let owned = unsafe { take_box(publisher) }.ok_or(HyphaStatus::InvalidArgument)?;
        match cycle_bind_output(&set, cycle, owned, max_messages_per_step) {
            // SAFETY: `out_index` is null or writable storage for one value (`# Safety` of this
            // function).
            Ok(index) => unsafe { write_out(out_index, index) },
            Err((error, refused)) => {
                let _caller_keeps = Box::into_raw(refused);
                Err(HyphaStatus::from(error))
            }
        }
    })
}

/// Add the queued, wired input `binding_index` to the triggers of an uncommitted cycle
/// created with `period_nanos == 0`: the cycle runs one step per sample of any trigger,
/// in send-stamp order, a tie in binding order. Each call adds one trigger, a repeat adds
/// nothing, and the order of the calls has no meaning; a trigger drops no arrival.
/// Commit requires each trigger's silence limit to be positive; after the shortest limit
/// without a step a fallback step runs. `InvalidArgument`: null cycle, unknown, latest or
/// unwired binding, or a binding whose source another trigger reads. `ResourceLimit`:
/// more than 64 triggers. `InvalidState`: committed cycle.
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

/// Add a bell to an uncommitted cycle created with `period_nanos == 0`, and write its handle
/// to `out`, null first so that a refusal leaves null. The cycle runs one step per ring of the
/// bell, beside the steps of its triggers, and needs no trigger: a cycle with a bell and no
/// trigger runs on rings and fallbacks alone. The step tells a ring from the rest by
/// `HyphaCycleTime::at_bell`. Rings before the step merge into one step. A ring is not
/// recorded, and a playback replaces a node that a bell steps with its recorded topics.
///
/// `silence_ms` is the bell's silence limit as a trigger port has one: after it without a
/// ring or another trigger, a fallback step runs; 0 is no limit, any other value is 1 to
/// 3600000. The caller owns the handle and frees it with `hypha_bell_destroy`, also after the
/// destruction of the cycle or the node. `InvalidArgument`: a null `cycle` or `out`, a rate
/// cycle or a `silence_ms` outside its range. `InvalidState`: a cycle that has a bell or is
/// committed, or another thread inside a call or a run on the `WaitSet`.
///
/// # Safety
/// `cycle` is null or a live handle. `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_add_bell(
    cycle: *mut HyphaCycle,
    silence_ms: u32,
    out: *mut *mut HyphaBell,
) -> HyphaStatus {
    try_guard("hypha_cycle_add_bell", || {
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this
        // function).
        unsafe { write_out(out, std::ptr::null_mut()) }
            .map_err(|status| refuse(status, "the handle output is null"))?;
        // SAFETY: `cycle` is null or a live cycle handle (`# Safety` of this function).
        let target = unsafe { CycleTarget::of(cycle) }?;
        // SAFETY: the handle `cycle` was read from stays live for the call (`# Safety` of this
        // function).
        let (set, cycle) = unsafe { target.waitset() }?;
        let bell = cycle_add_bell(&set, cycle, silence_ms)?;
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this
        // function).
        unsafe { write_out(out, Box::into_raw(Box::new(bell))) }
    })
}

/// Ring the bell: its cycle runs a bell step at its next turn. It never blocks, and any thread
/// may call it while the `WaitSet` runs; it does not claim the `WaitSet`. `InvalidArgument`:
/// a null `bell`. `Disconnected`: the cycle or its node is gone, or the wake-up cannot be
/// sent; the reason is `hypha_last_error`.
///
/// # Safety
/// `bell` is null or a live bell handle that no thread destroys during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_bell_ring(bell: *const HyphaBell) -> HyphaStatus {
    try_guard("hypha_bell_ring", || {
        // SAFETY: `bell` is null or a live bell handle, live for the call (`# Safety` of this
        // function).
        let bell = unsafe { handle_ref(bell) }?;
        Ok(bell.ring()?)
    })
}

/// Release the bell handle. Null does nothing. A destroy never fails and the handle is never
/// valid afterwards. The cycle keeps its bell until the cycle is destroyed, so the handle may
/// be released at any time, and the bell rings no more once its cycle is gone.
///
/// # Safety
/// `bell` is null or a live bell handle that no other thread uses during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_bell_destroy(bell: *mut HyphaBell) {
    // SAFETY: `bell` is null or a handle this library made with `Box::into_raw`, and the
    // caller gives it up here (`# Safety` of this function).
    drop(unsafe { take_box(bell) });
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

/// Destroy a cycle: free the handle now, and release its publishers and source references,
/// and drop its open step, if any. Null does nothing. A destroy never fails and the handle is
/// never valid afterwards. When the `WaitSet` is free the cycle leaves it at once. When
/// another thread is inside a call or a run on the `WaitSet`, or the caller works on a step of
/// the cycle (an open item, between `hypha_waitset_next` and `hypha_waitset_done`), the cycle
/// leaves it at the next safe point of the thread that holds the `WaitSet`: the start of its
/// next `hypha_waitset_next`, the end of its `hypha_waitset_done`, or the end of its run. Until
/// then a step the caller works on stays valid, and that thread's `hypha_waitset_next` hands out
/// no further step of the cycle. After the node's destruction the cycle is gone already, and
/// this frees the handle alone. Destroying a clock driver turns process simulated time off.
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

/// Open a managed receiver that stores accepted message bytes in bounded shared
/// history. Success transfers `subscriber`; failure leaves it to the caller. A null
/// `subscriber` makes an unwired input, which captures as `NeverArrived`.
///
/// `InvalidArgument`: null `waitset` or `out`, or a subscriber of another node.
/// `InvalidTopic`: a subscriber of a pattern (`/*/state`).
/// `InvalidOperation`: the subscriber is attached to a `WaitSet`, was read by an owning
/// receive, or belongs to another input source. `InvalidState`: another thread inside a call or a run on the `WaitSet`.
/// `ResourceLimit`: no room for another source. The caller destroys the handle with
/// `hypha_input_source_destroy`.
///
/// # Safety
/// `waitset` must be live, `subscriber` null or live, and `out` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_input_source_create(
    waitset: *mut HyphaWaitSet,
    subscriber: *mut HyphaSubscriber,
    out: *mut *mut HyphaInputSource,
) -> HyphaStatus {
    try_guard("hypha_input_source_create", || {
        require_non_null(waitset)?;
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, std::ptr::null_mut()) }?;
        // SAFETY: `waitset` is null or a live `WaitSet` handle, live for the call (`# Safety` of
        // this function).
        let set = unsafe { waitset_here(waitset) }?;
        // SAFETY: a non-null handle is one `Arc` owner of the subscriber; a refusal hands
        // it back below.
        let offered =
            (!subscriber.is_null()).then(|| unsafe { Arc::from_raw(subscriber.cast_const()) });
        match input_source_create(&set, offered) {
            // SAFETY: `out` is null or writable storage for one value (`# Safety` of this
            // function).
            Ok(source) => unsafe { write_out(out, Box::into_raw(source)) },
            Err((error, refused)) => {
                let _caller_keeps = refused.map(Arc::into_raw);
                Err(HyphaStatus::from(error))
            }
        }
    })
}

/// Release the source handle. Null does nothing. A destroy never fails and the handle is never
/// valid afterwards. A cycle that binds the source keeps its subscriber and history alive until
/// that cycle is destroyed, so the handle of a bound source is released at any time. For a source
/// no cycle binds, a `WaitSet` that another thread is inside frees the receiver and the history
/// at the next safe point of the thread that holds the `WaitSet`: the start of its next
/// `hypha_waitset_next`, the end of its `hypha_waitset_done`, or the end of its run.
///
/// # Safety
/// `source` is null or a live source handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_input_source_destroy(source: *mut HyphaInputSource) {
    // SAFETY: `source` is null or a handle this library made with `Box::into_raw`, and the
    // caller gives it up here (`# Safety` of this function).
    if let Some(owned) = unsafe { take_box(source) } {
        input_source_release(owned);
    }
}
