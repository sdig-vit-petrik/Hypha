//! The pull side of a `WaitSet` for the boundary tests: the calls of the bridge on a C handle, and
//! a run over `waitset_next` and `waitset_done` that serves each item with a Rust closure.

use hypha_ffi::waitset::{self, *};
use hypha_ffi::*;

/// The bridge view of the C handle of a live `WaitSet`.
///
/// # Safety
/// `waitset` is live.
unsafe fn view<'a>(waitset: *mut HyphaWaitSet) -> &'a WaitSet {
    // SAFETY: live by the caller.
    WaitSet::of(unsafe { &*waitset })
}

/// The status a call of the bridge answered with.
pub(crate) fn status_of(code: i32) -> HyphaStatus {
    HyphaStatus::from_i32(code)
}

/// `waitset_attach_timer`: the answer with its reason.
///
/// # Safety
/// `waitset` is live.
pub(crate) unsafe fn attach_timer_answer(
    waitset: *mut HyphaWaitSet,
    period_nanos: u64,
) -> Attached {
    // SAFETY: live by the caller.
    waitset::waitset_attach_timer(unsafe { view(waitset) }, period_nanos)
}

/// `waitset_attach_timer`: its status and the id it answered, which is 0 for a refusal.
///
/// # Safety
/// `waitset` is live.
pub(crate) unsafe fn attach_timer(
    waitset: *mut HyphaWaitSet,
    period_nanos: u64,
) -> (HyphaStatus, HyphaAttachmentId) {
    // SAFETY: live by the caller.
    let attached = unsafe { attach_timer_answer(waitset, period_nanos) };
    (status_of(attached.status.code), attached.id)
}

/// `hypha_waitset_attach_subscription`: its status and the id it wrote, which starts as 77 so
/// that a refusal that does not zero it shows.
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

/// `waitset_detach`.
///
/// # Safety
/// `waitset` is live.
pub(crate) unsafe fn detach(
    waitset: *mut HyphaWaitSet,
    attachment: HyphaAttachmentId,
) -> HyphaStatus {
    // SAFETY: live by the caller.
    status_of(waitset::waitset_detach(unsafe { view(waitset) }, attachment).code)
}

/// `waitset_request_stop`.
///
/// # Safety
/// `waitset` is live.
pub(crate) unsafe fn request_stop(waitset: *mut HyphaWaitSet) -> HyphaStatus {
    // SAFETY: live by the caller.
    status_of(waitset::waitset_request_stop(unsafe { view(waitset) }).code)
}

/// `waitset_request_failure`.
///
/// # Safety
/// `waitset` is live.
pub(crate) unsafe fn request_failure(waitset: *mut HyphaWaitSet) -> HyphaStatus {
    // SAFETY: live by the caller.
    status_of(waitset::waitset_request_failure(unsafe { view(waitset) }).code)
}

/// `waitset_next`: its status and the item.
///
/// # Safety
/// `waitset` is live.
pub(crate) unsafe fn next(waitset: *mut HyphaWaitSet, limit_nanos: u64) -> (HyphaStatus, Work) {
    // SAFETY: live by the caller.
    let work = waitset::waitset_next(unsafe { view(waitset) }, limit_nanos);
    (status_of(work.status), work)
}

/// `waitset_done`.
///
/// # Safety
/// `waitset` is live.
pub(crate) unsafe fn done(waitset: *mut HyphaWaitSet, token: u64, result: i32) -> HyphaStatus {
    // SAFETY: live by the caller.
    status_of(waitset::waitset_done(unsafe { view(waitset) }, token, result))
}

/// The sample of a `Sample` item: the `HyphaDelivery` its pointer names, which stays valid until
/// `waitset_done` for the item.
#[expect(
    clippy::cast_ptr_alignment,
    reason = "the pointer of a `Sample` item is that of a `HyphaDelivery`, which the bridge types as bytes"
)]
pub(crate) fn sample_of(work: &Work) -> &HyphaDelivery {
    assert_eq!(work.kind, WorkKind::Sample);
    // SAFETY: a `Sample` item points at its delivery, which the library keeps until `done`.
    unsafe { &*work.sample.cast::<HyphaDelivery>() }
}

/// Run `waitset` until its run ends, at most `limit_nanos` (zero: no limit): `serve` answers
/// each item with the status that `waitset_done` takes, `Ok` to go on. Returns the report.
///
/// # Safety
/// `waitset` is live.
pub(crate) unsafe fn run_with(
    waitset: *mut HyphaWaitSet,
    limit_nanos: u64,
    mut serve: impl FnMut(&Work) -> HyphaStatus,
) -> RunReport {
    loop {
        // SAFETY: `waitset` is live by the caller.
        let (status, work) = unsafe { next(waitset, limit_nanos) };
        assert_eq!(status, HyphaStatus::Ok, "a call of the run");
        if work.kind == WorkKind::End {
            return work.report;
        }
        let answer = serve(&work);
        // SAFETY: as above.
        let given_back = unsafe { done(waitset, work.token, answer as i32) };
        assert_eq!(given_back, HyphaStatus::Ok, "the item is given back");
    }
}

/// [`run_with`] for a run whose items need no work.
///
/// # Safety
/// `waitset` is live.
pub(crate) unsafe fn run_idle(waitset: *mut HyphaWaitSet, limit_nanos: u64) -> RunReport {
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
    mut serve: impl FnMut(&Work) -> HyphaStatus,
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
