//! The subscriber endpoint: one stream, or every stream of a pattern or schema set.
//!
//! A subscriber holds one entry of each stream's subscriber table, so one ring in each
//! publisher port. It maps each port's payload read-only (SHM-D2). It pops only from a ring
//! the publisher set up for its own generation (SHM-P4), and a sample it holds keeps the
//! slot until it drops (SHM-P2). Ports are read in the order of their ids, so a growable
//! publisher's retired port drains before its successor (§6.5).

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

use hypha_core::port::stream::Stream;
use hypha_core::port::{PortError, QosRequest, SchemaScope, TopicSpec, topic_matches_pattern};
use hypha_sys::shm::ReadMapping;
use hypha_wire::frame::{FrameHeader, TopicCode, message_bytes};

use crate::control::{Control, stream_directory};
use crate::domain::MAX_BORROWED_SAMPLES;
use crate::layout::{FRAME_HEADER_BYTES, PortState, decode_header, subscriber_entry};
use crate::locked;
use crate::registry::{Access, Registry};
use crate::segment::Segment;
use crate::transport::Session;

/// The steady clock now, in nanoseconds.
pub(crate) fn steady_nanos() -> Result<u64, PortError> {
    u64::try_from(hypha_time::steady_now().nanos()).map_err(|_| PortError::Backend(3))
}

/// One publisher port a subscriber reads.
#[derive(Debug)]
struct PortReader {
    id: u64,
    segment: Segment,
    payload: ReadMapping,
    /// Samples of this port the subscriber holds.
    borrowed: AtomicUsize,
}

impl PortReader {
    fn slot_bytes(&self, slot: usize) -> Option<&[u8]> {
        self.payload.bytes(self.segment.slot_offset(slot)?, self.segment.shape().slot_size)
    }
}

/// The ports of a stream, as last read from its table.
#[derive(Debug, Default)]
struct Ports {
    /// The publisher epoch they were read at; `u64::MAX` before the first read.
    epoch: u64,
    /// Sorted by id. A port no longer in the table stays until its ring is empty.
    readers: Vec<(Arc<PortReader>, bool)>,
    /// Set while a publisher's pool cannot be mapped, so that each failure is logged once.
    unmapped_logged: bool,
}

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
                if !self.control.has_ports() {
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
struct StreamReader {
    entry: Arc<StreamEntry>,
    ports: Mutex<Ports>,
}

/// Why a read found nothing.
enum Missed {
    Empty,
    BorrowLimit,
    /// A publisher's pool cannot be mapped: the subscriber fails, it does not skip the port.
    Failed(PortError),
}

impl StreamReader {
    fn new(entry: StreamEntry) -> Self {
        Self {
            entry: Arc::new(entry),
            ports: Mutex::new(Ports {
                epoch: u64::MAX,
                readers: Vec::new(),
                unmapped_logged: false,
            }),
        }
    }

    /// Read the publisher table again when it changed.
    ///
    /// # Errors
    /// [`PortError::ResourceLimit`] when the system refuses the mapping of a publisher's
    /// pool: the table is read again at the next call. A segment that is corrupted or of
    /// another layout is logged and skipped.
    fn refresh(&self, ports: &mut Ports) -> Result<(), PortError> {
        let control = &self.entry.control;
        let epoch = control.publisher_epoch();
        if epoch == ports.epoch {
            return Ok(());
        }
        let listed: Vec<u64> = control
            .publishers()
            .filter(|entry| matches!(entry.state, PortState::Active | PortState::Retired))
            .map(|entry| entry.port)
            .collect();
        for (reader, listed_now) in &mut ports.readers {
            *listed_now = listed.contains(&reader.id);
        }
        for id in listed {
            if ports.readers.iter().any(|(reader, _)| reader.id == id) {
                continue;
            }
            match Segment::open(
                control.directory(),
                id,
                control.subscriber_slots(),
                control.max_depth(),
            ) {
                Ok(Some((segment, payload))) => {
                    let reader = PortReader { id, segment, payload, borrowed: AtomicUsize::new(0) };
                    ports.readers.push((Arc::new(reader), true));
                }
                Ok(None) => {}
                Err(PortError::ResourceLimit) => {
                    if !ports.unmapped_logged {
                        ports.unmapped_logged = true;
                        log::error!(target: "hypha/transport",
                            "hypha_shm: topic '{}': the system refuses to map the pool of publisher port {id} \
                             (no memory or address space, or RLIMIT_MEMLOCK under HYPHA_MLOCK=1); each receive \
                             fails with a resource limit and tries again", self.entry.topic);
                    }
                    return Err(PortError::ResourceLimit);
                }
                Err(_) => log::warn!(target: "hypha/transport",
                    "hypha_shm: topic '{}': publisher port {id} cannot be read and is skipped", self.entry.topic),
            }
        }
        ports.readers.sort_by_key(|(reader, _)| reader.id);
        ports.epoch = epoch;
        ports.unmapped_logged = false;
        Ok(())
    }

    /// The next sample of this stream that is not history of an unlatched publisher.
    fn receive(&self) -> Result<Sample, Missed> {
        let entry = &self.entry;
        let mut ports = locked(&self.ports);
        self.refresh(&mut ports).map_err(Missed::Failed)?;
        let mut missed = Missed::Empty;
        let mut found = None;
        let mut outside_pool = 0_usize;
        'ports: for (reader, _) in &ports.readers {
            let Some(ring) = reader.segment.ring(entry.index) else { continue };
            if ring.generation() != entry.generation || ring.is_empty() {
                continue;
            }
            if reader.borrowed.load(Ordering::Acquire) >= MAX_BORROWED_SAMPLES {
                missed = Missed::BorrowLimit;
                continue;
            }
            // At most one pop per entry of this subscriber's queue (SHM-R5): a ring that keeps
            // refilling or names no slot of the pool is read again next time.
            for _ in 0..entry.depth {
                let Some(slot) = ring.pop() else { break };
                let Some(slot) =
                    usize::try_from(slot).ok().filter(|slot| *slot < reader.segment.shape().slots)
                else {
                    outside_pool = outside_pool.saturating_add(1);
                    continue;
                };
                reader.borrowed.fetch_add(1, Ordering::AcqRel);
                let sample = Sample { port: Arc::clone(reader), entry: Arc::clone(entry), slot };
                let header = sample.header();
                if hypha_core::port::stream::is_unlatched_history(
                    &entry.topic,
                    &header,
                    sample.payload(),
                    entry.created_nanos,
                ) {
                    continue;
                }
                found = Some(sample);
                break 'ports;
            }
        }
        if outside_pool > 0 {
            log::warn!(target: "hypha/transport",
                "hypha_shm: topic '{}': a ring named a slot outside its pool ({outside_pool} \
                 entries); they are skipped", entry.topic);
        }
        ports.readers.retain(|(reader, listed)| {
            *listed
                || reader
                    .segment
                    .ring(entry.index)
                    .is_some_and(|ring| ring.generation() == entry.generation && !ring.is_empty())
        });
        found.ok_or(missed)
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
}

/// Reads samples from one topic.
#[derive(Debug)]
pub struct Subscriber {
    streams: Vec<StreamReader>,
    /// True for a single stream or a topic's schema set; false for a pattern, which is polled.
    has_events: bool,
    /// The stream a set reads first next time, so each gets its turn.
    current: AtomicUsize,
}

/// The settings of a new stream entry, resolved by the transport.
pub(crate) struct EntrySettings<'a> {
    pub(crate) session: &'a Arc<Session>,
    pub(crate) stream: Stream,
    pub(crate) qos: &'a QosRequest,
    pub(crate) buffer_size: Option<usize>,
    pub(crate) may_create: bool,
    pub(crate) created_nanos: u64,
}

/// Open the stream of `settings` under `registry` and add a subscriber entry to it.
fn add_entry(registry: &Registry, settings: EntrySettings<'_>) -> Result<StreamEntry, PortError> {
    let session = settings.session;
    let topic = settings.stream.topic.clone();
    let control = Control::open_or_create(
        registry,
        &settings.stream,
        settings.qos,
        settings.may_create,
        session.name(),
    )?;
    let max_depth = control.max_depth();
    if let Some(depth) = settings.buffer_size.filter(|depth| *depth > max_depth) {
        log::error!(target: "hypha/transport", "hypha_shm: topic '{topic}': depth {depth} exceeds the {max_depth} the \
                 stream's QoS policy allows; ask for depth 0 to get that depth, or declare in every process that \
                 may create the topic a policy with a deeper max_depth");
        return Err(PortError::ResourceLimit);
    }
    let depth = settings.buffer_size.unwrap_or(max_depth).clamp(1, max_depth);
    let slots = match settings.qos {
        QosRequest::Declared(_) => {
            hypha_core::port::qos::subscriber_slots(&topic, settings.qos, control.policy())
        }
        QosRequest::Undeclared => hypha_core::port::qos::subscriber_slots(
            &topic,
            settings.qos,
            &hypha_core::port::qos::default_policy(),
        ),
    };
    let port = registry.next_id()?;
    let (index, generation) =
        control.add_subscriber(registry, session.node_id(), port, depth, slots, &topic)?;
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
            qos: &spec.qos,
            buffer_size: spec.buffer_size,
            may_create: hypha_core::port::qos::subscriber_may_create(&spec.name, &spec.qos),
            // Taken before the entry exists, so a live sample is never older.
            created_nanos: steady_nanos()?,
        };
        let entry = add_entry(&registry, settings)?;
        drop(registry);
        Ok(Self {
            streams: vec![StreamReader::new(entry)],
            has_events: true,
            current: AtomicUsize::new(0),
        })
    }

    /// Every stream that matches `spec` now: of each topic its pattern matches, the stream
    /// of its schema, or every stream when it reads every schema. Later streams are not
    /// followed.
    ///
    /// # Errors
    /// [`PortError::NotAvailable`] for a topic, not a pattern, with no stream; the error of a
    /// stream that refuses the subscriber. A partial subscription is never returned.
    pub(crate) fn set(session: &Arc<Session>, spec: &TopicSpec) -> Result<Self, PortError> {
        let created_nanos = steady_nanos()?;
        let own_schema = match spec.schemas {
            SchemaScope::Own => Some(spec.stream_schema_hash().ok_or(PortError::InvalidTopic)?),
            SchemaScope::Every => None,
            SchemaScope::Stream(hash) => Some(hash),
        };
        let registry = Registry::lock(session.directory(), Access::Write)?;
        let mut streams = Vec::new();
        for stream in candidate_streams(session.directory(), spec)? {
            let selected = topic_matches_pattern(&spec.name, &stream.topic)
                && own_schema.is_none_or(|hash| hash == stream.schema_hash);
            if !selected {
                continue;
            }
            let settings = EntrySettings {
                session,
                stream,
                qos: &spec.qos,
                buffer_size: spec.buffer_size,
                may_create: false,
                created_nanos,
            };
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
        let is_topic = !spec.name.contains('*');
        if is_topic && streams.is_empty() {
            return Err(PortError::NotAvailable);
        }
        Ok(Self {
            streams: streams.into_iter().map(StreamReader::new).collect(),
            has_events: is_topic,
            current: AtomicUsize::new(0),
        })
    }

    /// Take the next sample, or `None` when none is pending. Never blocks.
    ///
    /// # Errors
    /// [`PortError::BorrowLimit`] when samples of a port with pending data are all held.
    /// [`PortError::ResourceLimit`] when the system refuses the mapping of a publisher's pool
    /// (no memory, or `RLIMIT_MEMLOCK` under `HYPHA_MLOCK=1`); the next call tries again.
    pub fn try_receive(&self) -> Result<Option<Sample>, PortError> {
        let count = self.streams.len();
        if count == 0 {
            return Ok(None);
        }
        let start = self.current.load(Ordering::Relaxed).checked_rem(count).unwrap_or(0);
        let mut limited = false;
        for step in 0..count {
            let index = start.wrapping_add(step).checked_rem(count).unwrap_or(0);
            let Some(stream) = self.streams.get(index) else { continue };
            match stream.receive() {
                Ok(sample) => {
                    self.current.store(index.wrapping_add(1), Ordering::Relaxed);
                    return Ok(Some(sample));
                }
                Err(Missed::BorrowLimit) => limited = true,
                Err(Missed::Empty) => {}
                Err(Missed::Failed(cause)) => return Err(cause),
            }
        }
        if limited { Err(PortError::BorrowLimit) } else { Ok(None) }
    }

    /// True when the port that sent `sample` was not yet in the stream's table when this
    /// subscriber joined it: every frame it sent was owed to the subscriber, from its first.
    /// The table is changed under the registry lock alone, so the order is exact (SHM-C2).
    #[must_use]
    pub fn publisher_came_after(&self, sample: &Sample) -> bool {
        !sample.entry.before.contains(&sample.port.id)
    }

    /// Number of live publishers of every stream this subscriber reads. A publisher whose
    /// node is dead is not counted.
    ///
    /// # Errors
    /// Never, in this transport; kept for the backends' common surface.
    pub fn publisher_count(&self) -> Result<usize, PortError> {
        Ok(self.streams.iter().map(StreamReader::live_publishers).fold(0, usize::saturating_add))
    }

    /// True while a publisher port is in the table of a stream this subscriber reads. A
    /// port of a dead node counts until a node reclaims it.
    #[must_use]
    pub fn has_publisher_ports(&self) -> bool {
        self.streams.iter().any(|stream| stream.entry.control.publishers().next().is_some())
    }

    /// The depth of this subscriber's queues.
    #[must_use]
    pub fn buffer_size(&self) -> usize {
        self.streams.first().map_or(crate::qos::DEFAULT_MAX_DEPTH, |stream| stream.entry.depth)
    }

    /// The samples one publisher on each topic this subscriber follows can queue.
    #[must_use]
    pub fn topics_buffer_size(&self) -> usize {
        self.streams.iter().map(|stream| stream.entry.depth).fold(0, usize::saturating_add)
    }

    /// The most samples this subscriber can hold queued: one queue of each stream's depth
    /// for each publisher the stream admits.
    #[must_use]
    pub fn queue_capacity(&self) -> usize {
        self.streams
            .iter()
            .map(|stream| {
                stream.entry.control.policy().max_publishers.saturating_mul(stream.entry.depth)
            })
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
        Ok(self
            .streams
            .iter()
            .map(|stream| crate::waitset::Listener::entry(Arc::downgrade(&stream.entry)))
            .collect())
    }
}

#[cfg(test)]
impl Subscriber {
    /// Read the control segment and the subscriber slot of the first stream.
    pub(crate) fn with_entry<R>(&self, read: impl FnOnce(&Control, usize) -> R) -> Option<R> {
        let entry = &self.streams.first()?.entry;
        Some(read(&entry.control, entry.index))
    }

    /// True once the first stream has mapped publisher port `id`: at a receive after the
    /// port joined the table.
    pub(crate) fn maps_port(&self, id: u64) -> bool {
        self.streams.first().is_some_and(|stream| {
            locked(&stream.ports).readers.iter().any(|(reader, _)| reader.id == id)
        })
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
    let entries = match std::fs::read_dir(directory.join("streams")) {
        Ok(entries) => entries,
        Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(cause) => return Err(crate::registry::failed("cannot list the streams", cause)),
    };
    let mut streams = Vec::new();
    for entry in entries.flatten() {
        let path: PathBuf = entry.path();
        let Ok(Some(control)) = Control::open(&path) else { continue };
        if let Some(stream) = Stream::of_service(control.name())
            && stream_directory(directory, control.name()) == path
        {
            streams.push(stream);
        }
    }
    streams.sort_by(|a, b| (&a.topic, a.schema_hash).cmp(&(&b.topic, b.schema_hash)));
    Ok(streams)
}

/// One sample, read where the publisher wrote it. It holds its slot until it drops.
#[derive(Debug)]
pub struct Sample {
    port: Arc<PortReader>,
    entry: Arc<StreamEntry>,
    slot: usize,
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
        decode_header(self.port.slot_bytes(self.slot).unwrap_or_default())
    }

    /// The message bytes: the first `payload_len` bytes after the header. A header that
    /// claims more gives the whole slot, which [`hypha_wire::frame::verify`] refuses.
    #[must_use]
    pub fn payload(&self) -> &[u8] {
        let bytes = self.port.slot_bytes(self.slot).unwrap_or_default();
        message_bytes(&decode_header(bytes), bytes.get(FRAME_HEADER_BYTES..).unwrap_or_default())
    }
}

impl Drop for Sample {
    fn drop(&mut self) {
        if let Some(masks) = self.port.segment.masks() {
            masks.clear(self.slot, self.entry.index);
        }
        self.port.borrowed.fetch_sub(1, Ordering::AcqRel);
    }
}

/// A weak handle on a stream entry, for a listener.
pub(crate) type EntryHandle = Weak<StreamEntry>;

#[cfg(test)]
#[expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "a failed setup is a test failure"
)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::Ordering;

    use hypha_core::port::qos::SubscriberSlots;
    use hypha_core::port::{PortError, QosPolicy, QosRequest, TopicSpec};
    use hypha_testkit::unique_name;
    use hypha_wire::frame::FrameMetadata;

    use super::candidate_streams;
    use crate::layout::subscriber_entry;
    use crate::registry::{Access, Registry};
    use crate::segment::Segment;
    use crate::test_log::{install, logged};
    use crate::transport::Transport;
    use crate::waitset::Trigger;

    fn declared() -> QosRequest {
        QosRequest::Declared(QosPolicy::new("subscriber_unit", 2, 2, 2))
    }

    /// A wake-up address is written into the entry its subscriber still holds, and into no
    /// entry another subscriber took over in the meantime.
    #[test]
    fn a_waitset_leaves_an_entry_that_was_taken_over_alone() {
        let transport = Transport::with_name(&unique_name("takeover")).expect("transport");
        let topic = format!("/{}", unique_name("takeover"));
        let spec = TopicSpec::new(&topic).with_type("hypha_test/Data").with_qos(declared());
        let subscriber = transport.subscribe(&spec).expect("subscriber");
        let entry = &subscriber.streams[0].entry;
        let waker = |entry: &super::StreamEntry| {
            let words = entry.control.subscriber_words(entry.index).expect("words");
            words[subscriber_entry::WAKER].load(Ordering::Acquire)
        };

        let mut waitset = transport.waitset("takeover").expect("waitset");
        let attached =
            waitset.attach(subscriber.open_listeners().expect("listeners"), Trigger::Event);
        assert!(attached.is_ok());
        assert_ne!(waker(entry), 0, "the entry holds its WaitSet's address");

        let registry = Registry::lock(entry.session.directory(), Access::Write).expect("lock");
        entry.control.remove_subscriber(&registry, entry.index);
        let (index, generation) = entry
            .control
            .add_subscriber(&registry, 99, 99, 1, SubscriberSlots::Unsplit, &topic)
            .expect("another subscriber takes the slot");
        drop(registry);
        assert_eq!(index, entry.index);
        assert_ne!(generation, entry.generation);

        let mut second = transport.waitset("takeover").expect("waitset");
        second
            .attach(subscriber.open_listeners().expect("listeners"), Trigger::Event)
            .expect("attach");
        assert_eq!(waker(entry), 0, "the new holder's entry was not written");
        drop((waitset, second));
        assert_eq!(waker(entry), 0, "nor cleared by a WaitSet that never owned it");
    }

    /// While another process holds the registry lock, the endpoints that cannot take it give
    /// up after the lock timeout: a subscriber and a publisher leave their table entries to
    /// `hypha clean` and say so, and a `WaitSet` is refused with the lock's error code.
    #[test]
    fn endpoints_give_up_on_a_registry_lock_that_stays_held() {
        install();
        let transport = Transport::with_name(&unique_name("lock_held")).expect("transport");
        let topic = format!("/{}", unique_name("lock_held"));
        let spec = TopicSpec::new(&topic).with_type("hypha_test/Data").with_qos(declared());
        let subscriber = transport.subscribe(&spec).expect("subscriber");
        let publisher = transport.publish(&spec).expect("publisher");
        let directory = subscriber.streams[0].entry.session.directory().to_path_buf();
        let entry_index = subscriber.streams[0].entry.index;
        let control = std::sync::Arc::clone(&subscriber.streams[0].entry.control);

        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        let refused = std::thread::scope(|scope| {
            let dropped_subscriber = scope.spawn(|| drop(subscriber));
            let dropped_publisher = scope.spawn(|| drop(publisher));
            let refused = transport.waitset("lock_held").err();
            dropped_subscriber.join().expect("the subscriber drops");
            dropped_publisher.join().expect("the publisher drops");
            refused
        });
        assert_eq!(refused, Some(PortError::Backend(crate::registry::BACKEND_LOCK_TIMEOUT)));
        assert!(control.subscriber(entry_index).is_some(), "the entry stays for `hypha clean`");
        let lines = [
            format!("the subscriber entry of topic '{topic}' stays until `hypha clean`"),
            format!("the ports of topic '{topic}' stay until `hypha clean`"),
        ];
        for line in lines {
            assert!(logged(log::Level::Warn, &line), "no line holds '{line}'");
        }
        drop(registry);
    }

    /// A ring that names a slot outside the pool loses that entry with a line; the entries
    /// after it are still read.
    #[test]
    fn a_ring_entry_outside_the_pool_is_skipped_and_the_next_is_read() {
        install();
        let transport = Transport::with_name(&unique_name("bad_slot")).expect("transport");
        let topic = format!("/{}", unique_name("bad_slot"));
        let spec = TopicSpec::new(&topic).with_type("hypha_test/Data").with_qos(declared());
        let subscriber = transport.subscribe(&spec).expect("subscriber");
        let publisher = transport.publish(&spec).expect("publisher");
        let now = u64::try_from(hypha_time::steady_now().nanos()).expect("a steady time");
        let metadata = FrameMetadata {
            schema_hash: 1,
            publisher_id: 1,
            sequence: 0,
            transport_sent_nanos: now,
            framework_sent_nanos: now,
        };
        let send = |byte: u8| {
            let mut loan = publisher.loan(1).expect("loan");
            loan.as_mut_bytes()[0] = byte;
            loan.send_frame(metadata, 0).expect("send");
        };
        send(1);
        let first = subscriber.try_receive().expect("receive").expect("the first sample");
        assert_eq!(first.payload(), [1]);
        drop(first);

        let entry = &subscriber.streams[0].entry;
        let port = entry.control.publishers().next().expect("the publisher's port").port;
        let (segment, _payload) = Segment::open(
            entry.control.directory(),
            port,
            entry.control.subscriber_slots(),
            entry.control.max_depth(),
        )
        .expect("open")
        .expect("present");
        let ring = segment.ring(entry.index).expect("the subscriber's ring");
        let outside = u64::try_from(segment.shape().slots).expect("slots");
        ring.push(2, outside, |_| {});
        send(2);

        let second = subscriber.try_receive().expect("receive").expect("the next sample");
        assert_eq!(second.payload(), [2]);
        let line = format!("topic '{topic}': a ring named a slot outside its pool");
        assert!(logged(log::Level::Warn, &line), "no line holds '{line}'");
    }

    /// A publisher's pool that the system will not map fails the receive with a resource
    /// limit, in place of a skipped port; the next receive maps it once it can.
    #[test]
    fn a_pool_that_cannot_be_mapped_fails_the_receive_until_it_can() {
        use std::os::unix::fs::FileExt as _;

        install();
        let transport = Transport::with_name(&unique_name("no_map")).expect("transport");
        let topic = format!("/{}", unique_name("no_map"));
        let spec = TopicSpec::new(&topic).with_type("hypha_test/Data").with_qos(declared());
        let subscriber = transport.subscribe(&spec).expect("subscriber");
        let _publisher = transport.publish(&spec).expect("publisher");
        let ctl = &subscriber.streams[0].entry.control;
        let port = ctl.publishers().next().expect("the publisher's port").port;
        let path = crate::segment::segment_path(ctl.directory(), port);
        let file = std::fs::OpenOptions::new().read(true).write(true).open(&path).expect("open");
        let at =
            u64::try_from(crate::layout::segment::SLOT_SIZE * crate::layout::WORD).expect("at");
        let mut word = [0_u8; 8];
        file.read_exact_at(&mut word, at).expect("the slot size");
        let (slots, size) = {
            let open =
                Segment::open(ctl.directory(), port, ctl.subscriber_slots(), ctl.max_depth());
            (open.expect("open").expect("present").0.shape().slots, u64::from_le_bytes(word))
        };
        let length = file.metadata().expect("metadata").len();
        // 2^48 bytes of payload do not fit the address space.
        let huge = (1_u64 << 48) / u64::try_from(slots).expect("slots");
        file.write_all_at(&huge.to_le_bytes(), at).expect("patch");
        file.set_len(length + (1_u64 << 48)).expect("a sparse file");

        assert_eq!(subscriber.try_receive().err(), Some(PortError::ResourceLimit));
        assert_eq!(subscriber.try_receive().err(), Some(PortError::ResourceLimit), "again");
        let refused = format!("topic '{topic}': the system refuses to map the pool");
        let lines = crate::test_log::logged_count(log::Level::Error, &refused);
        assert_eq!(lines, 1, "one line for the two failed receives");
        file.write_all_at(&size.to_le_bytes(), at).expect("restore");
        file.set_len(length).expect("restore the length");
        assert!(subscriber.try_receive().expect("the pool maps now").is_none());
    }

    /// The streams a pattern can match are those of the streams directory: none before there
    /// is one, an error when it cannot be listed.
    #[test]
    fn a_pattern_finds_no_streams_without_a_directory_and_fails_on_an_unlistable_one() {
        let directory: PathBuf =
            std::env::temp_dir().join(format!("hypha_shm_candidates_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("create");
        let spec = TopicSpec::new("/camera/*").with_type("hypha_test/Data");
        assert_eq!(candidate_streams(&directory, &spec), Ok(Vec::new()));
        std::fs::write(directory.join("streams"), b"a file").expect("write");
        assert_eq!(candidate_streams(&directory, &spec), Err(PortError::Backend(0)));
        std::fs::remove_dir_all(directory).expect("remove");
    }
}
