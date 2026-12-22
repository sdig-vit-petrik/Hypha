//! The session: one node of the domain, which makes endpoints on its streams.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration as StdDuration, Instant};

use hypha_core::port::stream::Stream;
use hypha_core::port::{
    PayloadCapacity, PortError, SchemaScope, TopicSpec, is_valid_topic_pattern,
};

use crate::control::Control;
use crate::locked;
use crate::publisher::{Publisher, PublisherSettings, Shared};
use crate::registry::{Access, Liveness, NodeFile, Registry};
use crate::subscriber::Subscriber;
use crate::waitset::{Listener, Pace, WaitSet};
use crate::wake::{Doorbell, Graph, Waker, open_bell_table};

/// The longest node name accepted by [`Transport::with_name`] (#776): leaves room in a
/// control segment's 1 KiB text area for a maximum-length stream name.
const MAX_NODE_NAME_BYTES: usize = 256;

/// The first buffer size of a growable publisher that names none.
const GROWABLE_INITIAL_PAYLOAD: usize = 4096;

/// How often a publisher prepares its segment with no registry lock and finds its stream
/// removed before the port is placed. The next try keeps the lock from the open of the
/// stream to the placing of the port, where no port can leave and take the stream with it.
const UNLOCKED_ATTEMPTS: usize = 3;

/// The size of a pool from which its line is an info message at start, not a debug one.
const NOTEWORTHY_POOL_BYTES: u64 = 1 << 20;

/// The steady nanoseconds of a second: what a probe that found the registry busy, or a
/// mapping the system refused, waits before it is tried again.
pub(crate) const SECOND: u64 = 1_000_000_000;

/// The steady nanoseconds between two probes of the nodes of a session's streams (`SHM-K7`).
const PROBE_INTERVAL_NANOS: u64 = 5 * SECOND;

/// Where a session reads the steady time that stamps take: a subscriber's creation.
#[derive(Clone)]
pub struct Steady(Arc<dyn Fn() -> hypha_time::Time + Send + Sync>);

impl Steady {
    /// A source that reads `read`.
    pub fn new(read: impl Fn() -> hypha_time::Time + Send + Sync + 'static) -> Self {
        Self(Arc::new(read))
    }
}

impl core::fmt::Debug for Steady {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str("Steady")
    }
}

/// What every endpoint of one session shares: its node, its shared bell table, and the graph event.
#[derive(Debug)]
pub(crate) struct Session {
    directory: PathBuf,
    name: String,
    node: NodeFile,
    bell_table: Arc<hypha_sys::bell::BellTable>,
    waker: Waker,
    graph: Graph,
    steady: Steady,
    pace: Pace,
    /// The native waits of the session's `WaitSet`s that were entered.
    native_waits: AtomicU64,
    /// The session's publishers, for the housekeeping and the probe.
    publishers: Mutex<Vec<Weak<Shared>>>,
    /// The streams the session's subscribers read, for the housekeeping and the probe.
    readers: Mutex<Vec<Weak<crate::subscriber::StreamReader>>>,
    /// The steady time of the next probe of the nodes of the session's streams (`SHM-K7`).
    probe_at: AtomicU64,
}

impl Session {
    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }

    /// Tend `reader` at the session's housekeeping tick while it lives.
    pub(crate) fn watch_reader(&self, reader: &Arc<crate::subscriber::StreamReader>) {
        watch(&self.readers, reader);
    }

    /// The publishers and the stream readers the session tends, a test's count.
    #[cfg(test)]
    pub(crate) fn watched(&self) -> (usize, usize) {
        (locked(&self.publishers).len(), locked(&self.readers).len())
    }

    /// True when the probe of the session's streams is due at `now`.
    pub(crate) fn probe_due(&self, now: u64) -> bool {
        now >= self.probe_at.load(Ordering::Acquire)
    }

    /// Probe the nodes of every stream the session publishes or reads, every 5 s of steady
    /// time (`SHM-K7`): when one is dead, each stream frees its dead nodes' entries and files
    /// under the registry write lock, and its next `sync` or refresh sees them leave. It never
    /// waits for the registry: while another holder has it, the probe is due again a second
    /// later. The tick, a loan's housekeeping and a receive call it.
    pub(crate) fn probe(&self, now: u64) {
        let due = self.probe_at.load(Ordering::Acquire);
        let next = now.saturating_add(PROBE_INTERVAL_NANOS);
        if now < due
            || self
                .probe_at
                .compare_exchange(due, next, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return;
        }
        // The endpoints are let go before the registry is locked: a last one's drop locks it.
        let mut controls: Vec<Arc<Control>> = Vec::new();
        each(&self.publishers, |shared| controls.push(Arc::clone(&shared.control)));
        each(&self.readers, |reader| controls.push(Arc::clone(reader.control())));
        controls.sort_unstable_by_key(Arc::as_ptr);
        controls.dedup_by(|a, b| Arc::ptr_eq(a, b));
        let dead = |node: u64| crate::registry::probe(&self.directory, node) == Liveness::Dead;
        let any_dead = controls.iter().any(|control| {
            control.publishers().any(|entry| dead(entry.node))
                || control.subscribers().any(|entry| dead(entry.node))
        });
        if !any_dead {
            return;
        }
        match Registry::try_lock(&self.directory, Access::Write) {
            Ok(Some(registry)) => {
                for control in &controls {
                    control.reclaim_dead(&registry);
                }
            }
            Ok(None) => self.probe_at.store(now.saturating_add(SECOND), Ordering::Release),
            // COVERAGE: the try fails only when the registry file cannot be opened or locked
            // (ENOLCK, no descriptor); the probe is then left for the next one.
            Err(_) => {}
        }
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// The steady time of a stamp, in nanoseconds.
    pub(crate) fn steady_nanos(&self) -> Result<u64, PortError> {
        u64::try_from((self.steady.0)().nanos()).map_err(|_| PortError::Backend(3))
    }

    pub(crate) const fn pace(&self) -> Pace {
        self.pace
    }

    /// Count a native wait that a `WaitSet` of this session is about to enter.
    pub(crate) fn count_native_wait(&self) {
        self.native_waits.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) const fn node_id(&self) -> u64 {
        self.node.id()
    }

    pub(crate) const fn bell_table(&self) -> &Arc<hypha_sys::bell::BellTable> {
        &self.bell_table
    }

    pub(crate) const fn waker(&self) -> &Waker {
        &self.waker
    }

    pub(crate) fn graph_epoch(&self) -> u64 {
        self.graph.epoch()
    }

    /// An endpoint came or went.
    pub(crate) fn notify_graph(&self) {
        self.graph.notify();
    }
}

/// A session on the domain's shared memory.
#[derive(Debug)]
pub struct Transport {
    session: Arc<Session>,
}

impl Transport {
    /// The publishers and the stream readers the session keeps for its housekeeping, a
    /// test's count.
    #[cfg(test)]
    pub(crate) fn watched(&self) -> (usize, usize) {
        self.session.watched()
    }

    /// Open a session under a generated node name.
    ///
    /// # Errors
    /// As [`Self::with_name`].
    pub fn new() -> Result<Self, PortError> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        Self::with_name(&format!("node_{}_{nanos}", std::process::id()))
    }

    /// Open a named session. A node reclaims, first, the ports of its own name's dead runs
    /// and of dead `_hyphacli_*` tools.
    ///
    /// # Errors
    /// [`PortError::InvalidDomain`] or [`PortError::InvalidState`] for a domain this process
    /// may not use, [`PortError::Backend`] when its files cannot be written (41: a dead run
    /// could not be reclaimed).
    pub fn with_name(name: &str) -> Result<Self, PortError> {
        Self::with_clock(name, Steady::new(hypha_time::steady_now), Pace::Host)
    }

    /// Open a named session that takes the steady time of its stamps from `steady`, and whose
    /// `WaitSet`s keep `pace`. A subscriber stamps its creation with `steady`, and a sample
    /// sent before that stamp is history of an unlatched stream.
    ///
    /// # Errors
    /// As [`Self::with_name`].
    pub fn with_clock(name: &str, steady: Steady, pace: Pace) -> Result<Self, PortError> {
        if name.is_empty()
            || name.len() > MAX_NODE_NAME_BYTES
            || name.bytes().any(|byte| matches!(byte, b'\0' | b'\r' | b'\n' | b'/'))
        {
            return Err(PortError::InvalidTopic);
        }
        let directory = crate::domain::directory()?;
        let registry = Registry::lock(directory, Access::Write)?;
        crate::discovery::reclaim_dead_nodes(&registry, name)?;
        let node = NodeFile::register(&registry, name)?;
        let bell_table = open_bell_table(directory)?;
        drop(registry);
        let graph = Graph::new(Arc::clone(&bell_table));
        let waker = Waker::new(Arc::clone(&bell_table));
        let session = Session {
            directory: directory.to_path_buf(),
            name: name.to_owned(),
            node,
            bell_table,
            waker,
            graph,
            steady,
            pace,
            native_waits: AtomicU64::new(0),
            publishers: Mutex::new(Vec::new()),
            readers: Mutex::new(Vec::new()),
            probe_at: AtomicU64::new(0),
        };
        // The first probe is due 5 s after the session starts: the endpoints it makes now
        // live, and a peer that died is reclaimed by the node that joins it.
        if let Ok(now) = session.steady_nanos() {
            session.probe_at.store(now.saturating_add(PROBE_INTERVAL_NANOS), Ordering::Release);
        }
        Ok(Self { session: Arc::new(session) })
    }

    /// How many native waits the `WaitSet`s of this session entered: a run under
    /// [`Pace::Manual`] enters none.
    #[must_use]
    pub fn native_waits(&self) -> u64 {
        self.session.native_waits.load(Ordering::Relaxed)
    }

    /// How many wake calls this session's senders made, for the tests that count them.
    #[cfg(test)]
    pub(crate) fn wake_calls(&self) -> u64 {
        self.session.waker().wake_calls()
    }

    /// The id of this session's node.
    #[must_use]
    pub fn node_id(&self) -> Option<u128> {
        Some(u128::from(self.session.node_id()))
    }

    /// A listener of the domain graph event, for a caller-owned `WaitSet` that calls
    /// [`Self::housekeep`] when an endpoint comes or goes.
    ///
    /// # Errors
    /// Never, in this transport; kept for the backends' common surface.
    pub fn graph_listener(&self) -> Result<Listener, PortError> {
        Ok(Listener::graph(Arc::clone(&self.session)))
    }

    /// Watch the graph event without a `WaitSet`.
    ///
    /// # Errors
    /// [`PortError::Backend`] when its bell cannot be created.
    pub fn graph_watch(&self) -> Result<GraphWatch, PortError> {
        let doorbell = {
            let registry = Registry::lock(self.session.directory(), Access::Write)?;
            Doorbell::bind(&registry, self.session.bell_table(), self.session.node_id())?
        };
        doorbell.set_graph_watching(true);
        let seen = std::sync::atomic::AtomicU64::new(self.session.graph_epoch());
        Ok(GraphWatch { session: Arc::clone(&self.session), doorbell, seen })
    }

    /// The epoch of the domain graph: it moves when an endpoint comes or goes.
    #[must_use]
    pub fn graph_epoch(&self) -> u64 {
        self.session.graph_epoch()
    }

    /// The housekeeping tick and the graph event of this session (shm-transport §6.5): the
    /// probe of its streams' nodes when due, then the housekeeping of each publisher (release,
    /// then the admissions that are due) and of each stream a subscriber reads (let go of the
    /// ports of publishers that left, once read out). The graph event of a session calls it,
    /// and the node's `WaitSet` each second, so an idle endpoint tends its ports too.
    pub fn housekeep(&self) {
        if let Ok(now) = self.session.steady_nanos() {
            self.session.probe(now);
        }
        each(&self.session.publishers, |shared| crate::publisher::housekeep(shared));
        each(&self.session.readers, |reader| reader.housekeep());
    }

    /// Lists the streams of the domain with their endpoint counts, without this session's
    /// own ports.
    ///
    /// # Errors
    /// [`PortError::Backend`] when the domain cannot be read.
    pub fn list_service_ports(&self) -> Result<Vec<crate::DiscoveredService>, PortError> {
        crate::discovery::list_service_ports(Some(self.session.node_id()))
    }

    /// Ask the topic's schema records and wait at most `timeout`.
    ///
    /// # Errors
    /// [`PortError`] when the records cannot be read.
    pub fn schema_lookup(
        &self,
        topic: &str,
        wanted: hypha_core::port::SchemaSelector,
        timeout: StdDuration,
    ) -> Result<Option<Vec<u8>>, PortError> {
        crate::schema::lookup_schema(topic, wanted, timeout)
    }

    /// The live publishers of one stream, or `None` when it does not exist.
    ///
    /// # Errors
    /// [`PortError`] when the stream cannot be read.
    pub fn live_publishers(
        &self,
        topic: &str,
        schema_hash: u64,
    ) -> Result<Option<usize>, PortError> {
        crate::discovery::live_publishers(topic, schema_hash)
    }

    /// Create a caller-owned `WaitSet`. This call starts no thread. The control service name
    /// of the other backend is not needed: a `WaitSet` has a bell of its own.
    ///
    /// # Errors
    /// [`PortError::Backend`] when its bell cannot be created.
    pub fn waitset(&self, _control_service: &str) -> Result<WaitSet, PortError> {
        WaitSet::new(Arc::clone(&self.session))
    }

    /// Create a publisher for `spec`.
    ///
    /// # Errors
    /// [`PortError::InvalidTopic`] when the name is empty or refused,
    /// [`PortError::ResourceLimit`] when the topic holds its publishers, and the other
    /// [`PortError`] values that refuse a stream.
    pub fn publish(&self, spec: &TopicSpec) -> Result<Publisher, PortError> {
        refuse_overlong(spec)?;
        if !spec.has_valid_public_name() {
            refuse_reserved(&spec.name);
            return Err(PortError::InvalidTopic);
        }
        if spec.loaned_samples == 0 || spec.loaned_samples > crate::qos::MAX_LOANED_SAMPLES {
            log::error!(target: "hypha/transport",
                "hypha_shm: topic '{}': {} loans are refused; a publisher holds 1 to {} loans",
                spec.name, spec.loaned_samples, crate::qos::MAX_LOANED_SAMPLES);
            return Err(PortError::ResourceLimit);
        }
        if !spec.definition.is_empty() && !spec.has_valid_schema_identity() {
            return Err(PortError::InvalidTopic);
        }
        let stream = Stream::of(spec)?;
        // Resolved before the stream exists, so a refused publisher creates none.
        let capacity = crate::qos::resolve_payload(spec)?;
        // Validate and build the schema record before creating any stream or port (#778).
        let schema_record = crate::schema::prepare_schema_record(spec)?;
        let (max_payload, initial_payload) = match capacity {
            PayloadCapacity::Bounded(limit) => (Some(limit), limit),
            PayloadCapacity::Growable => (
                None,
                match spec.initial_payload {
                    0 => GROWABLE_INITIAL_PAYLOAD,
                    bytes => bytes,
                },
            ),
        };
        let publisher = self.create_publisher(spec, &stream, max_payload, initial_payload)?;
        if let Some((hash, frame)) = schema_record {
            crate::schema::write_prepared_schema(self.session.node_id(), &spec.name, hash, &frame)?;
        }
        watch(&self.session.publishers, publisher.shared());
        self.session.notify_graph();
        Ok(publisher)
    }

    /// Open the stream of `spec`, then create its publisher: the registry is locked to open
    /// the stream and again to place the port, not while the segment is reserved. A stream
    /// removed in between is opened again. After [`UNLOCKED_ATTEMPTS`] such removals (nodes
    /// that leave the topic one after another) the lock is kept across the reservation
    /// once, so a publisher is never refused for the churn of others.
    fn create_publisher(
        &self,
        spec: &TopicSpec,
        stream: &Stream,
        max_payload: Option<usize>,
        initial_payload: usize,
    ) -> Result<Publisher, PortError> {
        for attempt in 0..=UNLOCKED_ATTEMPTS {
            // Declared before the lock, so on an early return it drops after it.
            let schema_release = crate::schema::SchemaRelease::new(stream);
            let registry = Registry::lock(self.session.directory(), Access::Write)?;
            let control = Control::open_or_create(&registry, stream, true, self.session.name())?;
            let held = (attempt == UNLOCKED_ATTEMPTS).then_some(registry);
            announce_pool(spec, &control, max_payload, initial_payload);
            let settings = PublisherSettings {
                session: Arc::clone(&self.session),
                control: Arc::new(control),
                topic: spec.name.clone(),
                latched: spec.latch,
                max_payload,
                initial_payload,
                max_loans: spec.loaned_samples,
            };
            if let Some(publisher) = Publisher::create(settings, schema_release, held)? {
                return Ok(publisher);
            }
        }
        // COVERAGE: the last try holds the registry write lock from the open of the stream
        // to the placing of the port, and a stream is removed only under that lock; only a
        // process that removes files without it makes this line run.
        Err(crate::registry::failed(
            "cannot create a publisher",
            "its stream was removed under the lock",
        ))
    }

    /// Create a subscriber for `spec`.
    ///
    /// A subscriber reads the stream of its own schema. A spec that reads every schema reads each
    /// stream of the topic that exists now. A name with `*` also joins the matching streams
    /// created later.
    ///
    /// # Errors
    /// [`PortError::InvalidTopic`] when the name is empty or refused,
    /// [`PortError::InvalidArgument`] for a queue deeper than [`crate::qos::MAX_QUEUE`],
    /// [`PortError::ResourceLimit`] when the topic holds its subscribers. The other
    /// [`PortError`] values refuse a stream.
    pub fn subscribe(&self, spec: &TopicSpec) -> Result<Subscriber, PortError> {
        if !spec.is_valid() {
            return Err(PortError::InvalidTopic);
        }
        refuse_overlong(spec)?;
        let is_pattern = spec.name.contains('*');
        if is_pattern || spec.schemas != SchemaScope::Own {
            let is_valid_name = if is_pattern {
                is_valid_topic_pattern(&spec.name)
            } else {
                spec.has_valid_public_name()
            };
            if !is_valid_name {
                return Err(PortError::InvalidTopic);
            }
            let subscriber = Subscriber::set(&self.session, spec)?;
            self.session.notify_graph();
            return Ok(subscriber);
        }
        if !spec.has_valid_public_name() {
            refuse_reserved(&spec.name);
            return Err(PortError::InvalidTopic);
        }
        if !spec.definition.is_empty() && !spec.has_valid_schema_identity() {
            return Err(PortError::InvalidTopic);
        }
        let schema_record = crate::schema::prepare_schema_record(spec)?;
        let stream = Stream::of(spec)?;
        let subscriber = Subscriber::single(&self.session, spec, stream)?;
        // A typed subscriber lets the domain resolve its schema even for a relayed publisher.
        if let Some((hash, frame)) = schema_record {
            crate::schema::write_prepared_schema(self.session.node_id(), &spec.name, hash, &frame)?;
        }
        self.session.notify_graph();
        Ok(subscriber)
    }
}

/// Keep `member` in `list` while it lives. The list stays as long as the live members in a
/// session that runs no tick.
fn watch<T>(list: &Mutex<Vec<Weak<T>>>, member: &Arc<T>) {
    let mut members = locked(list);
    members.retain(|weak| weak.strong_count() > 0);
    members.push(Arc::downgrade(member));
}

/// Run `tend` on each live member of `list`, one at a time with the list let go (a member's
/// housekeeping makes files and endpoints are made meanwhile), then drop the dead ones.
fn each<T>(list: &Mutex<Vec<Weak<T>>>, mut tend: impl FnMut(&Arc<T>)) {
    let mut at = 0_usize;
    loop {
        let member = locked(list).get(at).map(Weak::upgrade);
        let Some(member) = member else { break };
        if let Some(member) = member {
            tend(&member);
        }
        at = at.saturating_add(1);
    }
    locked(list).retain(|weak| weak.strong_count() > 0);
}

/// Refuses, and logs, a topic name of `spec` too long for its stream.
fn refuse_overlong(spec: &TopicSpec) -> Result<(), PortError> {
    match hypha_core::port::stream::overlong_reason(spec) {
        None => Ok(()),
        Some(reason) => {
            log::error!(target: "hypha/transport", "hypha_shm: {reason}");
            Err(PortError::InvalidTopic)
        }
    }
}

/// Log why a topic name under `/hypha/` is refused; other invalid names need no line.
fn refuse_reserved(topic: &str) {
    if hypha_core::port::is_reserved_topic_name(topic) {
        log::error!(target: "hypha/transport",
            "hypha: topic '{topic}': names under /hypha/ are reserved for the framework (its \
             services live there); choose another namespace");
    }
}

/// Log what a publisher of `spec` takes for the subscribers of `control` now, and warn of a
/// bounded one whose port `/dev/shm` cannot hold for them. Each subscriber's queue is
/// reserved when it is admitted.
fn announce_pool(
    spec: &TopicSpec,
    control: &Control,
    max_payload: Option<usize>,
    initial_payload: usize,
) {
    let mut depths: Vec<usize> =
        control.subscribers().map(|entry| entry.depth.clamp(1, control.max_depth())).collect();
    let subscribers = match depths.len() {
        0 => "one subscriber of the default queue (it has none yet)".to_owned(),
        1 => "1 subscriber".to_owned(),
        count => format!("{count} subscribers"),
    };
    // With no subscriber yet, what the first of the default queue costs.
    if depths.is_empty() {
        depths.push(crate::qos::DEFAULT_QUEUE);
    }
    let port =
        crate::qos::port_bytes(&depths, spec.loaned_samples, initial_payload, crate::chunk::page());
    if let Some(payload) = max_payload {
        let level =
            if port.shm >= NOTEWORTHY_POOL_BYTES { log::Level::Info } else { log::Level::Debug };
        log::log!(target: "hypha/transport", level,
            "hypha_shm: topic '{}' publisher port: {} slots of {} bytes, {} bytes of shared memory for \
             {subscribers}; each subscriber's queue is reserved when it is admitted; {} loans",
            spec.name, port.slots, port.slot_bytes, port.shm, spec.loaned_samples);
        crate::shm_capacity::check(&spec.name, port.slots, payload);
    } else {
        log::info!(target: "hypha/transport",
            "hypha_shm: topic '{}' has a growable payload: its slots start at {} bytes ({} bytes of \
             shared memory for {subscribers}); a larger loan adds a chunk of slots of the next \
             power of two. Name a payload bound to size the port",
            spec.name, port.slot_bytes, port.shm);
    }
}

/// A watch of the graph event, read on the caller's own thread.
#[derive(Debug)]
pub struct GraphWatch {
    session: Arc<Session>,
    doorbell: Doorbell,
    seen: std::sync::atomic::AtomicU64,
}

impl GraphWatch {
    /// Whether an endpoint came or went since the last call. One non-blocking read.
    ///
    /// # Errors
    /// Never, in this transport; kept for the backends' common surface.
    pub fn changed(&self) -> Result<bool, PortError> {
        let epoch = self.session.graph_epoch();
        Ok(self.seen.swap(epoch, std::sync::atomic::Ordering::AcqRel) != epoch)
    }

    /// Waits up to `timeout` for an endpoint to come or go. True when one came.
    ///
    /// # Errors
    /// [`PortError::Backend`] when the wait fails.
    pub fn wait(&self, timeout: StdDuration) -> Result<bool, PortError> {
        // The word first, then the epoch, so a change after the check ends the wait at once.
        let seen = self.doorbell.current();
        if self.changed()? {
            return Ok(true);
        }
        let deadline = Instant::now().checked_add(timeout);
        loop {
            let remaining = deadline.map(|end| end.saturating_duration_since(Instant::now()));
            if remaining == Some(StdDuration::ZERO) {
                return Ok(false);
            }
            self.doorbell.wait(seen, remaining)?;
            if self.changed()? {
                return Ok(true);
            }
            // A ring that was not a graph event (process stop, node shutdown) ends the wait.
            if self.doorbell.current() != seen {
                return Ok(false);
            }
        }
    }
}
