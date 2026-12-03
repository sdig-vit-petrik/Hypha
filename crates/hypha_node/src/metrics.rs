//! Named counters of a node and of a subscriber, for the Rust SDK and the tests.
//!
//! Each call emits every metric in a fixed order.

use crate::node::HyphaNode;
use crate::subscriber::{HyphaSubscriber, emit_subscriber_metrics};

/// Emit the metrics of `node` to `emit`: its execution counters, its schema counters and
/// the process-wide log counters, in that order. Without a node, only the log counters.
pub fn node_metrics(node: Option<&HyphaNode>, emit: &mut dyn FnMut(&str, u64)) {
    if let Some(node) = node {
        node.health.emit_metrics(emit);
        crate::schema::emit_schema_metrics(node, emit);
    }
    #[cfg(feature = "log-engine")]
    crate::log::emit_log_metrics(emit);
}

/// Emit the `integrity.*` and `loan.*` metrics of `subscriber` to `emit`, in that order.
pub fn subscriber_metrics(subscriber: &HyphaSubscriber, emit: &mut dyn FnMut(&str, u64)) {
    emit_subscriber_metrics(subscriber, emit);
}
