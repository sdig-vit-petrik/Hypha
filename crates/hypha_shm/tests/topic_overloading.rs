//! Topic name overloading (#209): a topic name carries one stream for each schema, and
//! each stream is a service of its own, with its own queues and publishers.
#![cfg(test)]

mod support;
use support::two_schemas::{FIRST_MD5, SECOND_MD5, first, received, second, send};

use hypha_core::port::{PortError, TopicSpec};
use hypha_shm::Transport;
use hypha_testkit::unique_name;

#[test]
fn each_schema_of_a_name_is_its_own_stream() {
    let transport = Transport::with_name(&unique_name("overload_streams")).expect("transport");
    let topic = format!("/{}", unique_name("overload_streams"));
    let first_out = transport.publish(&first(&topic)).expect("first publisher");
    let second_out = transport.publish(&second(&topic)).expect("second publisher");
    let first_in = transport.subscribe(&first(&topic)).expect("first subscriber");
    let second_in = transport.subscribe(&second(&topic)).expect("second subscriber");

    send(&first_out, 1);
    send(&second_out, 2);
    send(&first_out, 3);

    assert_eq!(received(&first_in), [1, 3], "no frame of the other schema reaches a reader");
    assert_eq!(received(&second_in), [2]);
    assert_eq!(first_in.publisher_count().expect("count"), 1, "its own stream's publisher");
}

#[test]
fn a_reader_of_every_schema_reads_each_stream_that_exists() {
    let transport = Transport::with_name(&unique_name("overload_every")).expect("transport");
    let topic = format!("/{}", unique_name("overload_every"));
    let first_out = transport.publish(&first(&topic)).expect("first publisher");
    let second_out = transport.publish(&second(&topic)).expect("second publisher");
    let every = TopicSpec::new(&topic).keeping(4).reading_every_schema();
    let reader = transport.subscribe(&every).expect("reader of every schema");

    send(&first_out, 1);
    send(&second_out, 2);

    let mut bytes = received(&reader);
    bytes.sort_unstable();
    assert_eq!(bytes, [1, 2]);
    let listeners = reader.open_listeners().expect("listeners");
    assert_eq!(listeners.len(), 2, "a reader of every schema listens to each stream");
}

#[test]
fn a_reader_of_every_schema_of_a_topic_with_no_stream_is_not_available() {
    let transport = Transport::with_name(&unique_name("overload_none")).expect("transport");
    let topic = format!("/{}", unique_name("overload_none"));
    let every = TopicSpec::new(&topic).reading_every_schema();

    assert!(matches!(transport.subscribe(&every), Err(PortError::NotAvailable)));
}

/// A reader of the streams that exist is refused as the reader of one stream is, and leaves no
/// entry behind in a stream that took it.
#[test]
fn a_reader_of_every_schema_is_refused_whole() {
    let transport = Transport::with_name(&unique_name("overload_refused")).expect("transport");
    let topic = format!("/{}", unique_name("overload_refused"));
    let open = transport.publish(&first(&topic)).expect("first publisher");
    let _full = transport.publish(&second(&topic)).expect("second publisher");
    let every = TopicSpec::new(&topic).reading_every_schema();
    let refusal = |spec: &TopicSpec| transport.subscribe(spec).err();
    assert_eq!(refusal(&every.clone().keeping(257)), Some(PortError::InvalidArgument));

    // The subscribers fill every slot of the second stream alone.
    let _held: Vec<_> = (0..hypha_shm::qos::MAX_SUBSCRIBERS)
        .map(|_| transport.subscribe(&second(&topic)).expect("a subscriber"))
        .collect();
    assert_eq!(refusal(&every), Some(PortError::ResourceLimit));
    assert_eq!(open.subscriber_count().expect("count"), 0, "no entry stays in the first stream");
}

/// A subscription names one topic, whichever streams of it it reads.
#[test]
fn a_name_with_a_star_is_refused() {
    let transport = Transport::with_name(&unique_name("overload_star")).expect("transport");
    let topic = format!("/{}/joint", unique_name("overload_star"));
    let _out = transport.publish(&first(&topic)).expect("publisher");
    let parent = topic.trim_end_matches("/joint");
    for name in [format!("{parent}/*"), format!("{parent}/**"), "**".to_owned()] {
        let own = first(&name);
        let every = TopicSpec::new(&name).reading_every_schema();
        let one = TopicSpec::new(&name).reading_stream(1);
        for spec in [own, every, one] {
            assert_eq!(transport.subscribe(&spec).err(), Some(PortError::InvalidTopic), "{spec:?}");
        }
    }
}

#[test]
fn the_listing_has_one_entry_for_each_stream() {
    let transport = Transport::with_name(&unique_name("overload_list")).expect("transport");
    let observer = Transport::with_name(&unique_name("overload_observer")).expect("observer");
    let topic = format!("/{}", unique_name("overload_list"));
    let _first_out = transport.publish(&first(&topic)).expect("first publisher");
    let _second_out = transport.publish(&second(&topic)).expect("second publisher");

    let mut hashes: Vec<u64> = observer
        .list_service_ports()
        .expect("listing")
        .into_iter()
        .filter(|service| service.name == topic && service.publishers == 1)
        .map(|service| service.schema_hash)
        .collect();
    hashes.sort_unstable();
    let mut expected = [
        hypha_wire::schema_hash_from_md5(FIRST_MD5).expect("hash"),
        hypha_wire::schema_hash_from_md5(SECOND_MD5).expect("hash"),
    ];
    expected.sort_unstable();
    assert_eq!(hashes, expected);
}
