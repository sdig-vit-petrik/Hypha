use super::*;

#[test]
fn a_live_frame_goes_stale_and_a_lasting_frame_does_not() {
    let now = Instant::now();
    let later = now.checked_add(Duration::from_secs(1)).unwrap_or(now);
    let live = QueuedFrame::live(vec![1], Duration::from_millis(500));
    assert!(!live.is_stale(now), "a fresh live frame is sent");
    assert!(live.is_stale(later), "a live frame older than its age limit is dropped");
    assert!(
        !QueuedFrame::lasting(vec![1]).is_stale(later),
        "an advertisement or latched replay is never dropped for age"
    );
}

fn tf_static(pairs: &[(&str, &str)], stamp_secs: u32) -> Vec<u8> {
    use hypha_sdk::message::EncodeInto;
    use hypha_sdk::msgs::geometry_msgs::TransformStamped;
    use hypha_sdk::msgs::tf2_msgs::TFMessage;
    let mut message = TFMessage::default();
    for (parent, child) in pairs {
        let mut transform = TransformStamped::default();
        transform.header.frame_id = (*parent).to_owned();
        transform.header.stamp.secs = stamp_secs;
        transform.child_frame_id = (*child).to_owned();
        message.transforms.push(transform);
    }
    let mut bytes = vec![0; message.encoded_len()];
    assert!(message.encode_into(&mut bytes).is_ok());
    bytes
}

#[test]
fn a_restamped_tf_static_replaces_its_latched_entry() {
    let mut latched = Vec::new();
    for stamp in 0..100 {
        merge_tf_static(
            &mut latched,
            u64::from(stamp),
            Arc::from(tf_static(&[("map", "odom")], stamp)),
        );
    }
    assert_eq!(latched.len(), 1, "one broadcaster re-stamping its pair keeps one entry");

    merge_tf_static(&mut latched, 200, Arc::from(tf_static(&[("base", "laser")], 1)));
    assert_eq!(latched.len(), 2, "a second broadcaster's pairs are kept beside the first");

    merge_tf_static(
        &mut latched,
        300,
        Arc::from(tf_static(&[("map", "odom"), ("base", "laser")], 2)),
    );
    assert_eq!(latched.len(), 1, "a message that covers every latched pair supersedes them");

    merge_tf_static(&mut latched, 400, Arc::from(vec![1, 2, 3]));
    assert_eq!(latched.len(), 1, "an undecodable payload is not latched");
}

#[test]
fn a_channel_added_after_a_client_connected_is_advertised_as_a_text_frame() {
    let options = ServerOptions {
        address: "127.0.0.1".to_owned(),
        port: 0,
        max_frame_age: Duration::from_secs(5),
        publish_on: None,
    };
    let server = FoxgloveServer::bind(options).expect("a server on a free port");
    let url = format!("ws://127.0.0.1:{}", server.local_port());
    let (mut client, _) = tungstenite::connect(url).expect("a client");
    let server_info = client.read().expect("the server info");
    assert!(server_info.is_text(), "serverInfo is a text frame");
    // The listener registers the client right after it sent the server info.
    while server.client_count() == 0 {
        thread::yield_now();
    }

    let id = server.add_channel("/late", "std_msgs/Bool", "bool data\n");

    let advertise = client.read().expect("the advertisement");
    let Message::Text(text) = advertise else {
        panic!("the advertisement came as {advertise:?}, not a text frame");
    };
    assert!(text.contains("\"advertise\"") && text.contains("/late"), "{text}");
    assert!(text.contains(&format!("\"id\":{id}")), "{text}");
}

fn stream(name: &str, publishers: &[&str], subscribers: &[&str]) -> hypha_sdk::TopicInfo {
    let nodes = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
    hypha_sdk::TopicInfo {
        name: name.to_owned(),
        schema_hash: 0,
        published: !publishers.is_empty(),
        publishers: publishers.len(),
        subscribed: !subscribers.is_empty(),
        subscribers: subscribers.len(),
        publisher_nodes: nodes(publishers),
        subscriber_nodes: nodes(subscribers),
        waiting_subscribers: 0,
    }
}

fn read_text(client: &mut WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>) -> String {
    match client.read().expect("a frame") {
        Message::Text(text) => text.to_string(),
        other => panic!("expected a text frame, got {other:?}"),
    }
}

#[test]
fn the_connection_graph_merges_streams_and_leaves_out_tools() {
    let listing = [
        stream("/scan", &["lidar"], &["slam", "_hyphacli_topic"]),
        stream("/scan", &["lidar_v2"], &["slam"]),
        stream("/gone", &[""], &["_hyphacli_echo"]),
    ];
    let graph = crate::foxglove::bridge::connection_graph(&listing);
    let names: Vec<_> = graph.keys().map(String::as_str).collect();
    assert_eq!(names, ["/scan"], "a topic with only tools or unnamed ends is left out");
    let scan = &graph["/scan"];
    assert_eq!(scan.publishers, ["lidar", "lidar_v2"], "both streams' publishers, sorted");
    assert_eq!(scan.subscribers, ["slam"], "one node on two streams is named once");
}

#[test]
fn a_graph_update_names_only_what_changed() {
    let graph =
        |listing: &[hypha_sdk::TopicInfo]| crate::foxglove::bridge::connection_graph(listing);
    let before = graph(&[stream("/a", &["p"], &["s"]), stream("/b", &["p"], &[])]);
    assert_eq!(serialize_connection_graph_update(&before, &before), None, "no change, no update");

    let after = graph(&[stream("/a", &["p"], &["s", "t"]), stream("/c", &["q"], &[])]);
    let update = serialize_connection_graph_update(&before, &after).expect("an update");
    let json: serde_json::Value = serde_json::from_str(&update).expect("JSON");
    assert_eq!(json["op"], "connectionGraphUpdate");
    assert_eq!(json["publishedTopics"], serde_json::json!([{"name": "/c", "publisherIds": ["q"]}]));
    assert_eq!(
        json["subscribedTopics"],
        serde_json::json!([{"name": "/a", "subscriberIds": ["s", "t"]}])
    );
    assert_eq!(json["removedTopics"], serde_json::json!(["/b"]));
    assert_eq!(json["advertisedServices"], serde_json::json!([]));
    assert_eq!(json["removedServices"], serde_json::json!([]));
}

#[test]
fn a_graph_subscriber_gets_the_graph_then_changes_until_it_unsubscribes() {
    let options = ServerOptions {
        address: "127.0.0.1".to_owned(),
        port: 0,
        max_frame_age: Duration::from_secs(5),
        publish_on: None,
    };
    let graph =
        |listing: &[hypha_sdk::TopicInfo]| crate::foxglove::bridge::connection_graph(listing);
    let server = FoxgloveServer::bind(options).expect("a server on a free port");
    server.set_connection_graph(graph(&[stream("/plan", &["planner"], &["control"])]));
    let marker = server.add_channel("/marker", "std_msgs/Bool", "bool data\n");
    server.latch_replace(marker, 1, Arc::from(vec![1_u8]));

    let url = format!("ws://127.0.0.1:{}", server.local_port());
    let (mut client, _) = tungstenite::connect(url).expect("a client");
    let info: serde_json::Value = serde_json::from_str(&read_text(&mut client)).expect("JSON");
    assert!(
        info["capabilities"]
            .as_array()
            .is_some_and(|caps| caps.contains(&"connectionGraph".into())),
        "{info}"
    );
    assert!(read_text(&mut client).contains("\"advertise\""), "the marker channel");

    let send = |client: &mut WebSocket<_>, text: &str| {
        client.send(Message::Text(text.into())).expect("a request");
    };
    send(&mut client, r#"{"op":"subscribeConnectionGraph"}"#);
    let whole: serde_json::Value = serde_json::from_str(&read_text(&mut client)).expect("JSON");
    assert_eq!(
        whole["publishedTopics"],
        serde_json::json!([{"name": "/plan", "publisherIds": ["planner"]}])
    );
    assert_eq!(
        whole["subscribedTopics"],
        serde_json::json!([{"name": "/plan", "subscriberIds": ["control"]}])
    );

    server.set_connection_graph(graph(&[stream("/plan", &["planner"], &["control", "logger"])]));
    let update: serde_json::Value = serde_json::from_str(&read_text(&mut client)).expect("JSON");
    assert_eq!(update["publishedTopics"], serde_json::json!([]), "the publishers did not change");
    assert_eq!(
        update["subscribedTopics"],
        serde_json::json!([{"name": "/plan", "subscriberIds": ["control", "logger"]}])
    );

    // The latched marker sample answers the subscribe sent with the unsubscribe, so the server
    // has read both when it comes.
    send(&mut client, r#"{"op":"unsubscribeConnectionGraph"}"#);
    send(
        &mut client,
        &format!(r#"{{"op":"subscribe","subscriptions":[{{"id":7,"channelId":{marker}}}]}}"#),
    );
    assert!(client.read().expect("the latched marker").is_binary());
    server.set_connection_graph(graph(&[stream("/plan", &["planner"], &[])]));
    let _ = server.add_channel("/after", "std_msgs/Bool", "bool data\n");
    assert!(read_text(&mut client).contains("/after"), "no graph update after unsubscribing");
}

fn local_server() -> FoxgloveServer {
    FoxgloveServer::bind(ServerOptions {
        address: "127.0.0.1".to_owned(),
        port: 0,
        max_frame_age: Duration::from_secs(60),
        publish_on: None,
    })
    .expect("a server on a free port")
}

/// A channel added while a client connects reaches it once: with the channels there are at its
/// registration, or on its own after it (#977).
#[test]
fn a_client_that_connects_while_channels_come_gets_each_once() {
    let server = Arc::new(local_server());
    let url = format!("ws://127.0.0.1:{}", server.local_port());
    // Channels come from before the connection until the client is registered.
    let producer = {
        let server = Arc::clone(&server);
        thread::spawn(move || {
            let mut added = 0_usize;
            while server.client_count() == 0 {
                let _ = server.add_channel(&format!("/topic{added}"), "std_msgs/Bool", "");
                added += 1;
                thread::yield_now();
            }
            let _ = server.add_channel("/last", "std_msgs/Bool", "");
            added + 1
        })
    };
    let (mut client, _) = tungstenite::connect(url).expect("a client");
    let _server_info = read_text(&mut client);
    let added = producer.join().expect("every channel added");

    let mut topics: Vec<String> = Vec::new();
    while !topics.iter().any(|topic| topic == "/last") {
        let advertise: serde_json::Value =
            serde_json::from_str(&read_text(&mut client)).expect("JSON");
        let channels = advertise["channels"].as_array().expect("channels");
        topics.extend(channels.iter().filter_map(|ch| Some(ch["topic"].as_str()?.to_owned())));
    }
    let advertised = topics.len();
    topics.sort_unstable();
    topics.dedup();
    assert_eq!((topics.len(), advertised), (added, added), "each channel, and each once");
}

/// A peer that has connected and says nothing holds up nobody, and its own request is still
/// answered when it comes (#977).
#[test]
fn a_late_request_is_answered_and_holds_up_no_other_client() {
    let server = local_server();
    let address = format!("127.0.0.1:{}", server.local_port());
    let late = TcpStream::connect(&address).expect("a connection");
    // The listener takes connections in their order, so it has accepted the late one here.
    let (mut prompt, _) = tungstenite::connect(format!("ws://{address}")).expect("a client");
    assert!(read_text(&mut prompt).contains("serverInfo"));

    let (mut client, _) =
        tungstenite::client(format!("ws://{address}"), late).expect("the late handshake");
    assert!(client.read().expect("a frame").is_text(), "the server info of the late client");
}

/// A client of a server that lets it publish on `bus`, or refuses it; past the server info,
/// which says which one it is.
fn publishing_client(
    bus: Option<Arc<BusNode>>,
) -> (FoxgloveServer, WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>) {
    let offered = bus.is_some();
    let options = ServerOptions {
        address: "127.0.0.1".to_owned(),
        port: 0,
        max_frame_age: Duration::from_secs(60),
        publish_on: bus,
    };
    let server = FoxgloveServer::bind(options).expect("a server on a free port");
    let url = format!("ws://127.0.0.1:{}", server.local_port());
    let (mut client, _) = tungstenite::connect(url).expect("a client");
    assert_eq!(read_text(&mut client).contains("clientPublish"), offered);
    (server, client)
}

/// The advertisement of channel 7 for `std_msgs/Bool` on `topic`, with `extra` fields.
fn advertise_bool(topic: &str, extra: &str) -> Message {
    let channel = format!(
        r#"{{"id":7,"topic":"{topic}","encoding":"ros1","schemaName":"std_msgs/Bool"{extra}}}"#
    );
    Message::Text(format!(r#"{{"op":"advertise","channels":[{channel}]}}"#))
}

/// The next sample of `reader`: its payload and its framework time.
fn next_sample(reader: &mut hypha_sdk::RawSubscriber) -> (Vec<u8>, u64) {
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(60) {
        if let Some(sample) = reader.try_receive().expect("a receive") {
            let identity = sample.identity().expect("an identity");
            let payload = sample.bytes().expect("the payload").to_vec();
            return (payload, identity.framework_sent_nanos);
        }
        thread::yield_now();
    }
    panic!("no sample came");
}

/// #1030: a message of a viewer reaches the bus with the type its channel names, by its own
/// definition or by the one the topic has. On simulated time it carries the `/clock` the bridge
/// read last, so no cycle input refuses it as ahead of its clock.
#[test]
fn a_client_publishes_on_the_bus_at_the_time_of_the_clock() {
    let bus = Arc::new(BusNode::new(&hypha_testkit::unique_name("fox_pub")).expect("a node"));
    let topic = format!("/{}", hypha_testkit::unique_name("throw"));
    let md5 = "8b94c1b53db61fb6aed406028ad6332a";
    // An endpoint of the topic names its type to a client that gives no definition.
    let _known = bus.publish_raw(&topic, "std_msgs/Bool", md5, "bool data\n").expect("a publisher");
    let options = hypha_sdk::SubscriberOptions::default();
    let mut reader =
        bus.subscribe_raw_with_schema(&topic, "std_msgs/Bool", md5, options).expect("a subscriber");
    let (server, mut client) = publishing_client(Some(Arc::clone(&bus)));
    let frame = |value: u8| Message::Binary(vec![1, 7, 0, 0, 0, value]);

    for definition in ["", r#","schema":"bool data\n","schemaEncoding":"ros1msg""#] {
        client.send(advertise_bool(&topic, definition)).expect("an advertise");
        server.set_publish_time(PublishTime::Clock(5_000_000_000));
        client.send(frame(1)).expect("a message");
        assert_eq!(next_sample(&mut reader), (vec![1], 5_000_000_000), "{definition}");
        client
            .send(Message::Text(r#"{"op":"unadvertise","channelIds":[7]}"#.into()))
            .expect("sent");
        client.send(frame(0)).expect("a message");
        assert!(read_text(&mut client).contains("channel 7 is not advertised"));
    }

    client.send(advertise_bool(&topic, "")).expect("an advertise");
    server.set_publish_time(PublishTime::Awaited);
    client.send(frame(1)).expect("a message");
    assert!(read_text(&mut client).contains("/clock has no value yet"));
    server.set_publish_time(PublishTime::Host);
    client.send(frame(0)).expect("a message");
    let (payload, stamp) = next_sample(&mut reader);
    assert_eq!(payload, [0], "the refused message was not sent later");
    assert!(stamp > 1_600_000_000_000_000_000, "host time: {stamp}");
}

/// A viewer that may not publish, or cannot be understood, is told why.
#[test]
fn a_refused_advertise_names_its_cause() {
    let (_server, mut client) = publishing_client(None);
    client.send(advertise_bool("/throw", "")).expect("an advertise");
    assert!(read_text(&mut client).contains("--allow-publish"));

    let bus = Arc::new(BusNode::new(&hypha_testkit::unique_name("fox_ref")).expect("a node"));
    let (_server, mut client) = publishing_client(Some(bus));
    let cases = [
        (r#""encoding":"json","schemaName":"std_msgs/Bool""#, "the encoding is json, not ros1"),
        (r#""encoding":"ros1","schemaName":"nobody/Knows""#, "nobody/Knows"),
        (r#""encoding":"ros1","schemaName":"a/B","schema":"no type""#, "does not parse"),
    ];
    for (fields, cause) in cases {
        let text = format!(
            r#"{{"op":"advertise","channels":[{{"id":1,"topic":"/refused","{}}}]}}"#,
            &fields[1..]
        );
        client.send(Message::Text(text)).expect("an advertise");
        let status = read_text(&mut client);
        assert!(status.contains(r#""level":2"#) && status.contains(cause), "{status}");
    }
}
