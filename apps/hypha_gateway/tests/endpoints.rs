//! `EndpointManager` on a live bus: a route binds to the schema of a peer's stream, carries
//! traffic both ways, and counts what it refuses. The translation itself is tested in
//! `hypha_fieldbus`.

mod common;

use common::{DATASET, FIELDS, LIMIT, MESSAGE, door_publisher, door_subscriber, join, topic};
use hypha_fieldbus::{Health, Manifest};
use hypha_gateway::Cause;
use hypha_gateway::diagnostics::route_status;
use hypha_gateway::endpoints::{EndpointManager, PublishError, RouteCounters};
use hypha_gateway::health::Level;
use hypha_sdk::msgs::diagnostic_msgs::DiagnosticStatus;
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
    let mut endpoints = EndpointManager::new(&gateway);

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
    let mut endpoints = EndpointManager::new(&gateway);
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
    let refused = endpoints.counters(id).refused - refused_before;
    assert!(refused > 0);
    // The report names the refusal, not that the route waits.
    let report = endpoints.reports().next().ok_or("one route reports")?;
    let warned = route_status("gateway", &report, refused, 0);
    assert_eq!(warned.level, DiagnosticStatus::WARN, "{warned:?}");
    assert!(warned.message.contains("since the last report; bus message: "), "{warned:?}");
    let waiting = route_status("gateway", &report, 0, 0);
    assert_eq!(waiting.level, DiagnosticStatus::WARN, "{waiting:?}");
    assert_eq!(waiting.message, "waiting for a bus message");
    assert_eq!(endpoints.counters(id).stale, 0, "waiting is not stale");

    assert!(endpoints.remove(id));
    assert!(!endpoints.remove(id));
    assert_eq!(endpoints.size(), 0);
    Ok(())
}

/// The message `door_id` 0x0102, release, with `life_sign`, and its dataset.
fn command(life_sign: u32) -> (Vec<u8>, Vec<u8>) {
    (
        [&MESSAGE[..3], &life_sign.to_le_bytes()].concat(),
        [&DATASET[..4], &life_sign.to_be_bytes()].concat(),
    )
}

/// A frame that cannot be read hides neither the newer message behind it nor, when the route
/// drops what waits, the older one.
#[test]
fn a_corrupt_frame_is_passed_over_and_counted() -> Result<(), String> {
    let topic = topic("corrupt");
    let manifest = manifest(&topic, "out")?;
    let route = manifest.routes.first().ok_or("no route")?;
    let peer = join("peer")?;
    let mut publisher = door_publisher(&peer, &topic)?;
    let gateway = join("gateway")?;
    let mut endpoints = EndpointManager::new(&gateway);
    let mut id = None;
    assert!(wait_until(LIMIT, || {
        id = endpoints.add(route).ok();
        id.is_some()
    }));
    let id = id.ok_or("the route was added")?;
    assert!(wait_until(LIMIT, || publisher.publish(&MESSAGE) && endpoints.output(id).is_ok()));

    let sent = [command(0xA1B2_C301), command(0xA1B2_C302), command(0xA1B2_C303)];
    assert!(publisher.publish(&sent[0].0));
    common::publish_corrupted(&mut publisher, &sent[1].0)?;
    assert!(publisher.publish(&sent[2].0));
    assert_eq!(endpoints.output(id), Ok(sent[2].1.as_slice()), "the newest message");
    assert_eq!(endpoints.refusals(id).bus, 1);

    let sent = [command(0xA1B2_C304), command(0xA1B2_C305)];
    common::publish_corrupted(&mut publisher, &sent[0].0)?;
    assert!(publisher.publish(&sent[1].0));
    endpoints.invalidate(id);
    assert_eq!(endpoints.output(id), Err(Health::WAITING), "no message from before the drop");
    assert_eq!(endpoints.refusals(id).bus, 2);
    Ok(())
}

/// The message outgrows the first slots of its publisher, and a file stands where the
/// directory for larger ones was.
#[test]
fn a_dataset_the_bus_does_not_take_is_counted() -> Result<(), String> {
    const TYPE: &str = "train_msgs/Samples";
    const MD5: &str = "c51941368b81bc08fbfaebcc575b4f86";
    let topic = topic("large");
    let text = format!(
        "[[routes]]\nname = \"samples\"\ndirection = \"in\"\nshm_topic = \"{topic}\"\n\
         endpoint = {{ kind = \"udp\", ip = \"127.0.0.1\", port = 9 }}\ndataset_size = 8\n\
         [[routes.fields]]\nmsg = \"values[0]\"\noffset = 0\ntype = \"f64\"\n"
    );
    let manifest = common::manifest(&text)?;
    let route = manifest.routes.first().ok_or("no route")?;
    let peer = join("peer")?;
    let _stream = peer.publish_raw(&topic, TYPE, MD5, "float64[600] values\nstring name")?;
    let gateway = join("gateway")?;
    let mut endpoints = EndpointManager::new(&gateway);
    let mut id = None;
    assert!(wait_until(LIMIT, || {
        id = endpoints.add(route).ok();
        id.is_some()
    }));
    let id = id.ok_or("the route was added")?;

    let (streams, aside) = (common::streams()?, common::streams()?.with_extension("aside"));
    let blocked = std::fs::rename(&streams, &aside).and_then(|()| std::fs::write(&streams, ""));
    let published = endpoints.publish(id, &[0; 8]);
    let restored = std::fs::remove_file(&streams).and_then(|()| std::fs::rename(&aside, &streams));
    blocked.and(restored).map_err(|error| error.to_string())?;
    assert_eq!(published, Err(PublishError::Transport));
    let counters = endpoints.counters(id);
    assert_eq!((counters.forwarded, counters.refused), (0, 1));
    assert_eq!(endpoints.refusals(id).bus, 1);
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
    let mut endpoints = EndpointManager::new(&gateway);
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
