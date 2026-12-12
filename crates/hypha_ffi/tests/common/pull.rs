//! The pull side of a `WaitSet` for the boundary tests: the attaches, and a run over
//! `hypha_waitset_next` and `hypha_waitset_done` that serves each item with a Rust closure.

use hypha_ffi::waitset::*;
use hypha_ffi::*;

/// A run report that no refused call may fill.
pub(crate) const UNFILLED: HyphaWaitSetRunReport =
    HyphaWaitSetRunReport { reason: 9, status: 9, attachment: 9, slow_callbacks: 9 };

/// `hypha_waitset_attach_timer`: its status and the id it wrote, which starts as 77 so that a
/// refusal that does not zero it shows.
///
/// # Safety
/// `waitset` is live.
pub(crate) unsafe fn attach_timer(
    waitset: *mut HyphaWaitSet,
    period_nanos: u64,
) -> (HyphaStatus, HyphaAttachmentId) {
    let mut id: HyphaAttachmentId = 77;
    // SAFETY: `waitset` is live by the caller; `id` is a local.
    let status = unsafe { hypha_waitset_attach_timer(waitset, period_nanos, &raw mut id) };
    (status, id)
}

/// `hypha_waitset_attach_subscription`: its status and the id it wrote, as for a timer.
///
/// # Safety
/// `waitset` and `subscriber` are live.
pub(crate) unsafe fn attach_subscription(
    waitset: *mut HyphaWaitSet,
    subscriber: *mut HyphaSubscriber,
) -> (HyphaStatus, HyphaAttachmentId) {
    let mut id: HyphaAttachmentId = 77;
    // SAFETY: the handles are live by the caller; `id` is a local.
    let status = unsafe { hypha_waitset_attach_subscription(waitset, subscriber, &raw mut id) };
    (status, id)
}

/// `hypha_waitset_next`: its status and the item it wrote.
///
/// # Safety
/// `waitset` is live.
pub(crate) unsafe fn next(
    waitset: *mut HyphaWaitSet,
    limit_nanos: u64,
) -> (HyphaStatus, HyphaWork) {
    let mut work = HyphaWork::none();
    // SAFETY: `waitset` is live by the caller; `work` is a local.
    let status = unsafe { hypha_waitset_next(waitset, limit_nanos, &raw mut work) };
    (status, work)
}

/// Run `waitset` until its run ends, at most `limit_nanos` (zero: no limit): `serve` answers
/// each item with the status that `hypha_waitset_done` takes, `Ok` to go on. Returns the report.
///
/// # Safety
/// `waitset` is live.
pub(crate) unsafe fn run_with(
    waitset: *mut HyphaWaitSet,
    limit_nanos: u64,
    mut serve: impl FnMut(&HyphaWork) -> HyphaStatus,
) -> HyphaWaitSetRunReport {
    loop {
        // SAFETY: `waitset` is live by the caller.
        let (status, work) = unsafe { next(waitset, limit_nanos) };
        assert_eq!(status, HyphaStatus::Ok, "a call of the run");
        if work.kind == HYPHA_WORK_END {
            return work.report;
        }
        let answer = serve(&work);
        // SAFETY: as above.
        let done = unsafe { hypha_waitset_done(waitset, work.token, answer as i32) };
        assert_eq!(done, HyphaStatus::Ok, "the item is given back");
    }
}

/// [`run_with`] for a run whose items need no work.
///
/// # Safety
/// `waitset` is live.
pub(crate) unsafe fn run_idle(
    waitset: *mut HyphaWaitSet,
    limit_nanos: u64,
) -> HyphaWaitSetRunReport {
    // SAFETY: as the caller guarantees.
    unsafe { run_with(waitset, limit_nanos, |_| HyphaStatus::Ok) }
}

/// Run `waitset` in 10 ms slices, serving each item with `serve`, until `done` holds; false
/// when only a hang would end it.
///
/// # Safety
/// `waitset` is live.
pub(crate) unsafe fn run_until_serving(
    waitset: *mut HyphaWaitSet,
    mut done: impl FnMut() -> bool,
    mut serve: impl FnMut(&HyphaWork) -> HyphaStatus,
) -> bool {
    let began = std::time::Instant::now();
    while !done() {
        if began.elapsed() >= super::HANG_LIMIT {
            return false;
        }
        // SAFETY: as the caller guarantees.
        unsafe { run_with(waitset, 10_000_000, &mut serve) };
    }
    true
}
