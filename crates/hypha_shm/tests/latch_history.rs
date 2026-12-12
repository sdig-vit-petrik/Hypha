//! A latched publisher hands its last sample to a late subscriber, once; an unlatched one nothing.
#![cfg(test)]

use std::time::{SystemTime, UNIX_EPOCH};

use hypha_core::port::{QosPolicy, QosRequest, TopicSpec};
use hypha_shm::{Pace, Publisher, Steady, Subscriber, Transport};
use hypha_wire::frame::FrameMetadata;

fn unique_topic(label: &str) -> String {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_nanos());
    format!("/{label}_{}_{nanos}", std::process::id())
}

/// Send one sample whose payload is `value`, sent now.
fn send(publisher: &mut Publisher, sequence: u64, value: u8) {
    let now = u64::try_from(hypha_time::steady_now().nanos()).expect("a steady time");
    send_at(publisher, sequence, value, now);
}

/// Send one sample whose payload is `value`, stamped as sent at `sent` nanoseconds.
fn send_at(publisher: &mut Publisher, sequence: u64, value: u8, sent: u64) {
    let mut loan = publisher.loan(1).expect("loan");
    *loan.as_mut_bytes().first_mut().expect("the payload byte") = value;
    loan.send_frame(
        FrameMetadata {
            schema_hash: 1,
            publisher_id: 7,
            sequence,
            transport_sent_nanos: sent,
            framework_sent_nanos: sent,
        },
        0,
    )
    .expect("send");
}

/// The payload byte of every pending sample.
fn drain(subscriber: &mut Subscriber) -> Vec<u8> {
    let mut values = Vec::new();
    while let Some(sample) = subscriber.try_receive().expect("receive") {
        values.push(*sample.payload().first().expect("the payload byte"));
    }
    values
}

fn transport(label: &str) -> Transport {
    Transport::with_name(&unique_topic(label).replace('/', "")).expect("transport")
}

#[test]
fn a_latched_sample_carries_the_flag_in_its_verified_header() {
    let transport = transport("latch_flag");
    let latched =
        TopicSpec::new(&unique_topic("latch_flag")).with_type("hypha_test/Data").latched();
    let plain = TopicSpec::new(&unique_topic("latch_flag_plain")).with_type("hypha_test/Data");
    let mut latched_publisher = transport.publish(&latched).expect("latched publisher");
    let mut plain_publisher = transport.publish(&plain).expect("plain publisher");
    send(&mut latched_publisher, 1, 1);
    send(&mut plain_publisher, 1, 2);

    let latched_sub = transport.subscribe(&latched).expect("latched subscriber");
    let plain_sub = transport.subscribe(&plain).expect("plain subscriber");
    transport.replay_latched();
    let sample = latched_sub.try_receive().expect("receive").expect("the latched sample");
    assert!(verified_latch(&sample), "the latched sample carries the flag");

    send(&mut plain_publisher, 2, 3);
    let sample = plain_sub.try_receive().expect("receive").expect("a live plain sample");
    assert!(!verified_latch(&sample), "a plain sample carries no latch flag");
}

/// Verify the header of `sample` against its payload and return its latch flag.
fn verified_latch(sample: &hypha_shm::Sample) -> bool {
    let header = sample.header();
    hypha_wire::frame::verify(sample.topic_code(), &header, sample.payload())
        .expect("the header verifies")
        .latched()
}

#[test]
fn a_late_subscriber_of_a_latched_topic_receives_the_last_sample_once() {
    let transport = transport("latch_late");
    let spec = TopicSpec::new(&unique_topic("latch_late")).with_type("hypha_test/Data").latched();
    let mut publisher = transport.publish(&spec).expect("publish");
    send(&mut publisher, 1, 1);
    send(&mut publisher, 2, 2);

    let mut subscriber = transport.subscribe(&spec).expect("subscribe");
    transport.replay_latched();
    assert_eq!(drain(&mut subscriber), vec![2]);
    for _ in 0..3 {
        transport.replay_latched();
    }
    assert!(drain(&mut subscriber).is_empty(), "a later check repeated the latched sample");
}

#[test]
fn a_subscriber_that_exists_first_receives_each_latched_sample_once() {
    let transport = transport("latch_first");
    let topic = unique_topic("latch_first");
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data").latched();
    // This subscriber exists before the publisher, so it declares the service it creates.
    let declared = TopicSpec::new(&topic)
        .with_type("hypha_test/Data")
        .latched()
        .with_qos(QosRequest::Declared(QosPolicy::new("default", 8, 16, 32)));
    let mut subscriber = transport.subscribe(&declared).expect("subscribe");
    let mut publisher = transport.publish(&spec).expect("publish");
    send(&mut publisher, 1, 1);
    transport.replay_latched();
    assert_eq!(drain(&mut subscriber), vec![1]);
}

#[test]
fn a_subscriber_that_replaces_a_leaving_one_between_checks_receives_the_latched_sample() {
    let transport = transport("latch_replace");
    let spec =
        TopicSpec::new(&unique_topic("latch_replace")).with_type("hypha_test/Data").latched();
    let mut publisher = transport.publish(&spec).expect("publish");
    send(&mut publisher, 1, 1);

    let mut first = transport.subscribe(&spec).expect("first subscriber");
    transport.replay_latched();
    assert_eq!(drain(&mut first), vec![1]);
    drop(first);

    let mut second = transport.subscribe(&spec).expect("second subscriber");
    transport.replay_latched();
    assert_eq!(drain(&mut second), vec![1]);
}

#[test]
fn a_late_subscriber_of_an_unlatched_topic_receives_nothing_old() {
    let transport = transport("latch_none");
    let spec = TopicSpec::new(&unique_topic("latch_none")).with_type("hypha_test/Data");
    let mut publisher = transport.publish(&spec).expect("publish");
    send(&mut publisher, 1, 1);

    let mut subscriber = transport.subscribe(&spec).expect("subscribe");
    transport.replay_latched();
    assert!(drain(&mut subscriber).is_empty(), "an old sample reached a late subscriber");

    // The next send brings the old sample along as history; only the new one is kept.
    send(&mut publisher, 2, 2);
    assert_eq!(drain(&mut subscriber), vec![2]);
}

#[test]
fn an_unlatched_publisher_beside_a_latched_one_stays_unlatched() {
    let transport = transport("latch_mixed");
    let topic = unique_topic("latch_mixed");
    let latched = TopicSpec::new(&topic).with_type("hypha_test/Data").latched();
    let plain = TopicSpec::new(&topic).with_type("hypha_test/Data");
    let mut latched_publisher = transport.publish(&latched).expect("latched publisher");
    let mut plain_publisher = transport.publish(&plain).expect("plain publisher");
    send(&mut latched_publisher, 1, 1);
    send(&mut plain_publisher, 1, 2);

    let mut subscriber = transport.subscribe(&plain).expect("subscribe");
    transport.replay_latched();
    assert_eq!(drain(&mut subscriber), vec![1], "only the latched sample is old news");
}

#[test]
fn a_growable_latched_publisher_drains_retired_ports_across_multiple_growths() {
    let transport = transport("latch_grow");
    let policy = QosPolicy {
        name: "one_pub".to_owned(),
        max_depth: 4,
        max_subscribers: 4,
        max_publishers: 1,
    };
    let spec = TopicSpec::new(&unique_topic("latch_grow"))
        .with_type("hypha_test/Data")
        .with_qos(QosRequest::Declared(policy))
        .latched();
    let publisher = transport.publish(&spec).expect("publish");
    let mut subscriber = transport.subscribe(&spec).expect("subscribe");

    let send_sized = |seq: u64, size: usize, tag: u8| {
        let now = u64::try_from(hypha_time::steady_now().nanos()).expect("steady time");
        let mut loan = publisher.loan(size).expect("loan");
        if let Some(first) = loan.as_mut_bytes().first_mut() {
            *first = tag;
        }
        loan.send_frame(
            FrameMetadata {
                schema_hash: 1,
                publisher_id: 7,
                sequence: seq,
                transport_sent_nanos: now,
                framework_sent_nanos: now,
            },
            0,
        )
        .expect("send");
    };

    // Initial port (4 KiB), then grow to 8 KiB, then grow again to 16 KiB after draining.
    // If retiring port 1 leaked its latch bit, port 1 would never drain and the 2nd growth
    // would fail with ResourceLimit (ControlShape holds 2 * max_publishers = 2 entries).
    send_sized(1, 64, 1);
    assert_eq!(drain(&mut subscriber), vec![1]);
    send_sized(2, 5_000, 2);
    assert_eq!(drain(&mut subscriber), vec![2]);
    send_sized(3, 12_000, 3);
    assert_eq!(drain(&mut subscriber), vec![3]);

    let mut late = transport.subscribe(&spec).expect("late");
    transport.replay_latched();
    assert_eq!(drain(&mut late), vec![3], "late subscriber gets the latest latched frame");
}

/// Growing a latched publisher without sending a replacement frame carries the latched
/// sample onto the grown port: existing subscribers receive no duplicate, while a late
/// subscriber still receives the latched sample after one or more growths (#760).
#[test]
fn a_growable_latched_publisher_preserves_latched_sample_across_growth() {
    let transport = transport("latch_carry");
    let spec = TopicSpec::new(&unique_topic("latch_carry"))
        .with_type("hypha_test/Data")
        .with_initial_payload(64)
        .latched();
    let publisher = transport.publish(&spec).expect("publish");
    let mut existing = transport.subscribe(&spec).expect("existing");

    let now = u64::try_from(hypha_time::steady_now().nanos()).expect("steady time");
    let mut loan = publisher.loan(16).expect("loan");
    loan.as_mut_bytes().fill(42);
    loan.send_frame(
        FrameMetadata {
            schema_hash: 1,
            publisher_id: 7,
            sequence: 1,
            transport_sent_nanos: now,
            framework_sent_nanos: now,
        },
        0,
    )
    .expect("send");
    assert_eq!(drain(&mut existing), vec![42], "existing subscriber gets initial sample");

    // Grow twice without sending on the new ports (loan then drop).
    drop(publisher.loan(512).expect("grow 1"));
    drop(publisher.loan(4_096).expect("grow 2"));

    transport.replay_latched();
    assert!(drain(&mut existing).is_empty(), "existing subscriber gets no duplicate on growth");

    let late = transport.subscribe(&spec).expect("late");
    transport.replay_latched();
    let sample = late.try_receive().expect("receive").expect("late gets carried latched sample");
    assert_eq!(sample.payload(), [42_u8; 16]);
}

/// A loan taken before a growth and sent after it follows the frame that caused the growth,
/// as it was sent, and keeps no port: the retired port drains, and the next growth finds its
/// table entry free (#743).
#[test]
fn a_loan_sent_after_its_port_retired_does_not_keep_the_port() {
    let transport = transport("latch_late_send");
    let policy = QosPolicy {
        name: "one_pub".to_owned(),
        max_depth: 4,
        max_subscribers: 4,
        max_publishers: 1,
    };
    let spec = TopicSpec::new(&unique_topic("latch_late_send"))
        .with_type("hypha_test/Data")
        .with_qos(QosRequest::Declared(policy))
        .with_loaned_samples(2)
        .latched();
    let publisher = transport.publish(&spec).expect("publish");
    let mut subscriber = transport.subscribe(&spec).expect("subscribe");
    let metadata = |sequence: u64| FrameMetadata {
        schema_hash: 1,
        publisher_id: 7,
        sequence,
        transport_sent_nanos: u64::try_from(hypha_time::steady_now().nanos()).expect("steady"),
        framework_sent_nanos: u64::try_from(hypha_time::steady_now().nanos()).expect("steady"),
    };
    let tagged = |size: usize, tag: u8| {
        let mut loan = publisher.loan(size).expect("loan");
        *loan.as_mut_bytes().first_mut().expect("the payload byte") = tag;
        loan
    };

    let early = tagged(64, 1);
    tagged(5_000, 2).send_frame(metadata(1), 0).expect("send on the grown port");
    early.send_frame(metadata(2), 0).expect("send on the retired port");
    assert_eq!(drain(&mut subscriber), vec![2, 1], "the frames arrive in the order they were sent");

    // The table holds two entries. A retired port that kept a latched slot would hold one
    // for good, and this second growth would be refused.
    tagged(12_000, 3).send_frame(metadata(3), 0).expect("a second growth");
    assert_eq!(drain(&mut subscriber), vec![3]);
}

/// A frame the framework stamped before the subscriber existed is history of an unlatched
/// publisher: it is dropped on arrival, and a frame stamped after it is delivered.
#[test]
fn a_frame_stamped_before_the_subscriber_existed_is_skipped() {
    let transport = transport("history_stamp");
    let spec = TopicSpec::new(&unique_topic("history_stamp")).with_type("hypha_test/Data");
    let publisher = transport.publish(&spec).expect("publish");
    let mut subscriber = transport.subscribe(&spec).expect("subscribe");
    let stamped = |nanos: u64, value: u8| {
        let mut loan = publisher.loan(1).expect("loan");
        *loan.as_mut_bytes().first_mut().expect("the payload byte") = value;
        let metadata = FrameMetadata {
            schema_hash: 1,
            publisher_id: 7,
            sequence: 0,
            transport_sent_nanos: nanos,
            framework_sent_nanos: nanos,
        };
        loan.send_frame(metadata, 0).expect("send");
    };
    let now = u64::try_from(hypha_time::steady_now().nanos()).expect("a steady time");
    stamped(1, 1);
    stamped(now, 2);
    assert_eq!(drain(&mut subscriber), vec![2]);
}

/// A subscriber stamps its creation with the session's steady source, so a virtual clock
/// decides which samples are history: one sent after the stamp is kept, one before it is not.
#[test]
fn a_subscriber_takes_its_creation_stamp_from_the_steady_source_of_its_session() {
    let created = 1_000;
    let steady = Steady::new(move || hypha_time::Time::from_nanos(created));
    let name = unique_topic("stamp_source").replace('/', "");
    let transport = Transport::with_clock(&name, steady, Pace::Host).expect("transport");
    let spec = TopicSpec::new(&unique_topic("stamp_source")).with_type("hypha_test/Data");
    let mut publisher = transport.publish(&spec).expect("publish");
    let mut subscriber = transport.subscribe(&spec).expect("subscribe");

    send_at(&mut publisher, 1, 1, 999);
    send_at(&mut publisher, 2, 2, 1_001);
    assert_eq!(drain(&mut subscriber), vec![2], "the real clock would have kept neither");
}
