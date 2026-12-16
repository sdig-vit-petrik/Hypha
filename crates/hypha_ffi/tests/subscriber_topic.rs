#![cfg(test)]
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires"
)]
//! `hypha_subscriber_topic` gives the topic a subscriber resolved at creation. The name
//! rules are tested in `hypha_core` (`node_name_resolution`).

mod common;
use crate::common::replay::open_subscriber;
use crate::common::{create_node, unique};

const MD5: &str = "d9d213e8c146065ec958333c617eb1a6";

use hypha_ffi::*;

struct Fixture {
    node: *mut HyphaNode,
    node_name: String,
    subscriber: *mut HyphaSubscriber,
}

impl Fixture {
    fn new(topic: &str) -> Self {
        let node_name = unique("subscriber_topic");
        let node = create_node(&node_name);
        // SAFETY: `node` is live.
        let subscriber = unsafe { open_subscriber(node, topic, MD5, 1) };
        Self { node, node_name, subscriber }
    }

    fn topic(&self) -> String {
        let mut buffer = vec![0_u8; 256];
        let mut length = 0_usize;
        let status = unsafe {
            hypha_subscriber_topic(
                self.subscriber,
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &raw mut length,
            )
        };
        assert_eq!(status, HyphaStatus::Ok);
        buffer.truncate(length);
        String::from_utf8(buffer).expect("UTF-8")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        unsafe { hypha_subscriber_destroy(self.subscriber) };
        unsafe { crate::common::destroy_node(self.node) };
    }
}

#[test]
fn a_node_scoped_topic_is_reported_resolved() {
    let fixture = Fixture::new("~/speed");
    assert_eq!(fixture.topic(), format!("/{}/speed", fixture.node_name));
}

#[test]
fn a_small_buffer_reports_the_length_it_needs() {
    let fixture = Fixture::new("~/speed");
    let expected = format!("/{}/speed", fixture.node_name);
    let mut buffer = [0_u8; 4];
    let mut length = 0_usize;
    let status = unsafe {
        hypha_subscriber_topic(
            fixture.subscriber,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &raw mut length,
        )
    };
    assert_eq!(status, HyphaStatus::TooLarge);
    assert_eq!(length, expected.len());
}

#[test]
fn a_null_data_type_with_a_length_is_refused_and_with_no_length_is_empty() {
    let node = create_node(&unique("subscribe_type"));
    let topic = format!("/{}", unique("subscribe_type"));
    let options = HyphaSubscriberOptions {
        depth: 1,
        no_publisher_warning_after_nanos: 0,
        ..Default::default()
    };
    let subscribe = |data_type_len: usize| {
        let mut subscriber = std::ptr::null_mut();
        let status = unsafe {
            hypha_subscribe_typed(
                node,
                topic.as_ptr().cast(),
                topic.len(),
                std::ptr::null(),
                data_type_len,
                MD5.as_ptr().cast(),
                MD5.len(),
                std::ptr::null(),
                0,
                &raw const options,
                &raw mut subscriber,
            )
        };
        (status, subscriber)
    };
    let (status, subscriber) = subscribe(5);
    assert_eq!((status, subscriber.is_null()), (HyphaStatus::InvalidArgument, true));
    let (status, subscriber) = subscribe(0);
    assert_eq!(status, HyphaStatus::Ok, "a null type with no length is empty");
    unsafe { hypha_subscriber_destroy(subscriber) };
    unsafe { crate::common::destroy_node(node) };
}
