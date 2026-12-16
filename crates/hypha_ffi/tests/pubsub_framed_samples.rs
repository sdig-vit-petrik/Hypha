#![cfg(test)]
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires"
)]
//! C ABI publisher/subscriber lifecycle: framed sample exchange and envelope rejection.

mod common;
use crate::common::replay::{open_publisher, open_subscriber, send_payload};
use crate::common::{create_node, unique};

use std::ptr;

use hypha_ffi::*;

#[test]
fn publisher_and_subscriber_exchange_framed_samples() {
    assert_eq!(
        unsafe {
            hypha_publish(
                ptr::null_mut(),
                ptr::null(),
                0,
                ptr::null(),
                0,
                ptr::null(),
                0,
                ptr::null(),
                0,
                ptr::null(),
                ptr::null_mut(),
            )
        },
        HyphaStatus::InvalidArgument
    );
    let mut loan = ptr::null_mut();
    let mut bytes = ptr::null_mut();
    assert_eq!(
        unsafe { hypha_publisher_loan_frame(ptr::null_mut(), 1, &raw mut loan, &raw mut bytes) },
        HyphaStatus::InvalidArgument
    );
    assert_eq!(
        unsafe { hypha_publisher_loan_frame(ptr::null_mut(), 1, ptr::null_mut(), &raw mut bytes) },
        HyphaStatus::InvalidArgument
    );
    assert_eq!(
        unsafe { hypha_publisher_loan_frame(ptr::null_mut(), 1, &raw mut loan, ptr::null_mut()) },
        HyphaStatus::InvalidArgument
    );
    assert_eq!(unsafe { hypha_loan_send(ptr::null_mut(), -1) }, HyphaStatus::InvalidArgument);
    unsafe { hypha_loan_drop(ptr::null_mut()) };
    assert_eq!(
        unsafe { hypha_publisher_subscriber_count(ptr::null(), ptr::null_mut()) },
        HyphaStatus::InvalidArgument
    );
    unsafe { hypha_publisher_destroy(ptr::null_mut()) };
    let node = create_node(&unique("flow"));
    assert!(!node.is_null());
    let topic_text = format!("/hypha_ffi/coverage/{}", unique("topic"));
    let md5_text = "d9d213e8c146065ec958333c617eb1a6";
    let publisher = unsafe { open_publisher(node, &topic_text, "std_msgs/Bytes", md5_text, "") };
    let subscriber = unsafe { open_subscriber(node, &topic_text, md5_text, 2) };
    let owner_subscriber = unsafe { open_subscriber(node, &topic_text, md5_text, 2) };
    let mut count = 0;
    let count_status = unsafe { hypha_publisher_subscriber_count(publisher, &raw mut count) };
    assert_eq!(count_status, HyphaStatus::Ok);
    assert_eq!(count, 2);
    unsafe { send_payload(publisher, b"payload") };
    let received = unsafe { crate::common::receive::receive(owner_subscriber) };
    let frame = received.ok().flatten().expect("the sent frame is queued");
    assert_eq!(frame.payload.len(), 7);
    // The send time of the header: hypha_sdk `sample_transport_timing.rs`.
    let mut state = HyphaInputState {
        size: u32::try_from(size_of::<HyphaInputState>()).expect("small"),
        ..Default::default()
    };
    let counted = unsafe { hypha_subscriber_state(owner_subscriber, &raw mut state) };
    assert_eq!(counted, HyphaStatus::Ok);
    assert!(state.transport.loan_budget > 0);
    unsafe { hypha_subscriber_destroy(owner_subscriber) };
    unsafe { hypha_publisher_destroy(publisher) };
    unsafe { hypha_subscriber_destroy(subscriber) };
    // SAFETY: `node` is live until the destroy below.
    hypha_node::safe::node_shutdown(unsafe { &*node });
    unsafe { crate::common::destroy_node(node) };
}
