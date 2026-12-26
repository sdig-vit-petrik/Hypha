//! The Rust client facade: raw round trips and the schema filter.

use hypha_sdk::{BusNode, PublisherOptions, SubscriberOptions};
use hypha_testkit::unique_name as unique;

const TYPE_NAME: &str = "std_msgs/MessageForCoverage";
const MD5: &str = "d9d213e8c146065ec958333c617eb1a6";

#[test]
fn node_raw_pub_sub_and_registry_round_trip() {
    let node_name = unique("node");
    let topic = format!("/test/coverage/{}", unique("topic"));
    let node = BusNode::new(&node_name).expect("node");
    assert!(node.ok());

    let mut publisher = node
        .publish_raw_configured(
            &topic,
            "std_msgs/Bytes",
            "992ce8a1687cec8c8bd883ec73ca41d1",
            "string data",
            PublisherOptions::default().latched(),
        )
        .expect("publisher");
    let subscriber_result =
        node.subscribe_raw_with_options(&topic, SubscriberOptions::default().keeping(2));
    assert!(subscriber_result.is_ok());
    let Ok(mut subscriber) = subscriber_result else { return };
    assert!(publisher.publish(b"payload"));
    let sample = subscriber.try_receive().expect("a receive").expect("a sample");
    let identity = sample.identity();
    assert_eq!(identity.topic, topic);
    assert_eq!(sample.bytes(), b"payload");
    assert!(identity.transport_sent_nanos > 0);
    assert!(matches!(subscriber.try_receive(), Ok(None)));
    let nodes = node.list_nodes().expect("nodes");
    assert!(!nodes.is_empty());
    assert!(node.ok());
}

#[test]
fn a_schema_filtered_subscription_passes_matching_frames() {
    let suffix = unique("typed");
    let node = BusNode::new(&format!("{suffix}_node")).expect("node");
    let topic = format!("/test/coverage/{suffix}");
    let mut valid = node.publish_raw(&topic, TYPE_NAME, MD5, "").expect("valid");
    let mut subscriber = node
        .subscribe_raw_with_schema(&topic, TYPE_NAME, MD5, SubscriberOptions::default().keeping(8))
        .expect("subscriber");
    assert!(valid.publish(b"valid"));
    let sample = subscriber.try_receive().expect("a receive").expect("a sample");
    assert_eq!(sample.bytes(), b"valid");
    assert_eq!(subscriber.state().read().transport.schema_mismatch, 0);
}

#[test]
fn a_version_skewed_publisher_is_another_stream_that_a_schema_subscription_never_meets() {
    let suffix = unique("skew");
    let node = BusNode::new(&format!("{suffix}_node")).expect("node");
    let topic = format!("/test/coverage/{suffix}");
    let skew_result = node.publish_raw(&topic, TYPE_NAME, "00000000000000000000000000000000", "");
    let own_result = node.publish_raw(&topic, TYPE_NAME, MD5, "");
    assert!(skew_result.is_ok() && own_result.is_ok());
    let (Ok(mut skew), Ok(_own)) = (skew_result, own_result) else { return };
    let mut subscriber = node
        .subscribe_raw_with_schema(&topic, TYPE_NAME, MD5, SubscriberOptions::default().keeping(8))
        .expect("subscriber");
    assert!(skew.publish(b"valid"));
    // The skewed frame travels on its own stream: no refusal, nothing counted.
    assert!(matches!(subscriber.try_receive(), Ok(None)));
    assert_eq!(subscriber.state().read().transport.schema_mismatch, 0);
}
