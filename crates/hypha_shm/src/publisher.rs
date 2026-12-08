//! The publisher endpoint and its loans (`docs/design/shm-transport.md` §6).
//!
//! A publisher owns one port, a segment of its own. A loan claims a free slot (SHM-P1); a
//! send hands it to every subscriber slot of the current generation and pushes it on their
//! rings (SHM-R1..R4), then wakes their `WaitSet`s (SHM-W1). Before delivering, the port
//! sets up the rings of new subscriber generations and reclaims the bits of gone ones
//! (SHM-P4). A growable publisher replaces its port with a larger one when a loan does not
//! fit, and retires the old one until it drains (§6.5).

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use hypha_core::port::{PortError, QosPolicy};
use hypha_sys::shm::{SlotMut, SlotPool};
use hypha_wire::frame::{FLAG_LATCHED, FrameMetadata, MAX_PAYLOAD_LEN, TopicCode, seal};

use crate::control::Control;
use crate::layout::{
    FRAME_HEADER_BYTES, PortState, SegmentShape, encode_header, slot_size, subscriber_entry,
};
use crate::locked;
use crate::registry::{Access, Registry, failed};
use crate::segment::{Prepared, Segment, segment_path};
use crate::transport::Session;

/// What a port knows of the subscriber table.
#[derive(Debug)]
struct PortSync {
    /// The subscriber epoch the rings were set up for; `u64::MAX` before the first scan.
    epoch: u64,
    /// The depth of each subscriber slot's queue; 0 for a free slot.
    depths: Vec<usize>,
    /// Which payload slots this publisher has reserved (§6.1): a slot is reserved the first
    /// time it is claimed, and the lowest free slot is claimed first, so a pool costs the
    /// slots it held at once, not all it has.
    reserved: Vec<bool>,
    /// The slot kept for late subscribers, of a latched publisher.
    latched: Option<usize>,
}

/// One port: a segment and its writable slots.
#[derive(Debug)]
pub(crate) struct Port {
    id: u64,
    /// The port's entry in the publisher table.
    entry: usize,
    segment: Segment,
    pool: Arc<SlotPool>,
    sync: Mutex<PortSync>,
}

impl Port {
    /// Prepare a segment for a port of `payload` bytes a slot: size and reserve it under a
    /// temporary name, with no registry lock held. `None` when the stream is gone.
    fn prepare(shared: &PortContext<'_>, payload: usize) -> Result<Option<Prepared>, PortError> {
        let control = shared.control;
        let shape = SegmentShape {
            slots: hypha_core::port::qos::pool_samples(
                shared.policy,
                control.subscriber_slots(),
                shared.max_loans,
            ),
            slot_size: slot_size(payload),
            subscribers: control.subscriber_slots(),
            ring_capacity: control.max_depth(),
            page: usize::try_from(hypha_sys::shm::page_size()).unwrap_or(4096),
        };
        Segment::prepare(control.directory(), shape, payload, shared.preallocate_all)
    }

    /// Take an id for the `prepared` segment, move it into the stream and add its table
    /// entry, under `registry`: the only steps of a port's creation that need the lock.
    /// `None` when the stream is gone.
    fn place(
        prepared: Prepared,
        registry: &Registry,
        shared: &PortContext<'_>,
        replacing: bool,
    ) -> Result<Option<Self>, PortError> {
        let control = shared.control;
        let id = registry.next_id()?;
        let Some((segment, pool)) = prepared.place(control.directory(), id)? else {
            return Ok(None);
        };
        let entry = match control.add_publisher(registry, shared.session.node_id(), id, replacing) {
            Ok(entry) => entry,
            // `add_publisher` refuses only with `ResourceLimit`: the table is full.
            Err(cause) => {
                let _ = std::fs::remove_file(segment_path(control.directory(), id));
                log::error!(target: "hypha/transport",
                    "hypha_shm: topic '{}' holds the {} publishers its policy {} admits; this publisher \
                     is refused", shared.topic, shared.policy.max_publishers, shared.policy);
                return Err(cause);
            }
        };
        let sync = PortSync {
            epoch: u64::MAX,
            depths: vec![0; control.subscriber_slots()],
            reserved: vec![shared.preallocate_all; segment.shape().slots],
            latched: None,
        };
        Ok(Some(Self { id, entry, segment, pool: Arc::new(pool), sync: Mutex::new(sync) }))
    }

    /// The largest payload a slot holds.
    fn max_payload(&self) -> usize {
        self.segment.max_payload()
    }

    /// Set up the rings of new subscriber generations and reclaim gone ones (SHM-P4); a
    /// latched slot goes first to each new ring (§6.4).
    fn sync_subscribers(&self, shared: &Shared, sync: &mut PortSync) {
        let epoch = shared.control.subscriber_epoch();
        if epoch == sync.epoch {
            return;
        }
        sync.epoch = epoch;
        let Some(masks) = self.segment.masks() else { return };
        for (index, depth) in sync.depths.iter_mut().enumerate() {
            let Some(ring) = self.segment.ring(index) else { continue };
            if let Some(entry) = shared.control.subscriber(index) {
                {
                    *depth = entry.depth.clamp(1, shared.control.max_depth());
                    if ring.generation() == entry.generation {
                        continue;
                    }
                    masks.reclaim(index);
                    ring.reset(entry.generation);
                    if let Some(latched) = sync.latched
                        && masks.set(latched, index)
                    {
                        let slot = u64::try_from(latched).unwrap_or(u64::MAX);
                        // COVERAGE: the ring was just reset, so this push evicts nothing and
                        // its eviction never runs; it stays so a ring a faulty peer refilled
                        // meanwhile still frees what it evicts.
                        let intact = ring.push(u64::try_from(*depth).unwrap_or(1), slot, |old| {
                            masks.clear(usize::try_from(old).unwrap_or(usize::MAX), index);
                        });
                        shared.report_queue(intact, index);
                        shared.wake(index);
                    }
                }
            } else {
                *depth = 0;
                if ring.generation() != 0 {
                    masks.reclaim(index);
                    ring.reset(0);
                }
            }
        }
    }

    /// Claim the lowest free slot for a loan, reserving its pages the first time.
    ///
    /// # Errors
    /// [`PortError::ResourceLimit`] when `/dev/shm` has no room for a slot not used before.
    fn claim(&self, shared: &Shared) -> Result<Option<SlotMut>, PortError> {
        let Some(masks) = self.segment.masks() else { return Ok(None) };
        let mut sync = locked(&self.sync);
        self.sync_subscribers(shared, &mut sync);
        for slot in 0..masks.slots() {
            if !masks.claim(slot) {
                continue;
            }
            if !sync.reserved.get(slot).copied().unwrap_or(false) {
                if let Err(cause) = self.segment.reserve_slot(slot) {
                    masks.unloan(slot);
                    log::error!(target: "hypha/transport",
                        "hypha_shm: topic '{}': cannot reserve slot {slot} of {} bytes in /dev/shm: {cause}; \
                         free /dev/shm or enlarge it (container: shm_size or the tmpfs volume)",
                        shared.topic, self.segment.shape().slot_size);
                    return Err(PortError::ResourceLimit);
                }
                if let Some(reserved) = sync.reserved.get_mut(slot) {
                    *reserved = true;
                }
            }
            // COVERAGE: the slot was claimed from a zero mask, so no view of it is alive: a
            // loan drops its view before it releases its bit. Only a second thread racing
            // that drop could find the view taken; the slot is then handed back unclaimed.
            let Some(view) = self.pool.slot_mut(slot) else {
                masks.unloan(slot);
                continue;
            };
            return Ok(Some(view));
        }
        Ok(None)
    }

    /// Hand the loaned `slot` to every current subscriber and wake them.
    fn deliver(&self, shared: &Shared, slot: usize) {
        let Some(masks) = self.segment.masks() else { return };
        let mut sync = locked(&self.sync);
        self.sync_subscribers(shared, &mut sync);
        let holders =
            sync.depths.iter().enumerate().filter(|(_, depth)| **depth > 0).map(|(index, _)| index);
        masks.hand_over(slot, holders, shared.latched);
        if shared.latched {
            if let Some(previous) = sync.latched.replace(slot) {
                masks.unlatch(previous);
            }
            if let Some(latch) = self.segment.latch() {
                latch.store(u64::try_from(slot).unwrap_or(0).saturating_add(1), Ordering::Release);
            }
        }
        let entry = u64::try_from(slot).unwrap_or(u64::MAX);
        for (index, depth) in sync.depths.iter().enumerate().filter(|(_, depth)| **depth > 0) {
            let Some(ring) = self.segment.ring(index) else { continue };
            let intact = ring.push(u64::try_from(*depth).unwrap_or(1), entry, |old| {
                masks.clear(usize::try_from(old).unwrap_or(usize::MAX), index);
            });
            shared.report_queue(intact, index);
            shared.wake(index);
        }
    }

    /// Drop any latch bit held on this port when it is retired, so its slot can free
    /// once all subscribers have drained it.
    fn clear_latch(&self) {
        let mut sync = locked(&self.sync);
        if let Some(slot) = sync.latched.take() {
            if let Some(masks) = self.segment.masks() {
                masks.unlatch(slot);
            }
            if let Some(latch) = self.segment.latch() {
                latch.store(0, Ordering::Release);
            }
        }
    }

    /// True when no slot is held: every ring is drained and every sample dropped.
    fn is_drained(&self, shared: &Shared) -> bool {
        let mut sync = locked(&self.sync);
        self.sync_subscribers(shared, &mut sync);
        self.segment.masks().is_some_and(|masks| masks.free_slots() == masks.slots())
    }
}

/// What a publisher and its loans share.
#[derive(Debug)]
pub(crate) struct Shared {
    pub(crate) session: Arc<Session>,
    pub(crate) control: Arc<Control>,
    pub(crate) topic: String,
    pub(crate) topic_code: TopicCode,
    pub(crate) policy: QosPolicy,
    pub(crate) latched: bool,
    /// `None` for a growable publisher.
    pub(crate) max_payload: Option<usize>,
    pub(crate) max_loans: usize,
    pub(crate) preallocate_all: bool,
    loans: AtomicUsize,
    ports: Mutex<Ports>,
    /// Held while the pool grows, so one growth runs at a time and the loans of other threads
    /// go on with the current port.
    growth: Mutex<()>,
    pool_refusals: Mutex<hypha_core::port::RefusalEpisode>,
    pool_refusing: AtomicBool,
    /// After the ports, so the record goes when no port is left.
    _schema_release: crate::schema::SchemaRelease,
}

#[derive(Debug)]
struct Ports {
    current: Arc<Port>,
    /// Ports replaced by a larger one, read until they drain (§6.5).
    retired: Vec<Arc<Port>>,
}

impl Shared {
    /// Report a queue that a push found corrupt and emptied (SHM-R5).
    fn report_queue(&self, intact: bool, index: usize) {
        if !intact {
            log::warn!(target: "hypha/transport",
                "hypha_shm: topic '{}': the queue of subscriber slot {index} held words no send or \
                 receive leaves, so another process of the domain wrote into it; it was emptied and \
                 its samples are lost", self.topic);
        }
    }

    /// Wake subscriber slot `index`'s `WaitSet`, if one watches it.
    fn wake(&self, index: usize) {
        let Some(words) = self.control.subscriber_words(index) else { return };
        if let (Some(waker), Some(pending)) =
            (words.get(subscriber_entry::WAKER), words.get(subscriber_entry::PENDING))
        {
            self.session.waker().wake_entry(waker, pending);
        }
    }
}

/// Sends samples on one topic.
#[derive(Debug)]
pub struct Publisher {
    shared: Arc<Shared>,
}

/// The settings of a new publisher, resolved by the transport.
pub(crate) struct PublisherSettings {
    pub(crate) session: Arc<Session>,
    pub(crate) control: Arc<Control>,
    pub(crate) topic: String,
    pub(crate) latched: bool,
    pub(crate) max_payload: Option<usize>,
    pub(crate) initial_payload: usize,
    pub(crate) max_loans: usize,
    pub(crate) preallocate_all: bool,
}

impl Publisher {
    /// Create the publisher and its first port: the segment is prepared with no lock, then
    /// the registry is locked for the port's id, entry and name alone, and unlocked before
    /// `schema_release` can drop (it takes the lock). `None` when the stream was removed
    /// meanwhile; the caller opens it again.
    pub(crate) fn create(
        settings: PublisherSettings,
        schema_release: crate::schema::SchemaRelease,
    ) -> Result<Option<Self>, PortError> {
        let policy = settings.control.policy().clone();
        let context = PortContext {
            session: &settings.session,
            control: &settings.control,
            topic: &settings.topic,
            policy: &policy,
            max_loans: settings.max_loans,
            preallocate_all: settings.preallocate_all,
        };
        let Some(prepared) = Port::prepare(&context, settings.initial_payload)? else {
            return Ok(None);
        };
        let registry = Registry::lock(settings.session.directory(), Access::Write)?;
        let created = Port::place(prepared, &registry, &context, false);
        drop(registry);
        let Some(current) = created? else { return Ok(None) };
        let current = Arc::new(current);
        let shared = Shared {
            topic_code: TopicCode::of(&settings.topic),
            session: settings.session,
            control: settings.control,
            topic: settings.topic,
            policy,
            latched: settings.latched,
            max_payload: settings.max_payload,
            max_loans: settings.max_loans,
            preallocate_all: settings.preallocate_all,
            loans: AtomicUsize::new(0),
            ports: Mutex::new(Ports { current, retired: Vec::new() }),
            growth: Mutex::new(()),
            pool_refusals: Mutex::new(hypha_core::port::RefusalEpisode::default()),
            pool_refusing: AtomicBool::new(false),
            _schema_release: schema_release,
        };
        Ok(Some(Self { shared: Arc::new(shared) }))
    }

    /// The largest message this publisher sends, or `None` for a growable publisher.
    #[must_use]
    pub fn max_payload(&self) -> Option<usize> {
        self.shared.max_payload
    }

    /// Borrow a buffer of `size` bytes to write a message into. The buffer holds zeros.
    ///
    /// # Errors
    /// [`PortError::TooLarge`] when `size` exceeds the payload capacity or what a frame's
    /// `payload_len` can say ([`MAX_PAYLOAD_LEN`]), [`PortError::PoolExhausted`] when no
    /// buffer is free, [`PortError::LoanLimit`] when this publisher's callers hold all its
    /// loans. A publisher never waits for a slow subscriber.
    pub fn loan(&self, size: usize) -> Result<Loan, PortError> {
        let mut loan = self.loan_unwritten(size)?;
        loan.as_mut_bytes().fill(0);
        Ok(loan)
    }

    /// [`Self::loan`] without the zero fill: the bytes are those the slot held before, so
    /// the caller must write every byte it sends.
    ///
    /// # Errors
    /// As [`Self::loan`].
    pub fn loan_unwritten(&self, size: usize) -> Result<Loan, PortError> {
        let shared = &self.shared;
        let limit = shared.max_payload.map_or(MAX_PAYLOAD_LEN, |limit| limit.min(MAX_PAYLOAD_LEN));
        if size > limit {
            return Err(PortError::TooLarge { requested: size, limit });
        }
        if shared.loans.fetch_add(1, Ordering::AcqRel) >= shared.max_loans {
            shared.loans.fetch_sub(1, Ordering::AcqRel);
            return Err(PortError::LoanLimit);
        }
        let port = match self.port_for(size) {
            Ok(port) => port,
            Err(cause) => {
                shared.loans.fetch_sub(1, Ordering::AcqRel);
                return Err(cause);
            }
        };
        let claimed = match port.claim(shared) {
            Ok(claimed) => claimed,
            Err(cause) => {
                shared.loans.fetch_sub(1, Ordering::AcqRel);
                return Err(cause);
            }
        };
        self.observe_refusal(claimed.is_none());
        let Some(slot) = claimed else {
            shared.loans.fetch_sub(1, Ordering::AcqRel);
            return Err(PortError::PoolExhausted);
        };
        Ok(Loan { shared: Arc::clone(shared), port, slot: Some(slot), used: size })
    }

    /// The port a loan of `size` bytes is taken from: the current one, or for a growable
    /// publisher whose slots are too small, a new larger one (§6.5). Retired ports that
    /// drained are removed on the way. The registry lock is taken only for those two
    /// changes, never with the `ports` mutex held.
    fn port_for(&self, size: usize) -> Result<Arc<Port>, PortError> {
        let shared = &self.shared;
        let (current, drained) = {
            let mut ports = locked(&shared.ports);
            let mut drained = Vec::new();
            if !ports.retired.is_empty() {
                let (done, rest): (Vec<_>, Vec<_>) =
                    ports.retired.drain(..).partition(|port| port.is_drained(shared));
                ports.retired = rest;
                drained = done;
            }
            (Arc::clone(&ports.current), drained)
        };
        if !drained.is_empty() {
            remove_ports(shared, &drained);
        }
        if size <= current.max_payload() {
            return Ok(current);
        }
        self.grow(size)
    }

    /// Replace the current port with one whose slots hold `size` bytes. The segment is
    /// reserved with no lock; the registry lock covers its id, entry and name. Loans of
    /// other threads go on with the old port meanwhile.
    fn grow(&self, size: usize) -> Result<Arc<Port>, PortError> {
        let shared = &self.shared;
        let _growing = locked(&shared.growth);
        let current = Arc::clone(&locked(&shared.ports).current);
        if size <= current.max_payload() {
            // Another thread grew the pool while this one waited.
            return Ok(current);
        }
        let payload = size.checked_next_power_of_two().unwrap_or(size);
        let context = PortContext {
            session: &shared.session,
            control: &shared.control,
            topic: &shared.topic,
            policy: &shared.policy,
            max_loans: shared.max_loans,
            preallocate_all: shared.preallocate_all,
        };
        let gone = || failed("cannot grow a publisher", "its stream was removed");
        let prepared = Port::prepare(&context, payload)?.ok_or_else(gone)?;
        let registry = Registry::lock(shared.session.directory(), Access::Write)?;
        let placed = Port::place(prepared, &registry, &context, true);
        let grown = match placed {
            Ok(Some(port)) => Arc::new(port),
            Ok(None) => return Err(gone()),
            Err(cause) => return Err(cause),
        };
        shared.control.set_publisher_state(&registry, current.entry, PortState::Retired);
        drop(registry);
        log::info!(target: "hypha/transport",
            "hypha_shm: topic '{}' grew its slots to {payload} bytes for a loan of {size}", shared.topic);
        let mut ports = locked(&shared.ports);
        let old = std::mem::replace(&mut ports.current, Arc::clone(&grown));
        // Clear the retired port's latch bit so it can drain and be removed once all
        // subscribers release its slots; the next send latches on the new port.
        old.clear_latch();
        ports.retired.push(old);
        Ok(grown)
    }

    fn observe_refusal(&self, refused: bool) {
        let shared = &self.shared;
        let tracked = refused || shared.pool_refusing.load(Ordering::Relaxed);
        let persists = tracked && {
            shared.pool_refusing.store(refused, Ordering::Relaxed);
            locked(&shared.pool_refusals).observe(refused, std::time::Instant::now)
        };
        if persists {
            log::warn!(target: "hypha/transport",
                "hypha: topic '{}' refuses loans although this publisher is below its loan limit; its pool \
                 may be exhausted by slow subscribers or corrupted. If it persists, restart the node.",
                shared.topic);
        }
    }

    /// The number of subscriber ports on this topic on this machine.
    #[must_use]
    pub fn subscriber_count(&self) -> Option<usize> {
        Some(self.shared.control.subscribers().count())
    }

    /// The smallest queue among the subscribers of this topic, or `None` when it has none.
    #[must_use]
    pub fn min_subscriber_buffer(&self) -> Option<usize> {
        self.shared.control.subscribers().map(|entry| entry.depth).min()
    }

    /// The topic this publisher sends on.
    #[must_use]
    pub fn topic(&self) -> &str {
        &self.shared.topic
    }

    /// Hand a latched sample to the subscribers that joined since the last call.
    pub(crate) fn replay(shared: &Shared) {
        let current = Arc::clone(&locked(&shared.ports).current);
        let mut sync = locked(&current.sync);
        current.sync_subscribers(shared, &mut sync);
    }

    /// The state latched replay needs.
    pub(crate) fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }
}

#[cfg(test)]
impl Publisher {
    /// The free slots and all slots of the current port, once the port has caught up with
    /// the subscriber table (SHM-P4).
    pub(crate) fn pool(&self) -> (usize, usize) {
        let port = Arc::clone(&locked(&self.shared.ports).current);
        let mut sync = locked(&port.sync);
        port.sync_subscribers(&self.shared, &mut sync);
        port.segment.masks().map_or((0, 0), |masks| (masks.free_slots(), masks.slots()))
    }

    /// The id of the current port.
    pub(crate) fn port_id(&self) -> u64 {
        locked(&self.shared.ports).current.id
    }

    /// Read the segment of the current port.
    pub(crate) fn with_segment<R>(&self, read: impl FnOnce(&Segment) -> R) -> R {
        let port = Arc::clone(&locked(&self.shared.ports).current);
        read(&port.segment)
    }
}

/// What [`Port::create`] reads of its publisher.
struct PortContext<'a> {
    session: &'a Arc<Session>,
    control: &'a Arc<Control>,
    topic: &'a str,
    policy: &'a QosPolicy,
    max_loans: usize,
    preallocate_all: bool,
}

/// Remove `ports` from the table and their segments from the stream, under the registry.
fn remove_ports(shared: &Shared, ports: &[Arc<Port>]) {
    let Ok(registry) = Registry::lock(shared.session.directory(), Access::Write) else {
        log::warn!(target: "hypha/transport",
            "hypha_shm: the ports of topic '{}' stay until `hypha clean`: the registry is locked", shared.topic);
        return;
    };
    for port in ports {
        shared.control.set_publisher_state(&registry, port.entry, PortState::Free);
        let _ = std::fs::remove_file(segment_path(shared.control.directory(), port.id));
    }
    if !shared.control.has_ports() {
        let _ = std::fs::remove_dir_all(shared.control.directory());
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        let ports = {
            let ports = locked(&self.ports);
            let mut all = ports.retired.clone();
            all.push(Arc::clone(&ports.current));
            all
        };
        remove_ports(self, &ports);
        self.session.notify_graph();
    }
}

/// A slot lent to write a message into. The bytes are the message payload alone; its frame
/// header is written when the loan is sent.
#[derive(Debug)]
pub struct Loan {
    shared: Arc<Shared>,
    port: Arc<Port>,
    /// `None` once sent.
    slot: Option<SlotMut>,
    /// The bytes of the message: the loaned size, or less after [`Self::shrink`].
    used: usize,
}

impl Loan {
    fn range(&self) -> core::ops::Range<usize> {
        FRAME_HEADER_BYTES..FRAME_HEADER_BYTES.saturating_add(self.used)
    }

    /// The bytes of the message currently in the buffer.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        let range = self.range();
        self.slot.as_ref().and_then(|slot| slot.as_bytes().get(range)).unwrap_or_default()
    }

    /// The bytes to write the message into.
    pub fn as_mut_bytes(&mut self) -> &mut [u8] {
        let range = self.range();
        self.slot.as_mut().and_then(|slot| slot.as_mut_bytes().get_mut(range)).unwrap_or_default()
    }

    /// How many bytes the message holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.used
    }

    /// True when the buffer holds nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.used == 0
    }

    /// Shorten the message to its first `len` bytes before the send.
    ///
    /// # Errors
    /// [`PortError::TooLarge`] when `len` is longer than the message, which is unchanged.
    pub fn shrink(&mut self, len: usize) -> Result<(), PortError> {
        if len > self.used {
            return Err(PortError::TooLarge { requested: len, limit: self.used });
        }
        self.used = len;
        Ok(())
    }

    /// Seal the payload with `metadata` and `flags`, then send it, consuming the loan.
    /// Dropping the loan without sending returns the slot to the publisher.
    ///
    /// # Errors
    /// [`PortError::Disconnected`] for a loan already sent.
    pub fn send_frame(mut self, metadata: FrameMetadata, flags: u32) -> Result<(), PortError> {
        let flags = if self.shared.latched { flags | FLAG_LATCHED } else { flags };
        let header = seal(self.shared.topic_code, metadata, flags, self.as_bytes());
        let mut slot = self.slot.take().ok_or(PortError::Disconnected)?;
        encode_header(&header, slot.as_mut_bytes());
        let index = slot.index();
        // The view goes first, so a loan of another thread can take the slot once it is free.
        drop(slot);
        self.port.deliver(&self.shared, index);
        Ok(())
    }
}

impl Drop for Loan {
    fn drop(&mut self) {
        if let Some(slot) = self.slot.take() {
            let index = slot.index();
            drop(slot);
            if let Some(masks) = self.port.segment.masks() {
                masks.unloan(index);
            }
        }
        self.shared.loans.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(test)]
#[expect(clippy::expect_used, reason = "a failed setup is a test failure")]
mod tests {
    use std::time::{Duration, Instant};

    use hypha_core::port::{PortError, TopicSpec};
    use hypha_testkit::unique_name;

    use super::{Port, PortState, remove_ports};
    use crate::locked;
    use crate::registry::{Access, Registry, count};
    use crate::segment::segment_path;
    use crate::test_log::{install, logged};
    use crate::transport::Transport;

    /// A publisher sizes and reserves its segment before it takes the registry lock, which it
    /// holds for the id, the table entry and the rename alone (#680).
    #[test]
    fn a_publisher_reserves_its_segment_without_the_registry_lock() {
        let transport = Transport::with_name(&unique_name("reserve")).expect("transport");
        let topic = format!("/{}", unique_name("reserve"));
        let spec = TopicSpec::new(&topic).with_type("hypha_test/Data");
        let _ = count::take_reserved_under_lock();
        let publisher = transport.publish(&spec).expect("publisher");
        assert!(!count::take_reserved_under_lock(), "the segment was reserved under the lock");
        assert!(publisher.loan(1).is_ok());
    }

    /// A port is prepared, its pool reserved, while another holder has the registry: only the
    /// placing waits for the lock, and only then does the table gain the entry.
    #[test]
    fn a_port_is_prepared_while_the_registry_is_held_and_placed_after() {
        let transport = Transport::with_name(&unique_name("prepare")).expect("transport");
        let topic = format!("/{}", unique_name("prepare"));
        let spec = TopicSpec::new(&topic)
            .with_type("hypha_test/Data")
            .with_payload_capacity(hypha_core::port::PayloadCapacity::Growable);
        let publisher = transport.publish(&spec).expect("publisher");
        let shared = publisher.shared();
        let context = super::PortContext {
            session: &shared.session,
            control: &shared.control,
            topic: &shared.topic,
            policy: &shared.policy,
            max_loans: shared.max_loans,
            preallocate_all: true,
        };
        let held = Registry::lock(shared.session.directory(), Access::Write).expect("lock");
        // A second lock of this process would wait 2 s and fail: the preparing takes none.
        let prepared = Port::prepare(&context, 1 << 20).expect("prepare").expect("a stream");
        let entries = shared.control.publishers().count();
        let port = Port::place(prepared, &held, &context, true).expect("place").expect("placed");
        assert_eq!(shared.control.publishers().count(), entries + 1, "placing adds the entry");
        assert!(segment_path(shared.control.directory(), port.id).exists());
        assert_eq!(port.segment.shape().slots, port.segment.masks().expect("masks").slots());
        shared.control.set_publisher_state(&held, port.entry, PortState::Free);
        drop(held);
        remove_ports(shared, &[std::sync::Arc::new(port)]);
    }

    /// A loan takes no registry lock. The loan that grows the pool takes it once, to place
    /// the new port, and reserves nothing under it; the first loan after it removes the
    /// drained old port under it; every later loan takes none.
    #[test]
    fn loans_take_no_registry_lock_and_growth_takes_it_only_to_place_the_port() {
        let transport = Transport::with_name(&unique_name("grow_lock")).expect("transport");
        let topic = format!("/{}", unique_name("grow_lock"));
        let spec = TopicSpec::new(&topic)
            .with_type("hypha_test/Data")
            .with_payload_capacity(hypha_core::port::PayloadCapacity::Growable)
            .with_initial_payload(64);
        let publisher = transport.publish(&spec).expect("publisher");
        let first = publisher.port_id();
        let _ = count::take_reserved_under_lock();

        let before = count::writes();
        for _ in 0..8 {
            drop(publisher.loan(64).expect("a loan that fits"));
        }
        assert_eq!(count::writes(), before, "a loan that fits takes no registry lock");

        drop(publisher.loan(1000).expect("a loan that grows the pool"));
        assert_ne!(publisher.port_id(), first, "the pool grew");
        assert_eq!(count::writes(), before + 1, "growth takes the lock once, to place the port");
        assert!(!count::take_reserved_under_lock(), "the new segment was reserved under the lock");

        drop(publisher.loan(1000).expect("a loan that removes the drained port"));
        assert_eq!(count::writes(), before + 2, "the drained old port is removed under the lock");
        for _ in 0..8 {
            drop(publisher.loan(1000).expect("a loan after the growth"));
        }
        assert_eq!(count::writes(), before + 2, "a loan takes no registry lock");
    }

    /// A pool that has no free slot refuses a loan below the publisher's loan limit, without
    /// keeping the loan it counted; a run of such refusals that lasts is reported once.
    #[test]
    fn an_exhausted_pool_refuses_loans_and_a_lasting_refusal_is_reported() {
        install();
        let transport = Transport::with_name(&unique_name("pool_out")).expect("transport");
        let topic = format!("/{}", unique_name("pool_out"));
        let publisher = transport
            .publish(&TopicSpec::new(&topic).with_type("hypha_test/Data"))
            .expect("publisher");
        let shared = publisher.shared();
        let port = std::sync::Arc::clone(&locked(&shared.ports).current);
        let masks = port.segment.masks().expect("masks");
        let held: Vec<usize> = (0..masks.slots()).filter(|slot| masks.claim(*slot)).collect();
        assert_eq!(held.len(), masks.slots(), "every slot is claimed");

        // A refusal that began two seconds ago: the next one shows the run has lasted.
        let began = Instant::now().checked_sub(Duration::from_secs(2)).expect("an instant");
        assert!(!locked(&shared.pool_refusals).observe(true, || began));
        assert_eq!(publisher.loan(1).err(), Some(PortError::PoolExhausted));
        assert_eq!(publisher.loan(1).err(), Some(PortError::PoolExhausted), "no loan is kept");
        let line = format!("topic '{topic}' refuses loans although this publisher is below");
        assert!(logged(log::Level::Warn, &line), "no line holds '{line}'");

        for slot in held {
            masks.unloan(slot);
        }
        assert!(publisher.loan(1).is_ok(), "a free slot ends the refusals");
        assert!(!shared.pool_refusing.load(std::sync::atomic::Ordering::Relaxed));
    }
}
