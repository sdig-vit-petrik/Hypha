//! The samples an owning receive may hold: two of a publisher, a refusal, and a release.

use hypha_node::status::Error;
use hypha_sdk::{BusNode, ReceiveError, SubscriberOptions};
use hypha_testkit::unique_name;

const MD5: &str = "d9d213e8c146065ec958333c617eb1a6";

#[test]
fn a_third_held_sample_is_refused_until_one_is_released() {
    let bus = BusNode::new(&unique_name("borrow_limit")).expect("node");
    let topic = format!("/hypha_node/borrow_limit/{}", unique_name("topic"));
    let mut publisher = bus.publish_raw(&topic, "std_msgs/Bytes", MD5, "").expect("publisher");
    let options = SubscriberOptions::default().keeping(4);
    let mut subscriber = bus.subscribe_raw_with_options(&topic, options).expect("subscriber");

    for _ in 0_u8..3 {
        assert!(publisher.publish(&[0; 4]));
    }

    let first = subscriber.try_receive().expect("first receive");
    assert!(first.is_some());

    let second = subscriber.try_receive().expect("second receive");
    assert!(second.is_some());

    let third = subscriber.try_receive();
    let refused = third.err().map(ReceiveError::status);
    assert_eq!(refused, Some(Error::BorrowLimit as i32));

    drop(first);

    let retried = subscriber.try_receive().expect("retried receive");
    assert!(retried.is_some());

    drop(retried);
    drop(second);
}
