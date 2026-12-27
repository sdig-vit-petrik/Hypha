//! The message type behind a received frame.
//!
//! A raw frame carries a compact schema hash and no type identity.
//! [`BusNode::resolve_schema_hash`] reads the schema record of its stream, and
//! [`SchemaIdentityCache`] keeps the answers for a caller that asks for every sample.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub use hypha_node::safe::ResolvedSchema;

use crate::ffi;
use crate::raw::BusNode;

impl BusNode {
    /// The type of the frames of `schema_hash` on `topic`, or `None` while no endpoint of
    /// their stream gives a definition. A record that is damaged is logged and not served.
    ///
    /// It is one read of a small file and never waits: a publisher that gives its definition
    /// writes the record when it is created, before its first frame. A callback may call it.
    #[must_use]
    pub fn resolve_schema_hash(&self, topic: &str, schema_hash: u64) -> Option<ResolvedSchema> {
        ffi::schema_resolve_hash(&self.node, topic, schema_hash)
    }
}

/// Delay before a [`SchemaIdentityCache`] asks again for a hash it could not resolve.
pub const SCHEMA_RETRY_INTERVAL: Duration = Duration::from_millis(500);

/// Caches resolved frame identities and paces retries for unresolved ones.
#[derive(Debug, Default)]
pub struct SchemaIdentityCache {
    /// By topic, then by schema hash, so a lookup borrows the topic.
    entries: Mutex<HashMap<String, HashMap<u64, Entry>>>,
}

#[derive(Debug)]
enum Entry {
    Resolved(Arc<ResolvedSchema>),
    /// Not resolved; the record is not read again before this instant.
    RetryAfter(Instant),
}

impl SchemaIdentityCache {
    /// Creates an empty cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns an already-resolved identity without reading its record.
    #[must_use]
    pub fn cached(&self, topic: &str, schema_hash: u64) -> Option<Arc<ResolvedSchema>> {
        let entries = crate::locked(&self.entries);
        match entries.get(topic)?.get(&schema_hash)? {
            Entry::Resolved(identity) => Some(Arc::clone(identity)),
            Entry::RetryAfter(_) => None,
        }
    }

    /// Resolves `schema_hash` for `topic`, using the cache when it can. `None` when the
    /// stream has no record yet.
    pub fn resolve(
        &self,
        bus: &BusNode,
        topic: &str,
        schema_hash: u64,
        now: Instant,
    ) -> Option<Arc<ResolvedSchema>> {
        if schema_hash == 0 {
            return None;
        }
        let mut entries = crate::locked(&self.entries);
        match entries.get(topic).and_then(|by_hash| by_hash.get(&schema_hash)) {
            Some(Entry::Resolved(identity)) => return Some(Arc::clone(identity)),
            Some(Entry::RetryAfter(deadline)) if *deadline > now => return None,
            _ => {}
        }
        let found = bus.resolve_schema_hash(topic, schema_hash).map(Arc::new);
        let entry = found.as_ref().map_or_else(
            || Entry::RetryAfter(now.checked_add(SCHEMA_RETRY_INTERVAL).unwrap_or(now)),
            |identity| Entry::Resolved(Arc::clone(identity)),
        );
        entries.entry(topic.to_owned()).or_default().insert(schema_hash, entry);
        found
    }
}
