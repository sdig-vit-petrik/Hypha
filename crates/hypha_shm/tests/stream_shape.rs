//! The one stream shape of every topic (#650): no endpoint configures a topic's service,
//! every subscriber is equal, and the limits are ceilings that refuse the endpoint past
//! them. A payload bound belongs to each publisher.
#![cfg(test)]

mod support;
use support::sealed_send;
use support::test_log::{install, logged};

use hypha_core::port::{PayloadCapacity, PortError, TopicSpec};
use hypha_shm::{Transport, qos};
use hypha_testkit::unique_name as unique;

const STRING: &str = "std_msgs/String";
const CLOCK: &str = "rosgraph_msgs/Clock";
const CLOCK_MD5: &str = "a9c97c1d230cfc112e270351a944ee47";

fn topic(label: &str) -> String {
    format!("/{}", unique(label))
}

fn transport(label: &str) -> Transport {
    Transport::with_name(&unique(label)).expect("transport")
}

/// Send one byte on `publisher`.
fn send(publisher: &hypha_shm::Publisher, byte: u8) {
    let mut loan = publisher.loan(1).expect("a loan");
    loan.as_mut_bytes()[0] = byte;
    loan.send_frame(sealed_send::metadata(), 0).expect("a send");
}

#[test]
fn the_stream_shape_is_sixty_four_publishers_sixty_four_subscribers_and_queues_of_256() {
    assert_eq!((qos::MAX_PUBLISHERS, qos::MAX_SUBSCRIBERS), (64, 64));
    assert_eq!((qos::MAX_QUEUE, qos::DEFAULT_QUEUE), (256, 32));
}

/// Depth 0 is the default queue, 256 the deepest, and 257 is refused with a line, whoever
/// opened the topic first; a framework topic has the same shape.
#[test]
fn a_queue_deeper_than_256_is_an_invalid_argument_in_every_start_order() {
    install();
    for (label, publisher_first) in [("sub_first", false), ("pub_first", true)] {
        let transport = transport(label);
        let topic = topic(label);
        let spec = TopicSpec::new(&topic).with_type(STRING);
        let publisher = publisher_first.then(|| transport.publish(&spec).expect("a publisher"));
        let refused = transport.subscribe(&spec.clone().keeping(qos::MAX_QUEUE + 1));
        assert_eq!(refused.err(), Some(PortError::InvalidArgument), "{label}");
        let line = format!("topic '{topic}': a queue of 257 samples is refused");
        assert!(logged(log::Level::Error, &line), "{label}: no line holds '{line}'");
        let default = transport.subscribe(&spec).expect("depth 0");
        assert_eq!(default.buffer_size(), qos::DEFAULT_QUEUE, "{label}");
        let deepest = transport.subscribe(&spec.clone().keeping(qos::MAX_QUEUE)).expect("256");
        assert_eq!(deepest.buffer_size(), qos::MAX_QUEUE, "{label}");
        drop(publisher);
    }
    let transport = transport("framework");
    let clock = TopicSpec::new("/clock_progress").with_type(STRING).keeping(qos::MAX_QUEUE);
    assert_eq!(transport.subscribe(&clock).expect("a framework topic").buffer_size(), 256);
}

/// A subscriber may open a topic before any publisher exists: it creates the stream, and
/// receives from the publisher that comes later.
#[test]
fn a_subscriber_may_open_a_topic_first_and_reads_the_publisher_that_follows() {
    let transport = transport("sub_creates");
    let topic = topic("sub_creates");
    let subscriber = transport.subscribe(&TopicSpec::new(&topic)).expect("a first subscriber");
    let typed = transport.subscribe(&TopicSpec::new(&topic).with_type(STRING)).expect("typed");
    let publisher = transport.publish(&TopicSpec::new(&topic).with_type(STRING)).expect("pub");
    send(&publisher, 7);
    for reader in [&subscriber, &typed] {
        let sample = reader.try_receive().expect("a receive").expect("the sample");
        assert_eq!(sample.payload(), [7]);
    }
}

/// Every subscriber is equal: ten plain subscribers connect and read, the 64 subscribers of
/// a topic all connect, and the 65th is refused with a line that names the topic and the
/// limit. A slot freed is taken again.
#[test]
fn the_sixty_fifth_subscriber_is_refused_and_every_earlier_one_reads() {
    install();
    let transport = transport("sub_limit");
    let topic = topic("sub_limit");
    let spec = TopicSpec::new(&topic).with_type(STRING).keeping(1);
    let publisher = transport.publish(&spec).expect("a publisher");
    let mut subscribers: Vec<_> =
        (0..10).map(|_| transport.subscribe(&spec).expect("a plain subscriber")).collect();
    send(&publisher, 1);
    for subscriber in &subscribers {
        assert_eq!(subscriber.try_receive().expect("a receive").expect("a sample").payload(), [1]);
    }
    subscribers.extend(
        (10..qos::MAX_SUBSCRIBERS).map(|_| transport.subscribe(&spec).expect("a subscriber")),
    );
    assert_eq!(transport.subscribe(&spec).err(), Some(PortError::ResourceLimit));
    let line = format!("topic '{topic}' holds the 64 subscribers a topic admits");
    assert!(logged(log::Level::Error, &line), "no line holds '{line}'");
    send(&publisher, 2);
    for subscriber in &subscribers {
        assert_eq!(subscriber.try_receive().expect("a receive").expect("a sample").payload(), [2]);
    }
    drop(subscribers.pop());
    assert!(transport.subscribe(&spec).is_ok(), "a freed slot is taken again");
}

/// The 65th publisher of a topic is refused with a line that names the topic and the limit.
#[test]
fn the_sixty_fifth_publisher_is_refused_with_the_limit_in_the_line() {
    install();
    let transport = transport("pub_limit");
    let topic = topic("pub_limit");
    let spec = TopicSpec::new(&topic).with_type(STRING);
    let publishers: Vec<_> =
        (0..qos::MAX_PUBLISHERS).map(|_| transport.publish(&spec).expect("a publisher")).collect();
    assert_eq!(transport.publish(&spec).err(), Some(PortError::ResourceLimit));
    let line = format!("topic '{topic}' holds the 64 publishers a topic admits");
    assert!(logged(log::Level::Error, &line), "no line holds '{line}'");
    drop(publishers);
}

#[test]
fn a_fixed_size_type_is_bounded_to_its_size_whatever_the_payload_bound() {
    let transport = transport("qos_fixed");
    let topic = topic("qos_fixed_topic");
    let spec = TopicSpec::new(&topic)
        .with_type(CLOCK)
        .with_md5(CLOCK_MD5)
        .with_definition("time clock")
        .with_payload_capacity(PayloadCapacity::Growable);
    let publisher = transport.publish(&spec).expect("clock publisher");
    assert_eq!(publisher.max_payload(), Some(8));
    // A bound has no effect on a fixed-size type, also one below its size.
    let smaller = spec.with_payload_capacity(PayloadCapacity::Bounded(4));
    let bounded = transport.publish(&smaller).expect("a bound below the fixed size is ignored");
    assert_eq!(bounded.max_payload(), Some(8));
}

#[test]
fn a_variable_size_type_is_growable_unless_its_endpoint_names_a_bound() {
    let transport = transport("qos_variable");
    let growable_topic = topic("qos_variable_topic");
    let growable =
        transport.publish(&TopicSpec::new(&growable_topic).with_type(STRING)).expect("pub");
    assert!(growable.max_payload().is_none());
    let mut loan = growable.loan(1 << 20).expect("a megabyte is no limit");
    loan.as_mut_bytes().fill(1);

    let other = topic("qos_variable_bounded");
    let bounded = TopicSpec::new(&other)
        .with_type(STRING)
        .with_payload_capacity(PayloadCapacity::Bounded(300));
    let publisher = transport.publish(&bounded).expect("bounded publisher");
    assert_eq!(publisher.max_payload(), Some(300));
    assert!(matches!(publisher.loan(301), Err(PortError::TooLarge { requested: 301, limit: 300 })));
    let mut sample = publisher.loan(300).expect("the limit is admitted");
    sample.as_mut_bytes().fill(2);
    sample.send_frame(sealed_send::metadata(), 0).expect("send");
}
