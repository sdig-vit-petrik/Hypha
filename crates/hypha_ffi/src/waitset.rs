//! The C ABI wrappers of `hypha_node::waitset`, and its C types.
//!
//! A `WaitSet` is not `Sync`: a call claims it through its `WaitSetShared` before it
//! forms a reference, so while another thread is inside a call or a run on it, the call
//! is refused there with `InvalidState` (#83).

use std::sync::Arc;
use std::time::Duration;

pub use crate::abi::{
    HYPHA_ACTION_CONTINUE, HYPHA_ACTION_FAIL, HYPHA_ACTION_STOP, HYPHA_ATTACH_SUBSCRIPTION,
    HYPHA_ATTACH_TIMER, HYPHA_RUN_REASON_DEADLINE, HYPHA_RUN_REASON_RUNTIME_FAILED,
    HYPHA_RUN_REASON_SETUP_FAILED, HYPHA_RUN_REASON_STOPPED,
};
use crate::boundary::{handle_ref, read_in, try_guard, write_out};
use crate::callbacks::CCallbacks;
use hypha_node::safe::{
    HyphaNode, WaitSetClaim, WaitSetShared, waitset_attach_foreign, waitset_detach, waitset_run,
};
use hypha_node::status::{Error, HyphaStatus};
use hypha_node::waitset::configuration::with_default_waitset;
pub use hypha_node::waitset::{
    HyphaAttachment, HyphaAttachmentId, HyphaCallbackResult, HyphaContextRelease, HyphaDelivery,
    HyphaIntervalCallback, HyphaSubscriptionCallback, HyphaWaitSet, HyphaWaitSetRunReport,
};

/// The cross-thread state of the `WaitSet` behind `waitset`, reached without a reference
/// to the `WaitSet` itself. `None` for null.
///
/// # Safety
/// `waitset` must be null or a live `WaitSet` handle, live for `'a`.
pub(crate) unsafe fn shared_of<'a>(waitset: *const HyphaWaitSet) -> Option<&'a WaitSetShared> {
    if waitset.is_null() {
        return None;
    }
    // SAFETY: non-null by the check and live by the caller; a place projection borrows
    // only this `Sync` field, written only when the `WaitSet` is built and dropped.
    let shared: &Arc<WaitSetShared> = unsafe { &(*waitset).shared };
    Some(shared)
}

/// A `WaitSet` the calling thread holds for one call: its claim drops with it.
pub(crate) struct ClaimedWaitSet<'a> {
    set: &'a HyphaWaitSet,
    _claim: WaitSetClaim<'a>,
}

impl std::ops::Deref for ClaimedWaitSet<'_> {
    type Target = HyphaWaitSet;

    fn deref(&self) -> &HyphaWaitSet {
        self.set
    }
}

/// The `WaitSet` behind `waitset`, claimed by the calling thread until the result drops.
/// `InvalidArgument` for null, `InvalidState` while another thread is inside a call or a
/// run on it.
///
/// # Safety
/// `waitset` must be null or a live `WaitSet` handle, live for `'a`.
pub(crate) unsafe fn waitset_here<'a>(
    waitset: *const HyphaWaitSet,
) -> Result<ClaimedWaitSet<'a>, HyphaStatus> {
    // SAFETY: the caller's contract is this function's.
    let shared = unsafe { shared_of(waitset) }.ok_or(HyphaStatus::InvalidArgument)?;
    let claim = shared.claim().map_err(HyphaStatus::from)?;
    // SAFETY: live by the caller; the claim keeps every other thread off it, which
    // reaches only `shared` meanwhile, until this result drops.
    let set = unsafe { handle_ref(waitset) }?;
    Ok(ClaimedWaitSet { set, _claim: claim })
}

/// Another owner of the node behind `handle`, for a `WaitSet` on it.
///
/// # Safety
/// `handle` must be a live node handle from `hypha_node_create`.
pub(crate) unsafe fn share_node(handle: *const HyphaNode) -> Arc<HyphaNode> {
    // SAFETY: `handle` comes from `Arc::into_raw` in `hypha_node_create` and is live
    // (`# Safety` of this function), so its strong count is at least one.
    unsafe { Arc::increment_strong_count(handle) };
    // SAFETY: the increment above gives the returned `Arc` its own strong count.
    unsafe { Arc::from_raw(handle) }
}

/// Return this node's `WaitSet`, creating it on first use.
///
/// The node owns it and it stays valid as long as the node; `hypha_node_destroy`
/// releases it with its cycles and every registration context.
///
/// # Safety
/// `node` must be a live node handle. `out` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_node_default_waitset(
    node: *mut HyphaNode,
    out: *mut *mut HyphaWaitSet,
) -> HyphaStatus {
    try_guard(|| {
        if node.is_null() {
            return Err(HyphaStatus::InvalidArgument);
        }
        // SAFETY: writable by the caller's contract; null is refused.
        unsafe { write_out(out, std::ptr::null_mut()) }?;
        // SAFETY: non-null by the check and live by the caller's contract.
        let shared = unsafe { share_node(node) };
        let waitset = with_default_waitset(&shared, |set| std::ptr::from_ref(set).cast_mut())?;
        // SAFETY: as above.
        unsafe { write_out(out, waitset) }
    })
}

/// Attach a registration of any kind (see `HyphaAttachment`) and write its id to `out`.
///
/// `InvalidArgument`: a `kind` other than `HYPHA_ATTACH_SUBSCRIPTION` or
/// `HYPHA_ATTACH_TIMER`, a missing callback, or an uncleared field the kind does not
/// read. Success transfers `context` and `release`, released once at the detach or the
/// node's destruction; a refused attach transfers nothing. `InvalidState`: during a run,
/// or a subscriber another registration dispatches.
///
/// During a run a callback, on the run's thread, may attach a `HYPHA_ATTACH_TIMER` when
/// the node runs on host time or on its own simulated clock (`use_sim_time`): it joins
/// the dispatch before the run's next wait, and its first call comes one period after
/// the attach. Its id lies above every id a registration attached between runs takes.
/// The attach is `InvalidState` from any other thread, for any other kind, and for a
/// timer on a simulated clock driven from outside the node, which needs a native poll.
/// # Safety
/// `waitset` and `attachment` are live; `out` is writable. The subscriber of
/// `attachment` is null or a live handle from `hypha_subscribe_typed`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_waitset_attach(
    waitset: *mut HyphaWaitSet,
    attachment: *const HyphaAttachment,
    out: *mut HyphaAttachmentId,
) -> HyphaStatus {
    try_guard(|| {
        if waitset.is_null() {
            return Err(HyphaStatus::InvalidArgument);
        }
        // SAFETY: readable and writable by the caller's contract; null is refused, and a
        // null `attachment` before anything is written.
        let supplied = unsafe { read_in(attachment) }?;
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, 0) }?;
        // The record is checked before the `WaitSet` is reached. The subscriber handle is an
        // `Arc`; the registration takes one more owner, which a refused attach drops.
        // SAFETY: the `WaitSet` is live by the caller's contract.
        let reach = || unsafe { waitset_here(waitset) }.map_err(|_| Error::InvalidState);
        let id = waitset_attach_foreign::<CCallbacks, _>(reach, &supplied, |subscriber| {
            // SAFETY: the subscriber of `attachment` is a live handle from
            // `hypha_subscribe_typed`, an `Arc::into_raw` (`# Safety` of this function).
            unsafe { Arc::increment_strong_count(subscriber) };
            // SAFETY: the increment above gives the returned `Arc` its own strong count.
            unsafe { Arc::from_raw(subscriber.cast_const()) }
        })?;
        // SAFETY: as above.
        unsafe { write_out(out, id) }
    })
}

/// Remove a registration and release its context.
///
/// From a callback of this `WaitSet` the registration is never dispatched again, and its
/// context is released when the run returns. From another thread during a run:
/// `InvalidState`. An unknown registration: `InvalidArgument`.
///
/// # Safety
/// `waitset` must be a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_waitset_detach(
    waitset: *mut HyphaWaitSet,
    attachment: HyphaAttachmentId,
) -> HyphaStatus {
    // SAFETY: the `WaitSet` is null or live by the caller's contract.
    let set = match unsafe { waitset_here(waitset) } {
        Ok(set) => set,
        Err(status) => return status,
    };
    hypha_node::status::status_of(waitset_detach(&set, attachment))
}

/// Run on the calling thread until a stop or a failure, or for at most `limit_nanos` of
/// host time when it is nonzero (reason `HYPHA_RUN_REASON_DEADLINE`, status `Ok`). A
/// second run of the `WaitSet` returns `InvalidState` and fills no report. A completed
/// invocation returns [`HyphaStatus::Ok`] and fills the report, even when the run itself
/// failed; a nonzero report status is a run failure.
///
/// # Safety
/// `waitset` is live. `out_report` points to one writable [`HyphaWaitSetRunReport`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_waitset_run(
    waitset: *mut HyphaWaitSet,
    limit_nanos: u64,
    out_report: *mut HyphaWaitSetRunReport,
) -> HyphaStatus {
    if out_report.is_null() {
        return HyphaStatus::InvalidArgument;
    }
    // SAFETY: the `WaitSet` is null or live by the caller's contract.
    let set = match unsafe { waitset_here(waitset) } {
        Ok(set) => set,
        Err(status) => return status,
    };
    let limit = (limit_nanos != 0).then(|| Duration::from_nanos(limit_nanos));
    match waitset_run(&set, limit) {
        Ok(report) => {
            // SAFETY: `out_report` is non-null (checked above) and points to one writable
            // report (`# Safety` of this function).
            unsafe { out_report.write(report) };
            HyphaStatus::Ok
        }
        Err(error) => HyphaStatus::from(error),
    }
}

/// Ask a `WaitSet` to stop. Idempotent. With no run in progress it returns
/// `InvalidState` and still records the stop, so the next run returns at once. Null:
/// `InvalidArgument`.
///
/// # Safety
/// `waitset` must be a live handle. Any thread may call it on a running `WaitSet`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_waitset_request_stop(waitset: *mut HyphaWaitSet) -> HyphaStatus {
    // SAFETY: the `WaitSet` is live by the caller's contract.
    let Some(shared) = (unsafe { shared_of(waitset) }) else {
        return HyphaStatus::InvalidArgument;
    };
    stop_status(shared.request_stop())
}

/// Ask the run of a `WaitSet` to end as failed with [`HyphaStatus::ApplicationFailed`].
///
/// Requests the stop as [`hypha_waitset_request_stop`] does, with its return values.
/// The run that ends while it is recorded reports `HYPHA_RUN_REASON_RUNTIME_FAILED` with
/// this status and clears it; recorded before a run, that run fails at once. A cycle
/// step that returns while it is recorded sends none of its staged messages; outputs
/// sent before a request from another thread stay sent.
/// # Safety
/// `waitset` must be a live handle or null. Any thread may call it on a running
/// `WaitSet`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_waitset_request_failure(waitset: *mut HyphaWaitSet) -> HyphaStatus {
    // SAFETY: the `WaitSet` is live by the caller's contract.
    let Some(shared) = (unsafe { shared_of(waitset) }) else {
        return HyphaStatus::InvalidArgument;
    };
    stop_status(shared.request_failure())
}

fn stop_status(requested: Result<bool, Error>) -> HyphaStatus {
    match requested {
        Ok(true) => HyphaStatus::Ok,
        Ok(false) => HyphaStatus::InvalidState,
        // COVERAGE: the stop wake-up fails (`Disconnected`) only when the kernel refuses the wake write or the waiter slot is gone, and the stop handle lives as long as its WaitSet, so no test reaches it; the status goes to the caller.
        Err(error) => HyphaStatus::from(error),
    }
}
