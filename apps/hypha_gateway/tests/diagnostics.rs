//! The gateway's diagnostics on a live bus: a refused dataset is counted by its cause and
//! kept with its CRC values, and `~/diagnostics` carries one status per route and check,
//! only while it has a subscriber.

mod common;

use common::{DATASET, LIMIT, door_publisher, join, topic};
use hypha_gateway::diagnostics::{Diagnostics, describe, route_status};
use hypha_gateway::endpoints::{EndpointManager, PublishError, Refusal};
use hypha_gateway::health::{Check, Level};
use hypha_sdk::SubscriberOptions;
use hypha_sdk::clock::steady_now_nanos;
use hypha_sdk::message::DecodeOwned;
use hypha_sdk::msgs::diagnostic_msgs::{DiagnosticArray, DiagnosticStatus};
use hypha_testkit::wait_until;

/// The door-command dataset with a CRC-32 over its 8 bytes, at byte 8.
const LAYOUT: &str = "dataset_size = 12\n\
    [routes.integrity]\nkind = \"fcs32\"\ncrc_offset = 8\ncoverage = \"before_crc\"\n\
    [[routes.fields]]\nmsg = \"door_id\"\noffset = 0\ntype = \"u16\"\n\
    [[routes.fields]]\nmsg = \"release\"\noffset = 2\nbit = 7\nbits = 1\ntype = \"u8\"\n\
    [[routes.fields]]\nmsg = \"life_sign\"\noffset = 4\ntype = \"u32\"\n";

fn value<'status>(status: &'status DiagnosticStatus, key: &str) -> Option<&'status str> {
    status.values.iter().find(|pair| pair.key == key).map(|pair| pair.value.as_str())
}

#[test]
fn a_refusal_is_counted_by_cause_and_published_while_a_subscriber_listens() -> Result<(), String> {
    let in_topic = topic("diagnosed");
    let endpoint = "kind = \"udp\", ip = \"127.0.0.1\", port = 9";
    let manifest = common::manifest(&common::route("in", "in", &in_topic, endpoint, LAYOUT))?;
    let route = manifest.routes.first().ok_or("no route")?;
    let peer = join("peer")?;
    let _stream = door_publisher(&peer, &in_topic)?;
    let gateway = join("gateway")?;
    let node_name = gateway.name().to_owned();
    let mut endpoints = EndpointManager::new(&gateway);
    let mut id = None;
    assert!(wait_until(LIMIT, || {
        id = endpoints.add(route).ok();
        id.is_some()
    }));
    let id = id.ok_or("the route was added")?;
    let mut diagnostics = Diagnostics::new(&gateway)?;

    // A dataset whose CRC bytes are zero, then one of the wrong size.
    let mut dataset = [DATASET.as_slice(), &[0; 4]].concat();
    let before = steady_now_nanos();
    assert!(matches!(endpoints.publish(id, &dataset), Err(PublishError::Dataset(_))));
    let after = steady_now_nanos();
    let refusals = endpoints.refusals(id);
    let Some((Refusal::Crc(crc), at_nanos)) = refusals.last else {
        return Err(format!("the last refusal is {:?}", refusals.last));
    };
    // The gateway judges ages on the clock that no wall-clock correction steps.
    assert!((before..=after).contains(&at_nanos), "{at_nanos} is a steady reading");
    assert_eq!((refusals.crc, crc.received), (1, 0));
    let said = describe(Refusal::Crc(crc), route);
    assert_eq!(said, format!("CRC mismatch: computed 0x{:08x}, received 0x00000000", crc.computed));
    assert!(matches!(endpoints.publish(id, &DATASET), Err(PublishError::Dataset(_))));
    endpoints.count_refused(id);
    let refusals = endpoints.refusals(id);
    assert_eq!((refusals.size, refusals.crc, refusals.fieldbus), (1, 1, 1));
    assert_eq!(endpoints.counters(id).refused, 3, "the causes add up to the counter");

    // The route's status: a warning while it refused since the last report, with the cause.
    let report = endpoints.reports().next().ok_or("one route reports")?;
    let warned = route_status(&node_name, &report, 3, 0);
    assert_eq!(warned.level, DiagnosticStatus::WARN, "{warned:?}");
    assert_eq!(warned.name, format!("{node_name}: route in"));
    assert_eq!(warned.hardware_id, "udp ip=127.0.0.1 port=9");
    assert!(warned.message.contains("refused 3 since the last report"), "{warned:?}");
    assert_eq!(value(&warned, "refused_crc"), Some("1"));
    assert_eq!(value(&warned, "refused_size"), Some("1"));
    assert_eq!(value(&warned, "last_refusal"), Some(describe(Refusal::Fieldbus, route).as_str()));
    assert_eq!(route_status(&node_name, &report, 0, 0).level, DiagnosticStatus::OK);

    // Nobody listens: a report sends nothing and is no failure.
    let checks = [Check::new("gateway/cycle", Level::Ok, "ok (missed=0)")];
    assert!(diagnostics.report(&endpoints, &checks));

    // The dataset with the CRC the gateway computed is published.
    for (target, byte) in dataset.iter_mut().skip(8).zip(crc.computed.to_le_bytes()) {
        *target = byte;
    }
    assert_eq!(endpoints.publish(id, &dataset), Ok(()));

    let mut subscriber = peer.subscribe_raw_with_schema(
        &format!("/{node_name}/diagnostics"),
        DiagnosticArray::TYPE_NAME,
        DiagnosticArray::SCHEMA_HASH,
        SubscriberOptions::default(),
    )?;
    let mut array = None;
    assert!(wait_until(LIMIT, || {
        let sent = diagnostics.report(&endpoints, &checks);
        array = common::next_message(&mut subscriber)
            .and_then(|bytes| DiagnosticArray::decode_from(&bytes).ok());
        sent && array.is_some()
    }));
    let array = array.ok_or("an array")?;
    let names: Vec<&str> = array.status.iter().map(|status| status.name.as_str()).collect();
    let expected = [format!("{node_name}: gateway/cycle"), format!("{node_name}: route in")];
    assert_eq!(names, expected);
    let route_row = array.status.get(1).ok_or("the route's status")?;
    assert_eq!(value(route_row, "forwarded"), Some("1"));
    assert_eq!(value(route_row, "refused"), Some("3"));
    assert_eq!(value(route_row, "topic"), Some(in_topic.as_str()));
    Ok(())
}
