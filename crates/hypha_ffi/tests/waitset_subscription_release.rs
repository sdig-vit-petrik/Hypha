#![cfg(test)]
#![expect(
    clippy::multiple_unsafe_ops_per_block,
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires; a block may make several such calls on the same handles"
)]
//! A subscriber is dispatched by one registration at a time: after the detach of that
//! registration, also one detached while a run holds a work item of it, it attaches again.

mod common;
use common::pull::{attach_subscription, next, sample_of};
use common::replay::{create_pubsub, create_waitset};
use common::{create_node, unique};

use hypha_ffi::waitset::*;
use hypha_ffi::*;

/// A publisher and a subscriber of the live `node` on a fresh topic named after `label`.
fn pubsub(node: *mut HyphaNode, label: &str) -> (*mut HyphaPublisher, *mut HyphaSubscriber) {
    // SAFETY: every caller passes the live node it just created.
    unsafe { create_pubsub(node, &format!("/{}", unique(label)), 4) }
}

#[test]
fn a_detached_subscriber_attaches_again_to_the_same_or_another_waitset() {
    let node = create_node(&unique("reattach"));
    let other_node = create_node(&unique("reattach_other"));
    // SAFETY: both nodes are live nodes just created.
    let (waitset, other) = unsafe { (create_waitset(node), create_waitset(other_node)) };
    let (publisher, subscriber) = pubsub(node, "reattach");
    let (_, id) = unsafe { attach_subscription(waitset, subscriber) };
    assert_eq!(unsafe { crate::common::pull::detach(waitset, id) }, HyphaStatus::Ok);

    let (status, again) = unsafe { attach_subscription(waitset, subscriber) };
    assert_eq!(status, HyphaStatus::Ok, "no registration dispatches the subscriber any more");
    assert_eq!(unsafe { crate::common::pull::detach(waitset, again) }, HyphaStatus::Ok);
    // SAFETY: the other `WaitSet` is live; the subscriber is shared by no registration.
    let (status, elsewhere) = unsafe { attach_subscription(other, subscriber) };
    assert_eq!(status, HyphaStatus::Ok);
    assert_eq!(unsafe { crate::common::pull::detach(other, elsewhere) }, HyphaStatus::Ok);

    // SAFETY: every handle is live and destroyed once, the nodes last.
    unsafe {
        hypha_subscriber_destroy(subscriber);
        hypha_publisher_destroy(publisher);
        crate::common::destroy_node(node);
        crate::common::destroy_node(other_node);
    }
}

const SAMPLE_TYPE: &str = "std_msgs/UInt8";
const SAMPLE_MD5: &str = "7c8164229e7d2c17eb95e9231617fdee";

#[test]
fn a_subscription_detached_from_a_work_item_is_removed_at_once_and_its_sample_stays_valid() {
    let node = create_node(&unique("detach_deferred"));
    let other_node = create_node(&unique("detach_deferred_other"));
    // SAFETY: both nodes are live nodes just created.
    let (waitset, other) = unsafe { (create_waitset(node), create_waitset(other_node)) };
    let topic = format!("/{}", unique("detach_deferred"));
    // SAFETY: `node` is live; the helpers open one endpoint each.
    let publisher =
        unsafe { common::replay::open_publisher(node, &topic, SAMPLE_TYPE, SAMPLE_MD5, "") };
    // SAFETY: as above.
    let subscriber = unsafe { common::replay::open_subscriber(node, &topic, SAMPLE_MD5, 8) };
    let (_, id) = unsafe { attach_subscription(waitset, subscriber) };
    // SAFETY: `publisher` is live.
    unsafe { common::replay::send_stamped(publisher, 1, 1) };

    let (status, work) = unsafe { next(waitset, 2_000_000_000) };
    assert_eq!((status, work.kind, work.attachment), (HyphaStatus::Ok, WorkKind::Sample, id));
    assert!(!sample_of(&work).payload.is_null());
    // SAFETY: `waitset` is live and runs on this thread.
    unsafe {
        assert_eq!(crate::common::pull::detach(waitset, id), HyphaStatus::Ok);
        assert!(!sample_of(&work).payload.is_null(), "the item it holds stays valid");
        assert_eq!(crate::common::pull::done(waitset, work.token, 0), HyphaStatus::Ok);
        assert_eq!(crate::common::pull::request_stop(waitset), HyphaStatus::Ok);
    }
    let (_, end) = unsafe { next(waitset, 0) };
    assert_eq!((end.kind, end.report.reason), (WorkKind::End, RunReason::Stopped));
    assert_eq!(end.report.status, HyphaStatus::Ok as i32, "{:?}", end.report);

    // The registration is gone: its subscriber attaches elsewhere.
    let (status, elsewhere) = unsafe { attach_subscription(other, subscriber) };
    assert_eq!(status, HyphaStatus::Ok, "the detached registration no longer dispatches it");
    assert_eq!(unsafe { crate::common::pull::detach(other, elsewhere) }, HyphaStatus::Ok);
    assert_eq!(unsafe { crate::common::pull::detach(waitset, id) }, HyphaStatus::InvalidArgument);

    // SAFETY: every handle is live and destroyed once, the nodes last.
    unsafe {
        hypha_subscriber_destroy(subscriber);
        hypha_publisher_destroy(publisher);
        crate::common::destroy_node(node);
        crate::common::destroy_node(other_node);
    }
}
