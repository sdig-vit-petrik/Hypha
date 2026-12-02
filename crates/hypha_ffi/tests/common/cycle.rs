//! The raw cycle calls the boundary tests repeat: create, bind, commit and read back. A
//! changed C signature is absorbed here.
#![allow(clippy::expect_used, reason = "a refused setup call is a test failure")]

use std::ffi::c_void;
use std::ptr;

use hypha_ffi::waitset::{
    HYPHA_ACTION_CONTINUE, HyphaCallbackResult, HyphaWaitSetRunReport, hypha_waitset_run,
};
use hypha_ffi::*;

use super::c_text;

/// The answer of a step that goes on.
pub(crate) const CONTINUE: HyphaCallbackResult =
    HyphaCallbackResult { action: HYPHA_ACTION_CONTINUE, status: 0 };

/// A step that does nothing.
pub(crate) extern "C" fn empty_step(
    _image: *const HyphaCycleImage,
    _time: *const HyphaCycleTime,
    _emission: *mut HyphaCycleEmission,
    _context: *mut c_void,
) -> HyphaCallbackResult {
    CONTINUE
}

/// `hypha_cycle_create` on `waitset`: its status and the handle it wrote.
///
/// # Safety
/// `waitset` is null or live; `context` outlives the cycle as `step` and `release` expect.
pub(crate) unsafe fn try_create(
    waitset: *mut HyphaWaitSet,
    name: &str,
    period_nanos: u64,
    step: HyphaCycleStep,
    context: *mut c_void,
    release: HyphaContextRelease,
) -> (HyphaStatus, *mut HyphaCycle) {
    let name = c_text(name);
    let mut cycle = ptr::null_mut();
    // SAFETY: the handles are live, as the caller promises.
    let status = unsafe {
        hypha_cycle_create(
            waitset,
            name.as_ptr(),
            name.as_bytes().len(),
            period_nanos,
            step,
            context,
            release,
            &raw mut cycle,
        )
    };
    (status, cycle)
}

/// A cycle that `step` runs with `context`, which the test releases itself.
///
/// # Safety
/// As [`try_create`].
pub(crate) unsafe fn create(
    waitset: *mut HyphaWaitSet,
    name: &str,
    period_nanos: u64,
    step: HyphaCycleStep,
    context: *mut c_void,
) -> *mut HyphaCycle {
    // SAFETY: the handles are live, as the caller promises.
    let (status, cycle) = unsafe { try_create(waitset, name, period_nanos, step, context, None) };
    assert_eq!(status, HyphaStatus::Ok, "cycle '{name}'");
    cycle
}

/// An input source of `waitset` over `subscriber`; null is an unwired input.
///
/// # Safety
/// `waitset` is live; `subscriber` is null or a live handle, which the source takes.
pub(crate) unsafe fn source(
    waitset: *mut HyphaWaitSet,
    subscriber: *mut HyphaSubscriber,
) -> *mut HyphaInputSource {
    let mut source = ptr::null_mut();
    // SAFETY: the handles are live, as the caller promises.
    let status = unsafe { hypha_input_source_create(waitset, subscriber, &raw mut source) };
    assert_eq!(status, HyphaStatus::Ok);
    source
}

/// Bind `source` to `cycle` as a required input in `mode` taking `per_step` samples.
///
/// # Safety
/// `cycle` and `source` are live.
pub(crate) unsafe fn bind_input(
    cycle: *mut HyphaCycle,
    source: *mut HyphaInputSource,
    mode: HyphaCycleInputMode,
    per_step: usize,
) -> u32 {
    let options = HyphaCycleBindingOptions {
        mode: mode as u32,
        max_samples_per_iteration: per_step,
        optional: 0,
    };
    let mut index = u32::MAX;
    let status =
        // SAFETY: the handles are live, as the caller promises.
        unsafe { hypha_cycle_bind_input(cycle, source, &raw const options, &raw mut index) };
    assert_eq!(status, HyphaStatus::Ok);
    index
}

/// Bind `publisher` to `cycle` as an output of `messages` a step; the cycle takes it.
///
/// # Safety
/// `cycle` and `publisher` are live.
pub(crate) unsafe fn bind_output(
    cycle: *mut HyphaCycle,
    publisher: *mut HyphaPublisher,
    messages: u32,
) -> u32 {
    let mut index = u32::MAX;
    // SAFETY: the handles are live, as the caller promises.
    let status = unsafe { hypha_cycle_bind_output(cycle, publisher, messages, &raw mut index) };
    assert_eq!(status, HyphaStatus::Ok);
    index
}

/// Commit `cycle`.
///
/// # Safety
/// `cycle` is live.
pub(crate) unsafe fn commit(cycle: *mut HyphaCycle) {
    // SAFETY: the handles are live, as the caller promises.
    assert_eq!(unsafe { hypha_cycle_commit(cycle) }, HyphaStatus::Ok);
}

/// The health of `cycle`.
///
/// # Safety
/// `cycle` is live.
pub(crate) unsafe fn health(cycle: *const HyphaCycle) -> HyphaCycleHealth {
    let mut health = HyphaCycleHealth::default();
    // SAFETY: the handles are live, as the caller promises.
    assert_eq!(unsafe { hypha_cycle_health(cycle, &raw mut health) }, HyphaStatus::Ok);
    health
}

/// Binding `index` of `cycle` as the last finished step saw it.
///
/// # Safety
/// `cycle` is live.
pub(crate) unsafe fn binding(cycle: *const HyphaCycle, index: u32) -> HyphaCycleBindingView {
    let mut view = HyphaCycleBindingView::default();
    // SAFETY: the handles are live, as the caller promises.
    assert_eq!(unsafe { hypha_cycle_binding(cycle, index, &raw mut view) }, HyphaStatus::Ok);
    view
}

/// Binding `index` of `image` in a step, or the refusal.
///
/// # Safety
/// `image` is null or the image of the running step.
pub(crate) unsafe fn image_binding(
    image: *const HyphaCycleImage,
    index: u32,
) -> Result<HyphaCycleBindingView, HyphaStatus> {
    let mut view = HyphaCycleBindingView::default();
    // SAFETY: the handles are live, as the caller promises.
    match unsafe { hypha_cycle_image_binding(image, index, &raw mut view) } {
        HyphaStatus::Ok => Ok(view),
        refused => Err(refused),
    }
}

/// Run `waitset` for `nanos` and return the report, whatever the run ended with.
///
/// # Safety
/// `waitset` is live.
pub(crate) unsafe fn run(waitset: *mut HyphaWaitSet, nanos: u64) -> HyphaWaitSetRunReport {
    let mut report =
        HyphaWaitSetRunReport { reason: 0, status: 0, attachment: 0, slow_callbacks: 0 };
    // SAFETY: the handles are live, as the caller promises.
    assert_eq!(unsafe { hypha_waitset_run(waitset, nanos, &raw mut report) }, HyphaStatus::Ok);
    report
}

/// Run `waitset` in 10 ms slices until `done` holds; false when only a hang would end it.
///
/// # Safety
/// `waitset` is live.
pub(crate) unsafe fn run_until(waitset: *mut HyphaWaitSet, mut done: impl FnMut() -> bool) -> bool {
    let began = std::time::Instant::now();
    while !done() {
        if began.elapsed() >= super::HANG_LIMIT {
            return false;
        }
        // SAFETY: the handles are live, as the caller promises.
        unsafe { run(waitset, 10_000_000) };
    }
    true
}

extern "C" fn no_interval(_missed: u64, _context: *mut c_void) -> HyphaCallbackResult {
    CONTINUE
}

/// How many more registrations `waitset` takes: timers are attached up to the limit, then
/// detached again.
///
/// # Safety
/// `waitset` is live and not running.
pub(crate) unsafe fn spare_registrations(waitset: *mut HyphaWaitSet) -> usize {
    let record = super::attach::timer(1_000_000_000, Some(no_interval), ptr::null_mut(), None);
    let mut accepted = Vec::new();
    loop {
        let mut id = 0;
        // SAFETY: `waitset` is live by the caller; `record` and `id` are locals.
        let status = unsafe {
            hypha_ffi::waitset::hypha_waitset_attach(waitset, &raw const record, &raw mut id)
        };
        if status == HyphaStatus::ResourceLimit {
            break;
        }
        assert_eq!(status, HyphaStatus::Ok, "an attach below the limit is accepted");
        accepted.push(id);
    }
    for id in &accepted {
        // SAFETY: as above; `id` was just attached.
        let detached = unsafe { hypha_ffi::waitset::hypha_waitset_detach(waitset, *id) };
        assert_eq!(detached, HyphaStatus::Ok);
    }
    accepted.len()
}
