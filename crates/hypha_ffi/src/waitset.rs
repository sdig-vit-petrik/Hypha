//! The C ABI wrappers of `hypha_node::waitset`, and its C types.
//!
//! A `WaitSet` is not `Sync`: a call claims it through its `WaitSetShared` before it
//! forms a reference, so while another thread is inside a call or a run on it, the call
//! is refused there with `InvalidState` (#83).
//!
//! A run is pulled: `hypha_waitset_next` hands out one work item as plain data and a token,
//! and `hypha_waitset_done` gives it back. The library keeps the item, which owns the sample
//! the data points into, in a slot of the calling thread, keyed by `WaitSet`.

use std::cell::RefCell;
use std::sync::Arc;
use std::time::Duration;

use crate::HyphaStatus;
pub use crate::abi::{
    HYPHA_RUN_REASON_DEADLINE, HYPHA_RUN_REASON_RUNTIME_FAILED, HYPHA_RUN_REASON_SETUP_FAILED,
    HYPHA_RUN_REASON_STOPPED, HYPHA_WORK_END, HYPHA_WORK_SAMPLE, HYPHA_WORK_STEP, HYPHA_WORK_TIMER,
};
use crate::boundary::{guard, handle_ref, try_guard, write_out};
use crate::cycle::HyphaCycleTime;
use crate::cycle::{OpenStep, close_step, close_steps_of, open_step};
pub use crate::subscriber::HyphaDelivery;
pub use crate::value_types::HyphaWaitSetRunReport;
use hypha_node::last_error::refuse;
#[cfg(feature = "testing")]
use hypha_node::safe::waitset_attach_subscription;
use hypha_node::safe::{
    Error, HyphaNode, Next, WaitSetClaim, WaitSetId, WaitSetShared, Work, WorkKind,
    waitset_attach_timer, waitset_detach, waitset_done, waitset_next,
};
#[cfg(feature = "testing")]
use hypha_node::subscriber::HyphaSubscriber;
use hypha_node::waitset::configuration::with_default_waitset;
pub use hypha_node::waitset::{HyphaAttachmentId, HyphaWaitSet};

/// One item `hypha_waitset_next` hands out. Only the parts of its `kind` are filled; the
/// others are zero.
#[repr(C)]
pub struct HyphaWork {
    /// One of the `HYPHA_WORK_*` values. Never zero after a call that returned `Ok`.
    pub kind: u32,
    /// The registration the item belongs to. Zero for `HYPHA_WORK_END`.
    pub attachment: HyphaAttachmentId,
    /// Names the item for `hypha_waitset_done`. Zero for `HYPHA_WORK_END`.
    pub token: u64,
    /// `HYPHA_WORK_SAMPLE`: the sample, valid until `hypha_waitset_done` for `token`.
    pub sample: HyphaDelivery,
    /// `HYPHA_WORK_TIMER`: the periods missed since the previous call, 0 on time.
    pub missed_periods: u64,
    /// `HYPHA_WORK_STEP`: the cycle the step belongs to, the id `hypha_cycle_create` wrote.
    pub cycle: u64,
    /// `HYPHA_WORK_STEP`: the time of the step. `token` names the step in the image and
    /// emission calls until `hypha_waitset_done`.
    pub step_time: HyphaCycleTime,
    /// `HYPHA_WORK_END`: how the run ended.
    pub report: HyphaWaitSetRunReport,
}

impl HyphaWork {
    /// Nothing: kind zero, every part cleared.
    #[must_use]
    pub const fn none() -> Self {
        // SAFETY: zero and a null pointer are valid values of every field.
        unsafe { std::mem::zeroed() }
    }

    /// The C view of `work`, which borrows what its sample holds.
    fn of(work: &Work) -> Self {
        let item = Self { attachment: work.attachment(), token: work.token(), ..Self::none() };
        match work.kind() {
            WorkKind::Sample(delivery) => Self {
                kind: HYPHA_WORK_SAMPLE,
                sample: HyphaDelivery::from_view(&delivery),
                ..item
            },
            WorkKind::Timer { missed_periods } => {
                Self { kind: HYPHA_WORK_TIMER, missed_periods, ..item }
            }
            WorkKind::Step { cycle, time } => {
                Self { kind: HYPHA_WORK_STEP, cycle, step_time: time.into(), ..item }
            }
        }
    }
}

thread_local! {
    /// The item each `WaitSet` run by this thread has open, from `hypha_waitset_next` to
    /// `hypha_waitset_done`. This is ownership storage for the C view, nothing more: the run
    /// itself keeps the policy.
    static OPEN_WORK: RefCell<Vec<(WaitSetId, Work)>> = const { RefCell::new(Vec::new()) };
}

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

/// As [`waitset_here`], and a null `waitset` records its reason; the claim records its own.
///
/// # Safety
/// `waitset` must be null or a live `WaitSet` handle, live for `'a`.
unsafe fn reach<'a>(waitset: *const HyphaWaitSet) -> Result<ClaimedWaitSet<'a>, HyphaStatus> {
    if waitset.is_null() {
        return Err(refuse(HyphaStatus::InvalidArgument, "the WaitSet is null"));
    }
    // SAFETY: the caller's contract is this function's.
    unsafe { waitset_here(waitset) }
}

/// What an attach starts with: zero the id `out` (so a refusal leaves
/// zero) and reach the `WaitSet`.
///
/// # Safety
/// `waitset` is null or live. `out` is null or writable.
unsafe fn start_attach<'a>(
    waitset: *const HyphaWaitSet,
    out: *mut HyphaAttachmentId,
) -> Result<ClaimedWaitSet<'a>, HyphaStatus> {
    // SAFETY: as the caller guarantees.
    unsafe { write_out(out, 0) }.map_err(|status| refuse(status, "the id output is null"))?;
    // SAFETY: as above.
    unsafe { reach(waitset) }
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
/// releases it with its cycles and registrations.
///
/// # Safety
/// `node` must be a live node handle. `out` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_node_default_waitset(
    node: *mut HyphaNode,
    out: *mut *mut HyphaWaitSet,
) -> HyphaStatus {
    try_guard("hypha_node_default_waitset", || {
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

/// Attach a subscription: each sample `subscriber` takes comes out of `hypha_waitset_next`
/// as a `HYPHA_WORK_SAMPLE` item. The registration shares the subscriber until the detach or
/// the node's destruction; the caller's `hypha_subscriber_destroy` frees only its own handle,
/// and the caller keeps the handle whatever the result. Writes the registration's id to
/// `out`, zero first so that a refusal leaves zero. During a run, from the thread that pulls
/// it, the registration joins at the next `hypha_waitset_next`.
///
/// `InvalidArgument`: a null `waitset`, `subscriber` or `out`. `InvalidState`: another thread
/// inside a call or a run on the `WaitSet`, or a subscriber another registration dispatches. `InvalidOperation`: a subscriber an
/// owning receive claimed. `ResourceLimit`: the registration limit.
///
/// # Safety
/// `waitset` is live. `subscriber` is a live handle from `hypha_subscribe_typed`. `out` is
/// writable.
///
/// The function exists in a build with the `testing` feature only: a node reads its inputs
/// through the sources of its cycles (`hypha_input_source_create`).
#[cfg(feature = "testing")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_waitset_attach_subscription(
    waitset: *mut HyphaWaitSet,
    subscriber: *mut HyphaSubscriber,
    out: *mut HyphaAttachmentId,
) -> HyphaStatus {
    guard("hypha_waitset_attach_subscription", || {
        // SAFETY: the `WaitSet` is null or live and `out` is null or writable (`# Safety` above).
        let set = match unsafe { start_attach(waitset, out) } {
            Ok(set) => set,
            Err(status) => return status,
        };
        if subscriber.is_null() {
            return refuse(HyphaStatus::InvalidArgument, "the subscriber is null");
        }
        // SAFETY: `subscriber` is a live handle from `hypha_subscribe_typed`, an `Arc::into_raw`
        // (`# Safety` of this function); the registration takes one more owner, which a refused
        // attach drops.
        unsafe { Arc::increment_strong_count(subscriber) };
        // SAFETY: the increment above gives the returned `Arc` its own strong count.
        let shared = unsafe { Arc::from_raw(subscriber.cast_const()) };
        attached(waitset_attach_subscription(&set, shared), out)
    })
}

/// Attach a timer on framework time: each due period comes out of `hypha_waitset_next` as a
/// `HYPHA_WORK_TIMER` item with the periods missed since the previous one (0 on time). Writes
/// the registration's id to `out`, zero first so that a refusal leaves zero.
///
/// Simulated time earlier than the timer has seen fires nothing and ends the run with
/// `ClockRewound`. During a run, from the thread that pulls it, the timer joins at the next
/// `hypha_waitset_next`, and its first period comes one period after the attach.
///
/// `InvalidArgument`: a null `waitset` or `out`, a `period_nanos` of zero or above the largest
/// framework duration. `InvalidState`: another thread inside a call or a run on the
/// `WaitSet`. `ResourceLimit`: the registration limit.
///
/// # Safety
/// `waitset` is live. `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_waitset_attach_timer(
    waitset: *mut HyphaWaitSet,
    period_nanos: u64,
    out: *mut HyphaAttachmentId,
) -> HyphaStatus {
    guard("hypha_waitset_attach_timer", || {
        // SAFETY: the `WaitSet` is null or live and `out` is null or writable (`# Safety` above).
        let set = match unsafe { start_attach(waitset, out) } {
            Ok(set) => set,
            Err(status) => return status,
        };
        attached(waitset_attach_timer(&set, Duration::from_nanos(period_nanos)), out)
    })
}

/// Write the id of an attach to `out`, or turn its error into a status with a reason.
fn attached(result: Result<HyphaAttachmentId, Error>, out: *mut HyphaAttachmentId) -> HyphaStatus {
    match result {
        Ok(id) => {
            // SAFETY: `out` is checked as writable by both callers before the attach.
            match unsafe { write_out(out, id) } {
                Ok(()) => HyphaStatus::Ok,
                // COVERAGE: both callers check `out` as writable before the attach.
                Err(status) => status,
            }
        }
        Err(error) => refuse(HyphaStatus::from(error), "the WaitSet refused the attach"),
    }
}

/// Remove a registration and release what it owns.
///
/// During a run, from the thread that pulls it, the registration is never handed out again;
/// an item already handed out stays valid until its `hypha_waitset_done`. From another thread
/// during a run: `InvalidState`. An unknown registration: `InvalidArgument`.
///
/// # Safety
/// `waitset` must be a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_waitset_detach(
    waitset: *mut HyphaWaitSet,
    attachment: HyphaAttachmentId,
) -> HyphaStatus {
    guard("hypha_waitset_detach", || {
        // SAFETY: the `WaitSet` is null or live by the caller's contract.
        let set = match unsafe { reach(waitset) } {
            Ok(set) => set,
            Err(status) => return status,
        };
        match waitset_detach(&set, attachment) {
            Ok(()) => HyphaStatus::Ok,
            Err(error) => refuse(HyphaStatus::from(error), "the WaitSet refused the detach"),
        }
    })
}

/// Hand out the next work item of a run, or its end, as plain data in `out`.
///
/// The first call opens a run and claims the `WaitSet` for the calling thread until the run
/// ends; `limit_nanos` is read only then, and a nonzero value ends the run after that much
/// host time (`HYPHA_RUN_REASON_DEADLINE`, status `Ok`). Zero means no limit. `out` is zeroed
/// first. On `Ok`, `out->kind` is `HYPHA_WORK_SAMPLE`, `HYPHA_WORK_TIMER` or `HYPHA_WORK_STEP`,
/// an item to work on and then give to `hypha_waitset_done` on this thread before the next
/// call (for a step, its `token` names it in the image and emission calls), or
/// `HYPHA_WORK_END`, with `out->report` filling in how the run ended, also when it failed. The
/// next call after an end opens a new run. A call with an item still open ends the run with
/// `InvalidState` in its report.
///
/// `InvalidArgument`: a null `waitset` or `out`. `InvalidState`: a run inside a run, another
/// thread inside a call or a run on the `WaitSet`, or a call from inside a cycle step of this
/// run (the run goes on).
///
/// # Safety
/// `waitset` is live. `out` points to one writable `HyphaWork`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_waitset_next(
    waitset: *mut HyphaWaitSet,
    limit_nanos: u64,
    out: *mut HyphaWork,
) -> HyphaStatus {
    guard("hypha_waitset_next", || {
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        if let Err(status) = unsafe { write_out(out, HyphaWork::none()) } {
            return refuse(status, "the work output is null");
        }
        // SAFETY: the `WaitSet` is null or live by the caller's contract.
        let set = match unsafe { reach(waitset) } {
            Ok(set) => set,
            Err(status) => return status,
        };
        let limit = (limit_nanos != 0).then(|| Duration::from_nanos(limit_nanos));
        let next = match waitset_next(&set, limit) {
            Ok(next) => next,
            // COVERAGE: only a `next` from inside a step of the run is refused here (another
            // thread is refused by `reach`), and no test calls `next` from a step.
            Err(error) => return refuse(HyphaStatus::from(error), "the WaitSet refused the run"),
        };
        // An item the caller never gave back is stale: the run it belonged to is over.
        let stale = OPEN_WORK.with_borrow_mut(|open| {
            open.iter().position(|(id, _)| *id == set.id()).map(|index| open.swap_remove(index))
        });
        drop(stale);
        close_steps_of(set.id());
        let view = match next {
            Next::End(report) => {
                HyphaWork { kind: HYPHA_WORK_END, report: report.into(), ..HyphaWork::none() }
            }
            Next::Work(work) => OPEN_WORK.with_borrow_mut(|open| {
                open.push((set.id(), work));
                open.last().map_or_else(HyphaWork::none, |(_, work)| HyphaWork::of(work))
            }),
        };
        if view.kind == HYPHA_WORK_STEP {
            let held = OpenStep::WaitSet {
                set: std::ptr::from_ref::<HyphaWaitSet>(&set),
                id: set.id(),
                cycle: view.cycle,
            };
            open_step(view.token, held);
        }
        // SAFETY: `out` was checked as writable above.
        unsafe { out.write(view) };
        HyphaStatus::Ok
    })
}

/// Give back the work item `token` named, which the caller worked on, and release its
/// sample.
///
/// `result` is a `HyphaStatus` value: `HYPHA_STATUS_OK` goes on with the run, and any other
/// status ends it as failed with that status, reported against the item's registration. For a
/// step, `OK` also sends the messages it staged, and any other status returns their loans
/// unsent. A
/// value that is no status ends the run with `InvalidArgument`, and the call returns
/// `InvalidArgument`. To stop the run without failing it, call `hypha_waitset_request_stop`.
///
/// `InvalidArgument`: a null `waitset`, a `token` that is not the open item's (the item
/// stays open), or a `result` that is no status. `InvalidState`: no item is open on this
/// thread for this `WaitSet`, or another thread is inside a call or a run on it.
///
/// # Safety
/// `waitset` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_waitset_done(
    waitset: *mut HyphaWaitSet,
    token: u64,
    result: i32,
) -> HyphaStatus {
    guard("hypha_waitset_done", || {
        // SAFETY: the `WaitSet` is null or live by the caller's contract.
        let set = match unsafe { reach(waitset) } {
            Ok(set) => set,
            Err(status) => return status,
        };
        let held = OPEN_WORK.with_borrow_mut(|open| {
            let index = open.iter().position(|(id, _)| *id == set.id())?;
            let named = open.get(index).is_some_and(|(_, work)| work.token() == token);
            Some(if named { Ok(open.swap_remove(index).1) } else { Err(()) })
        });
        let work = match held {
            None => {
                return refuse(
                    HyphaStatus::InvalidState,
                    "no work item is open on this thread for this WaitSet",
                );
            }
            Some(Err(())) => {
                return refuse(HyphaStatus::InvalidArgument, "the token is not the open item's");
            }
            Some(Ok(work)) => work,
        };
        close_step(token);
        let known = HyphaStatus::is_status(result);
        let answer = match result {
            0 => Ok(()),
            code if known => Err(Error::from(HyphaStatus::from_i32(code))),
            _ => Err(Error::InvalidArgument),
        };
        match waitset_done(&set, work, answer) {
            // COVERAGE: only a `done` from inside a step of the run is refused here, and no
            // test calls `done` from a step.
            Err(error) => refuse(HyphaStatus::from(error), "the WaitSet refused the item"),
            Ok(()) if !known => refuse(HyphaStatus::InvalidArgument, "the result is no status"),
            Ok(()) => HyphaStatus::Ok,
        }
    })
}

/// Ask a `WaitSet` to stop. Idempotent. With no run in progress it returns
/// `InvalidState` and still records the stop, so the next run returns at once. Null:
/// `InvalidArgument`.
///
/// # Safety
/// `waitset` must be a live handle. Any thread may call it on a running `WaitSet`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_waitset_request_stop(waitset: *mut HyphaWaitSet) -> HyphaStatus {
    guard("hypha_waitset_request_stop", || {
        // SAFETY: the `WaitSet` is live by the caller's contract.
        let Some(shared) = (unsafe { shared_of(waitset) }) else {
            return HyphaStatus::InvalidArgument;
        };
        stop_status(shared.request_stop())
    })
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
    guard("hypha_waitset_request_failure", || {
        // SAFETY: the `WaitSet` is live by the caller's contract.
        let Some(shared) = (unsafe { shared_of(waitset) }) else {
            return HyphaStatus::InvalidArgument;
        };
        stop_status(shared.request_failure())
    })
}

fn stop_status(requested: Result<bool, Error>) -> HyphaStatus {
    match requested {
        Ok(true) => HyphaStatus::Ok,
        Ok(false) => HyphaStatus::InvalidState,
        // COVERAGE: the stop wake-up fails (`Disconnected`) only when the kernel refuses the wake write or the waiter slot is gone, and the stop handle lives as long as its WaitSet, so no test reaches it; the status goes to the caller.
        Err(error) => HyphaStatus::from(error),
    }
}
