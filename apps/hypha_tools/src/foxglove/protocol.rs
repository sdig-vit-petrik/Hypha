//! Foxglove WebSocket protocol v1 (subprotocol "foxglove.websocket.v1") definitions and serialization.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

/// Subprotocol negotiated during WebSocket handshake.
pub const FOXGLOVE_SUBPROTOCOL: &str = "foxglove.websocket.v1";

/// Binary message header size: 1 byte opcode + 4 bytes subscriptionId + 8 bytes timestamp.
pub const BINARY_HEADER_SIZE: usize = 13;

/// Binary opcodes.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOpcode {
    /// Message data packet opcode (0x01).
    MessageData = 0x01,
    /// Time data packet opcode (0x02).
    TimeData = 0x02,
}

/// An advertised Foxglove channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    /// Channel ID.
    pub id: u32,
    /// Bus topic name.
    pub topic: String,
    /// Message encoding (default: "ros1").
    pub encoding: String,
    /// Schema name (e.g. "`sensor_msgs/PointCloud2`").
    #[serde(rename = "schemaName")]
    pub schema_name: String,
    /// Full definition text.
    pub schema: String,
    /// Schema encoding (default: "ros1msg").
    #[serde(rename = "schemaEncoding")]
    pub schema_encoding: String,
}

/// Client subscription request entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientSubscription {
    /// Client-assigned subscription ID.
    pub id: u32,
    /// Target channel ID.
    #[serde(rename = "channelId")]
    pub channel_id: u32,
}

/// `ServerInfo` payload sent to newly connected clients.
#[derive(Debug, Clone, Serialize)]
pub struct ServerInfoMsg<'a> {
    /// Opcode string ("serverInfo").
    pub op: &'static str,
    /// Server name identifier.
    pub name: &'a str,
    /// Supported optional server capabilities.
    pub capabilities: Vec<&'a str>,
    /// Supported payload encodings.
    #[serde(rename = "supportedEncodings")]
    pub supported_encodings: Vec<&'a str>,
    /// Unique session identifier.
    #[serde(rename = "sessionId")]
    pub session_id: &'a str,
    /// Optional server metadata key-value map.
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    pub metadata: HashMap<String, String>,
}

/// Serialize `serverInfo` JSON message.
#[must_use]
pub fn serialize_server_info<S: std::hash::BuildHasher>(
    name: &str,
    capabilities: &[&str],
    supported_encodings: &[&str],
    session_id: &str,
    metadata: &HashMap<String, String, S>,
) -> String {
    let mut concrete_metadata = HashMap::new();
    for (k, v) in metadata {
        concrete_metadata.insert(k.clone(), v.clone());
    }
    let msg = ServerInfoMsg {
        op: "serverInfo",
        name,
        capabilities: capabilities.to_vec(),
        supported_encodings: supported_encodings.to_vec(),
        session_id,
        metadata: concrete_metadata,
    };
    serde_json::to_string(&msg).unwrap_or_default()
}

#[derive(Debug, Serialize)]
struct AdvertiseMsg<'a> {
    op: &'static str,
    channels: &'a [Channel],
}

/// Serialize `advertise` JSON message.
#[must_use]
pub fn serialize_advertise(channels: &[Channel]) -> String {
    let msg = AdvertiseMsg { op: "advertise", channels };
    serde_json::to_string(&msg).unwrap_or_default()
}

#[derive(Debug, Serialize)]
struct UnadvertiseMsg<'a> {
    op: &'static str,
    #[serde(rename = "channelIds")]
    channel_ids: &'a [u32],
}

/// Serialize `unadvertise` JSON message.
#[must_use]
pub fn serialize_unadvertise(channel_ids: &[u32]) -> String {
    let msg = UnadvertiseMsg { op: "unadvertise", channel_ids };
    serde_json::to_string(&msg).unwrap_or_default()
}

/// A channel that a client publishes on (`clientPublish`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ClientChannel {
    /// The id the client chose, which its message frames carry.
    pub id: u32,
    /// Bus topic name.
    pub topic: String,
    /// Message encoding, one of the server's `supportedEncodings`.
    pub encoding: String,
    /// Schema name (e.g. "`std_msgs/Bool`").
    #[serde(rename = "schemaName")]
    pub schema_name: String,
    /// The definition the client encodes with, when it sends one.
    pub schema: Option<String>,
}

/// Inbound client message from Foxglove Studio.
#[derive(Debug, Clone, Deserialize)]
pub struct ClientMessage {
    /// Inbound opcode ("subscribe", "unsubscribe", etc.).
    pub op: String,
    /// Channels list if op is "advertise".
    #[serde(default)]
    pub channels: Vec<ClientChannel>,
    /// Channel IDs list if op is "unadvertise".
    #[serde(rename = "channelIds", default)]
    pub channel_ids: Vec<u32>,
    /// Subscriptions list if op is "subscribe".
    pub subscriptions: Option<Vec<ClientSubscription>>,
    /// Subscription IDs list if op is "unsubscribe".
    #[serde(rename = "subscriptionIds")]
    pub subscription_ids: Option<Vec<u32>>,
}

/// Parses an inbound JSON message from a WebSocket client.
#[must_use]
pub fn parse_client_message(json_str: &str) -> Option<ClientMessage> {
    serde_json::from_str(json_str).ok()
}

/// The channel id and the message of a client's binary frame `[0x01][channelId:4B LE][message]`;
/// `None` for another frame.
#[must_use]
pub fn parse_client_data(frame: &[u8]) -> Option<(u32, &[u8])> {
    let (&opcode, rest) = frame.split_first()?;
    let (id, message) = rest.split_first_chunk::<4>()?;
    (opcode == BinaryOpcode::MessageData as u8).then_some((u32::from_le_bytes(*id), message))
}

#[derive(Debug, Serialize)]
struct StatusMsg<'a> {
    op: &'static str,
    /// 2 is an error.
    level: u8,
    message: &'a str,
    id: &'a str,
}

/// Serializes a `status` message that tells a client of an error. A later one with the same
/// `id` takes its place in the viewer.
#[must_use]
pub fn serialize_error_status(id: &str, message: &str) -> String {
    let status = StatusMsg { op: "status", level: 2, message, id };
    serde_json::to_string(&status).unwrap_or_default()
}

/// Creates a binary message frame `[0x01][subId:4B LE][timestampNs:8B LE][payload]`.
#[must_use]
pub fn create_binary_message(subscription_id: u32, timestamp_ns: u64, payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(BINARY_HEADER_SIZE.saturating_add(payload.len()));
    frame.push(BinaryOpcode::MessageData as u8);
    frame.extend_from_slice(&subscription_id.to_le_bytes());
    frame.extend_from_slice(&timestamp_ns.to_le_bytes());
    frame.extend_from_slice(payload);
    frame
}

/// Creates a time-broadcast frame `[0x02][timestampNs:8B LE]`.
#[must_use]
pub fn create_time_message(timestamp_ns: u64) -> Vec<u8> {
    let mut frame = Vec::with_capacity(1 + 8);
    frame.push(BinaryOpcode::TimeData as u8);
    frame.extend_from_slice(&timestamp_ns.to_le_bytes());
    frame
}

/// The nodes on the ends of each topic, as the Topic Graph panel draws them: topic name to its
/// publishing nodes and its subscribing nodes, each sorted. A topic with no node on either end
/// is absent.
pub type ConnectionGraph = BTreeMap<String, TopicEnds>;

/// The publishing and the subscribing nodes of one topic, each sorted and without repeats.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TopicEnds {
    /// Nodes that publish the topic.
    pub publishers: Vec<String>,
    /// Nodes that subscribe to the topic.
    pub subscribers: Vec<String>,
}

#[derive(Debug, Serialize)]
struct PublishedTopic<'a> {
    name: &'a str,
    #[serde(rename = "publisherIds")]
    publisher_ids: &'a [String],
}

#[derive(Debug, Serialize)]
struct SubscribedTopic<'a> {
    name: &'a str,
    #[serde(rename = "subscriberIds")]
    subscriber_ids: &'a [String],
}

#[derive(Debug, Serialize)]
struct ConnectionGraphUpdateMsg<'a> {
    op: &'static str,
    #[serde(rename = "publishedTopics")]
    published_topics: Vec<PublishedTopic<'a>>,
    #[serde(rename = "subscribedTopics")]
    subscribed_topics: Vec<SubscribedTopic<'a>>,
    /// hypha has no services; the field is sent empty because the protocol names it.
    #[serde(rename = "advertisedServices")]
    advertised_services: &'static [&'static str],
    #[serde(rename = "removedTopics")]
    removed_topics: Vec<&'a str>,
    #[serde(rename = "removedServices")]
    removed_services: &'static [&'static str],
}

/// Serializes the `connectionGraphUpdate` that takes a client from `previous` to `current`, or
/// `None` when the two are the same. Each list in the update replaces what the client held for
/// that topic, so a topic whose publishers changed is sent with all of them. An update from an
/// empty graph is the whole graph, which a client gets when it subscribes.
#[must_use]
pub fn serialize_connection_graph_update(
    previous: &ConnectionGraph,
    current: &ConnectionGraph,
) -> Option<String> {
    let none = TopicEnds::default();
    let mut published_topics = Vec::new();
    let mut subscribed_topics = Vec::new();
    for (name, ends) in current {
        let before = previous.get(name).unwrap_or(&none);
        if ends.publishers != before.publishers {
            published_topics.push(PublishedTopic { name, publisher_ids: &ends.publishers });
        }
        if ends.subscribers != before.subscribers {
            subscribed_topics.push(SubscribedTopic { name, subscriber_ids: &ends.subscribers });
        }
    }
    let removed_topics: Vec<&str> =
        previous.keys().filter(|name| !current.contains_key(*name)).map(String::as_str).collect();
    if published_topics.is_empty() && subscribed_topics.is_empty() && removed_topics.is_empty() {
        return None;
    }
    let msg = ConnectionGraphUpdateMsg {
        op: "connectionGraphUpdate",
        published_topics,
        subscribed_topics,
        advertised_services: &[],
        removed_topics,
        removed_services: &[],
    };
    serde_json::to_string(&msg).ok()
}
