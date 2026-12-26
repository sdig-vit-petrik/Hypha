//! The smallest subscriber queue reported by a raw publisher.

use hypha_sdk::BusNode;
use hypha_testkit::unique_name;

#[test]
fn the_smallest_queue_of_the_connected_subscribers_is_reported() {
    let node = BusNode::new(&unique_name("min_buffer")).expect("node");
    let topic = format!("/{}", unique_name("min_buffer_topic"));
    let publisher = node
        .publish_raw(&topic, "std_msgs/Bytes", "f43a8e1b362b75baa741461b46adc7e0", "uint8[] data")
        .expect("publisher");
    assert_eq!(publisher.min_subscriber_buffer(), None);
    let _deep = node.subscribe_raw(&topic, 4).expect("a subscriber");
    assert_eq!(publisher.min_subscriber_buffer(), Some(4));
    let _shallow = node.subscribe_raw(&topic, 2).expect("a second subscriber");
    assert_eq!(publisher.min_subscriber_buffer(), Some(2));
}
