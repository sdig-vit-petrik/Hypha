//! The transport port: the values and the rules that a transport must follow.
//!
//! It names no transport: it holds what a caller passes to one ([`TopicSpec`],
//! [`SchemaSelector`]), the names it accepts, the shared wildcard matcher, [`PortError`]
//! the run values and the run loop's rules in [`dispatch`], the policy rules in [`qos`] and
//! the stream names in [`stream`].

pub mod dispatch;
mod error;
pub mod qos;
mod refusal_episode;
mod spec;
pub mod stream;

pub use error::PortError;
pub use refusal_episode::RefusalEpisode;
pub use spec::{
    CLI_NODE_PREFIX, FRAMEWORK_TOPIC_NAMESPACES, MAX_NODE_NAME_LENGTH, MAX_POLICY_DEPTH,
    MAX_POLICY_NAME_LENGTH, MAX_POLICY_PUBLISHERS, MAX_POLICY_SUBSCRIBERS,
    MAX_RECORDED_TOPIC_NAME_BYTES, MAX_TOPIC_NAME_BYTES, NodeKind, PUBLISHER_LOANED_SAMPLES,
    PayloadCapacity, QosPolicy, QosRequest, SchemaScope, SchemaSelector, TopicSpec,
    is_cli_node_name, is_identifier, is_node_name, is_reserved_topic_name, is_valid_topic_name,
    is_valid_topic_pattern, resolve_node_name, topic_matches_pattern,
};
