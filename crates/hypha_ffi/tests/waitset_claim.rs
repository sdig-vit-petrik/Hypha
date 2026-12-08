#![expect(
    clippy::multiple_unsafe_ops_per_block,
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires; a block may make several such calls on the same handles"
)]
//! A call that names a `WaitSet` another thread is inside, in a call or a run, is refused with
//! `InvalidState` and changes nothing (#83): the wrapper claims the `WaitSet` before it forms
//! a reference. The state rules behind the wrappers are one table in
//! `hypha_node/tests/runtime/waitset_refusals.rs`; this is the boundary row of each function.
#![expect(
    clippy::expect_used,
    reason = "a failed test setup should stop the test with its message"
)]

mod common;
use common::replay::{create_pubsub, create_waitset};
use common::{attach, create_node, last_error, unique};

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, mpsc};

use hypha_ffi::waitset::*;
use hypha_ffi::*;

static RELEASES: AtomicU32 = AtomicU32::new(0);

extern "C" fn count_release(_context: *mut c_void) {
    RELEASES.fetch_add(1, Ordering::SeqCst);
}

extern "C" fn no_tick(_missed: u64, _context: *mut c_void) -> HyphaCallbackResult {
    HyphaCallbackResult { action: HYPHA_ACTION_CONTINUE, status: 0 }
}

extern "C" fn no_step(
    _image: *const HyphaCycleImage,
    _time: *const HyphaCycleTime,
    _emission: *mut HyphaCycleEmission,
    _context: *mut c_void,
) -> HyphaCallbackResult {
    HyphaCallbackResult { action: HYPHA_ACTION_CONTINUE, status: 0 }
}

/// `hypha_cycle_create` of the test cycle on `waitset`, its handle written to `out`.
///
/// # Safety
/// `waitset` must be live and `out` writable.
unsafe fn create_cycle(waitset: *mut HyphaWaitSet, out: *mut *mut HyphaCycle) -> HyphaStatus {
    // SAFETY: as the caller guarantees; the name is a static C string.
    unsafe {
        hypha_cycle_create(
            waitset,
            c"claimed".as_ptr(),
            7,
            1_000_000,
            Some(no_step),
            ptr::null_mut(),
            Some(count_release),
            out,
        )
    }
}

/// A run report that no refused run may fill.
const UNFILLED: HyphaWaitSetRunReport =
    HyphaWaitSetRunReport { reason: 7, status: 7, attachment: 7, slow_callbacks: 7 };

/// The handles of the test, all of node `node`.
#[derive(Clone, Copy)]
struct Handles {
    node: *mut HyphaNode,
    waitset: *mut HyphaWaitSet,
    publisher: *mut HyphaPublisher,
    subscriber: *mut HyphaSubscriber,
    timer_id: HyphaAttachmentId,
    cycle: *mut HyphaCycle,
    unwired: *mut HyphaInputSource,
}

fn handles() -> Handles {
    let node = create_node(&unique("claim"));
    // SAFETY: `node` is the live node just created.
    let waitset = unsafe { create_waitset(node) };
    // SAFETY: as above.
    let (publisher, subscriber) =
        unsafe { create_pubsub(node, &format!("/{}", unique("claim")), 4) };
    let timer = attach::timer(1_000_000_000, Some(no_tick), ptr::null_mut(), Some(count_release));
    let mut timer_id = 0;
    let mut cycle = ptr::null_mut();
    let mut unwired = ptr::null_mut();
    // SAFETY: the handles are live; the records and out values are locals.
    unsafe {
        assert_eq!(
            hypha_waitset_attach(waitset, &raw const timer, &raw mut timer_id),
            HyphaStatus::Ok
        );
        assert_eq!(create_cycle(waitset, &raw mut cycle), HyphaStatus::Ok);
        assert_eq!(
            hypha_input_source_create(waitset, ptr::null_mut(), &raw mut unwired),
            HyphaStatus::Ok
        );
    }
    RELEASES.store(0, Ordering::SeqCst);

    Handles { node, waitset, publisher, subscriber, timer_id, cycle, unwired }
}

/// The claim of a call, held by another thread until the sender is used.
fn hold_claim(waitset: *mut HyphaWaitSet) -> (std::thread::JoinHandle<()>, mpsc::Sender<()>) {
    // SAFETY: `waitset` is live; the place projection reads the `Sync` field alone.
    let shared = Arc::clone(unsafe { &(*waitset).shared });
    let (held, wait_for_hold) = mpsc::channel();
    let (let_go, wait_for_let_go) = mpsc::channel::<()>();
    let holder = std::thread::spawn(move || {
        let _claim = shared.claim().expect("the claim");
        held.send(()).expect("the test is waiting");
        wait_for_let_go.recv().unwrap_or_default();
    });
    wait_for_hold.recv().expect("the holder claimed");

    (holder, let_go)
}

/// Every call of the table, and the calls that take no claim, while the claim is held.
///
/// # Safety
/// Every handle must be live.
unsafe fn calls_during_the_claim(handles: &Handles) {
    let Handles { node, waitset, publisher, timer_id, cycle, unwired, .. } = *handles;
    let mut report = UNFILLED;
    let (mut late, mut index, mut detail_len) = (9, 9, 9);
    let (mut created, mut source) =
        (ptr::dangling_mut::<HyphaCycle>(), ptr::dangling_mut::<HyphaInputSource>());
    let record = attach::timer(1_000_000, Some(no_tick), ptr::null_mut(), Some(count_release));
    let input = HyphaCycleBindingOptions {
        mode: HyphaCycleInputMode::Latest as u32,
        max_samples_per_iteration: 0,
        optional: 1,
    };
    let driver = HyphaClockDriverOptions {
        start_nanos: 0,
        timeout_nanos: 1_000_000_000,
        real_time_factor: 0.0,
    };
    let port = b"port";
    let request = HyphaInputSupervisionRequest {
        node,
        name: port.as_ptr().cast(),
        name_len: port.len(),
        unsupervised: 1,
        check_stagnation: 0,
        takes_topic: 0,
    };
    let mut result = HyphaInputSupervisionResult::default();
    // SAFETY: every handle is live; the thread that holds the claim is the only other user.
    let refused = unsafe {
        [
            ("run", hypha_waitset_run(waitset, 0, &raw mut report)),
            ("detach", hypha_waitset_detach(waitset, timer_id)),
            ("attach", hypha_waitset_attach(waitset, &raw const record, &raw mut late)),
            ("create a cycle", create_cycle(waitset, &raw mut created)),
            (
                "create a source",
                hypha_input_source_create(waitset, ptr::null_mut(), &raw mut source),
            ),
            ("destroy a source", hypha_input_source_destroy(unwired)),
            (
                "bind an input",
                hypha_cycle_bind_input(cycle, unwired, &raw const input, &raw mut index),
            ),
            ("bind an output", hypha_cycle_bind_output(cycle, publisher, 1, &raw mut index)),
            ("set a trigger", hypha_cycle_set_trigger(cycle, 0)),
            ("set class-based", hypha_cycle_set_class_based(cycle, 1)),
            ("set a clock driver", hypha_cycle_set_clock_driver(cycle, &raw const driver)),
            (
                "expect a participant",
                hypha_cycle_expect_participant(cycle, port.as_ptr().cast(), port.len()),
            ),
            (
                "bind a supervision",
                hypha_cycle_bind_input_supervision(
                    cycle,
                    0,
                    &raw const request,
                    &raw mut result,
                    ptr::null_mut(),
                    0,
                    &raw mut detail_len,
                ),
            ),
            ("commit", hypha_cycle_commit(cycle)),
            ("destroy a cycle", hypha_cycle_destroy(cycle)),
        ]
    };
    for (call, status) in refused {
        assert_eq!(status, HyphaStatus::InvalidState, "{call}");
    }
    let reason = last_error();
    assert!(reason.contains("in use on another thread"), "the refusal names itself: '{reason}'");
    assert_eq!((report.reason, report.status, report.attachment), (7, 7, 7), "no report");
    assert_eq!((late, index, detail_len), (0, 0, 0), "no id, index or detail length");
    assert!(created.is_null() && source.is_null(), "no handle");
    assert_eq!(RELEASES.load(Ordering::SeqCst), 0, "a refused call releases no context");

    // The calls that take no claim are answered meanwhile.
    let mut health = HyphaCycleHealth::default();
    let mut view = HyphaCycleBindingView::default();
    // SAFETY: as above; `health` and `view` are locals.
    unsafe {
        assert_eq!(hypha_cycle_health(cycle, &raw mut health), HyphaStatus::Ok);
        assert_eq!(hypha_cycle_binding(cycle, 0, &raw mut view), HyphaStatus::InvalidArgument);
    }
}

#[test]
fn every_call_that_claims_a_waitset_another_thread_holds_is_refused_and_changes_nothing() {
    let handles = handles();
    let Handles { node, waitset, publisher, subscriber, timer_id, cycle, unwired } = handles;
    let (holder, let_go) = hold_claim(waitset);
    // SAFETY: every handle is live; the thread that holds the claim is the only other user.
    unsafe { calls_during_the_claim(&handles) };
    let_go.send(()).expect("the holder waits");
    holder.join().expect("the holder thread");

    // A stop or a failure asked for while no run is in progress is refused as such, and
    // recorded: the next run ends at once with it.
    let mut report = UNFILLED;
    // SAFETY: as above; `report` is a local.
    unsafe {
        assert_eq!(hypha_waitset_request_stop(waitset), HyphaStatus::InvalidState);
        assert_eq!(hypha_waitset_run(waitset, 0, &raw mut report), HyphaStatus::Ok);
        assert_eq!(report.reason, HYPHA_RUN_REASON_STOPPED);
        assert_eq!(hypha_waitset_request_failure(waitset), HyphaStatus::InvalidState);
        assert_eq!(hypha_waitset_run(waitset, 0, &raw mut report), HyphaStatus::Ok);
    }
    assert_eq!(report.reason, HYPHA_RUN_REASON_RUNTIME_FAILED);
    assert_eq!(report.status, HyphaStatus::ApplicationFailed as i32);
    assert_eq!(report.attachment, 0, "the failure belongs to no registration");

    // Nothing changed: the same calls succeed once the claim is gone.
    // SAFETY: every handle is live and destroyed once.
    unsafe {
        assert_eq!(hypha_waitset_detach(waitset, timer_id), HyphaStatus::Ok);
        assert_eq!(hypha_cycle_destroy(cycle), HyphaStatus::Ok);
        assert_eq!(hypha_input_source_destroy(unwired), HyphaStatus::Ok);
        hypha_subscriber_destroy(subscriber);
        hypha_publisher_destroy(publisher);
        hypha_node_destroy(node);
    }
    assert_eq!(RELEASES.load(Ordering::SeqCst), 2, "each context was released once");
}
