//! The message type of a stream, from its schema record.

use crate::node::HyphaNode;

pub use crate::backend::ResolvedSchema;

/// The type of the frames of `schema_hash` on `topic`, or `None` while no endpoint of their
/// stream gives a definition: one read of a small file, without a wait.
///
/// A publisher that gives its definition writes the record when it is created, so the record
/// is there before its first frame.
#[must_use]
pub fn schema_resolve_hash(
    node: &HyphaNode,
    topic: &str,
    schema_hash: u64,
) -> Option<ResolvedSchema> {
    node.transport.schema(topic, schema_hash)
}
