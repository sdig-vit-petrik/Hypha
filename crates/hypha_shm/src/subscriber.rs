//! The subscriber endpoint: one stream, or every stream of a pattern or schema set.
//!
//! A subscriber holds one entry of each stream's subscriber table, so one ring in each
//! publisher port. It maps each port's payload read-only (SHM-D2). It pops only from a ring
//! the publisher set up for its own generation (SHM-P4), and a sample it holds keeps the
//! slot until it drops (SHM-P2). Ports are read in the order of their ids, and a port that
//! cannot be read now holds back the later ports of its node, so a growable publisher's
//! retired port drains before its successor (§6.5, #743).

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

use hypha_core::port::stream::Stream;
use hypha_core::port::{PortError, QosRequest, SchemaScope, TopicSpec};
use hypha_sys::shm::ReadMapping;
use hypha_wire::frame::{FrameHeader, TopicCode, message_bytes};

use crate::control::Control;
use crate::domain::MAX_BORROWED_SAMPLES;
use crate::layout::{PortState, subscriber_entry};
use crate::locked;
use crate::registry::{Access, Registry};
use crate::ring::{Taken, take_in_order};
use crate::segment::Segment;
use crate::transport::Session;
use follow::{Follow, Streams, selects};

/// The steady clock now, in nanoseconds.
pub(crate) fn steady_nanos() -> Result<u64, PortError> {
    u64::try_from(hypha_time::steady_now().nanos()).map_err(|_| PortError::Backend(3))
}

/// One publisher port a subscriber reads.
#[derive(Debug)]
struct PortReader {
    id: u64,
    /// Stable logical publisher identity across pool growth (#761): ports of one publisher are
    /// read in order of their segment `id`s.
    publisher: u64,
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
    /// The listed ports whose segment could not be opened, to open again.
    unread: Vec<Unread>,
}

/// The most receives between two tries to open a port that could not be opened.
const MAX_OPEN_INTERVAL: u32 = 1024;

/// A listed port whose segment could not be opened.
///
/// A failure that can pass (no descriptor, no memory) is tried again at the next receive,
/// then after twice as many receives each time, up to [`MAX_OPEN_INTERVAL`]: it costs a few
/// samples' delay, and one that stays costs one `open` in a thousand receives. A segment
/// that is not of this build is not tried again.
#[derive(Debug)]
struct Unread {
    id: u64,
    publisher: u64,
    /// Receives since the last try.
    skipped: u32,
    /// Receives to let pass before the next try; `None` for a segment not of this build.
    interval: Option<u32>,
}

impl Unread {
    fn is_due(&self) -> bool {
        self.interval.is_some_and(|interval| self.skipped >= interval)
    }

    /// True when the port's frames wait for a later open: later ports of the same logical
    /// publisher wait with them (#761). A segment not of this build is never read and holds
    /// nothing back.
    fn holds_back(&self, reader: &PortReader) -> bool {
        self.interval.is_some() && self.publisher == reader.publisher && self.id < reader.id
    }
}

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
                if !self.control.has_ports() {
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
                unread: Vec::new(),
            }),
        }
    }

    /// Read the publisher table again when it changed, and open again the ports that could
    /// not be opened and are due.
    ///
    /// # Errors
    /// [`PortError::ResourceLimit`] when the system refuses the mapping of a publisher's
    /// pool (`ENOMEM`, or `EAGAIN` under `RLIMIT_MEMLOCK`): the port stays queued and is
    /// tried again at the next call.
    fn refresh(&self, ports: &mut Ports) -> Result<(), PortError> {
        let control = &self.entry.control;
        let epoch = control.publisher_epoch();
        for port in &mut ports.unread {
            port.skipped = port.skipped.saturating_add(1);
        }
        let due: Vec<(u64, u64)> = ports
            .unread
            .iter()
            .filter(|port| port.is_due())
            .map(|port| (port.id, port.publisher))
            .collect();
        if epoch == ports.epoch && due.is_empty() {
            return Ok(());
        }
        let mut resource_limit = false;
        if epoch != ports.epoch
            && let Some((epoch, listed)) = self.listing()
        {
            ports.epoch = epoch;
            let is_listed = |id: u64| listed.iter().any(|(port, _)| *port == id);
            for (reader, listed_now) in &mut ports.readers {
                *listed_now = is_listed(reader.id);
            }
            ports.unread.retain(|port| is_listed(port.id));
            for (id, publisher) in listed {
                let known = ports.readers.iter().any(|(reader, _)| reader.id == id)
                    || ports.unread.iter().any(|port| port.id == id);
                if !known && self.open_port(ports, id, publisher).is_err() {
                    resource_limit = true;
                }
            }
        }
        for (id, publisher) in due {
            if ports.unread.iter().any(|port| port.id == id)
                && self.open_port(ports, id, publisher).is_err()
            {
                resource_limit = true;
            }
        }
        ports.readers.sort_by_key(|(reader, _)| reader.id);
        if resource_limit {
            return Err(PortError::ResourceLimit);
        }
        ports.unmapped_logged = false;
        Ok(())
    }

    /// The ports of the publisher table, with their logical publisher ids, and the epoch they
    /// were read at.
    ///
    /// The table is read with no lock, one entry after another, while writers add and free
    /// entries. A listing during which the epoch moved can show a port without one added
    /// before it at a later index, and the reader would read the newer port first (#743). It
    /// is made again, up to [`MAX_LISTINGS`] times; `None` keeps the ports read so far.
    fn listing(&self) -> Option<(u64, Vec<(u64, u64)>)> {
        let control = &self.entry.control;
        (0..MAX_LISTINGS).find_map(|_| {
            let epoch = control.publisher_epoch();
            let listed = control
                .publishers()
                .filter(|entry| matches!(entry.state, PortState::Active | PortState::Retired))
                .map(|entry| (entry.port, entry.publisher))
                .collect();
            (control.publisher_epoch() == epoch).then_some((epoch, listed))
        })
    }

    /// Open the segment of the listed port `id` of logical `publisher`. A segment that cannot
    /// be opened is kept as unread and tried again ([`Unread`]); the first failure and the
    /// recovery each log a line.
    fn open_port(&self, ports: &mut Ports, id: u64, publisher: u64) -> Result<(), PortError> {
        let unread = ports.unread.iter().position(|port| port.id == id);
        let control = &self.entry.control;
        let opened = Segment::open(
            control.directory(),
            id,
            control.subscriber_slots(),
            control.max_depth(),
            self.entry.index,
        );
        match opened {
            Ok(Some((segment, payload))) => {
                let reader =
                    PortReader { id, publisher, segment, payload, borrowed: AtomicUsize::new(0) };
                ports.readers.push((Arc::new(reader), true));
                if let Some(at) = unread {
                    ports.unread.swap_remove(at);
                    log::info!(target: "hypha/transport",
                        "hypha_shm: topic '{}': publisher port {id} is read again", self.entry.topic);
                }
                Ok(())
            }
            Ok(None) => {
                if let Some(at) = unread {
                    ports.unread.swap_remove(at);
                }
                Ok(())
            }
            Err(PortError::ResourceLimit) => {
                if unread.is_none() {
                    ports.unread.push(Unread { id, publisher, skipped: 0, interval: Some(0) });
                }
                if !ports.unmapped_logged {
                    ports.unmapped_logged = true;
                    log::error!(target: "hypha/transport",
                        "hypha_shm: topic '{}': the system refuses to map the pool of publisher port {id} \
                         (no memory or address space, or RLIMIT_MEMLOCK under HYPHA_MLOCK=1); each receive \
                         fails with a resource limit and tries again", self.entry.topic);
                }
                Err(PortError::ResourceLimit)
            }
            Err(PortError::Backend(crate::control::BACKEND_CORRUPTED)) => {
                if let Some(port) = unread.and_then(|at| ports.unread.get_mut(at)) {
                    port.skipped = 0;
                    port.interval = None;
                } else {
                    ports.unread.push(Unread { id, publisher, skipped: 0, interval: None });
                }
                log::warn!(target: "hypha/transport",
                    "hypha_shm: topic '{}': publisher port {id} cannot be read and is skipped", self.entry.topic);
                Ok(())
            }
            Err(_) => {
                if let Some(port) = unread.and_then(|at| ports.unread.get_mut(at)) {
                    port.skipped = 0;
                    port.interval = port
                        .interval
                        .map(|interval| interval.max(1).saturating_mul(2).min(MAX_OPEN_INTERVAL));
                } else {
                    ports.unread.push(Unread { id, publisher, skipped: 0, interval: Some(1) });
                    log::warn!(target: "hypha/transport",
                        "hypha_shm: topic '{}': publisher port {id} cannot be read now; its samples \
                         wait, and it is opened again at later receives", self.entry.topic);
                }
                Ok(())
            }
        }
    }

    /// The next sample of this stream that is not history of an unlatched publisher.
    fn receive(&self) -> Result<Sample, Missed> {
        let entry = &self.entry;
        let mut ports = locked(&self.ports);
        self.refresh(&mut ports).map_err(Missed::Failed)?;
        let readers = &ports.readers;
        let ring = |at: usize| {
            let (reader, _) = readers.get(at)?;
            let ring = reader.segment.ring(entry.index)?;
            (ring.generation() == entry.generation).then_some((reader, ring))
        };
        let publishers: Vec<u64> = readers.iter().map(|(reader, _)| reader.publisher).collect();
        let held: Vec<bool> = readers
            .iter()
            .map(|(reader, _)| ports.unread.iter().any(|port| port.holds_back(reader)))
            .collect();
        let mut outside_pool = 0_usize;
        // At most one pop per entry of this subscriber's queue in each port (SHM-R5): a ring
        // that keeps refilling or names no slot of the pool is read again next time.
        let taken = take_in_order(
            &publishers,
            &held,
            entry.depth,
            |at| ring(at).is_some_and(|(_, ring)| !ring.is_empty()),
            |at| {
                readers.get(at).is_some_and(|(reader, _)| {
                    reader.borrowed.load(Ordering::Acquire) >= MAX_BORROWED_SAMPLES
                })
            },
            |at| {
                let (reader, ring) = ring(at)?;
                let slot = ring.pop()?;
                // A slot the pool holds, mapped whole: what `Sample::frame` relies on.
                let Some(slot) = usize::try_from(slot).ok().filter(|slot| {
                    *slot < reader.segment.shape().slots
                        && reader
                            .slot_bytes(*slot)
                            .is_some_and(|bytes| bytes.len() >= FrameHeader::ENCODED_LEN)
                }) else {
                    outside_pool = outside_pool.saturating_add(1);
                    return Some(None);
                };
                reader.borrowed.fetch_add(1, Ordering::AcqRel);
                let sample = Sample { port: Arc::clone(reader), entry: Arc::clone(entry), slot };
                let header = sample.header();
                let history = hypha_core::port::stream::is_unlatched_history(
                    &entry.topic,
                    &header,
                    sample.payload(),
                    entry.created_nanos,
                );
                Some((!history).then_some(sample))
            },
        );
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
        match taken {
            Taken::Entry(sample) => Ok(sample),
            Taken::Empty => Err(Missed::Empty),
            Taken::AtLimit => Err(Missed::BorrowLimit),
        }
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
    pub(crate) qos: &'a QosRequest,
    pub(crate) buffer_size: Option<usize>,
    pub(crate) may_create: bool,
    pub(crate) created_nanos: u64,
}

/// Open the stream of `settings` under `registry` and add a subscriber entry to it.
fn add_entry(registry: &Registry, settings: EntrySettings<'_>) -> Result<StreamEntry, PortError> {
    let session = settings.session;
    let topic = settings.stream.topic.clone();
    // Reject declared depth above declared policy before creating the stream (#764).
    if let QosRequest::Declared(policy) = settings.qos
        && let Some(depth) = settings.buffer_size.filter(|depth| *depth > policy.max_depth)
    {
        log::error!(target: "hypha/transport", "hypha_shm: topic '{topic}': depth {depth} exceeds the {} the \
                 stream's QoS policy allows; ask for depth 0 to get that depth, or declare in every process that \
                 may create the topic a policy with a deeper max_depth", policy.max_depth);
        return Err(PortError::ResourceLimit);
    }
    let control = Control::open_or_create(
        registry,
        &settings.stream,
        settings.qos,
        settings.may_create,
        session.name(),
    )?;
    let max_depth = control.max_depth();
    if let Some(depth) = settings.buffer_size.filter(|depth| *depth > max_depth) {
        control.remove_if_empty(registry);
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
    let port = match registry.next_id() {
        Ok(port) => port,
        Err(cause) => {
            control.remove_if_empty(registry);
            return Err(cause);
        }
    };
    let (index, generation) =
        match control.add_subscriber(registry, session.node_id(), port, depth, slots, &topic) {
            Ok(added) => added,
            Err(cause) => {
                control.remove_if_empty(registry);
                return Err(cause);
            }
        };
    let before = control.publishers().map(|entry| entry.publisher).collect();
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
        let created_nanos = steady_nanos()?;
        let own_schema = match spec.schemas {
            SchemaScope::Own => Some(spec.stream_schema_hash().ok_or(PortError::InvalidTopic)?),
            SchemaScope::Every => None,
            SchemaScope::Stream(hash) => Some(hash),
        };
        let follow = Follow::open(session, spec, own_schema)?;
        let is_topic = follow.is_none();
        let registry = Registry::lock(session.directory(), Access::Write)?;
        let mut streams = Vec::new();
        let mut tried = HashSet::new();
        for stream in candidate_streams(session.directory(), spec)? {
            if !selects(spec, own_schema, &stream) {
                continue;
            }
            tried.insert((stream.topic.clone(), stream.schema_hash));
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
    /// (no memory, or `RLIMIT_MEMLOCK` under `HYPHA_MLOCK=1`); the next call tries again.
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
                Err(Missed::Failed(cause)) => return Err(cause),
            }
        }
        if limited { Err(PortError::BorrowLimit) } else { Ok(None) }
    }

    /// True when the logical publisher that sent `sample` was not yet in the stream's table
    /// when this subscriber joined it: every frame it sent was owed to the subscriber, from its
    /// first. Growth keeps the same logical publisher id, so a pre-existing publisher that
    /// grows does not turn into a new one (#761). The table is changed under the registry lock
    /// alone, so the order is exact (SHM-C2).
    #[must_use]
    pub fn publisher_came_after(&self, sample: &Sample) -> bool {
        !sample.entry.before.contains(&sample.port.publisher)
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
            .map(StreamReader::live_publishers)
            .fold(0, usize::saturating_add))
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
            .map_or(crate::qos::DEFAULT_MAX_DEPTH, |stream| stream.entry.depth)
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
    /// for each publisher the stream admits.
    #[must_use]
    pub fn queue_capacity(&self) -> usize {
        locked(&self.streams)
            .readers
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

    /// True once the first stream has mapped publisher port `id`: at a receive after the
    /// port joined the table.
    pub(crate) fn maps_port(&self, id: u64) -> bool {
        locked(&self.streams).readers.first().is_some_and(|stream| {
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
        FrameHeader::read_from(self.frame())
    }

    /// The message bytes: the first `payload_len` bytes after the header. A header that
    /// claims more gives the whole slot, which [`hypha_wire::frame::verify`] refuses.
    #[must_use]
    pub fn payload(&self) -> &[u8] {
        let bytes = self.frame();
        let Some(body) = bytes.get(FrameHeader::ENCODED_LEN..) else {
            hypha_sys::fail_stop("a received slot is shorter than a frame header")
        };
        message_bytes(&FrameHeader::read_from(bytes), body)
    }

    /// The whole slot. The receive made the sample only for a slot that the mapping holds
    /// whole, so a slot that is gone is a broken invariant (#652), not an empty message.
    fn frame(&self) -> &[u8] {
        self.port.slot_bytes(self.slot).unwrap_or_else(|| {
            hypha_sys::fail_stop("a received slot is outside its pool's mapping")
        })
    }
}

impl Drop for Sample {
    fn drop(&mut self) {
        self.port.segment.release_hold(self.slot, self.entry.index);
        self.port.borrowed.fetch_sub(1, Ordering::AcqRel);
    }
}

/// A weak handle on a stream entry, for a listener.
pub(crate) type EntryHandle = Weak<StreamEntry>;

mod follow;
#[cfg(test)]
mod tests;
