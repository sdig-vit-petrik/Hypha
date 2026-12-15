#![cfg(test)]
#![expect(
    clippy::multiple_unsafe_ops_per_block,
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires; a block may make several such calls on the same handles"
)]
//! C ABI tests for caller-owned execution: a run is pulled with `hypha_waitset_next` and
//! `hypha_waitset_done`.

mod common;
use crate::common::create_node;
use crate::common::pull::{UNFILLED, attach_timer, next, run_with};
use crate::common::replay::create_waitset;
use crate::common::unique;

use std::sync::atomic::{AtomicU64, Ordering};

use hypha_ffi::waitset::*;
use hypha_ffi::*;

#[test]
fn a_timer_registration_is_served_and_a_stop_ends_the_run() {
    let node = create_node(&unique("interval"));
    let waitset = unsafe { create_waitset(node) };
    let (status, attachment) = unsafe { attach_timer(waitset, 10_000_000) };
    assert_eq!(status, HyphaStatus::Ok);
    assert_ne!(attachment, 0, "a registration id is never zero");

    let ticks = AtomicU64::new(0);
    let report = unsafe {
        run_with(waitset, 0, |work| {
            assert_eq!((work.kind, work.attachment), (HYPHA_WORK_TIMER, attachment));
            assert_ne!(work.token, 0, "a token is never zero");
            if ticks.fetch_add(1, Ordering::SeqCst) >= 2 {
                assert_eq!(hypha_waitset_request_stop(waitset), HyphaStatus::Ok);
            }
            HyphaStatus::Ok
        })
    };

    assert_eq!(report.reason, HYPHA_RUN_REASON_STOPPED);
    assert_eq!(report.status, HyphaStatus::Ok as i32);
    assert!(ticks.load(Ordering::SeqCst) >= 3);
    unsafe { hypha_node_destroy(node) };
}

#[test]
fn an_item_answered_with_a_status_fails_the_run_with_it_against_its_registration() {
    let node = create_node(&unique("failing"));
    let waitset = unsafe { create_waitset(node) };
    let (_, attachment) = unsafe { attach_timer(waitset, 10_000_000) };

    let report = unsafe { run_with(waitset, 0, |_| HyphaStatus::Timeout) };

    assert_eq!(report.reason, HYPHA_RUN_REASON_RUNTIME_FAILED);
    assert_eq!(report.status, HyphaStatus::Timeout as i32, "the caller chose this status");
    assert_eq!(report.attachment, attachment);
    unsafe { hypha_node_destroy(node) };
}

#[test]
fn a_result_that_is_no_status_fails_the_run_with_invalid_argument() {
    let node = create_node(&unique("bad_result"));
    let waitset = unsafe { create_waitset(node) };
    let (_, attachment) = unsafe { attach_timer(waitset, 10_000_000) };

    let (status, work) = unsafe { next(waitset, 0) };
    assert_eq!((status, work.kind), (HyphaStatus::Ok, HYPHA_WORK_TIMER));
    assert_eq!(
        unsafe { hypha_waitset_done(waitset, work.token, 12_345) },
        HyphaStatus::InvalidArgument
    );
    assert!(!common::last_error().is_empty(), "a refusal records its reason");
    let (status, end) = unsafe { next(waitset, 0) };
    assert_eq!((status, end.kind), (HyphaStatus::Ok, HYPHA_WORK_END));
    assert_eq!(end.report.reason, HYPHA_RUN_REASON_RUNTIME_FAILED);
    assert_eq!(end.report.status, HyphaStatus::InvalidArgument as i32);
    assert_eq!(end.report.attachment, attachment);
    unsafe { hypha_node_destroy(node) };
}

#[test]
fn next_zeroes_its_output_and_refuses_null_and_a_second_run_on_the_thread() {
    let node = create_node(&unique("next_contract"));
    let waitset = unsafe { create_waitset(node) };
    let mut work = HyphaWork::none();
    work.kind = 77;
    work.report = UNFILLED;
    unsafe {
        assert_eq!(
            hypha_waitset_next(std::ptr::null_mut(), 0, &raw mut work),
            HyphaStatus::InvalidArgument
        );
        assert_eq!(work.kind, 0, "a refused call leaves nothing behind");
        assert_eq!(work.report.reason, 0);
        assert_eq!(
            hypha_waitset_next(waitset, 0, std::ptr::null_mut()),
            HyphaStatus::InvalidArgument
        );
    }
    // A run that ends at once: its report is the only part of the item that is filled.
    let (status, end) = unsafe { next(waitset, 1) };
    assert_eq!((status, end.kind), (HyphaStatus::Ok, HYPHA_WORK_END));
    assert_eq!(end.report.reason, HYPHA_RUN_REASON_DEADLINE);
    assert_eq!((end.attachment, end.token, end.missed_periods), (0, 0, 0));
    assert!(end.sample.payload.is_null());
    unsafe { hypha_node_destroy(node) };
}

#[test]
fn done_names_the_open_item_and_only_it() {
    let node = create_node(&unique("done_contract"));
    let waitset = unsafe { create_waitset(node) };
    unsafe {
        assert_eq!(
            hypha_waitset_done(waitset, 1, 0),
            HyphaStatus::InvalidState,
            "no item is open on this thread"
        );
        assert_eq!(hypha_waitset_done(std::ptr::null_mut(), 1, 0), HyphaStatus::InvalidArgument);
    }
    unsafe { attach_timer(waitset, 10_000_000) };
    let (_, work) = unsafe { next(waitset, 0) };
    assert_eq!(work.kind, HYPHA_WORK_TIMER);
    unsafe {
        assert_eq!(
            hypha_waitset_done(waitset, work.token + 1, 0),
            HyphaStatus::InvalidArgument,
            "a token of another item"
        );
        assert_eq!(hypha_waitset_done(waitset, work.token, 0), HyphaStatus::Ok);
        assert_eq!(
            hypha_waitset_done(waitset, work.token, 0),
            HyphaStatus::InvalidState,
            "an item is given back once"
        );
    }
    // End the run, so the node's destruction finds none open.
    unsafe { hypha_waitset_request_stop(waitset) };
    let (_, end) = unsafe { next(waitset, 0) };
    assert_eq!(end.kind, HYPHA_WORK_END);
    unsafe { hypha_node_destroy(node) };
}

#[test]
fn a_next_with_an_item_open_ends_the_run_as_failed_and_done_from_another_thread_finds_nothing() {
    let node = create_node(&unique("next_open"));
    let waitset = unsafe { create_waitset(node) };
    unsafe { attach_timer(waitset, 10_000_000) };
    let (_, work) = unsafe { next(waitset, 0) };
    assert_eq!(work.kind, HYPHA_WORK_TIMER);

    // Another thread is refused, whatever it names: the run holds the WaitSet.
    let other = waitset as usize;
    let token = work.token;
    let refused = std::thread::spawn(move || unsafe {
        hypha_waitset_done(other as *mut HyphaWaitSet, token, 0)
    })
    .join()
    .expect("the other thread");
    assert_eq!(refused, HyphaStatus::InvalidState);

    let (status, end) = unsafe { next(waitset, 0) };
    assert_eq!((status, end.kind), (HyphaStatus::Ok, HYPHA_WORK_END));
    assert_eq!(end.report.reason, HYPHA_RUN_REASON_RUNTIME_FAILED);
    assert_eq!(end.report.status, HyphaStatus::InvalidState as i32);
    assert_eq!(
        unsafe { hypha_waitset_done(waitset, work.token, 0) },
        HyphaStatus::InvalidState,
        "the item of an ended run is gone"
    );
    unsafe { hypha_node_destroy(node) };
}

#[test]
fn detach_removes_a_registration_once() {
    let node = create_node(&unique("detach"));
    let waitset = unsafe { create_waitset(node) };
    let (_, attachment) = unsafe { attach_timer(waitset, 10_000_000) };

    assert_eq!(unsafe { hypha_waitset_detach(waitset, attachment) }, HyphaStatus::Ok);
    assert_eq!(
        unsafe { hypha_waitset_detach(waitset, attachment) },
        HyphaStatus::InvalidArgument,
        "an unknown id is refused"
    );
    let report = unsafe { common::pull::run_idle(waitset, 10_000_000) };
    assert_eq!(report.reason, HYPHA_RUN_REASON_DEADLINE, "nothing is served after the detach");
    unsafe { hypha_node_destroy(node) };
}
