//! A latch must not outlive its publisher.
#![cfg(target_os = "linux")]

mod support;
use support::sealed_send;

use hypha_core::port::{QosPolicy, QosRequest, TopicSpec};
use hypha_shm::Transport;
use hypha_testkit::unique_name;

#[test]
#[expect(clippy::expect_used, reason = "a failing test stops with its message")]
fn dropped_latched_publisher_does_not_replay_to_a_late_subscriber() {
    let transport = Transport::with_name(&unique_name("latch_lifetime"))
        .expect("a transport: /dev/shm must be writable");
    let topic = format!("/{}", unique_name("latch_lifetime_topic"));
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data").keeping(1).latched();
    let publisher = transport.publish(&spec).expect("publish");
    let mut loan = publisher.loan(4).expect("loan");
    loan.as_mut_bytes().copy_from_slice(b"held");
    loan.send_frame(sealed_send::metadata(), 0).expect("send");
    drop(publisher);

    // The publisher is gone, so the late subscriber declares the service it creates.
    let declared = TopicSpec::new(&topic)
        .with_type("hypha_test/Data")
        .keeping(1)
        .with_qos(QosRequest::Declared(QosPolicy::new("default", 8, 16, 32)));
    let subscriber = transport.subscribe(&declared).expect("subscribe");
    assert!(subscriber.try_receive().expect("receive").is_none());
}

#[test]
#[expect(clippy::expect_used, reason = "a failing test stops with its message")]
fn a_latched_publisher_made_again_takes_the_notifier_its_dropped_one_gave_back() {
    let transport = Transport::with_name(&unique_name("latch_again"))
        .expect("a transport: /dev/shm must be writable");
    let topic = format!("/{}", unique_name("latch_again_topic"));
    // One publisher at a time, as `hypha::mapQos` allows: a node built again in its process
    // makes its latched publisher again.
    let spec = TopicSpec::new(&topic)
        .with_type("hypha_test/Data")
        .keeping(1)
        .latched()
        .with_qos(QosRequest::Declared(QosPolicy::new("one_owner", 1, 3, 2)));
    let first = transport.publish(&spec).expect("publish");
    drop(first);
    let again = transport.publish(&spec);
    assert!(again.is_ok(), "the dropped publisher's notifier is given back: {:?}", again.err());
}
