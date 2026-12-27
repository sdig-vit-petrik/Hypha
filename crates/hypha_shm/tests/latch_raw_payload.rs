//! Latching must not treat raw bytes as wire frames.
#![cfg(test)]

mod support;
use support::send_bytes;

use hypha_core::port::TopicSpec;
use hypha_shm::Transport;
use hypha_testkit::unique_name;

#[test]
fn a_latch_retains_only_the_last_raw_payload() {
    let transport = Transport::with_name(&unique_name("latch_raw")).expect("transport");
    let topic = format!("/{}", unique_name("latch_raw_topic"));
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data").latched();
    let publisher = transport.publish(&spec).expect("publish");
    send_bytes(&publisher, b"raw-data-0000001");
    send_bytes(&publisher, b"raw-data-0000002");

    let subscriber = transport.subscribe(&spec).expect("subscribe");
    transport.housekeep();
    let last = subscriber.try_receive().expect("receive").expect("the last sample");
    assert_eq!(last.payload(), b"raw-data-0000002");
    assert!(subscriber.try_receive().expect("receive").is_none(), "the latch keeps one sample");
}
