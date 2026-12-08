//! Owning receive loan budget: exhaustion, refusal, and release-then-retry.
#![expect(clippy::expect_used, reason = "a failed setup or receive is a test failure")]

use hypha_node::HyphaStatus;
use hypha_sdk::{BusNode, ReceiveError, SubscriberOptions};
use hypha_testkit::unique_name;

const MD5: &str = "d9d213e8c146065ec958333c617eb1a6";

#[test]
fn exhausting_the_loan_budget_refuses_until_a_sample_is_released() {
    let bus = BusNode::new(&unique_name("loan_budget_node")).expect("node");
    let topic = format!("/hypha_node/loan_budget/{}", unique_name("topic"));
    let mut publisher = bus.publish_raw(&topic, "std_msgs/Bytes", MD5, "").expect("publisher");
    // A depth of four is over the transport's own borrow cap of two, so the cap is the
    // budget that refuses the third loan.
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
    assert_eq!(refused, Some(HyphaStatus::BorrowLimit as i32));

    let counters = subscriber.counters().read();
    assert_eq!((counters.loan_budget, counters.loan_held), (2, 2));
    assert!(counters.loan_refused > 0);

    drop(first);

    let retried = subscriber.try_receive().expect("retried receive");
    assert!(retried.is_some());

    drop(retried);
    drop(second);
}
