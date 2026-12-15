#![cfg(test)]
#![expect(
    clippy::multiple_unsafe_ops_per_block,
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires; a block may make several such calls on the same handles"
)]
//! A call that names a `WaitSet` another thread is inside, in a call or a run, is refused with
//! `InvalidState` and changes nothing (#83): the wrapper claims the `WaitSet` before it forms
//! a reference. The state rules behind the wrappers are one table in
//! `hypha_node/tests/runtime/waitset_refusals.rs`; this is the boundary row of each function.
//! A destroy never fails: it frees the handle, and leaves the cycle or the source to the next
//! safe point of the thread that holds the `WaitSet`.

mod common;
use common::cycle::spare_registrations;
use common::pull::{UNFILLED, attach_timer, run_idle};
use common::replay::{create_pubsub, create_waitset};
use common::{create_node, last_error, unique};

use std::ptr;
use std::sync::{Arc, mpsc};

use hypha_ffi::waitset::*;
use hypha_ffi::*;

/// `hypha_cycle_create` of the test cycle on `waitset`, its handle written to `out`.
///
/// # Safety
/// `waitset` must be live and `out` writable.
unsafe fn create_cycle(waitset: *mut HyphaWaitSet, out: *mut *mut HyphaCycle) -> HyphaStatus {
    let mut id = 0;
    // SAFETY: as the caller guarantees; the name is a static C string.
    unsafe { hypha_cycle_create(waitset, c"claimed".as_ptr(), 7, 1_000_000, out, &raw mut id) }
}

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
    let mut cycle = ptr::null_mut();
    let mut unwired = ptr::null_mut();
    // SAFETY: the handles are live; the records and out values are locals.
    unsafe {
        assert_eq!(create_cycle(waitset, &raw mut cycle), HyphaStatus::Ok);
        assert_eq!(
            hypha_input_source_create(waitset, ptr::null_mut(), &raw mut unwired),
            HyphaStatus::Ok
        );
    }
    // SAFETY: `waitset` is live.
    let (status, timer_id) = unsafe { attach_timer(waitset, 1_000_000_000) };
    assert_eq!(status, HyphaStatus::Ok);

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
    let Handles { node, waitset, publisher, subscriber, timer_id, cycle, unwired } = *handles;
    // Not cleared: a refused `next` clears it before the claim, so it never holds garbage.
    let mut work = HyphaWork::none();
    work.kind = 77;
    work.report = UNFILLED;
    let (mut late, mut index, mut detail_len) = (9, 9, 9);
    let (mut created, mut source) =
        (ptr::dangling_mut::<HyphaCycle>(), ptr::dangling_mut::<HyphaInputSource>());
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
            ("next", hypha_waitset_next(waitset, 0, &raw mut work)),
            ("done", hypha_waitset_done(waitset, 1, 0)),
            ("detach", hypha_waitset_detach(waitset, timer_id)),
            ("attach a timer", hypha_waitset_attach_timer(waitset, 1_000_000, &raw mut late)),
            (
                "attach a subscription",
                hypha_waitset_attach_subscription(waitset, subscriber, &raw mut late),
            ),
            ("create a cycle", create_cycle(waitset, &raw mut created)),
            (
                "create a source",
                hypha_input_source_create(waitset, ptr::null_mut(), &raw mut source),
            ),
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
        ]
    };
    for (call, status) in refused {
        assert_eq!(status, HyphaStatus::InvalidState, "{call}");
    }
    let reason = last_error();
    assert!(reason.contains("in use on another thread"), "the refusal names itself: '{reason}'");
    assert_eq!((work.kind, work.report.reason), (0, 0), "a refused next hands out nothing");
    assert_eq!((late, index, detail_len), (0, 0, 0), "no id, index or detail length");
    assert!(created.is_null() && source.is_null(), "no handle");

    // The calls that take no claim are answered meanwhile.
    let mut head = HyphaCycleState { size: common::cycle::head_size(), ..Default::default() };
    // SAFETY: as above; `head` is a local, and a null `inputs` has capacity 0.
    let counted = unsafe { hypha_cycle_state(cycle, &raw mut head, ptr::null_mut(), 0) };
    assert_eq!((counted, head.input_count), (HyphaStatus::Ok, 0), "a cycle with no input");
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
    // SAFETY: as above.
    let (stopped, report) = unsafe {
        assert_eq!(hypha_waitset_request_stop(waitset), HyphaStatus::InvalidState);
        let stopped = run_idle(waitset, 0);
        assert_eq!(hypha_waitset_request_failure(waitset), HyphaStatus::InvalidState);
        (stopped, run_idle(waitset, 0))
    };
    assert_eq!(stopped.reason, HYPHA_RUN_REASON_STOPPED);
    assert_eq!(report.reason, HYPHA_RUN_REASON_RUNTIME_FAILED);
    assert_eq!(report.status, HyphaStatus::ApplicationFailed as i32);
    assert_eq!(report.attachment, 0, "the failure belongs to no registration");

    // Nothing changed: the same calls succeed once the claim is gone.
    // SAFETY: every handle is live and destroyed once.
    unsafe {
        assert_eq!(hypha_waitset_detach(waitset, timer_id), HyphaStatus::Ok);
        hypha_cycle_destroy(cycle);
        hypha_input_source_destroy(unwired);
        hypha_subscriber_destroy(subscriber);
        hypha_publisher_destroy(publisher);
        hypha_node_destroy(node);
    }
}

#[test]
fn a_destroy_while_another_thread_holds_the_waitset_frees_the_handle_and_leaves_the_rest_to_the_next_safe_point()
 {
    let node = create_node(&unique("claim_destroy"));
    // SAFETY: `node` is live until destroyed below; every handle is destroyed once.
    unsafe {
        let waitset = create_waitset(node);
        let spare = spare_registrations(waitset);
        let (publisher, subscriber) =
            create_pubsub(node, &format!("/{}", unique("claim_destroy")), 4);
        let source = common::cycle::source(waitset, subscriber);
        let cycle = common::cycle::create(waitset, "doomed", 1_000_000);
        common::cycle::commit(cycle);
        assert_eq!(spare_registrations(waitset) + 1, spare, "the cycle's timer");
        let mut count = 0;
        assert_eq!(hypha_publisher_subscriber_count(publisher, &raw mut count), HyphaStatus::Ok);
        assert_eq!(count, 1, "the source holds the receiver");

        let (holder, let_go) = hold_claim(waitset);
        hypha_cycle_destroy(cycle);
        hypha_input_source_destroy(source);
        let_go.send(()).expect("the holder waits");
        holder.join().expect("the holder thread");
        // The handles are gone; the cycle and the receiver wait for the holder's next call.
        assert_eq!(hypha_publisher_subscriber_count(publisher, &raw mut count), HyphaStatus::Ok);
        assert_eq!(count, 1, "the receiver is not freed yet");

        // The next call of a run is the safe point: it drains what the destroys left.
        let report = run_idle(waitset, 1_000_000);
        assert_eq!(report.reason, HYPHA_RUN_REASON_DEADLINE);
        assert_eq!(hypha_publisher_subscriber_count(publisher, &raw mut count), HyphaStatus::Ok);
        assert_eq!(count, 0, "the receiver is freed");
        assert_eq!(spare_registrations(waitset), spare, "the cycle's timer is gone");
        let again = common::cycle::create(waitset, "doomed", 1_000_000);
        hypha_cycle_destroy(again);
        hypha_publisher_destroy(publisher);
        hypha_node_destroy(node);
    }
}
