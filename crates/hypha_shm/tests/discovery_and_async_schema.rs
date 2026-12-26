//! Service discovery, and the lookup of a stream's schema.

use hypha_core::port::TopicSpec;
use hypha_shm::Transport;
use hypha_testkit::unique_name as unique;
use hypha_wire::schema_hash_from_md5;

const DATA_TYPE: &str = "std_msgs/String";
const MD5: &str = "992ce8a1687cec8c8bd883ec73ca41d1";
const DEFINITION: &str = "string data\n";

fn schema_spec(topic: &str) -> TopicSpec {
    TopicSpec::new(topic).with_type(DATA_TYPE).with_md5(MD5).with_definition(DEFINITION)
}

#[test]
fn service_ports_report_the_endpoints_on_a_public_topic() {
    // The count excludes the observing node's own ports.
    let owner = Transport::with_name(&unique("ports_owner")).expect("owner transport");
    let observer = Transport::with_name(&unique("ports_observer")).expect("observer transport");
    let topic = format!("/{}", unique("ports_topic"));

    let before = observer.list_service_ports().expect("ports before");
    let listed_before = before.iter().any(|service| service.name == topic);
    assert!(!listed_before, "the topic does not exist before anything opens it");

    let _publisher =
        owner.publish(&TopicSpec::new(&topic).with_type("std_msgs/String")).expect("publisher");
    let _subscriber =
        owner.subscribe(&TopicSpec::new(&topic).with_type("std_msgs/String")).expect("subscriber");

    let after = observer.list_service_ports().expect("ports after");
    let found = after.iter().find(|service| service.name == topic).expect("the topic is listed");
    assert_eq!(found.publishers, 1, "one publisher is counted");
    assert_eq!(found.subscribers, 1, "one subscriber is counted");

    // Internal services are never offered as topics.
    let leaked: Vec<&String> = after
        .iter()
        .map(|service| &service.name)
        .filter(|name| name.starts_with("hypha/"))
        .collect();
    assert!(leaked.is_empty(), "internal services reached the public list: {leaked:?}");
}

#[test]
fn a_schema_hash_resolves_to_the_identity_that_published_it() {
    let transport = Transport::with_name(&unique("hash_node")).expect("transport");
    let topic = format!("/{}", unique("hash_topic"));
    let _publisher = transport.publish(&schema_spec(&topic)).expect("publisher");

    let hash = schema_hash_from_md5(MD5).expect("a valid MD5");
    let resolved = transport.schema(&topic, hash).expect("the publisher wrote its record");
    assert_eq!(resolved.md5, MD5);
    assert_eq!(resolved.data_type, DATA_TYPE);
    assert_eq!(resolved.definition, DEFINITION);
}

#[test]
fn a_hash_no_publisher_carries_is_not_available() {
    let transport = Transport::with_name(&unique("miss_node")).expect("transport");
    let topic = format!("/{}", unique("miss_topic"));
    let _publisher = transport.publish(&schema_spec(&topic)).expect("publisher");

    // The topic exists, but not with this hash: nothing, never another definition.
    assert_eq!(transport.schema(&topic, 0xDEAD_BEEF), None);
}

#[test]
fn every_identity_on_a_crowded_topic_stays_resolvable() {
    // Several identities on one topic: every one must stay resolvable.
    const IDENTITY_COUNT: usize = 12;

    let transport = Transport::with_name(&unique("crowded_node")).expect("transport");
    let topic = format!("/{}", unique("crowded_topic"));

    let mut identities: Vec<String> = Vec::new();
    let mut publishers = Vec::new();
    for index in 0..IDENTITY_COUNT {
        // The wire hash is the first eight bytes of the md5.
        let definition = format!("uint32 field_{index}");
        let md5 = hypha_msgdef::md5::md5_from_definition("std_msgs/String", &definition)
            .expect("a complete definition");
        let spec = TopicSpec::new(&topic)
            .with_type("std_msgs/String")
            .with_md5(&md5)
            .with_definition(&definition);
        publishers.push(transport.publish(&spec).expect("publisher"));
        identities.push(md5);
    }

    let mut unresolved: Vec<String> = Vec::new();
    for md5 in &identities {
        let hash = schema_hash_from_md5(md5).expect("a valid MD5");
        match transport.schema(&topic, hash) {
            Some(resolved) => assert_eq!(resolved.md5, *md5, "a hash resolved to the wrong one"),
            None => unresolved.push(md5.clone()),
        }
    }

    assert!(
        unresolved.is_empty(),
        "{} of {IDENTITY_COUNT} identities on the topic did not resolve: {unresolved:?}",
        unresolved.len()
    );
}
