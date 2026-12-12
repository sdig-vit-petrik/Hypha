//! The publisher endpoint and its loans (`docs/architecture/shm-transport.md` §6).
//!
//! A publisher owns one port, a segment of its own. A loan claims a free slot (SHM-P1); a
//! send hands it to every subscriber slot of the current generation and pushes it on their
//! rings (SHM-R1..R4), then wakes their `WaitSet`s (SHM-W1). Before delivering, the port
//! sets up the rings of new subscriber generations and reclaims the bits of gone ones
//! (SHM-P4). A port holds the slots and the subscriber regions its subscribers need now,
//! not the stream's worst case. A publisher replaces its port with a larger one when a loan
//! does not fit, its subscribers need more slots, or a subscriber takes a slot past its
//! regions, and retires the old one until it drains (§6.5).

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use hypha_core::port::PortError;
use hypha_core::port::qos::{MAX_PUBLISHERS, pool_samples_for, worst_case_pool_samples};
use hypha_sys::shm::{SlotMut, SlotPool};
use hypha_wire::frame::{MAX_PAYLOAD_LEN, TopicCode};

mod loan;
pub use loan::Loan;

use crate::control::Control;
use crate::layout::{PortState, SegmentShape, slot_size, subscriber_entry};
use crate::locked;
use crate::registry::{Access, Registry, failed};
use crate::segment::{Prepared, Segment, segment_path};
use crate::transport::Session;

/// What a port knows of the subscriber table.
#[derive(Debug)]
struct PortSync {
    /// The subscriber epoch the rings were set up for; `u64::MAX` before the first scan.
    epoch: u64,
    /// The depth of each subscriber slot's queue; 0 for a free slot. A slot past the port's
    /// regions has its depth here too, and gets no frame from this port.
    depths: Vec<usize>,
    /// Which payload slots this publisher has reserved (§6.1): a slot is reserved the first
    /// time it is claimed, and the lowest free slot is claimed first, so a pool costs the
    /// slots it held at once, not all it has.
    reserved: Vec<bool>,
    /// The slot kept for late subscribers, of a latched publisher.
    latched: Option<usize>,
    /// True once a larger port replaced this one (§6.5).
    retired: bool,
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
    /// Prepare a segment for a port of `slots` slots of `payload` bytes and `regions`
    /// subscriber regions: size and reserve it under a temporary name, with no registry lock
    /// held. `None` when the stream is gone.
    fn prepare(
        shared: &PortContext<'_>,
        payload: usize,
        (slots, regions): (usize, usize),
    ) -> Result<Option<Prepared>, PortError> {
        let control = shared.control;
        let shape = SegmentShape {
            slots,
            slot_size: slot_size(payload),
            subscribers: regions.clamp(1, control.subscriber_slots()),
            ring_capacity: control.max_depth(),
            page: usize::try_from(hypha_sys::shm::page_size()).unwrap_or(4096),
        };
        Segment::prepare(control.directory(), shape, payload)
    }

    /// Take an id for the `prepared` segment, move it into the stream and add its table
    /// entry, under `registry`: the only steps of a port's creation that need the lock.
    /// `None` when the stream is gone or was made again. `replacing_publisher` is `None` for
    /// a new publisher (its first port id becomes its stable logical publisher id) and
    /// `Some(publisher_id)` when replacing a smaller port on growth (#761).
    fn place(
        prepared: Prepared,
        registry: &Registry,
        shared: &PortContext<'_>,
        replacing_publisher: Option<u64>,
    ) -> Result<Option<Self>, PortError> {
        let control = shared.control;
        // The stream may have been removed and made again since it was opened (#743): its
        // table is then another file, and an entry added here would be listed by nobody.
        if !control.is_current() {
            return Ok(None);
        }
        let id = registry.next_id()?;
        let Some((segment, pool)) = prepared.place(control.directory(), id)? else {
            return Ok(None);
        };
        let publisher_id = replacing_publisher.unwrap_or(id);
        let replacing = replacing_publisher.is_some();
        let entry = match control.add_publisher(
            registry,
            shared.session.node_id(),
            id,
            publisher_id,
            replacing,
        ) {
            Ok(entry) => entry,
            // `add_publisher` refuses only with `ResourceLimit`: the table is full.
            Err(cause) => {
                crate::registry::step();
                let _ = std::fs::remove_file(segment_path(control.directory(), id));
                if replacing {
                    log::error!(target: "hypha/transport",
                        "hypha_shm: topic '{}' has no free retired-port table entry to grow; slow \
                         subscribers have not drained earlier ports", shared.topic);
                } else {
                    log::error!(target: "hypha/transport",
                        "hypha_shm: topic '{}' holds the {MAX_PUBLISHERS} publishers a topic admits; this \
                         publisher is refused", shared.topic);
                }
                return Err(cause);
            }
        };
        let sync = PortSync {
            epoch: u64::MAX,
            depths: vec![0; control.subscriber_slots()],
            reserved: vec![false; segment.shape().slots],
            latched: None,
            retired: false,
        };
        Ok(Some(Self { id, entry, segment, pool: Arc::new(pool), sync: Mutex::new(sync) }))
    }

    /// The largest payload a slot holds.
    fn max_payload(&self) -> usize {
        self.segment.max_payload()
    }

    /// The slots of the port.
    fn slots(&self) -> usize {
        self.segment.shape().slots
    }

    /// The subscriber regions of the port.
    fn regions(&self) -> usize {
        self.segment.shape().subscribers
    }

    /// The slots ([`pool_samples_for`] of their depths) and the regions (one past the
    /// highest slot in use) the subscribers of this port need now, after the port took the
    /// changes of the subscriber table.
    fn needs(&self, shared: &Shared) -> (usize, usize) {
        let mut sync = locked(&self.sync);
        self.sync_subscribers(shared, &mut sync);
        let depths = sync.depths.iter().copied().filter(|depth| *depth > 0);
        let regions =
            sync.depths.iter().rposition(|depth| *depth > 0).map_or(0, |at| at.saturating_add(1));
        (pool_samples_for(depths, shared.max_loans), regions)
    }

    /// True when this port holds what `needs` asks.
    fn holds(&self, size: usize, (slots, regions): (usize, usize)) -> bool {
        size <= self.max_payload() && slots <= self.slots() && regions <= self.regions()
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
            let entry = shared.control.subscriber(index);
            *depth = entry.map_or(0, |entry| entry.depth.clamp(1, shared.control.max_depth()));
            // A slot past the port's regions waits for a grown port.
            let Some(ring) = self.segment.ring(index) else { continue };
            if let Some(entry) = entry {
                {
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
            } else if ring.generation() != 0 {
                masks.reclaim(index);
                ring.reset(0);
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
                        "hypha_shm: topic '{}': cannot reserve slot {slot} of {} bytes in {root}: {cause}; \
                         free {root} or enlarge it (container: shm_size or the tmpfs volume)",
                        shared.topic, self.segment.shape().slot_size,
                        root = crate::domain::SHARED_MEMORY_ROOT);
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

    /// Seal `slot`'s header under `self.sync` (invoking `seal_header` only if this port is
    /// still active) and hand `slot` to every current subscriber. A retired port takes nothing
    /// and does not invoke `seal_header`: a subscriber reads it before its successor, so a
    /// frame sent now would pass the frames already sent on the successor. Because sequence
    /// assignment inside `seal_header` and ring insertion share `self.sync`, concurrent
    /// senders on one publisher always push frames in strict sequence order (§6.5, #743).
    fn deliver(
        &self,
        shared: &Shared,
        mut slot: SlotMut,
        seal_header: impl FnOnce() -> hypha_wire::frame::FrameHeader,
    ) -> Result<(), SlotMut> {
        let Some(masks) = self.segment.masks() else { return Ok(()) };
        let mut sync = locked(&self.sync);
        if sync.retired {
            return Err(slot);
        }
        seal_header().write_to(slot.as_mut_bytes());
        // The view goes first, so a loan of another thread can take the slot once it is free.
        let index = slot.index();
        drop(slot);
        self.sync_subscribers(shared, &mut sync);
        let previous = if shared.latched { sync.latched.replace(index) } else { None };
        let regions = self.regions();
        let reached =
            || sync.depths.iter().enumerate().take(regions).filter(|(_, depth)| **depth > 0);
        masks.hand_over(index, reached().map(|(index, _)| index), shared.latched);
        if let Some(previous) = previous {
            masks.unlatch(previous);
        }
        let entry = u64::try_from(index).unwrap_or(u64::MAX);
        for (index, depth) in reached() {
            // COVERAGE: `reached` holds only slots below the port's regions, which have a ring.
            let Some(ring) = self.segment.ring(index) else { continue };
            let intact = ring.push(u64::try_from(*depth).unwrap_or(1), entry, |old| {
                masks.clear(usize::try_from(old).unwrap_or(usize::MAX), index);
            });
            shared.report_queue(intact, index);
            shared.wake(index);
        }
        Ok(())
    }

    /// Give back the loaned slot `index`, whose view is dropped.
    fn release(&self, index: usize) {
        if let Some(masks) = self.segment.masks() {
            masks.unloan(index);
        }
    }

    /// Retire this port into its replacement `grown`: stops new deliveries on `self`,
    /// transfers any latched sample to `grown` without duplicating it to existing subscribers
    /// (#760), and drops `self`'s latch bit so `self` can drain and detach.
    fn retire_into(&self, shared: &Shared, grown: &Self) {
        let mut old_sync = locked(&self.sync);
        old_sync.retired = true;
        if shared.latched {
            // Ensure every subscriber already present receives any latched frame on `self`.
            self.sync_subscribers(shared, &mut old_sync);
        }
        let Some(latched_slot) = old_sync.latched.take() else { return };
        if shared.latched {
            let synced_generations: Vec<u64> = (0..old_sync.depths.len())
                .map(|index| self.segment.ring(index).map_or(0, |ring| ring.generation()))
                .collect();
            grown.adopt_latched(shared, self, latched_slot, &old_sync, &synced_generations);
        }
        if let Some(masks) = self.segment.masks() {
            masks.unlatch(latched_slot);
        }
    }

    /// Copy the sealed latched frame in `old_slot` of `old` into a slot on `self`, pre-seeding
    /// subscriber ring generations already served by `old` so existing subscribers do not get a
    /// duplicate while late joiners still receive the latched frame (#760).
    fn adopt_latched(
        &self,
        shared: &Shared,
        old: &Self,
        old_slot: usize,
        old_sync: &PortSync,
        synced_generations: &[u64],
    ) {
        let Some(masks) = self.segment.masks() else { return };
        let mut sync = locked(&self.sync);
        // The epoch stays unread: the first sync below compares every slot's generation, so
        // a subscriber the old port had no region for gets the latched frame too.
        sync.depths.clone_from(&old_sync.depths);
        for (index, &generation) in synced_generations.iter().enumerate() {
            if generation != 0
                && let Some(ring) = self.segment.ring(index)
            {
                ring.reset(generation);
            }
        }
        if !masks.claim(0) {
            return;
        }
        if !sync.reserved.first().copied().unwrap_or(false) {
            if let Err(cause) = self.segment.reserve_slot(0) {
                masks.unloan(0);
                log::warn!(target: "hypha/transport",
                    "hypha_shm: topic '{}': cannot reserve slot to carry latched sample across growth: {cause}",
                    shared.topic);
                return;
            }
            if let Some(reserved) = sync.reserved.first_mut() {
                *reserved = true;
            }
        }
        let Some(mut view) = self.pool.slot_mut(0) else {
            masks.unloan(0);
            return;
        };
        let copied = old.segment.copy_slot_frame(old_slot, view.as_mut_bytes()).is_some();
        drop(view);
        if copied {
            masks.hand_over(0, [], true);
            sync.latched = Some(0);
            // Any subscriber whose ring the old port did not serve gets the latched replay now.
            self.sync_subscribers(shared, &mut sync);
        } else {
            masks.unloan(0);
        }
    }

    /// True when every active subscriber ring of this retired port is empty: its table entry
    /// can be freed and its segment unlinked even while borrowed `Sample`s keep their own
    /// mappings alive (#762).
    fn rings_empty(&self, shared: &Shared) -> bool {
        let mut sync = locked(&self.sync);
        self.sync_subscribers(shared, &mut sync);
        sync.depths.iter().enumerate().all(|(index, &depth)| {
            depth == 0 || self.segment.ring(index).is_none_or(|ring| ring.is_empty())
        })
    }
}

/// What a publisher and its loans share.
#[derive(Debug)]
pub(crate) struct Shared {
    pub(crate) session: Arc<Session>,
    pub(crate) control: Arc<Control>,
    /// Stable logical publisher id written into every control table entry across growth (#761).
    publisher_id: u64,
    pub(crate) topic: String,
    pub(crate) topic_code: TopicCode,
    pub(crate) latched: bool,
    /// `None` for a growable publisher.
    pub(crate) max_payload: Option<usize>,
    pub(crate) max_loans: usize,
    loans: AtomicUsize,
    ports: Mutex<Ports>,
    /// Held while the pool grows, so one growth runs at a time and the loans of other threads
    /// go on with the current port.
    growth: Mutex<()>,
    pool_refusals: Mutex<hypha_core::port::RefusalEpisode>,
    pool_refusing: AtomicBool,
    /// After the ports, so the record goes when no port is left.
    _schema_release: crate::schema::SchemaRelease,
    /// The evictions of removed ports, by subscriber slot and generation: a test's ledger
    /// of every frame needs them once a drained port is gone.
    #[cfg(test)]
    removed_drops: Mutex<std::collections::HashMap<(usize, u64), u64>>,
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
}

impl Publisher {
    /// Create the publisher and its first port: the segment is prepared with no lock, then
    /// the registry is locked for the port's id, entry and name alone, and unlocked before
    /// `schema_release` can drop (it takes the lock). `None` when the stream was removed
    /// meanwhile; the caller opens it again.
    ///
    /// With `held`, the write lock the caller opened the stream under, the segment is
    /// prepared under that lock: the stream cannot be removed, at the price of the other
    /// nodes' wait for the reservation.
    pub(crate) fn create(
        settings: PublisherSettings,
        schema_release: crate::schema::SchemaRelease,
        held: Option<Registry>,
    ) -> Result<Option<Self>, PortError> {
        let context = PortContext {
            session: &settings.session,
            control: &settings.control,
            topic: &settings.topic,
        };
        let shape = (
            crate::qos::first_port_slots(&settings.control, settings.max_loans),
            crate::qos::first_port_regions(&settings.control),
        );
        let prepared = match Port::prepare(&context, settings.initial_payload, shape) {
            Ok(Some(prepared)) => prepared,
            Ok(None) => {
                drop(held);
                return Ok(None);
            }
            Err(cause) => {
                // Roll back an empty stream created for this failed publish (#764); unlock
                // before `schema_release` drops (it takes the registry lock).
                if let Some(registry) = held {
                    settings.control.remove_if_empty(&registry);
                    drop(registry);
                } else if let Ok(registry) =
                    Registry::lock(settings.session.directory(), Access::Write)
                {
                    settings.control.remove_if_empty(&registry);
                }
                return Err(cause);
            }
        };
        let registry = match held {
            Some(registry) => registry,
            None => Registry::lock(settings.session.directory(), Access::Write)?,
        };
        let created = Port::place(prepared, &registry, &context, None);
        if created.is_err() {
            settings.control.remove_if_empty(&registry);
        }
        drop(registry);
        let Some(current) = created? else { return Ok(None) };
        let publisher_id = current.id;
        let current = Arc::new(current);
        let shared = Shared {
            topic_code: TopicCode::of(&settings.topic),
            session: settings.session,
            control: settings.control,
            publisher_id,
            topic: settings.topic,
            latched: settings.latched,
            max_payload: settings.max_payload,
            max_loans: settings.max_loans,
            loans: AtomicUsize::new(0),
            ports: Mutex::new(Ports { current, retired: Vec::new() }),
            growth: Mutex::new(()),
            pool_refusals: Mutex::new(hypha_core::port::RefusalEpisode::default()),
            pool_refusing: AtomicBool::new(false),
            _schema_release: schema_release,
            #[cfg(test)]
            removed_drops: Mutex::default(),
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
        // A subscriber that joined since the port was sized may hold the slot this loan
        // needs, or have no region in it: the second pass grows the port for it.
        let mut claimed = None;
        let mut port = None;
        for _ in 0..2 {
            let current = match self.port_for(size) {
                Ok(current) => current,
                Err(cause) => {
                    shared.loans.fetch_sub(1, Ordering::AcqRel);
                    return Err(cause);
                }
            };
            claimed = match current.claim(shared) {
                Ok(claimed) => claimed,
                Err(cause) => {
                    shared.loans.fetch_sub(1, Ordering::AcqRel);
                    return Err(cause);
                }
            };
            port = Some(current);
            if claimed.is_some() {
                break;
            }
        }
        self.observe_refusal(claimed.is_none());
        let (Some(slot), Some(port)) = (claimed, port) else {
            shared.loans.fetch_sub(1, Ordering::AcqRel);
            return Err(PortError::PoolExhausted);
        };
        Ok(Loan::new(Arc::clone(shared), port, slot, size))
    }

    /// The port a loan of `size` bytes is taken from: the current one, or a new larger one
    /// when its slots are too small for a growable publisher, too few for its subscribers, or
    /// a subscriber has no region in it (§6.5). Retired ports whose rings are empty are
    /// detached and unlinked on the way (#762). The registry lock is taken only for those two
    /// changes, never with the `ports` mutex held.
    fn port_for(&self, size: usize) -> Result<Arc<Port>, PortError> {
        let shared = &self.shared;
        let (current, drained) = {
            let mut ports = locked(&shared.ports);
            let mut drained = Vec::new();
            if !ports.retired.is_empty() {
                let (done, rest): (Vec<_>, Vec<_>) =
                    ports.retired.drain(..).partition(|port| port.rings_empty(shared));
                ports.retired = rest;
                drained = done;
            }
            (Arc::clone(&ports.current), drained)
        };
        if !drained.is_empty() {
            remove_ports(shared, &drained);
        }
        let needs = current.needs(shared);
        if current.holds(size, needs) {
            return Ok(current);
        }
        grow(shared, size, needs)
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

    /// The number of live subscriber ports on this topic on this machine. A subscriber whose
    /// node is dead is not counted (#775).
    #[must_use]
    pub fn subscriber_count(&self) -> Option<usize> {
        Some(self.live_subscribers().count())
    }

    /// The smallest queue among the live subscribers of this topic, or `None` when it has
    /// none (#775).
    #[must_use]
    pub fn min_subscriber_buffer(&self) -> Option<usize> {
        self.live_subscribers().map(|entry| entry.depth).min()
    }

    /// The subscriber entries of this topic whose node is alive.
    fn live_subscribers(&self) -> impl Iterator<Item = crate::control::SubscriberEntry> + '_ {
        let directory = self.shared.session.directory();
        self.shared.control.subscribers().filter(move |entry| {
            crate::registry::probe(directory, entry.node) == crate::registry::Liveness::Alive
        })
    }

    /// The topic this publisher sends on.
    #[must_use]
    pub fn topic(&self) -> &str {
        &self.shared.topic
    }

    /// Hand a latched sample to the subscribers that joined since the last call. A subscriber
    /// with no region in the current port gets it from a grown one.
    pub(crate) fn replay(shared: &Shared) {
        let current = Arc::clone(&locked(&shared.ports).current);
        let needs = current.needs(shared);
        // `grow` keeps a port that holds what its subscribers need.
        if let Err(cause) = grow(shared, current.max_payload(), needs) {
            log::warn!(target: "hypha/transport",
                "hypha_shm: topic '{}': the latched sample does not reach a new subscriber: the \
                 port cannot grow for it ({cause}); it gets the next sample", shared.topic);
        }
    }

    /// The state latched replay needs.
    pub(crate) fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }
}

/// What [`Port::create`] reads of its publisher.
struct PortContext<'a> {
    session: &'a Arc<Session>,
    control: &'a Arc<Control>,
    topic: &'a str,
}

/// Replace the current port of `shared` with one whose slots hold `size` bytes and that has
/// at least the slots and the subscriber regions of `needs`: a slot size grows to the next
/// power of two, a slot count to twice the old one up to the stream's worst case, and the
/// regions to twice the old ones up to the stream's subscriber slots. The segment is
/// reserved with no lock; the registry lock covers its id, entry and name. Loans of other
/// threads go on with the old port meanwhile.
fn grow(shared: &Shared, size: usize, needs: (usize, usize)) -> Result<Arc<Port>, PortError> {
    let _growing = locked(&shared.growth);
    let current = Arc::clone(&locked(&shared.ports).current);
    if current.holds(size, needs) {
        // Another thread grew the pool while this one waited.
        return Ok(current);
    }
    let (needed_slots, needed_regions) = needs;
    let fits = size <= current.max_payload();
    let payload =
        if fits { current.max_payload() } else { size.checked_next_power_of_two().unwrap_or(size) };
    let doubled = |now: usize, ceiling: usize, needed: usize| {
        if needed <= now { now } else { now.saturating_mul(2).min(ceiling).max(needed) }
    };
    let slots = doubled(current.slots(), worst_case_pool_samples(shared.max_loans), needed_slots);
    let regions = doubled(
        current.regions(),
        shared.control.subscriber_slots(),
        needed_regions.checked_next_power_of_two().unwrap_or(needed_regions),
    );
    let context =
        PortContext { session: &shared.session, control: &shared.control, topic: &shared.topic };
    let gone = || failed("cannot grow a publisher", "its stream was removed");
    let prepared = Port::prepare(&context, payload, (slots, regions))?.ok_or_else(gone)?;
    let registry = Registry::lock(shared.session.directory(), Access::Write)?;
    let placed = Port::place(prepared, &registry, &context, Some(shared.publisher_id));
    let grown = match placed {
        Ok(Some(port)) => Arc::new(port),
        Ok(None) => return Err(gone()),
        Err(cause) => return Err(cause),
    };
    shared.control.set_publisher_state(&registry, current.entry, PortState::Retired);
    drop(registry);
    if fits {
        log::debug!(target: "hypha/transport",
            "hypha_shm: topic '{}' grew its pool from {} to {slots} slots and from {} to {regions} \
             subscriber regions for its subscribers", shared.topic, current.slots(), current.regions());
    } else {
        log::info!(target: "hypha/transport",
            "hypha_shm: topic '{}' grew its slots to {payload} bytes for a loan of {size}", shared.topic);
    }
    let mut ports = locked(&shared.ports);
    let old = std::mem::replace(&mut ports.current, Arc::clone(&grown));
    old.retire_into(shared, &grown);
    ports.retired.push(old);
    Ok(grown)
}

/// Remove `ports` from the table and their segments from the stream, under the registry.
fn remove_ports(shared: &Shared, ports: &[Arc<Port>]) {
    let Ok(registry) = Registry::lock(shared.session.directory(), Access::Write) else {
        log::warn!(target: "hypha/transport",
            "hypha_shm: the ports of topic '{}' stay until `hypha clean`: the registry is locked", shared.topic);
        return;
    };
    for port in ports {
        #[cfg(test)]
        {
            let mut removed = locked(&shared.removed_drops);
            for index in 0..port.segment.shape().subscribers {
                if let Some(ring) = port.segment.ring(index) {
                    let drops = removed.entry((index, ring.generation())).or_default();
                    *drops = drops.saturating_add(ring.drops());
                }
            }
        }
        shared.control.set_publisher_state(&registry, port.entry, PortState::Free);
        crate::registry::step();
        let _ = std::fs::remove_file(segment_path(shared.control.directory(), port.id));
    }
    if !shared.control.has_ports() {
        crate::registry::step();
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

#[cfg(test)]
mod tests;
