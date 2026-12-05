//! The C ABI wrappers of `hypha_node::cycle` registration, input sources and supervision.

use std::os::raw::{c_char, c_void};
use std::sync::Arc;

use super::{CycleTarget, HyphaCycle};
use crate::boundary::{
    borrow_str, handle_ref, read_in, require_non_null, take_box, try_guard, write_out, write_text,
};
use crate::callbacks::CStep;
use crate::waitset::waitset_here;
use hypha_node::safe::{
    HyphaInputSource, HyphaPublisher, HyphaSubscriber, HyphaWaitSet, cycle_bind_input,
    cycle_bind_input_supervision, cycle_bind_output, cycle_commit, cycle_create, cycle_destroy,
    cycle_set_class_based, cycle_set_trigger, input_source_create, input_source_destroy,
};
use hypha_node::status::HyphaStatus;
use hypha_node::{
    HyphaContextRelease, HyphaCycleBindingOptions, HyphaCycleStep, HyphaInputSupervisionRequest,
    HyphaInputSupervisionResult,
};

/// Create an uncommitted cycle registration, owned by `waitset`.
///
/// `*out` is borrowed: the `WaitSet` destroys the cycle, its callback context and handle
/// when it is destroyed; `hypha_cycle_destroy` releases it earlier. A refused create
/// leaves `context` to the caller. `period_nanos` is at most `i64::MAX`; zero makes a
/// triggered cycle, which needs `hypha_cycle_set_trigger` before `hypha_cycle_commit`.
/// `InvalidArgument`: a name another cycle of the `WaitSet` holds. `InvalidState`: a
/// running `WaitSet`.
///
/// # Safety
/// `waitset` is null or a live `WaitSet` handle. `name` is null or points to `name_len`
/// readable bytes. `out` is null or writable. `context` is what `callback` and `release`
/// expect.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_create(
    waitset: *mut HyphaWaitSet,
    name: *const c_char,
    name_len: usize,
    period_nanos: u64,
    callback: HyphaCycleStep,
    context: *mut c_void,
    release: HyphaContextRelease,
    out: *mut *mut HyphaCycle,
) -> HyphaStatus {
    try_guard(|| {
        if callback.is_none() {
            return Err(HyphaStatus::InvalidArgument);
        }
        // SAFETY: `name` is null or points to `name_len` readable bytes (`# Safety` of this
        // function).
        let name = unsafe { borrow_str(name, name_len) }?;
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, std::ptr::null_mut()) }?;
        // `cycle_create` clears the last error and refuses the name and the period; a claim
        // refused for another thread records its own reason.
        // SAFETY: `waitset` is null or a live `WaitSet` handle, live for the call (`# Safety`
        // of this function).
        let set = unsafe { waitset_here(waitset) }?;
        let mut handle = std::ptr::null_mut();
        let adopt = CStep::adopter(callback, context, release, waitset, &mut handle);
        cycle_create(&set, name, period_nanos, adopt)?;
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, handle) }
    })
}

/// Bind one source to an uncommitted cycle with `options`, read for the call, and write
/// its input index to `out_index` (from zero in declaration order, apart from outputs).
/// The cycle keeps the source's subscriber and history until it is destroyed; the caller
/// keeps and destroys the handle. `InvalidArgument`: a source of another `WaitSet` or an
/// unknown mode. `InvalidState`: a committed cycle or a running `WaitSet`.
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
    try_guard(|| {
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
/// committed or its `WaitSet` runs.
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
    try_guard(|| {
        // SAFETY: `cycle` is null or a live cycle handle (`# Safety` of this function).
        let cycle = unsafe { CycleTarget::of(cycle) }?;
        // SAFETY: `request` is null or points to an initialised value (`# Safety` of this
        // function).
        let request = unsafe { read_in(request) }?;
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
            cycle_bind_input_supervision(&set, cycle, session, &request, port_name, binding_index);
        let (status, detail_text, result) = match bound {
            Ok(Some(result)) => (Ok(()), String::new(), Some(result)),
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
    try_guard(|| {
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
/// more than 64 triggers. `InvalidState`: committed cycle or running `WaitSet`.
///
/// # Safety
/// `cycle` is null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_set_trigger(
    cycle: *mut HyphaCycle,
    binding_index: u32,
) -> HyphaStatus {
    try_guard(|| {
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
/// commit. `InvalidState`: a committed cycle or a running `WaitSet`.
///
/// # Safety
/// `cycle` must be a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_set_class_based(
    cycle: *mut HyphaCycle,
    class_based: u8,
) -> HyphaStatus {
    try_guard(|| {
        // SAFETY: `cycle` is null or a live cycle handle (`# Safety` of this function).
        let cycle = unsafe { CycleTarget::of(cycle) }?;
        let class_based = match class_based {
            0 => false,
            1 => true,
            _ => return Err(HyphaStatus::InvalidArgument),
        };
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
/// `InvalidState`: a committed cycle, a running `WaitSet`, any cycle on a CLI tool node
/// or on a node with a clock driver, and a driver in a process already on simulated
/// time, on a node with another cycle, or while another process publishes `/clock`. A
/// driver commit enables simulated time. A refusal reason goes to `hypha_last_error`.
/// # Safety
/// `cycle` must be a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_commit(cycle: *mut HyphaCycle) -> HyphaStatus {
    try_guard(|| {
        // SAFETY: `cycle` is null or a live cycle handle (`# Safety` of this function).
        let cycle = unsafe { CycleTarget::of(cycle) }?;
        // SAFETY: the handle `cycle` was read from stays live for the call (`# Safety` of this
        // function).
        let (set, cycle) = unsafe { cycle.waitset() }?;
        Ok(cycle_commit(&set, cycle)?)
    })
}

/// Destroy a cycle before its `WaitSet`: release its callback context, publishers and
/// source references and free the handle. A running `WaitSet` refuses with
/// `InvalidState` and changes nothing. A destroyed `WaitSet` destroys its cycles.
/// Destroying a clock driver, or its `WaitSet`, turns process simulated time off.
///
/// # Safety
/// `cycle` must be a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_cycle_destroy(cycle: *mut HyphaCycle) -> HyphaStatus {
    try_guard(|| {
        // SAFETY: `cycle` is null or a live cycle handle (`# Safety` of this function).
        let target = unsafe { CycleTarget::of(cycle) }?;
        // SAFETY: the handle `cycle` was read from stays live for the call (`# Safety` of this
        // function).
        let (set, cycle) = unsafe { target.waitset() }?;
        Ok(cycle_destroy(&set, cycle)?)
    })
}

/// Open a managed receiver that stores accepted message bytes in bounded shared
/// history. Success transfers `subscriber`; failure leaves it to the caller. A null
/// `subscriber` makes an unwired input, which captures as `NeverArrived`.
///
/// `InvalidArgument`: null `waitset` or `out`, or a subscriber of another node.
/// `InvalidTopic`: a subscriber of a pattern (`/*/state`).
/// `InvalidOperation`: the subscriber is attached to a `WaitSet`, was read by an owning
/// receive, or belongs to another input source. `InvalidState`: the `WaitSet` runs.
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
    try_guard(|| {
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

/// Release the source handle. A cycle that binds the source keeps its subscriber and
/// history alive until that cycle is destroyed, so the handle of a bound source is
/// released at any time. For a source no cycle binds, a running `WaitSet` refuses with
/// `InvalidState` and keeps the handle valid.
///
/// # Safety
/// `source` must be a live source handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_input_source_destroy(source: *mut HyphaInputSource) -> HyphaStatus {
    try_guard(|| {
        // SAFETY: `source` is null or a live handle that nothing writes during the call (`# Safety`
        // of this function).
        unsafe { handle_ref(source) }?;
        // SAFETY: `source` is null or a handle this library made with `Box::into_raw`, and the
        // caller gives it up here (`# Safety` of this function).
        let owned = unsafe { take_box(source) }.ok_or(HyphaStatus::InvalidArgument)?;
        match input_source_destroy(owned) {
            Ok(()) => Ok(()),
            Err((error, refused)) => {
                let _caller_keeps = Box::into_raw(refused);
                Err(HyphaStatus::from(error))
            }
        }
    })
}
