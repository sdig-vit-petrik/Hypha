//! Topic name overloading (#209): a frame whose header names another schema than the stream
//! it travels on is a fault, and still counted as one. A transport publisher of version 1's
//! stream stamps version 2, which only this crate can make: it alone reaches the transport.
//! The other overloading cases are observed through the Rust SDK
//! (`crates/hypha_sdk/tests/topic_overloading.rs`).
#![cfg(test)]

use hypha_node::timeline::HostOnly;
use std::time::Duration;

use hypha_core::port::TopicSpec;
use hypha_node::cycle::{HyphaCycleBindingOptions, HyphaCycleInputMode};
use hypha_node::safe::{
    CallbackAction, HYPHA_DEFAULT_NO_PUBLISHER_WARNING_NANOS, HyphaSubscriber, SubscriberIdentity,
    SubscriberSettings, cycle_bind_input, cycle_commit, cycle_create, cycle_tick, image_binding,
    node_create, node_default_waitset, node_destroy, subscribe_typed, subscriber_counters,
    subscriber_receive,
};
use hypha_shm::Transport as BackendTransport;
use hypha_testkit::unique_name;

/// Version 1 of a message under migration: the same type name as version 2, one field.
const DATA_TYPE: &str = "overload_test/Reading";
const VERSION_1_MD5: &str = "b3087778e93fcd34cc8d65bc54e850d1";
const VERSION_1_DEFINITION: &str = "int32 value\n";
/// Version 2: two fields more, so another MD5.
const VERSION_2_MD5: &str = "f79835def461350458ead76f07016dd7";

fn mismatches(subscriber: &HyphaSubscriber) -> u64 {
    subscriber_counters(subscriber).schema_mismatch
}

/// Reads `subscriber` until it is empty, failing on any frame it returns.
fn assert_returns_nothing(subscriber: &HyphaSubscriber) {
    loop {
        match subscriber_receive(subscriber) {
            Ok(None) => return,
            Ok(Some(_)) => panic!("a frame of another schema was returned"),
            Err(_) => {}
        }
    }
}

#[test]
fn a_frame_of_another_schema_than_its_stream_is_still_a_schema_mismatch() {
    let node =
        node_create(&HostOnly, &unique_name("overload_wrong_hash"), None, None).expect("node");
    let topic = format!("/overload/{}", unique_name("wrong_hash"));
    let transport =
        BackendTransport::with_name(&unique_name("overload_wrong_sender")).expect("transport");
    let spec = TopicSpec::new(&topic)
        .with_type(DATA_TYPE)
        .with_md5(VERSION_1_MD5)
        .with_definition(VERSION_1_DEFINITION);
    let wrong = transport.publish(&spec).expect("publisher of version 1's stream");
    let identity = SubscriberIdentity {
        data_type: DATA_TYPE,
        expected_md5: Some(VERSION_1_MD5),
        definition: "",
    };
    let settings = || SubscriberSettings {
        depth: 16,
        no_publisher_warning_after_nanos: HYPHA_DEFAULT_NO_PUBLISHER_WARNING_NANOS,
    };
    let v1_in = subscribe_typed(&node, &topic, &identity, settings()).expect("typed subscriber");
    let cycle_in = subscribe_typed(&node, &topic, &identity, settings()).expect("a cycle's input");
    let lease = node_default_waitset(&node).expect("the default WaitSet");
    let set = lease.waitset().expect("the WaitSet");
    let cycle = cycle_create(set, "reader", 1_000_000).expect("a cycle");
    let options = HyphaCycleBindingOptions {
        mode: HyphaCycleInputMode::Latest,
        max_samples_per_iteration: 1,
        optional: false,
    };
    cycle_bind_input(set, cycle, Some(cycle_in), &options).expect("an input");
    cycle_commit(set, cycle).expect("a commit");

    let now = u64::try_from(hypha_time::steady_now().nanos()).expect("a steady time");
    let mut loan = wrong.loan(4).expect("loan");
    loan.as_mut_bytes().copy_from_slice(&[1, 0, 0, 0]);
    let metadata = hypha_wire::frame::FrameMetadata {
        schema_hash: hypha_wire::schema_hash_from_md5(VERSION_2_MD5).expect("a schema hash"),
        publisher_id: 1,
        sequence: 1,
        transport_sent_nanos: now,
        framework_sent_nanos: now,
    };
    loan.send_frame(metadata, 0).expect("send");

    let refused = hypha_testkit::wait_until(Duration::from_secs(20), || {
        if mismatches(&v1_in) > 0 {
            return true;
        }
        assert_returns_nothing(&v1_in);
        false
    });
    assert!(refused, "the wrong frame was not refused");
    assert_eq!(mismatches(&v1_in), 1);

    // The image of a step carries what the subscriber of its input counted.
    let counted = hypha_testkit::wait_until(Duration::from_secs(20), || {
        let mut seen = 0;
        let answer = cycle_tick(set, cycle, 0, |image, _, _| {
            seen = image_binding(image, 0).expect("the input").transport.schema_mismatch;
            CallbackAction::Continue
        });
        assert_eq!(answer, CallbackAction::Continue);
        seen == 1
    });
    assert!(counted, "the step's image does not carry the refused frame");
    // The default WaitSet holds a share of its node until the node is destroyed.
    drop(lease);
    node_destroy(&node);
}
