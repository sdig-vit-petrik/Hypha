//! Tests for Foxglove WebSocket v1 protocol and binary encoding.

use hypha_tools::foxglove::protocol::{
    BINARY_HEADER_SIZE, BinaryOpcode, Channel, create_binary_message, parse_client_message,
    serialize_advertise, serialize_server_info,
};
use std::collections::HashMap;

#[test]
fn serializes_server_info() {
    let mut meta = HashMap::new();
    meta.insert("host".to_string(), "localhost".to_string());
    let json = serialize_server_info(
        "test_server",
        &["clientPublish", "connectionGraph"],
        &["ros1"],
        "123456789",
        &meta,
    );

    assert!(json.contains("\"op\":\"serverInfo\""), "got: {json}");
    assert!(json.contains("\"name\":\"test_server\""), "got: {json}");
    assert!(json.contains("\"sessionId\":\"123456789\""), "got: {json}");
    assert!(json.contains("\"clientPublish\""), "got: {json}");
    assert!(json.contains("\"ros1\""), "got: {json}");
    assert!(json.contains("\"host\":\"localhost\""), "got: {json}");
}

#[test]
fn serializes_advertise() {
    let ch1 = Channel {
        id: 1,
        topic: "/sensors/lidar".to_string(),
        encoding: "ros1".to_string(),
        schema_name: "sensor_msgs/PointCloud2".to_string(),
        schema: "uint32 height
uint32 width
"
        .to_string(),
        schema_encoding: "ros1msg".to_string(),
    };

    let json = serialize_advertise(&[ch1]);
    assert!(json.contains("\"op\":\"advertise\""), "got: {json}");
    assert!(json.contains("\"id\":1"), "got: {json}");
    assert!(json.contains("\"topic\":\"/sensors/lidar\""), "got: {json}");
    assert!(json.contains("\"schemaName\":\"sensor_msgs/PointCloud2\""), "got: {json}");
}

#[test]
fn parses_client_subscribe_and_unsubscribe() {
    let subscribe_json =
        r#"{"op":"subscribe","subscriptions":[{"id":10,"channelId":1},{"id":20,"channelId":2}]}"#;
    let parsed_sub = parse_client_message(subscribe_json).unwrap();
    assert_eq!(parsed_sub.op, "subscribe");
    let subs = parsed_sub.subscriptions.unwrap();
    assert_eq!(subs.len(), 2);
    assert_eq!(subs[0].id, 10);
    assert_eq!(subs[0].channel_id, 1);
    assert_eq!(subs[1].id, 20);
    assert_eq!(subs[1].channel_id, 2);

    let unsubscribe_json = r#"{"op":"unsubscribe","subscriptionIds":[10,20]}"#;
    let parsed_unsub = parse_client_message(unsubscribe_json).unwrap();
    assert_eq!(parsed_unsub.op, "unsubscribe");
    let unsubs = parsed_unsub.subscription_ids.unwrap();
    assert_eq!(unsubs, vec![10, 20]);
}

#[test]
fn formats_binary_message_data() {
    let payload = [0xAA, 0xBB, 0xCC, 0xDD, 0xEE];
    let sub_id = 1001u32;
    let stamp_ns = 1_700_000_000_123_456_789_u64;

    let frame = create_binary_message(sub_id, stamp_ns, &payload);
    assert_eq!(frame.len(), BINARY_HEADER_SIZE + payload.len());
    assert_eq!(frame[0], BinaryOpcode::MessageData as u8);

    let unpacked_sub_id = u32::from_le_bytes(frame[1..5].try_into().unwrap());
    assert_eq!(unpacked_sub_id, sub_id);

    let unpacked_stamp = u64::from_le_bytes(frame[5..13].try_into().unwrap());
    assert_eq!(unpacked_stamp, stamp_ns);

    assert_eq!(&frame[BINARY_HEADER_SIZE..], &payload);
}

#[test]
fn the_bridge_reads_only_tf_static_while_no_client_is_connected() {
    use hypha_tools::foxglove::BridgeConfig;
    let config = |topics: &[&str]| BridgeConfig {
        topics: topics.iter().map(|topic| (*topic).to_owned()).collect(),
        ..BridgeConfig::default()
    };
    let cases: [(&[&str], bool, &[&str]); 6] = [
        (&[], true, &["**"]),
        (&[], false, &["/tf_static"]),
        (&["/camera/**"], true, &["/camera/**", "/clock"]),
        (&["/camera/**"], false, &[]),
        (&["/**"], false, &["/tf_static"]),
        (&["/tf_static"], true, &["/tf_static", "/clock"]),
    ];
    for (topics, serving, expected) in cases {
        assert_eq!(
            config(topics).subscription_patterns(serving),
            expected,
            "topics {topics:?}, a client connected: {serving}"
        );
    }
}

/// A viewer is told of a topic that has sent nothing. The channel carries the first stream that
/// sends on the name, so one made from the listing gives way to it, and to no later one (#977).
#[test]
fn a_listed_topic_has_a_channel_before_its_first_sample() {
    use hypha_sdk::{BusNode, SampleIdentity};
    use hypha_tools::foxglove::{BridgeConfig, FoxgloveBridge, ServerOptions};
    use tungstenite::Message;

    const DATA_TYPE: &str = "foxglove_test/Reading";
    const QUIET: &str = "int32 value\n";
    const SENDING: &str = "int32 value\nfloat64 weight\n";
    let name = hypha_testkit::unique_name("foxglove_listed");
    let topic = format!("/{name}/reading");
    let source = BusNode::new(&name).expect("the source's node");
    let bus = BusNode::new(&format!("{name}_bridge")).expect("the bridge's node");
    let publishers = [QUIET, SENDING].map(|definition| {
        let md5 = hypha_sdk::md5::md5_from_definition(DATA_TYPE, definition).expect("an MD5");
        source.publish_raw(&topic, DATA_TYPE, &md5, definition).expect("a publisher")
    });
    let listing = bus.list_topics().expect("a listing");
    let stream_of = |definition: &str| {
        let is_it = |hash: u64| {
            let schema = bus.resolve_schema_hash_now(&topic, hash).expect("a schema");
            schema.is_some_and(|schema| schema.definition == definition)
        };
        let mut streams = listing.iter().filter(|stream| stream.name == topic);
        streams.find(|stream| is_it(stream.schema_hash)).expect("a listed stream").clone()
    };
    let (quiet, sending) = (stream_of(QUIET), stream_of(SENDING));

    let server_options =
        ServerOptions { address: "127.0.0.1".to_owned(), port: 0, ..ServerOptions::default() };
    let bridge = FoxgloveBridge::start(BridgeConfig { server_options, ..BridgeConfig::default() })
        .expect("a bridge on a free port");
    let url = format!("ws://127.0.0.1:{}", bridge.local_port());
    let (mut client, _) = tungstenite::connect(url).expect("a client");
    let mut next = move || loop {
        if let Message::Text(text) = client.read().expect("a frame") {
            return serde_json::from_str::<serde_json::Value>(&text).expect("JSON");
        }
    };
    assert_eq!(next()["op"], "serverInfo");

    bridge.set_listing(&bus, std::slice::from_ref(&quiet));
    let listed = next();
    assert_eq!(listed["channels"][0]["topic"], topic.as_str(), "advertised with no sample");
    assert_eq!(listed["channels"][0]["schema"], QUIET);

    let send = |schema_hash: u64| {
        let sample = SampleIdentity {
            topic: &topic,
            schema_hash,
            transport_sent_nanos: 1,
            framework_sent_nanos: 1,
        };
        bridge.on_bus_sample(&bus, &sample, &[0; 12]);
    };
    send(sending.schema_hash);
    let removed = next();
    assert_eq!(removed["op"], "unadvertise");
    assert_eq!(removed["channelIds"][0], listed["channels"][0]["id"]);
    assert_eq!(next()["channels"][0]["schema"], SENDING, "the stream that sent has the channel");

    send(quiet.schema_hash);
    bridge.set_listing(&bus, &listing);
    assert_eq!(bridge.channel_count(), 1, "the channel stays with the stream that sent first");
    drop(publishers);
}
