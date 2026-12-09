#![cfg(test)]
#![expect(
    clippy::multiple_unsafe_ops_per_block,
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires; a block may make several such calls on the same handles"
)]
//! C ABI tests for `hypha_waitset_attach_subscription` and `hypha_waitset_attach_timer`: what
//! each refuses, the id it fills, and what an attach inside a run may be.

mod common;
use crate::common::create_node;
use crate::common::pull::{attach_subscription, attach_timer, next};
use crate::common::replay::create_waitset;
use crate::common::unique;

use std::ptr;

use hypha_ffi::waitset::*;
use hypha_ffi::*;

#[test]
fn a_timer_attach_that_is_refused_fills_no_id_and_gives_a_reason() {
    let node = create_node(&unique("entry_refused"));
    let waitset = unsafe { create_waitset(node) };
    for (what, period) in [("a zero period", 0), ("a period framework time cannot hold", u64::MAX)]
    {
        let (status, id) = unsafe { attach_timer(waitset, period) };
        assert_eq!(status, HyphaStatus::InvalidArgument, "{what}");
        assert_eq!(id, 0, "{what}: a refused attach fills no id");
        assert!(!common::last_error().is_empty(), "{what}: a refusal records its reason");
    }
    let (status, id) = unsafe { attach_timer(waitset, 1_000_000) };
    assert_eq!(status, HyphaStatus::Ok);
    assert_ne!(id, 0);
    assert!(common::last_error().is_empty(), "a call clears the last reason on entry");
    unsafe { hypha_node_destroy(node) };
}

/// A publisher and a subscriber of the live `node` on a fresh topic named after `label`.
fn pubsub(node: *mut HyphaNode, label: &str) -> (*mut HyphaPublisher, *mut HyphaSubscriber) {
    // SAFETY: every caller passes the live node it just created.
    unsafe { common::replay::create_pubsub(node, &format!("/{}", unique(label)), 4) }
}

#[test]
fn a_subscription_attach_shares_the_subscriber_and_the_caller_keeps_its_handle() {
    let node = create_node(&unique("entry_shared"));
    let waitset = unsafe { create_waitset(node) };
    let (publisher, subscriber) = pubsub(node, "entry_shared");
    let (status, id) = unsafe { attach_subscription(waitset, subscriber) };
    assert_eq!(status, HyphaStatus::Ok);
    assert_ne!(id, 0);
    // The caller's destroy frees its own handle only; the registration still holds the subscriber.
    unsafe {
        hypha_subscriber_destroy(subscriber);
        assert_eq!(hypha_waitset_detach(waitset, id), HyphaStatus::Ok);
        hypha_publisher_destroy(publisher);
        hypha_node_destroy(node);
    }
}

/// An attach inside a run, between an item and its `done`: a timer and a subscription are
/// accepted with ids of their own, and the subscription delivers in the same run.
#[test]
fn an_attach_inside_a_run_is_accepted_for_a_timer_and_a_subscription() {
    let node = create_node(&unique("entry_running"));
    let waitset = unsafe { create_waitset(node) };
    let (publisher, subscriber) = pubsub(node, "entry_running");
    assert_eq!(unsafe { attach_timer(waitset, 1_000_000) }.0, HyphaStatus::Ok);

    let (status, work) = unsafe { next(waitset, 2_000_000_000) };
    assert_eq!((status, work.kind), (HyphaStatus::Ok, HYPHA_WORK_TIMER));
    let (timer_status, timer_id) = unsafe { attach_timer(waitset, 1_000_000) };
    assert_eq!(timer_status, HyphaStatus::Ok);
    assert_ne!(timer_id, 0, "a timer inside a run");
    let (subscription_status, subscription_id) =
        unsafe { attach_subscription(waitset, subscriber) };
    assert_eq!(subscription_status, HyphaStatus::Ok, "a subscription inside a run");
    assert_ne!(subscription_id, 0);
    assert_ne!(subscription_id, timer_id);
    unsafe {
        assert_eq!(hypha_waitset_done(waitset, work.token, 0), HyphaStatus::Ok);
        common::replay::send_payload(publisher, &[7]);
    }
    // The registration joined at the `next` after the attach, and delivers in this run; the
    // timers may come first.
    loop {
        let (status, work) = unsafe { next(waitset, 2_000_000_000) };
        assert_eq!(status, HyphaStatus::Ok);
        let delivered = work.kind == HYPHA_WORK_SAMPLE;
        if delivered {
            assert_eq!(work.attachment, subscription_id);
        }
        unsafe { assert_eq!(hypha_waitset_done(waitset, work.token, 0), HyphaStatus::Ok) };
        if delivered {
            break;
        }
    }
    unsafe { assert_eq!(hypha_waitset_request_stop(waitset), HyphaStatus::Ok) };
    let (_, end) = unsafe { next(waitset, 0) };
    assert_eq!((end.kind, end.report.reason), (HYPHA_WORK_END, HYPHA_RUN_REASON_STOPPED));
    unsafe {
        hypha_subscriber_destroy(subscriber);
        hypha_publisher_destroy(publisher);
        hypha_node_destroy(node);
    }
}

#[test]
fn a_subscriber_one_registration_dispatches_or_an_input_source_holds_is_refused() {
    let node = create_node(&unique("entry_claimed"));
    let waitset = unsafe { create_waitset(node) };
    let (publisher, subscriber) = pubsub(node, "entry_dispatched");
    assert_eq!(unsafe { attach_subscription(waitset, subscriber) }.0, HyphaStatus::Ok);
    let (status, id) = unsafe { attach_subscription(waitset, subscriber) };
    assert_eq!(status, HyphaStatus::InvalidState, "one registration dispatches a subscriber");
    assert_eq!(id, 0, "a refused attach fills no id");

    let (sourced_publisher, sourced) = pubsub(node, "entry_sourced");
    let mut source = ptr::null_mut();
    // SAFETY: the handles are live; the source takes over the caller's subscriber handle.
    let created = unsafe { hypha_input_source_create(waitset, sourced, &raw mut source) };
    assert_eq!(created, HyphaStatus::Ok);
    let (status, id) = unsafe { attach_subscription(waitset, sourced) };
    assert_eq!(status, HyphaStatus::InvalidOperation, "a source's subscriber is not attached");
    assert_eq!(id, 0, "a refused attach fills no id");

    // SAFETY: every handle is live and destroyed once, the node last.
    unsafe {
        assert_eq!(hypha_input_source_destroy(source), HyphaStatus::Ok);
        hypha_subscriber_destroy(subscriber);
        hypha_publisher_destroy(publisher);
        hypha_publisher_destroy(sourced_publisher);
        hypha_node_destroy(node);
    }
}
