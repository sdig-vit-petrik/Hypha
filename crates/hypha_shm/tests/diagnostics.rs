//! A refusal, or a damaged file of the domain, is reported in the log with what it names,
//! and the endpoints go on: the publisher past its policy, a reserved topic name, a segment
//! a subscriber cannot read, a schema record that cannot be removed.
#![cfg(target_os = "linux")]
#![expect(clippy::expect_used, reason = "a failing test stops with its message")]

mod support;
use support::sealed_send;
use support::test_log::{install, logged};

use std::os::unix::fs::FileExt as _;
use std::path::PathBuf;

use hypha_core::port::stream::Stream;
use hypha_core::port::{PortError, QosPolicy, QosRequest, TopicSpec};
use hypha_shm::{Publisher, Transport, stream_service_name};
use hypha_testkit::unique_name;

fn topic(label: &str) -> String {
    format!("/{}", unique_name(label))
}

fn send(publisher: &Publisher, byte: u8) {
    let mut loan = publisher.loan(1).expect("loan");
    *loan.as_mut_bytes().first_mut().expect("the payload byte") = byte;
    loan.send_frame(sealed_send::metadata(), 0).expect("send");
}

/// The files of the stream of `spec` in this process's domain, beginning with `p`: the
/// segments of its publisher ports.
fn segments_of(spec: &TopicSpec) -> Vec<PathBuf> {
    let stream = Stream::of(spec).expect("a stream");
    let name = stream_service_name(&stream.topic, stream.schema_hash);
    let key = hypha_msgdef::md5::md5_hex(name.as_bytes());
    let domain = hypha_shm::domain::domain().expect("domain");
    let root = if domain.is_empty() {
        PathBuf::from("/dev/shm/hypha")
    } else {
        PathBuf::from(format!("/dev/shm/hypha-{domain}"))
    };
    std::fs::read_dir(root.join("streams").join(key))
        .expect("the stream's directory")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_prefix('p'))
                .is_some_and(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
        })
        .collect()
}

/// A publisher past the publishers its policy admits is refused, and the line names the
/// topic and the policy.
#[test]
fn a_publisher_past_its_policy_is_refused_with_the_policy_in_the_line() {
    install();
    let transport = Transport::with_name(&unique_name("limit")).expect("transport");
    let topic = topic("policy_limit");
    let policy = QosRequest::Declared(QosPolicy::new("one_only", 1, 2, 2));
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data").with_qos(policy);
    let first = transport.publish(&spec).expect("the first publisher");
    let refused = transport.publish(&spec).err();
    assert!(matches!(refused, Some(PortError::ResourceLimit)), "{refused:?}");
    let line = format!("topic '{topic}' holds the 1 publishers its policy");
    assert!(logged(log::Level::Error, &line), "no line holds '{line}'");
    drop(first);
}

/// A topic under `/hypha/` belongs to the framework: an endpoint of an application is
/// refused, and the line tells why.
#[test]
fn a_reserved_topic_name_is_refused_and_explained() {
    install();
    let transport = Transport::with_name(&unique_name("reserved")).expect("transport");
    let name = format!("/hypha/{}", unique_name("reserved"));
    let spec = TopicSpec::new(&name).with_type("hypha_test/Data");
    assert!(matches!(transport.publish(&spec), Err(PortError::InvalidTopic)));
    assert!(matches!(transport.subscribe(&spec), Err(PortError::InvalidTopic)));
    let line = format!("topic '{name}': names under /hypha/ are reserved for the framework");
    assert!(logged(log::Level::Error, &line), "no line holds '{line}'");
}

/// A publisher segment that is gone is skipped silently, as that publisher ended; one that
/// is not a segment of this build is skipped with a line. The subscriber reads on.
#[test]
fn a_subscriber_skips_a_publisher_segment_that_is_gone_or_damaged() {
    install();
    let transport = Transport::with_name(&unique_name("damaged")).expect("transport");

    let gone = TopicSpec::new(&topic("segment_gone")).with_type("hypha_test/Data");
    let gone_publisher = transport.publish(&gone).expect("publisher");
    for path in segments_of(&gone) {
        std::fs::remove_file(path).expect("remove the segment");
    }
    let gone_subscriber = transport.subscribe(&gone).expect("subscriber");
    assert!(gone_subscriber.try_receive().expect("receive").is_none());

    let damaged = TopicSpec::new(&topic("segment_damaged")).with_type("hypha_test/Data");
    let damaged_publisher = transport.publish(&damaged).expect("publisher");
    send(&damaged_publisher, 1);
    let segments = segments_of(&damaged);
    assert_eq!(segments.len(), 1);
    let segment = segments.first().expect("the segment");
    let file = std::fs::OpenOptions::new().write(true).open(segment).expect("open");
    file.write_all_at(&[0_u8; 8], 0).expect("overwrite the magic");
    let damaged_subscriber = transport.subscribe(&damaged).expect("subscriber");
    assert!(damaged_subscriber.try_receive().expect("receive").is_none());
    let line = format!("topic '{}': publisher port", damaged.name);
    assert!(logged(log::Level::Warn, &line), "no line holds '{line}'");
    drop((gone_publisher, damaged_publisher));
}

/// A schema record that cannot be removed when its last endpoint drops stays on disk, and
/// the line names the schema and the topic.
#[test]
fn a_schema_record_that_cannot_be_removed_is_left_with_a_line() {
    install();
    let transport = Transport::with_name(&unique_name("record")).expect("transport");
    let name = topic("record_stays");
    let definition = "string data\n";
    let md5 = hypha_msgdef::md5::md5_from_definition("std_msgs/String", definition).expect("md5");
    let spec = TopicSpec::new(&name)
        .with_type("std_msgs/String")
        .with_md5(&md5)
        .with_definition(definition);
    let hash = Stream::of(&spec).expect("a stream").schema_hash;
    let publisher = transport.publish(&spec).expect("publisher");
    let record = hypha_shm::schema_file_path(&name, hash).expect("the record's path");
    assert!(record.is_file(), "the publisher wrote its record");
    std::fs::remove_file(&record).expect("remove the record");
    std::fs::create_dir(&record).expect("a directory in place of the record");
    drop(publisher);
    let line = format!("the schema {hash:016x} of topic '{name}' stays on disk");
    assert!(logged(log::Level::Warn, &line), "no line holds '{line}'");
    assert!(record.is_dir(), "the record stays");
    std::fs::remove_dir(&record).expect("remove");
}
