#![cfg(test)]
#![expect(
    clippy::multiple_unsafe_ops_per_block,
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires; a block may make several such calls on the same handles"
)]
//! The state of one subscriber through `hypha_subscriber_state`.

mod common;
use crate::common::replay::{create_pubsub, send_payload};
use crate::common::{create_node, unique};

use std::ptr;

use hypha_ffi::*;

/// The caller's `size` for `HyphaInputState`.
fn state_size() -> u32 {
    u32::try_from(size_of::<HyphaInputState>()).expect("the struct is small")
}

/// The state, read through the C ABI from storage that holds nothing the library may keep.
fn state(subscriber: *const HyphaSubscriber) -> HyphaInputState {
    let mut out = HyphaInputState {
        size: state_size(),
        has_capture: u8::MAX,
        age_rejections: u64::MAX,
        loss: HyphaInputLoss { overflow: u64::MAX, work_limit: u64::MAX, sequence: u64::MAX },
        transport: HyphaInputTransport {
            not_newer: u64::MAX,
            invalid_frame: u64::MAX,
            corrupt_payload: u64::MAX,
            schema_mismatch: u64::MAX,
            loan_budget: u64::MAX,
            loan_held: u64::MAX,
            loan_refused: u64::MAX,
            waiting_publishers: u64::MAX,
        },
        ..HyphaInputState::default()
    };
    // SAFETY: `subscriber` is live; `out` is a local.
    assert_eq!(unsafe { hypha_subscriber_state(subscriber, &raw mut out) }, HyphaStatus::Ok);
    out
}

/// Take one sample through the owning receive; `false` for an empty queue.
fn receive_one(subscriber: *mut HyphaSubscriber) -> bool {
    // SAFETY: `subscriber` is live.
    let received = unsafe { crate::common::receive::receive(subscriber) };
    received.expect("the receive is accepted").is_some()
}

#[test]
fn the_state_counts_a_provoked_loss_as_missing_sequences_not_as_refusals() {
    let node = create_node(&unique("counters"));
    let topic = format!("/hypha_ffi/counters/{}", unique("topic"));
    // SAFETY: `node` is live.
    let (publisher, subscriber) = unsafe { create_pubsub(node, &topic, 1) };
    let fresh = state(subscriber);
    assert!(fresh.transport.loan_budget > 0, "a subscriber has a loan budget");
    assert_eq!((fresh.has_capture, fresh.capture), (0, HyphaInputCapture::default()));
    assert_eq!(
        (fresh.size, fresh.loss, fresh.age_rejections),
        (state_size(), HyphaInputLoss::default(), 0)
    );

    // The first accepted frame is each publisher's baseline.
    // SAFETY: the publisher is live.
    unsafe { send_payload(publisher, &[0]) };
    assert!(receive_one(subscriber));
    // A queue of one keeps the newest of five frames: four are lost.
    for index in 1_u8..=5 {
        // SAFETY: as above.
        unsafe { send_payload(publisher, &[index]) };
    }
    assert!(receive_one(subscriber));

    let after = state(subscriber);
    assert!(after.loss.sequence >= 4, "the loss is a count of missing sequences");
    assert_eq!((after.loss.overflow, after.loss.work_limit), (0, 0));
    // `not_newer` counts a duplicate or reordered frame, which a loss is not.
    assert_eq!(after.transport.not_newer, 0);
    assert_eq!(
        after.transport.waiting_publishers, 0,
        "the field is written: its publisher admitted it"
    );
    assert_eq!(after.transport.loan_held, 0, "the owning receive returned its samples");

    // SAFETY: every handle is live and released once.
    unsafe {
        hypha_subscriber_destroy(subscriber);
        hypha_publisher_destroy(publisher);
        crate::common::destroy_node(node);
    }
}

#[test]
fn a_null_argument_or_a_wrong_size_is_refused_and_writes_nothing() {
    let mut out = HyphaInputState { size: state_size(), age_rejections: 7, ..Default::default() };
    // SAFETY: null is refused before anything is read or written.
    let null_subscriber = unsafe { hypha_subscriber_state(ptr::null(), &raw mut out) };
    assert_eq!((null_subscriber, out.age_rejections), (HyphaStatus::InvalidArgument, 7));

    let node = create_node(&unique("counters_null"));
    let topic = format!("/hypha_ffi/counters/{}", unique("topic"));
    // SAFETY: `node` is live.
    let (publisher, subscriber) = unsafe { create_pubsub(node, &topic, 1) };
    // SAFETY: the subscriber is live; the null output is refused.
    let null_out = unsafe { hypha_subscriber_state(subscriber, ptr::null_mut()) };
    assert_eq!(null_out, HyphaStatus::InvalidArgument);
    // A size of the caller's own header that differs from the library's is refused exactly:
    // smaller, larger and zero.
    for size in [state_size() - 1, state_size() + 1, 0] {
        out.size = size;
        // SAFETY: the subscriber is live; `out` is a local.
        let wrong = unsafe { hypha_subscriber_state(subscriber, &raw mut out) };
        assert_eq!((wrong, out.age_rejections, out.size), (HyphaStatus::InvalidArgument, 7, size));
    }
    // SAFETY: every handle is live and released once.
    unsafe {
        hypha_subscriber_destroy(subscriber);
        hypha_publisher_destroy(publisher);
        crate::common::destroy_node(node);
    }
}

#[test]
fn the_c_view_of_a_cycle_input_carries_its_capture() {
    use hypha_node::{InputCapture, InputState, InputVerdict};
    let capture = InputCapture {
        verdict: InputVerdict::Stale,
        stagnant: true,
        late: true,
        held_sequence: Some(9),
        sample_count: 3,
        work_limit_drops: 2,
        ..InputCapture::default()
    };
    let view = HyphaInputState::from(InputState { capture: Some(capture), ..Default::default() });
    assert_eq!((view.size, view.has_capture), (state_size(), 1));
    let seen = view.capture;
    assert_eq!(
        (seen.verdict, seen.stagnant, seen.late, seen.ok, seen.has_held, seen.held_sequence),
        (u32::from(InputVerdict::Stale.code()), 1, 1, 0, 1, 9)
    );
    assert_eq!((seen.sample_count, seen.work_limit_drops), (3, 2));
}
