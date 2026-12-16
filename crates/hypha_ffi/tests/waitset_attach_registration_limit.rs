#![cfg(test)]
#![expect(
    clippy::multiple_unsafe_ops_per_block,
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires; a block may make several such calls on the same handles"
)]
//! A `WaitSet` accepts 128 registrations; an attach past that is refused with `ResourceLimit`.

mod common;
use crate::common::create_node;
use crate::common::pull::{attach_subscription, attach_timer};
use crate::common::replay::create_waitset;
use crate::common::unique;

use hypha_ffi::*;

const MAX_REGISTRATIONS: usize = 128;

#[test]
fn a_timer_is_refused_once_the_table_is_full() {
    let node = create_node(&unique("interval"));
    let waitset = unsafe { create_waitset(node) };

    // The node's own housekeeping already holds a few slots, so the table fills
    // before the caller has attached the whole limit.
    let mut accepted = 0;
    let refused = loop {
        let (status, attachment) = unsafe { attach_timer(waitset, 1_000_000) };
        if status != HyphaStatus::Ok {
            break (status, attachment);
        }
        accepted += 1;
        assert!(accepted < MAX_REGISTRATIONS, "the table must fill at the documented limit");
    };

    assert_eq!(refused.0, HyphaStatus::ResourceLimit, "a full table must refuse another timer");
    assert_eq!(refused.1, 0, "a refused attachment reports no identifier");
    assert!(accepted > MAX_REGISTRATIONS - 8, "only the housekeeping is ahead of the caller");
    unsafe { crate::common::destroy_node(node) };
}

#[test]
fn a_subscription_refused_at_the_registration_limit_is_accepted_when_there_is_room() {
    let node = create_node(&unique("limit_subscription"));
    let waitset = unsafe { create_waitset(node) };
    // SAFETY: `node` is the live node just created.
    let (publisher, subscriber) = unsafe {
        common::replay::create_pubsub(node, &format!("/{}", unique("limit_subscription")), 4)
    };
    let mut fillers = Vec::new();
    loop {
        let (status, id) = unsafe { attach_timer(waitset, 1_000_000) };
        if status == HyphaStatus::ResourceLimit {
            break;
        }
        assert_eq!(status, HyphaStatus::Ok, "an attach below the limit is accepted");
        fillers.push(id);
    }

    let (status, id) = unsafe { attach_subscription(waitset, subscriber) };
    assert_eq!(status, HyphaStatus::ResourceLimit);
    assert_eq!(id, 0, "a refused attach fills no id");

    // The refusal changed nothing: with room again, the same attach is accepted.
    assert_eq!(unsafe { crate::common::pull::detach(waitset, fillers.remove(0)) }, HyphaStatus::Ok);
    assert_eq!(unsafe { attach_subscription(waitset, subscriber) }.0, HyphaStatus::Ok);
    // SAFETY: every handle is live and destroyed once, the node last.
    unsafe {
        hypha_subscriber_destroy(subscriber);
        hypha_publisher_destroy(publisher);
        crate::common::destroy_node(node);
    }
}
