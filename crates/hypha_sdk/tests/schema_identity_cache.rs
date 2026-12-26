//! `SchemaIdentityCache`: the schema resolution shared by the tools and the ROS bridge.
#![cfg(test)]

use std::time::{Duration, Instant};

use hypha_sdk::{BusNode, SCHEMA_RETRY_INTERVAL as RETRY_INTERVAL, SchemaIdentityCache};
use hypha_testkit::unique_name;

/// Publishes on a topic until the subscriber reports a frame, then returns its schema hash.
fn first_schema_hash(
    publisher: &mut hypha_sdk::RawPublisher,
    subscriber: &mut hypha_sdk::RawSubscriber,
) -> u64 {
    let mut received = None;
    hypha_testkit::wait_until(Duration::from_secs(2), || {
        assert!(publisher.publish(&[1, 2, 3, 4]));
        received = subscriber.try_receive().ok().flatten();
        received.is_some()
    });
    let sample = received.expect("no sample received");
    let schema_hash = sample.identity().map_or(0, |identity| identity.schema_hash);
    assert_ne!(schema_hash, 0, "a frame must carry a schema hash");
    schema_hash
}

#[test]
fn a_frame_hash_resolves_to_the_complete_published_identity() {
    let publisher_node = BusNode::new(&unique_name("ident_pub")).expect("publisher node");
    let reader_node = BusNode::new(&unique_name("ident_sub")).expect("reader node");
    let topic = format!("/{}", unique_name("ident_topic"));
    let data_type = format!("{}/Type", unique_name("ident_type"));
    let md5 = "d9d213e8c146065ec958333c617eb1a6";
    let definition = "uint32 value";

    let mut publisher =
        publisher_node.publish_raw(&topic, &data_type, md5, definition).expect("publisher");
    let mut subscriber = reader_node.subscribe_raw(&topic, 1).expect("subscriber");
    let schema_hash = first_schema_hash(&mut publisher, &mut subscriber);

    let cache = SchemaIdentityCache::new();
    let identity = cache
        .resolve(&reader_node, &topic, schema_hash, Instant::now())
        .expect("the record is there before the first frame");
    assert_eq!(identity.data_type, data_type);
    assert_eq!(identity.md5, md5);
    assert_eq!(identity.definition, definition);
}

#[test]
fn a_resolved_identity_is_served_from_the_cache() {
    let publisher_node = BusNode::new(&unique_name("cached_pub")).expect("publisher node");
    let reader_node = BusNode::new(&unique_name("cached_sub")).expect("reader node");
    let topic = format!("/{}", unique_name("cached_topic"));
    let data_type = format!("{}/Type", unique_name("cached_type"));
    let md5 = "d9d213e8c146065ec958333c617eb1a6";

    let mut publisher =
        publisher_node.publish_raw(&topic, &data_type, md5, "uint32 value").expect("publisher");
    let mut subscriber = reader_node.subscribe_raw(&topic, 1).expect("subscriber");
    let schema_hash = first_schema_hash(&mut publisher, &mut subscriber);

    let cache = SchemaIdentityCache::new();
    assert!(cache.resolve(&reader_node, &topic, schema_hash, Instant::now()).is_some());
    // The publisher is gone, so only the cache can still answer.
    drop(publisher);
    drop(publisher_node);
    let identity = cache.cached(&topic, schema_hash).expect("cached identity");
    assert_eq!(identity.data_type, data_type);
}

#[test]
fn an_unresolvable_hash_is_not_retried_on_every_sample() {
    // A hash is known from a frame of one topic, and asked for on another topic that has no
    // record of it yet.
    let publisher_node = BusNode::new(&unique_name("retry_pub")).expect("publisher node");
    let node = BusNode::new(&unique_name("retry_node")).expect("node");
    let known_topic = format!("/{}", unique_name("retry_known"));
    let topic = format!("/{}", unique_name("retry_topic"));
    let data_type = format!("{}/Type", unique_name("retry_type"));
    let md5 = "d9d213e8c146065ec958333c617eb1a6";
    let mut known =
        publisher_node.publish_raw(&known_topic, &data_type, md5, "uint32 value").expect("known");
    let mut subscriber = node.subscribe_raw(&known_topic, 1).expect("subscriber");
    let schema_hash = first_schema_hash(&mut known, &mut subscriber);

    let cache = SchemaIdentityCache::new();
    let now = Instant::now();
    let first = cache.resolve(&node, &topic, schema_hash, now);
    assert!(first.is_none(), "the topic has no record of the hash yet");

    // The record appears; the same instant is inside the retry interval, so no sample may
    // read the record, however often it comes.
    let _publisher =
        publisher_node.publish_raw(&topic, &data_type, md5, "uint32 value").expect("publisher");
    for _ in 0..20 {
        let repeat = cache.resolve(&node, &topic, schema_hash, now);
        assert!(repeat.is_none(), "a paced retry read the record");
    }

    // Past the interval it asks once more, and the record is there.
    let later = now + RETRY_INTERVAL;
    let found = cache.resolve(&node, &topic, schema_hash, later);
    assert_eq!(found.map(|identity| identity.md5.clone()), Some(md5.to_owned()));
}

#[test]
fn a_zero_hash_resolves_to_nothing() {
    let node = BusNode::new(&unique_name("zero_node")).expect("node");
    let cache = SchemaIdentityCache::new();

    let resolved = cache.resolve(&node, "/anything", 0, Instant::now());

    assert!(resolved.is_none());
    assert!(cache.cached("/anything", 0).is_none());
}
