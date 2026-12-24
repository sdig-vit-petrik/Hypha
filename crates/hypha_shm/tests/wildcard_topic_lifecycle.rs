//! A wildcard subscription joins the topics that exist at creation, and those created later.
#![cfg(test)]

mod support;
use support::sealed_send;

use std::time::Duration;

use hypha_core::port::{PortError, TopicSpec};
use hypha_shm::{Publisher, Subscriber, Transport};
use hypha_testkit::unique_name;

fn send(publisher: &mut Publisher, payload: &[u8]) {
    let mut loan = publisher.loan(payload.len()).expect("loan");
    loan.as_mut_bytes().copy_from_slice(payload);
    loan.send_frame(sealed_send::metadata(), 0).expect("send");
}

/// Polls for up to `window`, sending on each pass; true when a sample arrived.
fn receives_within(
    subscriber: &mut Subscriber,
    publisher: &mut Publisher,
    window: Duration,
) -> bool {
    hypha_testkit::wait_until(window, || {
        send(publisher, b"hello");
        subscriber.try_receive().expect("receive").is_some()
    })
}

#[test]
fn a_publisher_present_at_subscribe_time_is_followed() {
    let transport = Transport::with_name(&unique_name("oneshot_early")).expect("transport");
    let prefix = format!("/{}", unique_name("early"));
    let topic = format!("{prefix}/one");
    let mut publisher =
        transport.publish(&TopicSpec::new(&topic).with_type("std_msgs/String")).expect("publisher");

    let pattern = format!("{prefix}/*");
    let mut subscriber = transport
        .subscribe(&TopicSpec::new(&pattern).with_type("std_msgs/String").keeping(2))
        .expect("wildcard subscriber");

    assert!(
        receives_within(&mut subscriber, &mut publisher, Duration::from_secs(2)),
        "a topic that existed at subscribe time must be followed"
    );
    let sample = subscriber.try_receive().expect("receive");
    if let Some(sample) = sample {
        assert_eq!(sample.topic(), topic);
    }
}

#[test]
fn a_publisher_that_starts_later_is_followed() {
    let transport = Transport::with_name(&unique_name("follow_late")).expect("transport");
    let prefix = format!("/{}", unique_name("late"));
    let pattern = format!("{prefix}/*");

    // Nothing matches yet, so this subscription follows nothing at first.
    let mut subscriber = transport
        .subscribe(&TopicSpec::new(&pattern).with_type("std_msgs/String").keeping(2))
        .expect("wildcard subscriber");

    let topic = format!("{prefix}/one");
    let mut publisher =
        transport.publish(&TopicSpec::new(&topic).with_type("std_msgs/String")).expect("publisher");

    assert!(
        receives_within(&mut subscriber, &mut publisher, Duration::from_secs(2)),
        "a topic created after the subscription must be followed"
    );
    let sample = subscriber.try_receive().expect("receive");
    if let Some(sample) = sample {
        assert_eq!(sample.topic(), topic);
    }
}

#[test]
fn a_topic_that_does_not_match_is_not_joined() {
    let transport = Transport::with_name(&unique_name("follow_other")).expect("transport");
    let prefix = format!("/{}", unique_name("match"));
    let pattern = format!("{prefix}/*");
    let subscriber = transport
        .subscribe(&TopicSpec::new(&pattern).with_type("std_msgs/String").keeping(2))
        .expect("wildcard subscriber");

    let elsewhere = format!("/{}/one", unique_name("elsewhere"));
    let mut publisher = transport
        .publish(&TopicSpec::new(&elsewhere).with_type("std_msgs/String"))
        .expect("publisher");
    let matching = format!("{prefix}/one");
    let _matching = transport
        .publish(&TopicSpec::new(&matching).with_type("std_msgs/String"))
        .expect("publisher");

    // The receive finds the registry changed, and joins the matching topic only.
    send(&mut publisher, b"hello");
    assert!(subscriber.try_receive().expect("receive").is_none(), "nothing outside the pattern");
    assert_eq!(subscriber.topics_buffer_size(), 2, "one stream, of the matching topic, is read");
}

#[test]
fn a_wildcard_refuses_a_queue_deeper_than_any_topic_admits() {
    let transport = Transport::with_name(&unique_name("oneshot_qos")).expect("transport");
    let prefix = format!("/{}", unique_name("qos"));
    let topic = format!("{prefix}/one");
    let _publisher =
        transport.publish(&TopicSpec::new(&topic).with_type("std_msgs/String")).expect("publisher");

    let pattern = format!("{prefix}/*");
    let result =
        transport.subscribe(&TopicSpec::new(&pattern).with_type("std_msgs/String").keeping(257));
    assert!(matches!(result, Err(PortError::InvalidArgument)));
}

#[test]
fn a_wildcard_reports_exhausted_subscriber_capacity() {
    let transport = Transport::with_name(&unique_name("oneshot_capacity")).expect("transport");
    let prefix = format!("/{}", unique_name("capacity"));
    let topic = format!("{prefix}/one");
    let spec = TopicSpec::new(&topic).with_type("std_msgs/String");
    let _publisher = transport.publish(&spec).expect("publisher");
    // The subscribers fill every slot of the stream.
    let _subscribers: Vec<_> = (0..hypha_shm::qos::MAX_SUBSCRIBERS)
        .map(|_| transport.subscribe(&spec).expect("a subscriber"))
        .collect();

    let pattern = format!("{prefix}/*");
    let wildcard = TopicSpec::new(&pattern).with_type("std_msgs/String");
    let result = transport.subscribe(&wildcard);
    assert!(matches!(result, Err(PortError::ResourceLimit)));
}
