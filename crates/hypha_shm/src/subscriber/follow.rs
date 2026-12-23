//! A wildcard subscriber follows the streams created after it ([`Follow`]).

use std::collections::HashSet;
use std::sync::Arc;

use hypha_core::port::stream::Stream;
use hypha_core::port::{PortError, TopicSpec, topic_matches_pattern};

use super::{EntrySettings, StreamReader, add_entry, candidate_streams};
use crate::registry::{Access, EpochView, Registry};
use crate::transport::Session;

/// The streams a subscriber reads. A pattern gains streams while it lives; nothing else does.
#[derive(Debug)]
pub(super) struct Streams {
    pub(super) readers: Vec<Arc<StreamReader>>,
    pub(super) follow: Option<Follow>,
}

/// What a wildcard subscriber needs to join the streams created after it.
///
/// The domain's listing epoch moves with every change of the registry. A poll reads it with
/// one atomic load, and matches the pattern again only when it moved since the last match
/// (and no writer is changing the domain): matching lists every stream of the machine, so
/// it never runs on a receive whose epoch stood still. A stream that matches is joined as at
/// creation, with the same queue depth. One that refuses the subscriber
/// is logged and skipped for the life of the subscription: trying it again would take the
/// registry lock, which moves the epoch, at every poll. A joined stream never disappears
/// while the subscriber holds its entry, so the set only grows.
#[derive(Debug)]
pub(super) struct Follow {
    pub(super) session: Arc<Session>,
    pub(super) spec: TopicSpec,
    pub(super) own_schema: Option<u64>,
    /// The queue of each stream joined, checked at creation.
    pub(super) depth: usize,
    pub(super) epoch: EpochView,
    /// The epoch the pattern was last matched at; `None` until one is read.
    pub(super) seen: Option<u64>,
    /// The streams already matched: joined, or refused and logged; not one removed meanwhile.
    pub(super) tried: HashSet<(String, u64)>,
    /// True after a failed enumeration was logged, until one succeeds.
    pub(super) enumeration_failed: bool,
}

impl Follow {
    /// The follower of `spec`, or `None` for a literal topic, which joins no later stream.
    /// The epoch is read before the listing, so a change during it is matched again at the
    /// next poll.
    pub(super) fn open(
        session: &Arc<Session>,
        spec: &TopicSpec,
        own_schema: Option<u64>,
        depth: usize,
    ) -> Result<Option<Self>, PortError> {
        if !spec.name.contains('*') {
            return Ok(None);
        }
        let epoch = EpochView::open(session.directory())?;
        Ok(Some(Self {
            session: Arc::clone(session),
            spec: spec.clone(),
            own_schema,
            depth,
            seen: epoch.settled(),
            epoch,
            tried: HashSet::new(),
            enumeration_failed: false,
        }))
    }

    /// Join the streams that match and were not tried, if the epoch moved since the last
    /// match. A failed enumeration keeps the streams read so far and is tried again when the
    /// epoch moves next; a registry that cannot be locked, at the next poll.
    pub(super) fn join_new(&mut self, readers: &mut Vec<Arc<StreamReader>>) {
        let directory = self.session.directory();
        // An odd epoch is a writer at work, or one that died mid-change. The lock is free only in
        // the second case, and its release settles the epoch.
        let settled = self.epoch.settled().or_else(|| {
            drop(Registry::try_lock(directory, Access::Write));
            self.epoch.settled()
        });
        let Some(epoch) = settled else { return };
        if self.seen == Some(epoch) {
            return;
        }
        #[cfg(test)]
        super::tests::count_match();
        let candidates = match candidate_streams(directory, &self.spec) {
            Ok(candidates) => {
                self.enumeration_failed = false;
                candidates
            }
            Err(cause) => {
                if !self.enumeration_failed {
                    log::warn!(target: "hypha/transport",
                        "hypha_shm: the streams of '{}' cannot be listed ({cause:?}); the topics it \
                         follows stay as they are until the registry changes again", self.spec.name);
                    self.enumeration_failed = true;
                }
                self.seen = Some(epoch);
                return;
            }
        };
        let fresh: Vec<Stream> = candidates
            .into_iter()
            .filter(|stream| selects(&self.spec, self.own_schema, stream))
            .filter(|stream| !self.tried.contains(&(stream.topic.clone(), stream.schema_hash)))
            .collect();
        if fresh.is_empty() {
            self.seen = Some(epoch);
            return;
        }
        // A steady source or a lock that fails leaves the epoch unseen: the next poll tries
        // again. A lock that cannot be taken is logged by the lock itself.
        let Ok(created_nanos) = self.session.steady_nanos() else { return };
        #[cfg(test)]
        super::tests::before_join_lock();
        // The write lock moves the epoch: the next poll lists once more, finds nothing fresh
        // and marks the epoch seen then.
        let Ok(registry) = Registry::lock(directory, Access::Write) else { return };
        let mut joined = Vec::new();
        for stream in fresh {
            let key = (stream.topic.clone(), stream.schema_hash);
            let topic = stream.topic.clone();
            let settings = EntrySettings {
                session: &self.session,
                stream,
                depth: self.depth,
                may_create: false,
                created_nanos,
            };
            // A stream removed while the follower waited for the lock (`NotAvailable`) is not
            // tried: one made again later moves the epoch and is joined then (#870).
            match add_entry(&registry, settings) {
                Ok(entry) => {
                    self.tried.insert(key);
                    joined.push(entry);
                }
                Err(PortError::NotAvailable) => {}
                Err(cause) => {
                    self.tried.insert(key);
                    log::warn!(target: "hypha/transport",
                        "hypha_shm: topic '{topic}' matches '{}' but cannot be joined ({cause:?}); \
                         it is skipped for the life of the subscription", self.spec.name);
                }
            }
        }
        drop(registry);
        readers.extend(joined.into_iter().map(StreamReader::new));
    }
}

/// True when `stream` is one `spec` reads: its topic matches the pattern, and its schema is
/// the one asked for, if any.
pub(super) fn selects(spec: &TopicSpec, own_schema: Option<u64>, stream: &Stream) -> bool {
    topic_matches_pattern(&spec.name, &stream.topic)
        && own_schema.is_none_or(|hash| hash == stream.schema_hash)
}
