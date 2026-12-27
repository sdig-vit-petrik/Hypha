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
/// sends on the name while that stream has a publisher; then one of another definition takes its
/// place (#977).
#[test]
fn a_channel_follows_the_stream_that_is_published_on_its_topic() {
    use hypha_sdk::{BusNode, SampleIdentity, TopicInfo};
    use hypha_tools::foxglove::{BridgeConfig, FoxgloveBridge, ServerOptions};
    use std::sync::Arc;
    use tungstenite::Message;

    const DATA_TYPE: &str = "foxglove_test/Reading";
    const OLD: &str = "int32 value\n";
    const NEW: &str = "int32 value\nfloat64 weight\n";
    let name = hypha_testkit::unique_name("foxglove_listed");
    let topic = format!("/{name}/reading");
    let source = BusNode::new(&name).expect("the source's node");
    let bus = Arc::new(BusNode::new(&format!("{name}_bridge")).expect("the bridge's node"));
    let _publishers = [OLD, NEW].map(|definition| {
        let md5 = hypha_sdk::md5::md5_from_definition(DATA_TYPE, definition).expect("an MD5");
        source.publish_raw(&topic, DATA_TYPE, &md5, definition).expect("a publisher")
    });
    let streams = bus.list_topics().expect("a listing");
    let stream_of = |definition: &str| {
        let is_it = |stream: &&TopicInfo| {
            let schema = bus.resolve_schema_hash(&topic, stream.schema_hash);
            stream.name == topic && schema.is_some_and(|schema| schema.definition == definition)
        };
        streams.iter().find(is_it).expect("a listed stream").clone()
    };
    let (old, new) = (stream_of(OLD), stream_of(NEW));
    let both = [old.clone(), new.clone()];

    let server_options =
        ServerOptions { address: "127.0.0.1".to_owned(), port: 0, ..ServerOptions::default() };
    let config = BridgeConfig { server_options, ..BridgeConfig::default() };
    let bridge = FoxgloveBridge::start(config, &bus).expect("a bridge on a free port");
    let url = format!("ws://127.0.0.1:{}", bridge.local_port());
    let (mut client, _) = tungstenite::connect(url).expect("a client");
    let send = |stream: &TopicInfo, payload: &[u8]| {
        let sample = SampleIdentity {
            topic: &topic,
            schema_hash: stream.schema_hash,
            transport_sent_nanos: 1,
            framework_sent_nanos: 1,
        };
        bridge.on_bus_sample(&bus, &sample, payload);
    };
    // The next operation the client is sent; a sample is an error, as it has no subscription.
    let next = |client: &mut tungstenite::WebSocket<_>| match client.read().expect("a frame") {
        Message::Text(text) => serde_json::from_str::<serde_json::Value>(&text).expect("JSON"),
        other => panic!("expected an operation, got {other:?}"),
    };
    // Reads the change of the channel `from` to one of `definition`, and gives the new id.
    let changed = |client: &mut tungstenite::WebSocket<_>, from: &serde_json::Value, definition| {
        let removed = next(client);
        assert_eq!(removed["op"], "unadvertise", "{removed}");
        assert_eq!(removed["channelIds"][0], *from);
        let added = next(client)["channels"][0].clone();
        assert_eq!(added["schema"], definition);
        added["id"].clone()
    };
    // Subscribes to a channel and gives the sample kept for it.
    let kept = |client: &mut tungstenite::WebSocket<_>, id: &serde_json::Value| {
        let subscriptions = serde_json::json!([{"id": 1, "channelId": id}]);
        let request = serde_json::json!({"op": "subscribe", "subscriptions": subscriptions});
        client.send(Message::Text(request.to_string())).expect("a subscription");
        match client.read().expect("a frame") {
            Message::Binary(sample) => sample[BINARY_HEADER_SIZE..].to_vec(),
            other => panic!("expected a sample, got {other:?}"),
        }
    };
    assert_eq!(next(&mut client)["op"], "serverInfo");

    bridge.set_listing(&bus, std::slice::from_ref(&old));
    let listed = next(&mut client)["channels"][0].clone();
    assert_eq!(listed["topic"], topic.as_str(), "advertised with no sample");
    assert_eq!(listed["schema"], OLD);

    // A sample ahead of its stream's listing waits for it, and then takes the unused channel.
    send(&new, &[1; 12]);
    bridge.set_listing(&bus, &both);
    let id = changed(&mut client, &listed["id"], NEW);

    // Its publisher leaves: the other stream has the channel. A sample of the gone publisher that
    // was still queued does not take the channel back, though it carried nothing yet.
    bridge.set_listing(&bus, std::slice::from_ref(&old));
    let id = changed(&mut client, &id, OLD);
    send(&new, &[2; 12]);
    send(&old, &[3; 4]);
    assert_eq!(kept(&mut client, &id), [3; 4]);

    // Both are published: the channel stays with the stream that sent first, and the other one
    // has it once that stream has no publisher, with the sample it sent before.
    bridge.set_listing(&bus, &both);
    send(&new, &[4; 12]);
    bridge.set_listing(&bus, &both);
    bridge.set_listing(&bus, std::slice::from_ref(&new));
    let id = changed(&mut client, &id, NEW);

    assert_eq!(kept(&mut client, &id), [4; 12], "the sample that waited");
    assert_eq!(bridge.channel_count(), 1);
}
