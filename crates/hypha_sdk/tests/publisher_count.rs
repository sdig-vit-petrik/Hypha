//! The SDK view of the publisher count for a raw subscriber.

use hypha_sdk::{BusNode, SubscriberOptions};
use hypha_testkit::unique_name;

#[test]
fn a_subscriber_counts_the_publishers_that_are_connected() {
    let node = BusNode::new(&unique_name("pubcount")).expect("node");
    let topic = format!("/{}", unique_name("pubcount_topic"));
    // A publisher opens the stream, the subscriber joins it, and the publisher leaves.
    let publisher = node
        .publish_raw(&topic, "test/Bytes", "d9d213e8c146065ec958333c617eb1a6", "")
        .expect("publisher");
    let subscriber = node
        .subscribe_raw_with_schema(&topic, "test/Bytes", "", SubscriberOptions::default())
        .expect("subscriber");
    assert_eq!(subscriber.publisher_count(), 1);
    drop(publisher);
    assert_eq!(subscriber.publisher_count(), 0);
}
