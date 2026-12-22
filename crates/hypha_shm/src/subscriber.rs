//! The subscriber endpoint: one stream, or every stream of a pattern or schema set.
//!
//! A subscriber holds one entry of each stream's subscriber table, so one ring in each
//! publisher port, in its own region (SHM-D2). It maps each slot chunk an entry names
//! read-only, by the entry's serial (`SHM-K5`). It pops only from a ring the publisher set up
//! for its own generation, which means it was admitted (`SHM-K3`), and a sample it holds keeps
//! the slot until it drops (SHM-P2). A publisher has one port for life, so each port's ring
//! keeps that publisher's order ([`chunks`]).

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

use hypha_core::port::stream::Stream;
use hypha_core::port::{PortError, SchemaScope, TopicSpec};
use hypha_wire::frame::{FrameHeader, TopicCode, message_bytes};

use crate::chunk::{ChunkView, RegionView};
use crate::control::Control;
use crate::layout::{PortState, subscriber_entry};
use crate::locked;
use crate::registry::{Access, Registry};
use crate::transport::Session;
#[cfg(test)]
use chunks::PortReader;
use chunks::Ports;
use follow::{Follow, Streams, selects};

/// The most listings of a publisher table that a refresh makes while the table changes.
const MAX_LISTINGS: usize = 16;

/// One stream a subscriber reads: its table entry, held until every sample drops.
#[derive(Debug)]
pub(crate) struct StreamEntry {
    session: Arc<Session>,
    pub(crate) control: Arc<Control>,
    pub(crate) index: usize,
    pub(crate) generation: u64,
    depth: usize,
    topic: Arc<str>,
    created_nanos: u64,
    /// The publisher ports of the stream when the entry was added (SHM-C2).
    before: Box<[u64]>,
    _schema_release: crate::schema::SchemaRelease,
}

impl StreamEntry {
    /// The words of the entry, while it is still this subscriber's.
    pub(crate) fn words(&self) -> Option<&[std::sync::atomic::AtomicU64]> {
        let words = self.control.subscriber_words(self.index)?;
        let generation = words.get(subscriber_entry::GENERATION)?.load(Ordering::Acquire);
        (generation == self.generation).then_some(words)
    }
}

impl Drop for StreamEntry {
    fn drop(&mut self) {
        match Registry::lock(self.session.directory(), Access::Write) {
            Ok(registry) => {
                if self
                    .control
                    .subscriber(self.index)
                    .is_some_and(|entry| entry.generation == self.generation)
                {
                    self.control.remove_subscriber(&registry, self.index);
                }
                // A stream made again at the path is another's: it is not removed.
                if !self.control.has_ports() && self.control.is_current() {
                    crate::registry::step();
                    let _ = std::fs::remove_dir_all(self.control.directory());
                }
            }
            Err(_) => log::warn!(target: "hypha/transport",
                "hypha_shm: the subscriber entry of topic '{}' stays until `hypha clean`: the registry is locked",
                self.topic),
        }
        self.session.notify_graph();
    }
}

/// A stream and the ports read from it.
#[derive(Debug)]
pub(crate) struct StreamReader {
    entry: Arc<StreamEntry>,
    ports: Mutex<Ports>,
}

/// Why a read found nothing.
enum Missed {
    Empty,
    BorrowLimit,
    /// A publisher's chunk cannot be mapped: the subscriber fails, it does not skip the port.
    Failed(PortError),
}

impl StreamReader {
    /// The reader of `entry`, which its session tends at each housekeeping tick.
    fn new(entry: StreamEntry) -> Arc<Self> {
        let reader = Arc::new(Self { entry: Arc::new(entry), ports: Mutex::new(Ports::new()) });
        reader.entry.session.watch_reader(&reader);
        reader
    }

    /// The stream's control segment.
    pub(crate) fn control(&self) -> &Arc<crate::control::Control> {
        &self.entry.control
    }

    /// The housekeeping of the stream: let go of the ports of the publishers that left once
    /// read out.
    pub(crate) fn housekeep(&self) {
        locked(&self.ports).housekeep(&self.entry);
    }

    /// The next sample of this stream that is not history of an unlatched publisher.
    fn receive(&self) -> Result<Sample, Missed> {
        locked(&self.ports).receive(&self.entry)
    }

    fn live_publishers(&self) -> usize {
        let directory = self.entry.session.directory();
        self.entry
            .control
            .publishers()
            .filter(|port| port.state == PortState::Active)
            .filter(|port| {
                crate::registry::probe(directory, port.node) == crate::registry::Liveness::Alive
            })
            .count()
    }

    /// The live publishers of the stream that have not admitted this subscriber.
    fn waiting_publishers(&self) -> usize {
        locked(&self.ports).waiting(&self.entry)
    }
}

/// Reads samples from one topic.
#[derive(Debug)]
pub struct Subscriber {
    streams: Mutex<Streams>,
    /// True for a single stream or a topic's schema set; false for a pattern, which is polled.
    has_events: bool,
    /// The stream a set reads first next time, so each gets its turn.
    current: AtomicUsize,
}

/// The settings of a new stream entry, resolved by the transport.
pub(crate) struct EntrySettings<'a> {
    pub(crate) session: &'a Arc<Session>,
    pub(crate) stream: Stream,
    /// The subscriber's queue, checked ([`crate::qos::queue_depth`]).
    pub(crate) depth: usize,
    pub(crate) may_create: bool,
    pub(crate) created_nanos: u64,
}

/// Open the stream of `settings` under `registry` and add a subscriber entry to it.
fn add_entry(registry: &Registry, settings: EntrySettings<'_>) -> Result<StreamEntry, PortError> {
    let session = settings.session;
    let topic = settings.stream.topic.clone();
    let control =
        Control::open_or_create(registry, &settings.stream, settings.may_create, session.name())?;
    let depth = settings.depth.clamp(1, control.max_depth());
    let port = match registry.next_id() {
        Ok(port) => port,
        // COVERAGE: `next_id` fails only when the id counter of the registry is exhausted
        // (2^64 ids) or its mapped word is out of range; no test can reach either.
        Err(cause) => {
            control.remove_if_empty(registry);
            return Err(cause);
        }
    };
    let (index, generation) =
        match control.add_subscriber(registry, session.node_id(), port, depth, &topic) {
            Ok(added) => added,
            Err(cause) => {
                control.remove_if_empty(registry);
                return Err(cause);
            }
        };
    let before = control.publishers().map(|entry| entry.port).collect();
    Ok(StreamEntry {
        session: Arc::clone(session),
        control: Arc::new(control),
        index,
        generation,
        depth,
        created_nanos: settings.created_nanos,
        before,
        _schema_release: crate::schema::SchemaRelease::new(&settings.stream),
        topic: Arc::from(topic),
    })
}

/// The queue of a subscriber of `spec` ([`crate::qos::queue_depth`]).
///
/// # Errors
/// [`PortError::InvalidArgument`], with a line, for a depth above [`crate::qos::MAX_QUEUE`].
pub(crate) fn subscriber_depth(spec: &TopicSpec) -> Result<usize, PortError> {
    let Some(asked) = spec.buffer_size else { return Ok(crate::qos::DEFAULT_QUEUE) };
    crate::qos::queue_depth(asked).inspect_err(|_| {
        log::error!(target: "hypha/transport",
            "hypha_shm: topic '{}': a queue of {asked} samples is refused; a subscriber's queue \
             holds 1 to {} samples (0 for the default {})",
            spec.name, crate::qos::MAX_QUEUE, crate::qos::DEFAULT_QUEUE);
    })
}

impl Subscriber {
    /// The subscriber of the one stream of `spec`.
    pub(crate) fn single(
        session: &Arc<Session>,
        spec: &TopicSpec,
        stream: Stream,
    ) -> Result<Self, PortError> {
        let registry = Registry::lock(session.directory(), Access::Write)?;
        let settings = EntrySettings {
            session,
            stream,
            depth: subscriber_depth(spec)?,
            // Every stream has one shape: a subscriber may create the stream it reads first.
            may_create: true,
            // Taken before the entry exists, so a live sample is never older.
            created_nanos: session.steady_nanos()?,
        };
        let entry = add_entry(&registry, settings)?;
        drop(registry);
        Ok(Self {
            streams: Mutex::new(Streams { readers: vec![StreamReader::new(entry)], follow: None }),
            has_events: true,
            current: AtomicUsize::new(0),
        })
    }

    /// Every stream that matches `spec` now: of each topic its pattern matches, the stream
    /// of its schema, or every stream when it reads every schema. A pattern joins later
    /// streams at a receive after the registry changed; a topic does not.
    ///
    /// # Errors
    /// [`PortError::NotAvailable`] for a topic, not a pattern, with no stream; the error of a
    /// stream that refuses the subscriber. A partial subscription is never returned.
    pub(crate) fn set(session: &Arc<Session>, spec: &TopicSpec) -> Result<Self, PortError> {
        let created_nanos = session.steady_nanos()?;
        let own_schema = match spec.schemas {
            SchemaScope::Own => Some(spec.stream_schema_hash().ok_or(PortError::InvalidTopic)?),
            SchemaScope::Every => None,
            SchemaScope::Stream(hash) => Some(hash),
        };
        let depth = subscriber_depth(spec)?;
        let follow = Follow::open(session, spec, own_schema, depth)?;
        let is_topic = follow.is_none();
        let registry = Registry::lock(session.directory(), Access::Write)?;
        let mut streams = Vec::new();
        let mut tried = HashSet::new();
        for stream in candidate_streams(session.directory(), spec)? {
            if !selects(spec, own_schema, &stream) {
                continue;
            }
            tried.insert((stream.topic.clone(), stream.schema_hash));
            let settings =
                EntrySettings { session, stream, depth, may_create: false, created_nanos };
            match add_entry(&registry, settings) {
                Ok(entry) => streams.push(entry),
                Err(PortError::NotAvailable) => {}
                Err(cause) => {
                    drop(registry);
                    return Err(cause);
                }
            }
        }
        drop(registry);
        if is_topic && streams.is_empty() {
            return Err(PortError::NotAvailable);
        }
        let follow = follow.map(|follow| Follow { tried, ..follow });
        Ok(Self {
            streams: Mutex::new(Streams {
                readers: streams.into_iter().map(StreamReader::new).collect(),
                follow,
            }),
            has_events: is_topic,
            current: AtomicUsize::new(0),
        })
    }

    /// Take the next sample, or `None` when none is pending. Never waits for a sample. A
    /// wildcard first joins the matching streams created since its last match, when the
    /// registry epoch moved; that takes the registry lock.
    ///
    /// # Errors
    /// [`PortError::BorrowLimit`] when samples of a port with pending data are all held.
    /// [`PortError::ResourceLimit`] when the system refuses the mapping of a publisher's pool
    /// (no memory, or `RLIMIT_MEMLOCK` under `HYPHA_MLOCK=1`) and no other publisher has a
    /// sample pending; a later call tries again.
    pub fn try_receive(&self) -> Result<Option<Sample>, PortError> {
        let mut streams = locked(&self.streams);
        let Streams { readers, follow } = &mut *streams;
        if let Some(follow) = follow {
            follow.join_new(readers);
        }
        let count = readers.len();
        if count == 0 {
            return Ok(None);
        }
        let start = self.current.load(Ordering::Relaxed).checked_rem(count).unwrap_or(0);
        let mut limited = false;
        let mut failed = None;
        for step in 0..count {
            let index = start.wrapping_add(step).checked_rem(count).unwrap_or(0);
            let Some(stream) = readers.get(index) else { continue };
            match stream.receive() {
                Ok(sample) => {
                    self.current.store(index.wrapping_add(1), Ordering::Relaxed);
                    return Ok(Some(sample));
                }
                Err(Missed::BorrowLimit) => limited = true,
                Err(Missed::Empty) => {}
                Err(Missed::Failed(cause)) => failed = Some(cause),
            }
        }
        match failed {
            Some(cause) => Err(cause),
            None if limited => Err(PortError::BorrowLimit),
            None => Ok(None),
        }
    }

    /// True when the publisher that sent `sample` was not yet in the stream's table when this
    /// subscriber joined it: every frame it sent was owed to the subscriber, from its first.
    /// A publisher has one port for life, so a growth does not turn it into a new one (#761).
    /// The table is changed under the registry lock alone, so the order is exact (SHM-C2).
    #[must_use]
    pub fn publisher_came_after(&self, sample: &Sample) -> bool {
        !sample.entry.before.contains(&sample.port)
    }

    /// Number of live publishers of every stream this subscriber reads. A publisher whose
    /// node is dead is not counted.
    ///
    /// # Errors
    /// Never, in this transport; kept for the backends' common surface.
    pub fn publisher_count(&self) -> Result<usize, PortError> {
        Ok(locked(&self.streams)
            .readers
            .iter()
            .map(|reader| reader.live_publishers())
            .fold(0, usize::saturating_add))
    }

    /// The live publishers of the streams this subscriber reads that have not admitted it:
    /// each waits for a chunk or a region this subscriber's admission needs (shm-transport
    /// §6.5). Its stream from such a publisher starts at admission.
    #[must_use]
    pub fn waiting_publishers(&self) -> usize {
        locked(&self.streams)
            .readers
            .iter()
            .map(|reader| reader.waiting_publishers())
            .fold(0, usize::saturating_add)
    }

    /// True while a publisher port is in the table of a stream this subscriber reads. A
    /// port of a dead node counts until a node reclaims it.
    #[must_use]
    pub fn has_publisher_ports(&self) -> bool {
        locked(&self.streams)
            .readers
            .iter()
            .any(|stream| stream.entry.control.publishers().next().is_some())
    }

    /// The depth of this subscriber's queues.
    #[must_use]
    pub fn buffer_size(&self) -> usize {
        locked(&self.streams)
            .readers
            .first()
            .map_or(crate::qos::DEFAULT_QUEUE, |stream| stream.entry.depth)
    }

    /// The samples one publisher on each topic this subscriber follows can queue.
    #[must_use]
    pub fn topics_buffer_size(&self) -> usize {
        locked(&self.streams)
            .readers
            .iter()
            .map(|stream| stream.entry.depth)
            .fold(0, usize::saturating_add)
    }

    /// The most samples this subscriber can hold queued: one queue of each stream's depth
    /// for each publisher a stream admits.
    #[must_use]
    pub fn queue_capacity(&self) -> usize {
        locked(&self.streams)
            .readers
            .iter()
            .map(|stream| crate::qos::MAX_PUBLISHERS.saturating_mul(stream.entry.depth))
            .fold(0, usize::saturating_add)
    }

    /// A listener for each stream this subscriber reads, to attach to a `WaitSet`. Empty for
    /// a wildcard pattern, which is polled.
    ///
    /// # Errors
    /// Never, in this transport; kept for the backends' common surface.
    pub fn open_listeners(&self) -> Result<Vec<crate::waitset::Listener>, PortError> {
        if !self.has_events {
            return Ok(Vec::new());
        }
        Ok(locked(&self.streams)
            .readers
            .iter()
            .map(|stream| crate::waitset::Listener::entry(Arc::downgrade(&stream.entry)))
            .collect())
    }
}

#[cfg(test)]
impl Subscriber {
    /// Read the control segment and the subscriber slot of the first stream.
    pub(crate) fn with_entry<R>(&self, read: impl FnOnce(&Control, usize) -> R) -> Option<R> {
        let entry = Arc::clone(&locked(&self.streams).readers.first()?.entry);
        Some(read(&entry.control, entry.index))
    }

    /// Read the reader of publisher port `id` of the first stream, when it has one.
    pub(crate) fn with_port<R>(&self, id: u64, read: impl FnOnce(&PortReader) -> R) -> Option<R> {
        let streams = locked(&self.streams);
        let ports = locked(&streams.readers.first()?.ports);
        ports.reader(id).map(read)
    }

    /// The serials of the slot chunks of port `id` the first stream maps now.
    pub(crate) fn mapped_chunks(&self, id: u64) -> Vec<u64> {
        self.with_port(id, PortReader::serials).unwrap_or_default()
    }

    /// True while the first stream reads publisher port `id`.
    pub(crate) fn maps_port(&self, id: u64) -> bool {
        self.with_port(id, |_| ()).is_some()
    }
}

/// The streams of the domain `spec` may select. A literal topic that a subscription names by
/// its hash needs no listing: the listing would find the same stream, or none, at a cost.
fn candidate_streams(
    directory: &std::path::Path,
    spec: &TopicSpec,
) -> Result<Vec<Stream>, PortError> {
    if let SchemaScope::Stream(schema_hash) = spec.schemas
        && !spec.name.contains('*')
    {
        return Ok(vec![Stream { topic: spec.name.clone(), schema_hash }]);
    }
    let mut streams: Vec<Stream> = crate::discovery::controls_in(directory)?
        .iter()
        .filter_map(|control| Stream::of_service(control.name()))
        .collect();
    streams.sort_by(|a, b| (&a.topic, a.schema_hash).cmp(&(&b.topic, b.schema_hash)));
    Ok(streams)
}

/// One sample, read where the publisher wrote it. It holds its slot until it drops.
#[derive(Debug)]
pub struct Sample {
    /// The publisher port it came from.
    port: u64,
    region: Arc<RegionView>,
    chunk: Arc<ChunkView>,
    /// The samples of its port the subscriber holds.
    borrowed: Arc<AtomicUsize>,
    entry: Arc<StreamEntry>,
    /// Its slot's global index in the port.
    index: usize,
}

impl Sample {
    /// The topic this sample arrived on.
    #[must_use]
    pub fn topic(&self) -> &str {
        &self.entry.topic
    }

    /// The code of the topic this sample arrived on, which its frame must be sealed for.
    #[must_use]
    pub fn topic_code(&self) -> TopicCode {
        TopicCode::of(&self.entry.topic)
    }

    /// The frame header the publisher sealed. Verify it with
    /// [`hypha_wire::frame::verify`] against [`Self::topic_code`] and [`Self::payload`].
    #[must_use]
    pub fn header(&self) -> FrameHeader {
        FrameHeader::read_from(self.frame())
    }

    /// The message bytes: the first `payload_len` bytes after the header. A header that
    /// claims more gives the whole slot, which [`hypha_wire::frame::verify`] refuses.
    #[must_use]
    pub fn payload(&self) -> &[u8] {
        let bytes = self.frame();
        let Some(body) = bytes.get(FrameHeader::ENCODED_LEN..) else {
            // COVERAGE: a fail-stop aborts the process, which no test survives; the receive
            // makes a sample only of a slot that holds a whole header.
            hypha_sys::fail_stop("a received slot is shorter than a frame header")
        };
        message_bytes(&FrameHeader::read_from(bytes), body)
    }

    /// The whole slot. The receive made the sample only for a slot that the chunk holds
    /// whole, so a slot that is gone is a broken invariant (#652), not an empty message.
    fn frame(&self) -> &[u8] {
        self.chunk.slot_bytes(self.index).unwrap_or_else(|| {
            // COVERAGE: a fail-stop aborts the process, which no test survives; the receive
            // makes a sample only of a slot that its chunk holds.
            hypha_sys::fail_stop("a received slot is outside its chunk's mapping")
        })
    }
}

impl Drop for Sample {
    fn drop(&mut self) {
        self.region.release_hold(self.index);
        self.borrowed.fetch_sub(1, Ordering::AcqRel);
    }
}

/// A weak handle on a stream entry, for a listener.
pub(crate) type EntryHandle = Weak<StreamEntry>;

mod chunks;
mod follow;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use chunks::HINT_WORK;
