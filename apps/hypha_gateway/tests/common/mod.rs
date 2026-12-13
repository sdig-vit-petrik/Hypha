//! What the gateway tests share: a manifest of door-command routes, a peer on the bus, and
//! the bytes of one command as a dataset and as a ROS 1 message.

#![allow(dead_code, reason = "each test binary uses a part of the helpers")]

use std::time::Duration;

use hypha_fieldbus::{Manifest, parse_manifest};
use hypha_sdk::{BusNode, RawPublisher, RawSubscriber, SubscriberOptions};
use hypha_testkit::unique_name;

pub(crate) const LIMIT: Duration = Duration::from_secs(20);
pub(crate) const DOOR_COMMAND: &str = "train_msgs/DoorCommand";
pub(crate) const DOOR_COMMAND_MD5: &str = "463afa8e607c5c1ba4db5cef92b85527";
pub(crate) const DOOR_COMMAND_DEFINITION: &str = "uint16 door_id\nbool release\nuint32 life_sign\n";
/// `door_id` 0x0102, release, `life_sign` 7: as a big-endian dataset and as a ROS 1 message.
pub(crate) const DATASET: [u8; 8] = [0x01, 0x02, 0x80, 0, 0, 0, 0, 7];
pub(crate) const MESSAGE: [u8; 7] = [0x02, 0x01, 1, 7, 0, 0, 0];

/// The fields of a door-command dataset: `door_id` u16 at 0, release bit 7 of byte 2,
/// `life_sign` u32 at 4.
pub(crate) const FIELDS: &str = "dataset_size = 8\n\
    [[routes.fields]]\nmsg = \"door_id\"\noffset = 0\ntype = \"u16\"\n\
    [[routes.fields]]\nmsg = \"release\"\noffset = 2\nbit = 7\nbits = 1\ntype = \"u8\"\n\
    [[routes.fields]]\nmsg = \"life_sign\"\noffset = 4\ntype = \"u32\"\n";

/// One route `name` of `direction` on `topic`, with the endpoint table `endpoint` and the
/// keys and fields `layout`.
pub(crate) fn route(
    name: &str,
    direction: &str,
    topic: &str,
    endpoint: &str,
    layout: &str,
) -> String {
    format!(
        "[[routes]]\nname = \"{name}\"\ndirection = \"{direction}\"\nshm_topic = \"{topic}\"\n\
         msg_type = \"{DOOR_COMMAND}\"\nendpoint = {{ {endpoint} }}\n{layout}"
    )
}

/// A manifest of `routes` at 100 Hz, with a silence limit no test reaches.
pub(crate) fn manifest(routes: &str) -> Result<Manifest, String> {
    let text = format!("[cycle]\nrate_hz = 100\n[supervision]\nsilence_ms = 3600000\n{routes}");
    parse_manifest(&text).map_err(|error| error.to_string())
}

/// A new topic of this test.
pub(crate) fn topic(label: &str) -> String {
    format!("/{}", unique_name(label))
}

pub(crate) fn join(label: &str) -> Result<BusNode, String> {
    BusNode::new(&unique_name(label))
}

/// A peer's publisher of `train_msgs/DoorCommand`: it opens the stream of the topic.
pub(crate) fn door_publisher(peer: &BusNode, topic: &str) -> Result<RawPublisher, String> {
    peer.publish_raw(topic, DOOR_COMMAND, DOOR_COMMAND_MD5, DOOR_COMMAND_DEFINITION)
}

/// A peer's subscriber of the stream that [`door_publisher`] opened.
pub(crate) fn door_subscriber(peer: &BusNode, topic: &str) -> Result<RawSubscriber, String> {
    peer.subscribe_raw_with_schema(
        topic,
        DOOR_COMMAND,
        DOOR_COMMAND_MD5,
        SubscriberOptions::default(),
    )
}

/// The payload of the next message `subscriber` holds.
pub(crate) fn next_message(subscriber: &mut RawSubscriber) -> Option<Vec<u8>> {
    let sample = subscriber.try_receive().ok().flatten()?;
    sample.bytes().map(<[u8]>::to_vec)
}
