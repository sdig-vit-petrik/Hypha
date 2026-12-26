//! What `BusNode::resolve_schema_hash` finds of the schemas that other nodes publish.
#![cfg(test)]

use hypha_sdk::{BusNode, schema_hash_from_md5};
use hypha_testkit::unique_name;

/// The definition of the stream of `md5` on `topic`, as `node` resolves it.
fn definition(node: &BusNode, topic: &str, md5: &str) -> Option<String> {
    let schema_hash = schema_hash_from_md5(md5).expect("a valid MD5");
    node.resolve_schema_hash(topic, schema_hash).map(|schema| schema.definition)
}

#[test]
fn a_definition_is_found_by_its_topic_and_its_hash() {
    let publisher_node =
        BusNode::new(&unique_name("schema_key_publisher")).expect("publisher node");
    let resolver_node = BusNode::new(&unique_name("schema_key_resolver")).expect("resolver node");
    let first_topic = format!("/{}", unique_name("schema_key_first"));
    let second_topic = format!("/{}", unique_name("schema_key_second"));
    let data_type = format!("{}/Type", unique_name("schema_keys_type"));
    let first_md5 = "2f594660f93a83fc58af2a4a8e891ec2";
    let second_md5 = "0b153b21d0dae7a10c8ed92dc1a76f11";
    let _first = publisher_node
        .publish_raw(&first_topic, &data_type, first_md5, "uint32 first")
        .expect("first publisher");
    let _second = publisher_node
        .publish_raw(&second_topic, &data_type, second_md5, "uint32 second")
        .expect("second publisher");

    let of = |topic, md5| definition(&resolver_node, topic, md5);
    assert_eq!(of(&first_topic, first_md5).as_deref(), Some("uint32 first"));
    assert_eq!(of(&second_topic, second_md5).as_deref(), Some("uint32 second"));
    assert_eq!(of(&first_topic, second_md5), None, "the other topic's schema");
    assert_eq!(of("/missing", first_md5), None);
}

#[test]
fn one_hundred_topics_resolve_each_to_its_own_definition() {
    let publisher_node =
        BusNode::new(&unique_name("schema_scale_publisher")).expect("publisher node");
    let resolver_node = BusNode::new(&unique_name("schema_scale_resolver")).expect("resolver node");
    let published: Vec<_> = (0_u16..100)
        .map(|index| {
            let topic = format!("/{}/topic_{index}", unique_name("schema_scale"));
            let data_type = format!("demo/Type{index}");
            let definition = format!("uint32 value_{index}");
            let md5 = hypha_sdk::md5::md5_from_definition(&data_type, &definition).expect("md5");
            let publisher = publisher_node
                .publish_raw(&topic, &data_type, &md5, &definition)
                .expect("schema publisher");
            (publisher, topic, md5, definition)
        })
        .collect();
    for (_, topic, md5, expected) in &published {
        assert_eq!(definition(&resolver_node, topic, md5).as_ref(), Some(expected), "{topic}");
    }
}
