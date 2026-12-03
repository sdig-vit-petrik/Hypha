//! The transport port: the values and the rules that a transport must follow.
//!
//! It names no transport: it holds what a caller passes to a topic port ([`TopicSpec`],
//! [`SchemaSelector`]), the names it accepts, the shared wildcard matcher, the policy name
//! and count rules, [`PortError`] and the run values in [`dispatch`]. The service specs
//! and policies belong to the transport (`hypha_iceoryx2`).

pub mod dispatch;
mod error;
mod spec;

pub use error::PortError;
pub use spec::{
    CLI_NODE_PREFIX, FRAMEWORK_TOPIC_NAMESPACES, MAX_NODE_NAME_LENGTH, MAX_POLICY_DEPTH,
    MAX_POLICY_NAME_LENGTH, MAX_POLICY_PUBLISHERS, MAX_POLICY_SUBSCRIBERS,
    MAX_RECORDED_TOPIC_NAME_BYTES, MAX_TOPIC_NAME_BYTES, PUBLISHER_LOANED_SAMPLES, PayloadCapacity,
    QosPolicy, QosRequest, SchemaScope, SchemaSelector, TopicSpec, check_policy_count,
    is_cli_node_name, is_identifier, is_node_name, is_policy_name, is_reserved_topic_name,
    is_valid_topic_name, is_valid_topic_pattern, resolve_node_name, topic_matches_pattern,
};
