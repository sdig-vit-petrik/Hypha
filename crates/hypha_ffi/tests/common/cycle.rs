//! The raw cycle calls the boundary tests repeat: create, bind, commit and read back. A
//! changed C signature is absorbed here.

use std::ptr;

use hypha_ffi::waitset::HyphaWaitSetRunReport;
use hypha_ffi::*;

use super::c_text;

/// `hypha_cycle_create` on `waitset`: its status and the handle it wrote.
///
/// # Safety
/// `waitset` is null or live.
pub(crate) unsafe fn try_create(
    waitset: *mut HyphaWaitSet,
    name: &str,
    period_nanos: u64,
) -> (HyphaStatus, *mut HyphaCycle) {
    let name = c_text(name);
    let mut cycle = ptr::null_mut();
    let mut id = 0;
    // SAFETY: the handles are live, as the caller promises.
    let status = unsafe {
        hypha_cycle_create(
            waitset,
            name.as_ptr(),
            name.as_bytes().len(),
            period_nanos,
            &raw mut cycle,
            &raw mut id,
        )
    };
    (status, cycle)
}

/// A cycle of `waitset`.
///
/// # Safety
/// As [`try_create`].
pub(crate) unsafe fn create(
    waitset: *mut HyphaWaitSet,
    name: &str,
    period_nanos: u64,
) -> *mut HyphaCycle {
    // SAFETY: the handles are live, as the caller promises.
    let (status, cycle) = unsafe { try_create(waitset, name, period_nanos) };
    assert_eq!(status, HyphaStatus::Ok, "cycle '{name}'");
    cycle
}

/// One host step of `cycle` outside a run: `work` runs between its begin and its end, on the
/// token of the step and its time, and returns what the step answers. The status the step
/// gives the run: `Ok`, or the status that fails it.
///
/// # Safety
/// `cycle` is a live handle, and no run of its `WaitSet` is open.
pub(crate) unsafe fn tick(
    cycle: *mut HyphaCycle,
    work: impl FnOnce(HyphaStep, &HyphaCycleTime) -> HyphaStatus,
) -> HyphaStatus {
    // SAFETY: as the caller promises.
    let (step, start) = match unsafe { cycle_tick_open(cycle, 0) } {
        Ok(opened) => opened,
        Err(status) => return status,
    };
    let answer = start.time.map_or(HyphaStatus::Ok, |time| work(step, &time.into()));
    // SAFETY: as the caller promises.
    unsafe { cycle_tick_close(cycle, step, answer) }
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

/// The caller's `size` for `HyphaCycleState`.
pub(crate) fn head_size() -> u32 {
    u32::try_from(size_of::<HyphaCycleState>()).expect("the struct is small")
}

/// The caller's `size` for `HyphaInputState`.
pub(crate) fn input_size() -> u32 {
    u32::try_from(size_of::<HyphaInputState>()).expect("the struct is small")
}

/// The state of `cycle`: its head and one state per input, read in the two calls the contract
/// gives (the count first, then the entries).
///
/// # Safety
/// `cycle` is live.
pub(crate) unsafe fn state(cycle: *const HyphaCycle) -> (HyphaCycleState, Vec<HyphaInputState>) {
    let mut head = HyphaCycleState { size: head_size(), ..Default::default() };
    // SAFETY: the handles are live, as the caller promises; a null `inputs` has capacity 0.
    let counted = unsafe { hypha_cycle_state(cycle, &raw mut head, ptr::null_mut(), 0) };
    let mut inputs = vec![
        HyphaInputState { size: input_size(), ..Default::default() };
        head.input_count as usize
    ];
    assert_eq!(counted, if inputs.is_empty() { HyphaStatus::Ok } else { HyphaStatus::TooLarge });
    // SAFETY: `inputs` holds `capacity` initialised entries.
    let read =
        unsafe { hypha_cycle_state(cycle, &raw mut head, inputs.as_mut_ptr(), inputs.len()) };
    assert_eq!(read, HyphaStatus::Ok);
    (head, inputs)
}

/// The health of `cycle`.
///
/// # Safety
/// `cycle` is live.
pub(crate) unsafe fn health(cycle: *const HyphaCycle) -> HyphaCycleHealth {
    // SAFETY: as the caller promises.
    unsafe { state(cycle) }.0.health
}

/// Binding `index` of `cycle` as the last finished step saw it.
///
/// # Safety
/// `cycle` is live.
pub(crate) unsafe fn binding(cycle: *const HyphaCycle, index: usize) -> HyphaInputState {
    // SAFETY: as the caller promises.
    unsafe { state(cycle) }.1[index]
}

/// A `HyphaInputState` with its `size` set, as the caller of a state call passes it.
pub(crate) fn sized_input() -> HyphaInputState {
    HyphaInputState { size: input_size(), ..Default::default() }
}

/// Binding `index` of the image of `step`, or the refusal.
///
/// # Safety
/// Always safe to call; the step is checked.
pub(crate) unsafe fn image_binding(
    step: HyphaStep,
    index: u32,
) -> Result<HyphaInputState, HyphaStatus> {
    let mut view = sized_input();
    // SAFETY: the handles are live, as the caller promises.
    match unsafe { hypha_cycle_image_binding(step, index, &raw mut view) } {
        HyphaStatus::Ok => Ok(view),
        refused => Err(refused),
    }
}

/// Run `waitset` for `nanos` and return the report, whatever the run ended with.
///
/// # Safety
/// `waitset` is live.
pub(crate) unsafe fn run(waitset: *mut HyphaWaitSet, nanos: u64) -> HyphaWaitSetRunReport {
    // SAFETY: the handles are live, as the caller promises.
    unsafe { super::pull::run_idle(waitset, nanos) }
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

/// How many more registrations `waitset` takes: timers are attached up to the limit, then
/// detached again.
///
/// # Safety
/// `waitset` is live and not running.
pub(crate) unsafe fn spare_registrations(waitset: *mut HyphaWaitSet) -> usize {
    let mut accepted = Vec::new();
    loop {
        // SAFETY: `waitset` is live by the caller.
        let (status, id) = unsafe { super::pull::attach_timer(waitset, 1_000_000_000) };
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
