//! Per-topic schema resolution over the RPC transport.
#![cfg(test)]

mod support;
use support::sealed_send;

use std::time::Duration;

use hypha_core::port::{SchemaSelector, TopicSpec};
use hypha_shm::{Transport, stream_service_name};
use hypha_testkit::unique_name;
use hypha_wire::schema_record::parse_schema_record;

const CALL_TIMEOUT: Duration = Duration::from_millis(200);

/// Ask for one exact `(topic, md5)` record and wait a bounded time for it.
fn lookup(
    transport: &Transport,
    topic: &str,
    md5: &str,
) -> Result<Option<Vec<u8>>, hypha_core::port::PortError> {
    transport.schema_lookup(topic, SchemaSelector::Md5(md5.to_owned()), CALL_TIMEOUT)
}

#[test]
fn data_service_name_is_the_topic_without_its_leading_slash_and_the_schema_hash() {
    let topic = "/camera/image";
    assert_eq!(stream_service_name(topic, 0xd9d2_13e8_c146_065e), "camera/image@d9d213e8c146065e");
    assert_eq!(stream_service_name("camera/image", 0), "camera/image@0000000000000000");
}

#[test]
fn schema_rpc_client_resolves_definition_from_a_live_publisher() {
    let transport = Transport::with_name(&unique_name("schema_rpc")).expect("transport");
    let topic = format!("/{}", unique_name("schema_topic"));
    let spec = TopicSpec::new(&topic)
        .with_type("std_msgs/String")
        .with_md5("d9d213e8c146065ec958333c617eb1a6")
        .with_definition("uint32 value");
    let publisher = transport.publish(&spec).expect("publisher");

    let response = lookup(&transport, &topic, &spec.md5)
        .expect("schema call")
        .expect("schema server answered");
    let record = parse_schema_record(&response).expect("schema record");
    assert_eq!(record.data_type(), "std_msgs/String");
    assert_eq!(record.md5(), "d9d213e8c146065ec958333c617eb1a6");
    assert_eq!(record.definition(), "uint32 value");

    // Repeated calls are answered the same way; the server is not consumed.
    let second = lookup(&transport, &topic, &spec.md5)
        .expect("second schema call")
        .expect("schema server answered again");
    assert_eq!(second, response);

    drop(publisher);
}

#[test]
fn a_definition_near_the_schema_payload_cap_round_trips() {
    let transport = Transport::with_name(&unique_name("schema_large")).expect("transport");
    let topic = format!("/{}", unique_name("schema_large_topic"));
    // Larger than the generic RPC feature's default payload cap.
    let large_definition = format!("uint32 value\n#{}", "x".repeat(60_000));
    let spec = TopicSpec::new(&topic)
        .with_type("std_msgs/String")
        .with_md5("d9d213e8c146065ec958333c617eb1a6")
        .with_definition(&large_definition);
    let publisher = transport.publish(&spec).expect("publisher");

    let response = lookup(&transport, &topic, &spec.md5)
        .expect("schema call")
        .expect("schema server answered");
    let record = parse_schema_record(&response).expect("schema record");
    assert_eq!(record.definition(), large_definition);

    drop(publisher);
}

#[test]
fn different_schema_identities_are_served_independently() {
    let transport = Transport::with_name(&unique_name("schema_versions")).expect("transport");
    let topic = format!("/{}", unique_name("versioned_topic"));
    let first_spec = TopicSpec::new(&topic)
        .with_type("std_msgs/String")
        .with_md5("2f594660f93a83fc58af2a4a8e891ec2")
        .with_definition("uint32 first");
    let second_spec = TopicSpec::new(&topic)
        .with_type("std_msgs/String")
        .with_md5("0b153b21d0dae7a10c8ed92dc1a76f11")
        .with_definition("uint32 second");
    let first_publisher = transport.publish(&first_spec).expect("first publisher");
    let second_publisher = transport.publish(&second_spec).expect("second publisher");

    let first_response = lookup(&transport, &topic, &first_spec.md5)
        .expect("first schema call")
        .expect("first schema server answered");
    let second_response = lookup(&transport, &topic, &second_spec.md5)
        .expect("second schema call")
        .expect("second schema server answered");

    assert_eq!(
        parse_schema_record(&first_response).expect("first record").definition(),
        "uint32 first"
    );
    assert_eq!(
        parse_schema_record(&second_response).expect("second record").definition(),
        "uint32 second"
    );

    drop(first_publisher);
    drop(second_publisher);
}

#[test]
fn wildcard_data_subscription_does_not_discover_schema_services() {
    let transport = Transport::with_name(&unique_name("schema_wildcard")).expect("transport");
    let prefix = format!("/{}", unique_name("wildcard_scope"));
    let topic = format!("{prefix}/topic");
    let pattern = format!("{prefix}/**");
    let spec = TopicSpec::new(&topic)
        .with_type("std_msgs/String")
        .with_md5("d9d213e8c146065ec958333c617eb1a6")
        .with_definition("uint32 value");
    let publisher = transport.publish(&spec).expect("publisher");
    let wildcard = transport
        .subscribe(
            &TopicSpec::new(&pattern)
                .with_type("std_msgs/String")
                .keeping(2)
                .reading_every_schema(),
        )
        .expect("wildcard subscriber");
    assert!(wildcard.try_receive().expect("wildcard discovery").is_none());
    let mut loan = publisher.loan(1).expect("loan");
    if let Some(byte) = loan.as_mut_bytes().get_mut(0) {
        *byte = 7;
    }
    loan.send_frame(sealed_send::metadata(), 0).expect("send");
    let sample = wildcard.try_receive().expect("wildcard receive").expect("data sample");
    assert_eq!(sample.topic(), topic);
    assert!(wildcard.try_receive().expect("wildcard empty").is_none());
}

#[test]
fn malformed_schema_identity_is_rejected_before_endpoint_creation() {
    let transport = Transport::with_name(&unique_name("schema_validation")).expect("transport");
    let topic = format!("/{}", unique_name("validation_topic"));
    let invalid = TopicSpec::new(&topic)
        .with_type("std_msgs/String")
        .with_md5("0123456789abcdef")
        .with_definition("uint32 value");
    assert!(matches!(transport.publish(&invalid), Err(hypha_core::port::PortError::InvalidTopic)));
}

#[test]
fn schema_call_reports_unavailable_before_any_publisher_exists() {
    let transport = Transport::with_name(&unique_name("schema_missing")).expect("transport");
    let topic = format!("/{}", unique_name("missing_topic"));
    let md5 = "99999999999999999999999999999999";

    assert_eq!(lookup(&transport, &topic, md5).expect("schema call"), None);
    // Calling again must not create the service the resolver was asking about.
    assert_eq!(lookup(&transport, &topic, md5).expect("schema call"), None);
}

#[test]
fn schema_stays_resolvable_while_a_subscriber_holds_the_topic() {
    let transport = Transport::with_name(&unique_name("schema_lifetime")).expect("transport");
    let topic = format!("/{}", unique_name("lifetime_topic"));
    let spec = TopicSpec::new(&topic)
        .with_type("std_msgs/String")
        .with_md5("d9d213e8c146065ec958333c617eb1a6")
        .with_definition("uint32 value");
    let publisher = transport.publish(&spec).expect("publisher");
    // A subscriber of every schema writes no record of its own: it only holds the stream.
    let subscriber =
        transport.subscribe(&TopicSpec::new(&topic).reading_every_schema()).expect("subscriber");

    drop(publisher);
    assert!(lookup(&transport, &topic, &spec.md5).expect("schema call after drop").is_some());

    // The last endpoint of the stream takes its record with it.
    let schema_hash = hypha_wire::schema_hash_from_md5(&spec.md5).expect("valid MD5");
    let record_path = hypha_shm::schema_file_path(&topic, schema_hash).expect("schema path");
    assert!(record_path.exists(), "the record is on disk while the topic is open");
    drop(subscriber);
    assert!(
        !record_path.exists(),
        "{} is left after the last endpoint closed",
        record_path.display()
    );
    assert_eq!(lookup(&transport, &topic, &spec.md5).expect("schema call"), None);
}

#[test]
fn a_closed_topic_leaves_no_schema_record() {
    let transport = Transport::with_name(&unique_name("schema_close")).expect("transport");
    let topic = format!("/{}", unique_name("closed_topic"));
    let spec = TopicSpec::new(&topic)
        .with_type("std_msgs/String")
        .with_md5("d9d213e8c146065ec958333c617eb1a6")
        .with_definition("uint32 value");
    let schema_hash = hypha_wire::schema_hash_from_md5(&spec.md5).expect("valid MD5");
    let record_path = hypha_shm::schema_file_path(&topic, schema_hash).expect("schema path");

    let publisher = transport.publish(&spec).expect("publisher");
    assert!(record_path.exists(), "the publisher wrote its record");
    drop(publisher);
    assert!(!record_path.exists(), "{} is left after the publisher closed", record_path.display());
}

#[test]
fn corrupted_schema_file_is_rejected_and_increments_invalid_records() {
    let transport = Transport::with_name(&unique_name("corrupt_schema")).expect("transport");
    let topic = format!("/{}", unique_name("corrupt_topic"));
    let spec = TopicSpec::new(&topic)
        .with_type("std_msgs/String")
        .with_md5("d9d213e8c146065ec958333c617eb1a6")
        .with_definition("uint32 value");
    let _publisher = transport.publish(&spec).expect("publisher");

    let before_invalid = hypha_shm::invalid_record_count();
    let schema_hash = hypha_wire::schema_hash_from_md5(&spec.md5).expect("a valid MD5");
    let path = hypha_shm::schema_file_path(&topic, schema_hash).expect("schema path");
    std::fs::write(&path, b"corrupted schema bytes").expect("write corrupt file");

    let result = lookup(&transport, &topic, &spec.md5).expect("schema lookup");
    assert_eq!(result, None);
    assert_eq!(hypha_shm::invalid_record_count(), before_invalid + 1);
}

/// Every file a node creates has mode 0600 and every directory 0700 (`docs/architecture/shm-transport.md` §4):
/// the domain, the registry, the node, a publisher, a subscriber, a `WaitSet` with its graph
/// mark, a graph watch, and a schema record.
#[test]
fn every_file_and_directory_of_a_node_is_private() {
    use hypha_shm::waitset::Trigger;
    use std::os::unix::fs::PermissionsExt as _;

    let transport = Transport::with_name(&unique_name("modes")).expect("transport");
    let topic = format!("/{}", unique_name("modes_topic"));
    let spec = TopicSpec::new(&topic)
        .with_type("std_msgs/String")
        .with_md5("d9d213e8c146065ec958333c617eb1a6")
        .with_definition("uint32 value");
    let _publisher = transport.publish(&spec).expect("publisher");
    let subscriber = transport.subscribe(&spec).expect("subscriber");
    let mut waitset = transport.waitset("modes").expect("a WaitSet");
    let mut listeners = subscriber.open_listeners().expect("listeners");
    listeners.push(transport.graph_listener().expect("a graph listener"));
    waitset.attach(listeners, Trigger::Event).expect("attach");
    let _watch = transport.graph_watch().expect("a graph watch");

    let mut listed = Vec::new();
    let mut pending = vec![hypha_shm::domain::directory().expect("the domain").to_path_buf()];
    while let Some(path) = pending.pop() {
        let metadata = std::fs::symlink_metadata(&path).expect("metadata");
        listed.push((path.clone(), metadata.is_dir(), metadata.permissions().mode() & 0o7777));
        if metadata.is_dir() {
            pending.extend(
                std::fs::read_dir(&path).expect("list").map(|entry| entry.expect("entry").path()),
            );
        }
    }
    for (name, expected) in [("schemas", "record"), ("streams", "ctl")] {
        assert!(
            listed.iter().any(|(path, ..)| path.components().any(|part| part.as_os_str() == name)
                && path.is_file()),
            "the test reaches a {expected} file under {name}"
        );
    }
    assert!(
        listed
            .iter()
            .any(|(path, ..)| path.file_name().is_some_and(|n| n == "bells") && path.is_file()),
        "the test reaches the domain bell table file"
    );
    let wrong: Vec<String> = listed
        .iter()
        .filter(|(_, is_dir, mode)| *mode != if *is_dir { 0o700 } else { 0o600 })
        .map(|(path, is_dir, mode)| {
            format!("{} {} {mode:o}", if *is_dir { "dir" } else { "file" }, path.display())
        })
        .collect();
    assert!(
        wrong.is_empty(),
        "files and directories with a mode other than 0600 or 0700: {wrong:#?}"
    );
}

/// Every file and directory under `directory`, relative to it.
fn residue_of(directory: &std::path::Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut pending = vec![directory.to_path_buf()];
    while let Some(path) = pending.pop() {
        if path.is_dir() {
            pending.extend(
                std::fs::read_dir(&path).expect("list").map(|entry| entry.expect("entry").path()),
            );
        }
        let relative = path.strip_prefix(directory).expect("below the domain");
        found.push(relative.display().to_string());
    }
    found.sort();
    found
}

/// FSR-26: a node that closes its endpoints and itself leaves none of its own files. What stays is
/// the domain's fixed set: the lock file, the bell table and the three directories
/// (`docs/architecture/shm-transport.md` §4); `hypha clean` removes the domain. The domain may hold
/// the files of an earlier test of the same process slot, so the test compares with what it held
/// before the node came: nothing new stays.
#[test]
fn a_clean_shutdown_leaves_only_the_domains_fixed_files() {
    let directory = hypha_shm::domain::directory().expect("the domain").to_path_buf();
    let before = residue_of(&directory);
    let transport = Transport::with_name(&unique_name("shutdown")).expect("transport");
    let topic = format!("/{}", unique_name("shutdown_topic"));
    let spec = TopicSpec::new(&topic)
        .with_type("std_msgs/String")
        .with_md5("d9d213e8c146065ec958333c617eb1a6")
        .with_definition("uint32 value");
    let publisher = transport.publish(&spec).expect("publisher");
    let subscriber = transport.subscribe(&spec).expect("subscriber");

    // A sent sample admits the subscriber: its region and its slot chunk exist.
    let mut loan = publisher.loan(1).expect("loan");
    if let Some(byte) = loan.as_mut_bytes().get_mut(0) {
        *byte = 7;
    }
    loan.send_frame(sealed_send::metadata(), 0).expect("send");
    assert!(subscriber.try_receive().expect("receive").is_some(), "the sample arrived");
    let open = residue_of(&directory);
    for part in [".node", "/ctl", ".s1", ".g"] {
        let new = open.iter().filter(|path| !before.contains(path));
        assert!(new.clone().any(|path| path.contains(part)), "a live node adds {part}: {open:#?}");
    }

    drop(subscriber);
    drop(publisher);
    drop(transport);
    let fixed = ["", "bells", "nodes", "registry.lock", "schemas", "streams"].map(String::from);
    let after = residue_of(&directory);
    let left: Vec<&String> =
        after.iter().filter(|path| !before.contains(path) && !fixed.contains(path)).collect();
    assert!(left.is_empty(), "a closed node left {left:#?}");
    assert!(fixed.iter().all(|path| after.contains(path)), "the fixed files stay: {after:#?}");
}
