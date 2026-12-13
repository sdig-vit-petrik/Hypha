//! `EndpointManager` on a live bus: a route binds to the schema of a peer's stream, carries
//! traffic both ways, and counts what it refuses. The translation itself is tested in
//! `hypha_fieldbus`.

mod common;

use common::{DATASET, FIELDS, LIMIT, MESSAGE, door_publisher, door_subscriber, join, topic};
use hypha_fieldbus::{Health, Manifest};
use hypha_gateway::Cause;
use hypha_gateway::endpoints::{EndpointManager, PublishError, RouteCounters};
use hypha_gateway::health::Level;
use hypha_testkit::wait_until;

/// A manifest of one `direction` route on `topic`.
fn manifest(topic: &str, direction: &str) -> Result<Manifest, String> {
    let endpoint = "kind = \"udp\", ip = \"127.0.0.1\", port = 9";
    common::manifest(&common::route("command", direction, topic, endpoint, FIELDS))
}

#[test]
fn a_route_waits_until_a_live_stream_opens_its_topic() -> Result<(), String> {
    let topic = topic("waits");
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
    let topic = topic("out");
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
    let topic = topic("in");
    let manifest = manifest(&topic, "in")?;
    let route = manifest.routes.first().ok_or("no route")?;
    let peer = join("peer")?;
    let _stream = door_publisher(&peer, &topic)?;
    let mut subscriber = door_subscriber(&peer, &topic)?;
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
        seen = common::next_message(&mut subscriber);
        sent.is_ok() && seen.is_some()
    }));
    assert_eq!(seen.expect("a message arrived"), MESSAGE);
    assert!(endpoints.counters(id).forwarded >= 1);
    assert_eq!(endpoints.output(id), Err(Health::WAITING));
    Ok(())
}
