//! A publisher and a subscriber communicate in both creation orders.
#![cfg(test)]

mod support;
use support::sealed_send;

use hypha_core::port::TopicSpec;
use hypha_shm::Transport;
use hypha_testkit::unique_name;

#[test]
fn both_creation_orders_communicate() {
    let transport = Transport::new().expect("a transport: /dev/shm must be writable");
    for publisher_first in [true, false] {
        let topic = format!("/{}", unique_name("start_order"));
        let spec = TopicSpec::new(&topic).with_type("std_msgs/String").keeping(2);
        let publish = || transport.publish(&spec).expect("a publisher");
        let subscribe = || transport.subscribe(&spec).expect("a subscriber");
        let (publisher, subscriber) = if publisher_first {
            let publisher = publish();
            (publisher, subscribe())
        } else {
            let subscriber = subscribe();
            (publish(), subscriber)
        };

        let mut loan = publisher.loan(16).expect("a loan");
        loan.as_mut_bytes().fill(0x55);
        loan.send_frame(sealed_send::metadata(), 0).expect("a send");
        let sample = subscriber.try_receive().expect("receive").expect("the sample");
        assert_eq!(sample.payload(), &[0x55; 16], "publisher first: {publisher_first}");
    }
}
