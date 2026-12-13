//! `EndpointManager` on a live bus: a route binds to the schema of a peer's stream, carries
//! traffic both ways, and counts what it refuses. The translation itself is tested in
//! `hypha_fieldbus`.

use std::time::Duration;

use hypha_fieldbus::{Health, Manifest, parse_manifest};
use hypha_gateway::Cause;
use hypha_gateway::endpoints::{EndpointManager, PublishError, RouteCounters};
use hypha_gateway::health::Level;
use hypha_sdk::{BusNode, RawPublisher, SubscriberOptions};
use hypha_testkit::{unique_name, wait_until};

const LIMIT: Duration = Duration::from_secs(20);
const DOOR_COMMAND: &str = "train_msgs/DoorCommand";
const DOOR_COMMAND_MD5: &str = "463afa8e607c5c1ba4db5cef92b85527";
const DOOR_COMMAND_DEFINITION: &str = "uint16 door_id\nbool release\nuint32 life_sign\n";
/// `door_id` 0x0102, release, `life_sign` 7: as a dataset and as a ROS 1 message.
const DATASET: [u8; 8] = [0x01, 0x02, 0x80, 0, 0, 0, 0, 7];
const MESSAGE: [u8; 7] = [0x02, 0x01, 1, 7, 0, 0, 0];

/// A manifest of one `direction` route on `topic`: `door_id` u16 at 0, release bit 7 of
/// byte 2, `life_sign` u32 at 4.
fn manifest(topic: &str, direction: &str) -> Result<Manifest, String> {
    let text = format!(
        "[cycle]\nrate_hz = 100\n[supervision]\nsilence_ms = 3600000\n\
         [[routes]]\nname = \"command\"\ndirection = \"{direction}\"\nshm_topic = \"{topic}\"\n\
         msg_type = \"{DOOR_COMMAND}\"\n\
         endpoint = {{ kind = \"udp\", ip = \"127.0.0.1\", port = 9 }}\ndataset_size = 8\n\
         [[routes.fields]]\nmsg = \"door_id\"\noffset = 0\ntype = \"u16\"\n\
         [[routes.fields]]\nmsg = \"release\"\noffset = 2\nbit = 7\nbits = 1\ntype = \"u8\"\n\
         [[routes.fields]]\nmsg = \"life_sign\"\noffset = 4\ntype = \"u32\"\n"
    );
    parse_manifest(&text).map_err(|error| error.to_string())
}

fn join(label: &str) -> Result<BusNode, String> {
    BusNode::new(&unique_name(label))
}

/// A peer's publisher of `train_msgs/DoorCommand`: it opens the stream of the topic.
fn door_publisher(peer: &BusNode, topic: &str) -> Result<RawPublisher, String> {
    peer.publish_raw(topic, DOOR_COMMAND, DOOR_COMMAND_MD5, DOOR_COMMAND_DEFINITION)
}

#[test]
fn a_route_waits_until_a_live_stream_opens_its_topic() -> Result<(), String> {
    let topic = format!("/{}", unique_name("waits"));
    let manifest = manifest(&topic, "out")?;
    let route = manifest.routes.first().ok_or("no route")?;
    let gateway = join("gateway")?;
    let mut endpoints = EndpointManager::new(&gateway, &manifest);

    let refused = endpoints.add(route).expect_err("no stream yet");
    assert_eq!(refused.cause, Cause::NotReady, "{refused}");
    assert_eq!(endpoints.size(), 0);
    assert_eq!(endpoints.output(0), Err(Health::WAITING));
    assert_eq!(endpoints.counters(0), RouteCounters::default());
    Ok(())
}

#[test]
fn an_outgoing_route_translates_the_newest_message_and_drops_a_refused_one() -> Result<(), String> {
    let topic = format!("/{}", unique_name("out"));
    let manifest = manifest(&topic, "out")?;
    let route = manifest.routes.first().ok_or("no route")?;
    let peer = join("peer")?;
    let mut publisher = door_publisher(&peer, &topic)?;
    let gateway = join("gateway")?;
    let mut endpoints = EndpointManager::new(&gateway, &manifest);
    let mut id = None;
    assert!(wait_until(LIMIT, || {
        id = endpoints.add(route).ok();
        id.is_some()
    }));
    let id = id.expect("the route was added");
    assert_eq!(endpoints.output(id), Err(Health::WAITING));
    assert_eq!(endpoints.supervision_health().level, Level::Warn);

    // A frame sent before the admission does not arrive: send until one does.
    assert!(wait_until(LIMIT, || publisher.publish(&MESSAGE) && endpoints.output(id).is_ok()));
    assert_eq!(endpoints.output(id), Ok(DATASET.as_slice()));
    assert_eq!(endpoints.supervision_health().level, Level::Ok);
    endpoints.count_forwarded(id);
    assert_eq!(endpoints.counters(id).forwarded, 1);
    assert_eq!(endpoints.publish(id, &DATASET), Err(PublishError::NotIncoming));

    // A truncated message: the route no longer has a dataset that stands for the topic.
    let refused_before = endpoints.counters(id).refused;
    assert!(wait_until(LIMIT, || {
        publisher.publish(MESSAGE.split_last().map_or(&[], |(_, head)| head))
            && endpoints.output(id) == Err(Health::WAITING)
    }));
    assert!(endpoints.counters(id).refused > refused_before);
    assert_eq!(endpoints.counters(id).stale, 0, "waiting is not stale");

    assert!(endpoints.remove(id));
    assert!(!endpoints.remove(id));
    assert_eq!(endpoints.size(), 0);
    Ok(())
}

#[test]
fn an_incoming_route_publishes_its_dataset_and_counts_a_refusal() -> Result<(), String> {
    let topic = format!("/{}", unique_name("in"));
    let manifest = manifest(&topic, "in")?;
    let route = manifest.routes.first().ok_or("no route")?;
    let peer = join("peer")?;
    let _stream = door_publisher(&peer, &topic)?;
    let mut subscriber = peer.subscribe_raw_with_schema(
        &topic,
        DOOR_COMMAND,
        DOOR_COMMAND_MD5,
        SubscriberOptions::default(),
    )?;
    let gateway = join("gateway")?;
    let mut endpoints = EndpointManager::new(&gateway, &manifest);
    let mut id = None;
    assert!(wait_until(LIMIT, || {
        id = endpoints.add(route).ok();
        id.is_some()
    }));
    let id = id.expect("the route was added");

    assert!(matches!(
        endpoints.publish(id, DATASET.split_last().map_or(&[], |(_, head)| head)),
        Err(PublishError::Dataset(_))
    ));
    assert_eq!(endpoints.counters(id).refused, 1);
    let mut seen = None;
    assert!(wait_until(LIMIT, || {
        let sent = endpoints.publish(id, &DATASET);
        seen = subscriber.try_receive().ok().flatten().and_then(|sample| sample.to_raw_sample());
        sent.is_ok() && seen.is_some()
    }));
    assert_eq!(seen.expect("a message arrived").bytes, MESSAGE);
    assert!(endpoints.counters(id).forwarded >= 1);
    assert_eq!(endpoints.output(id), Err(Health::WAITING));
    Ok(())
}
