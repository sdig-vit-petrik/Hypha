//! The bridge adapters of `hypha_node::waitset`, and the one C call that still takes a
//! `WaitSet` of its own (`hypha_waitset_attach_subscription`, #939).
//!
//! A `WaitSet` is not `Sync`: a call claims it through its `WaitSetShared` before it
//! forms a reference, so while another thread is inside a call or a run on it, the call
//! is refused there with `InvalidState` (#83).
//!
//! A run is pulled: `waitset_next` hands out one work item as plain data and a token, and
//! `waitset_done` gives it back. The library keeps the item, which owns the sample the data
//! points into, in a slot of the calling thread, keyed by `WaitSet`.

use std::cell::RefCell;
use std::ptr;
use std::sync::Arc;
use std::time::Duration;

#[doc(hidden)]
pub use crate::bridge::{Attached, CycleTime, RunReason, RunReport, Status, Work, WorkKind};
use crate::cycle::{OpenStep, close_step, close_steps_of, open_step};
use crate::subscriber::HyphaDelivery;
use hypha_node::safe::{
    self, Error, Next, WaitSetClaim, WaitSetId, WaitSetShared, Work as NodeWork,
    WorkKind as NodeWorkKind,
};
use hypha_node::waitset::{
    HYPHA_RUN_REASON_DEADLINE, HYPHA_RUN_REASON_RUNTIME_FAILED, HYPHA_RUN_REASON_SETUP_FAILED,
    HYPHA_RUN_REASON_STOPPED,
};
pub use hypha_node::waitset::{HyphaAttachmentId, HyphaWaitSet};

use crate::HyphaStatus;
use crate::boundary::handle_ref;
#[cfg(feature = "testing")]
use crate::boundary::{guard, write_out};
#[cfg(feature = "testing")]
use hypha_node::last_error::refuse;
#[cfg(feature = "testing")]
use hypha_node::safe::waitset_attach_subscription;
#[cfg(feature = "testing")]
use hypha_node::subscriber::HyphaSubscriber;

/// A `WaitSet` of the bridge: the object of a `hypha_node` `WaitSet`, which C++ borrows from
/// its node and never owns. C++ passes it to the C calls that have not moved as a
/// `HyphaWaitSet*`; step 7 of #939 removes that cast.
#[doc(hidden)]
#[repr(transparent)]
pub struct WaitSet(HyphaWaitSet);

impl WaitSet {
    /// The bridge view of `set`: the same object.
    #[doc(hidden)]
    pub fn of(set: &HyphaWaitSet) -> &Self {
        // SAFETY: `WaitSet` is `repr(transparent)` over `HyphaWaitSet`, so a reference to one is
        // a reference to the other with the same lifetime.
        unsafe { &*ptr::from_ref(set).cast::<Self>() }
    }

    /// The C view of this `WaitSet`, for the C calls that have not moved.
    #[doc(hidden)]
    pub fn c_handle(&self) -> *mut HyphaWaitSet {
        ptr::from_ref(&self.0).cast_mut()
    }
}

/// A work item the run has open: from `waitset_next` to `waitset_done`.
struct OpenWork {
    set: WaitSetId,
    work: NodeWork,
    /// The sample of a `Sample` item, which `Work::sample` points to. It is boxed so that it
    /// stays at one address when `OPEN_WORK` grows or moves an entry. Timers and steps hold
    /// none, and only a `testing` build has a `Sample` item.
    delivery: Option<Box<HyphaDelivery>>,
}

impl OpenWork {
    /// The view of the item that `waitset_next` returns: plain values, the sample as a pointer
    /// that stays valid until the item is given back.
    fn view(&mut self) -> Work {
        let item =
            Work { attachment: self.work.attachment(), token: self.work.token(), ..Work::none() };
        match self.work.kind() {
            NodeWorkKind::Sample(delivery) => {
                let held = self.delivery.insert(Box::new(HyphaDelivery::from_view(&delivery)));
                Work {
                    kind: WorkKind::Sample,
                    sample: ptr::from_ref::<HyphaDelivery>(held).cast(),
                    ..item
                }
            }
            NodeWorkKind::Timer { missed_periods } => {
                Work { kind: WorkKind::Timer, missed_periods, ..item }
            }
            NodeWorkKind::Step { cycle, time } => {
                Work { kind: WorkKind::Step, cycle, step_time: time.into(), ..item }
            }
        }
    }
}

impl Work {
    /// Nothing: status `Ok`, kind none, every part cleared.
    const fn none() -> Self {
        Self {
            status: 0,
            kind: WorkKind::None,
            attachment: 0,
            token: 0,
            sample: ptr::null(),
            missed_periods: 0,
            cycle: 0,
            step_time: CycleTime::NONE,
            report: RunReport::NONE,
        }
    }

    /// A refused call: its status code, nothing else.
    fn refused(code: i32) -> Self {
        Self { status: code, ..Self::none() }
    }
}

impl CycleTime {
    const NONE: Self = Self {
        scheduled_nanos: 0,
        callback_start_nanos: 0,
        capture_steady_nanos: 0,
        elapsed_nanos: 0,
        missed_periods: 0,
        has_elapsed: false,
        at_deadline: false,
        at_bell: false,
        message_stamp_nanos: 0,
        message_stamp_valid: false,
    };
}

impl From<hypha_node::cycle::HyphaCycleTime> for CycleTime {
    fn from(time: hypha_node::cycle::HyphaCycleTime) -> Self {
        Self {
            scheduled_nanos: time.scheduled_nanos,
            callback_start_nanos: time.callback_start_nanos,
            capture_steady_nanos: time.capture_steady_nanos,
            elapsed_nanos: time.elapsed_nanos,
            missed_periods: time.missed_periods,
            has_elapsed: time.has_elapsed,
            at_deadline: time.at_deadline,
            at_bell: time.at_bell,
            message_stamp_nanos: time.message_stamp_nanos,
            message_stamp_valid: time.message_stamp_valid,
        }
    }
}

impl RunReport {
    const NONE: Self =
        Self { reason: RunReason::Stopped, status: 0, attachment: 0, slow_callbacks: 0 };
}

impl From<hypha_node::waitset::HyphaWaitSetRunReport> for RunReport {
    fn from(report: hypha_node::waitset::HyphaWaitSetRunReport) -> Self {
        let (reason, status) = match report.reason {
            HYPHA_RUN_REASON_STOPPED => (RunReason::Stopped, report.status),
            HYPHA_RUN_REASON_SETUP_FAILED => (RunReason::SetupFailed, report.status),
            HYPHA_RUN_REASON_RUNTIME_FAILED => (RunReason::RuntimeFailed, report.status),
            HYPHA_RUN_REASON_DEADLINE => (RunReason::Deadline, report.status),
            // `hypha_node` ends a run for these four reasons only: another one is a broken
            // contract of the lower layer and fails the run explicitly.
            _ => (RunReason::RuntimeFailed, Error::Backend as i32),
        };
        Self {
            reason,
            status,
            attachment: report.attachment,
            slow_callbacks: report.slow_callbacks,
        }
    }
}

thread_local! {
    /// The item each `WaitSet` run by this thread has open, from `waitset_next` to
    /// `waitset_done`. This is ownership storage for the view, nothing more: the run itself keeps
    /// the policy.
    static OPEN_WORK: RefCell<Vec<OpenWork>> = const { RefCell::new(Vec::new()) };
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
#[cfg(feature = "testing")]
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
#[cfg(feature = "testing")]
unsafe fn start_attach<'a>(
    waitset: *const HyphaWaitSet,
    out: *mut HyphaAttachmentId,
) -> Result<ClaimedWaitSet<'a>, HyphaStatus> {
    // SAFETY: as the caller guarantees.
    unsafe { write_out(out, 0) }.map_err(|status| refuse(status, "the id output is null"))?;
    // SAFETY: as above.
    unsafe { reach(waitset) }
}

/// Attach a subscription: each sample `subscriber` takes comes out of `waitset_next`
/// as a `Sample` item. The registration shares the subscriber until the detach or
/// the node's destruction; the caller's `hypha_subscriber_destroy` frees only its own handle,
/// and the caller keeps the handle whatever the result. Writes the registration's id to
/// `out`, zero first so that a refusal leaves zero. During a run, from the thread that pulls
/// it, the registration joins at the next `waitset_next`.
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

/// Write the id of an attach to `out`, or turn its error into a status with a reason.
#[cfg(feature = "testing")]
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

/// Attach a timer on framework time: each due period comes out of `waitset_next` as a `Timer`
/// item with the periods missed since the previous one (0 on time). `id` is the registration's,
/// 0 unless `status` is `Ok`.
///
/// Simulated time earlier than the timer has seen fires nothing and ends the run with
/// `ClockRewound`. During a run, from the thread that pulls it, the timer joins at the next
/// `waitset_next`, and its first period comes one period after the attach.
///
/// `InvalidArgument`: a `period_nanos` of zero or above the largest framework duration.
/// `InvalidState`: another thread inside a call or a run on the `WaitSet`. `ResourceLimit`: the
/// registration limit.
#[doc(hidden)]
pub fn waitset_attach_timer(set: &WaitSet, period_nanos: u64) -> Attached {
    hypha_node::last_error::clear();
    let attached = claimed(set)
        .and_then(|set| safe::waitset_attach_timer(&set, Duration::from_nanos(period_nanos)));
    match attached {
        Ok(id) => Attached { status: Status::ok(), id },
        Err(error) => {
            Attached { status: Status::recorded(error, "the WaitSet refused the attach"), id: 0 }
        }
    }
}

/// Remove a registration and release what it owns.
///
/// During a run, from the thread that pulls it, the registration is never handed out again; an
/// item already handed out stays valid until its `waitset_done`. From another thread during a
/// run: `InvalidState`. An unknown registration: `InvalidArgument`.
#[doc(hidden)]
pub fn waitset_detach(set: &WaitSet, attachment: HyphaAttachmentId) -> Status {
    hypha_node::last_error::clear();
    match claimed(set).and_then(|set| safe::waitset_detach(&set, attachment)) {
        Ok(()) => Status::ok(),
        Err(error) => Status::recorded(error, "the WaitSet refused the detach"),
    }
}

/// Hand out the next work item of a run, or its end, as plain data.
///
/// The first call opens a run and claims the `WaitSet` for the calling thread until the run
/// ends; `limit_nanos` is read only then, and a nonzero value ends the run after that much host
/// time (`RunReason::Deadline`, status `Ok`). Zero means no limit. On `Ok`, `kind` is `Sample`,
/// `Timer` or `Step`, an item to work on and then give to `waitset_done` on this thread before
/// the next call (for a step, its `token` names it in the image and emission calls), or `End`,
/// with `report` filling in how the run ended, also when it failed. The next call after an end
/// opens a new run. A call with an item still open ends the run with `InvalidState` in its
/// report. A `Sample` item's `sample` points to its sample until `waitset_done` for `token`.
///
/// The refusal is the status code alone, without a reason: the run loop reports the code.
/// `InvalidState`: a run inside a run, another thread inside a call or a run on the `WaitSet`,
/// or a call from inside a cycle step of this run (the run goes on).
#[doc(hidden)]
pub fn waitset_next(set: &WaitSet, limit_nanos: u64) -> Work {
    let set = match claimed(set) {
        Ok(set) => set,
        Err(error) => return Work::refused(error as i32),
    };
    let limit = (limit_nanos != 0).then(|| Duration::from_nanos(limit_nanos));
    let next = match safe::waitset_next(&set, limit) {
        Ok(next) => next,
        // COVERAGE: only a `next` from inside a step of the run is refused here (another thread
        // is refused by `claimed`), and no test calls `next` from a step.
        Err(error) => return Work::refused(error as i32),
    };
    // An item the caller never gave back is stale: the run it belonged to is over.
    let stale = OPEN_WORK.with_borrow_mut(|open| {
        open.iter().position(|item| item.set == set.id()).map(|index| open.swap_remove(index))
    });
    drop(stale);
    close_steps_of(set.id());
    let view = match next {
        Next::End(report) => Work { kind: WorkKind::End, report: report.into(), ..Work::none() },
        Next::Work(work) => OPEN_WORK.with_borrow_mut(|open| {
            open.push(OpenWork { set: set.id(), work, delivery: None });
            open.last_mut().map_or_else(Work::none, OpenWork::view)
        }),
    };
    if view.kind == WorkKind::Step {
        let held = OpenStep::WaitSet {
            set: ptr::from_ref::<HyphaWaitSet>(&set),
            id: set.id(),
            cycle: view.cycle,
        };
        open_step(view.token, held);
    }
    view
}

/// Give back the work item `token` named, which the caller worked on, and release its sample.
///
/// `result` is a `HyphaStatus` code: 0 goes on with the run, and any other status ends it as
/// failed with that status, reported against the item's registration. For a step, 0 also sends
/// the messages it staged, and any other status returns their loans unsent. A value that is no
/// status ends the run with `InvalidArgument`, and the call returns `InvalidArgument`. To stop
/// the run without failing it, call `waitset_request_stop`.
///
/// Returns a status code: 0, or `InvalidArgument` for a `token` that is not the open item's
/// (the item stays open) or a `result` that is no status, or `InvalidState` when no item is open
/// on this thread for this `WaitSet` or another thread is inside a call or a run on it.
#[doc(hidden)]
pub fn waitset_done(set: &WaitSet, token: u64, result: i32) -> i32 {
    let set = match claimed(set) {
        Ok(set) => set,
        Err(error) => return error as i32,
    };
    let held = OPEN_WORK.with_borrow_mut(|open| {
        let index = open.iter().position(|item| item.set == set.id())?;
        let named = open.get(index).is_some_and(|item| item.work.token() == token);
        Some(if named { Ok(open.swap_remove(index).work) } else { Err(()) })
    });
    let work = match held {
        None => return Error::InvalidState as i32,
        Some(Err(())) => return Error::InvalidArgument as i32,
        Some(Ok(work)) => work,
    };
    close_step(token);
    let known = crate::HyphaStatus::is_status(result);
    let answer = match result {
        0 => Ok(()),
        code if known => Err(Error::from(crate::HyphaStatus::from_i32(code))),
        _ => Err(Error::InvalidArgument),
    };
    match safe::waitset_done(&set, work, answer) {
        // COVERAGE: only a `done` from inside a step of the run is refused here, and no test
        // calls `done` from a step.
        Err(error) => error as i32,
        Ok(()) if !known => Error::InvalidArgument as i32,
        Ok(()) => 0,
    }
}

/// Ask a `WaitSet` to stop. Idempotent. With no run in progress it returns `InvalidState` and
/// still records the stop, so the next run returns at once. Any thread may call it on a running
/// `WaitSet`; it takes no claim.
#[doc(hidden)]
pub fn waitset_request_stop(set: &WaitSet) -> Status {
    requested(set.0.shared.request_stop())
}

/// Ask the run of a `WaitSet` to end as failed with `ApplicationFailed`.
///
/// Requests the stop as `waitset_request_stop` does, with its results. The run that ends while
/// it is recorded reports `RunReason::RuntimeFailed` with this status and clears it; recorded
/// before a run, that run fails at once. A cycle step that returns while it is recorded sends
/// none of its staged messages; outputs sent before a request from another thread stay sent.
#[doc(hidden)]
pub fn waitset_request_failure(set: &WaitSet) -> Status {
    requested(set.0.shared.request_failure())
}

fn requested(requested: Result<bool, Error>) -> Status {
    match requested {
        Ok(true) => Status::ok(),
        Ok(false) => Status::refused(
            Error::InvalidState,
            "no run is in progress: the request is recorded for the next run",
        ),
        // COVERAGE: the stop wake-up fails (`Disconnected`) only when the kernel refuses the wake write or the waiter slot is gone, and the stop handle lives as long as its WaitSet, so no test reaches it; the status goes to the caller.
        Err(error) => Status::refused(error, "the stop could not wake the WaitSet"),
    }
}

/// The `WaitSet` behind `set`, claimed by the calling thread until the result drops.
/// `InvalidState` while another thread is inside a call or a run on it.
fn claimed(set: &WaitSet) -> Result<ClaimedWaitSet<'_>, Error> {
    let claim = set.0.shared.claim()?;
    Ok(ClaimedWaitSet { set: &set.0, _claim: claim })
}
