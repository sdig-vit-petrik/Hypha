//! A publisher's port: its slot chunks, the state of each subscriber slot and each reader
//! unit (`docs/architecture/shm-transport.md` §6.5).
//!
//! A port grows by adding a file and shrinks by releasing one; mapped memory never moves.
//! The base chunk holds the latch and the loans. Each admitted subscriber owns a unit: its
//! region of its generation and a chunk of its queue plus 2 in the current slot class, so
//! the owned slots of the class are at least `1 + L + Σ(q_i + 2)` and a loan finds a slot.
//! A waiting subscriber owns nothing. Units are made all or none at a loan, the graph event
//! and the housekeeping tick, never at a send, under the growth mutex and with no port lock
//! ([`admission`]); each waiting slot keeps its own retry.

use hypha_core::port::PortError;
use hypha_core::port::qos::{MAX_BORROWED_SAMPLES, MAX_QUEUE, MAX_QUEUE_BYTES, effective_queue};

use super::{Claimed, PublisherSettings, Shared};
use crate::atomic::AtomicU64;
use crate::chunk::{ChunkShape, RESERVE_TRIES_CREATE, Refused, RegionFile, SlotChunk};
use crate::layout::{GrowthStatus, INDEX_SPACE, MAX_CHUNKS, MAX_SERIAL, decode, entry, slot_size};
use crate::masks::{HOLDERS, Holds, Masks, clear_hold};
use crate::ring::Ring;

/// The steady nanoseconds of a second.
const SECOND: u64 = 1_000_000_000;

/// The steady nanoseconds between two warnings of a failed growth of one kind.
pub(super) const WARNING_INTERVAL_NANOS: u64 = 60 * SECOND;

/// An unowned chunk stays this long once free before it goes: a subscriber that reconnects
/// meanwhile adopts it and makes no chunk.
pub(crate) const SHRINK_AFTER_NANOS: u64 = 10 * SECOND;

/// The longest wait between two tries of a refused growth.
const MAX_RETRY_NANOS: u64 = 32 * SECOND;

/// The steady nanoseconds a loan waits before it tries the reservation lock again after it
/// found it held: it never waits for the lock itself.
pub(crate) const BUSY_DELAY_NANOS: u64 = 10_000_000;

/// The steady nanoseconds between two probes of the admitted subscribers' nodes (`SHM-K7`).
const PROBE_INTERVAL_NANOS: u64 = 5 * SECOND;

/// The bit of subscriber slot `slot` in a word of slots.
fn bit(slot: usize) -> u64 {
    u32::try_from(slot)
        .ok()
        .and_then(|shift| 1_u64.checked_shl(shift))
        .unwrap_or_else(|| hypha_sys::fail_stop("a subscriber slot past the 64 of a stream"))
}

/// The slots of the chunk of a reader unit of `depth` in slots of `slot_size` bytes.
fn unit_slots(depth: usize, slot_size: usize) -> usize {
    effective_queue(depth, slot_size).saturating_add(MAX_BORROWED_SAMPLES)
}

/// The state of one subscriber slot, as the port took it from the table.
#[derive(Debug)]
enum Reader {
    Free,
    /// In the table, not admitted: it owns nothing.
    Waiting {
        generation: u64,
        node: u64,
        depth: usize,
        retry: Retry,
    },
    /// Served: every send reaches the ring of its region.
    Admitted {
        generation: u64,
        node: u64,
        depth: usize,
        queue: usize,
        region: RegionFile,
    },
}

impl Reader {
    const fn generation(&self) -> Option<u64> {
        match self {
            Self::Free => None,
            Self::Waiting { generation, .. } | Self::Admitted { generation, .. } => {
                Some(*generation)
            }
        }
    }
}

/// Who a slot chunk serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Owner {
    /// The latch and the loans of the class.
    Base,
    /// The admitted subscriber of a slot.
    Reader(usize),
    /// Nobody, since the steady time given, or since a time not read yet.
    Unowned(Option<u64>),
}

/// One slot chunk of the port and who owns it.
#[derive(Debug)]
struct Chunk {
    file: SlotChunk,
    owner: Owner,
}

impl Chunk {
    const fn serial(&self) -> u64 {
        self.file.shape.serial
    }
}

/// The tries of a refused growth: due on the session's steady time, never by loans.
#[derive(Debug, Default)]
struct Retry {
    /// Refused tries in a row.
    failures: u32,
    /// The steady time of the next try.
    next_at: u64,
    /// The steady time of the last try.
    last_try: u64,
    /// The cause of the last refusal, for a loan that needs the growth.
    cause: Option<PortError>,
    /// True once a refusal was warned of, until a growth succeeds.
    warned: bool,
    /// True after a refusal of a file that can never fit: no try until the subscriber table
    /// changes.
    parked: bool,
}

impl Retry {
    fn due(&self, now: Option<u64>) -> bool {
        !self.parked && (self.failures == 0 || now.is_none_or(|now| now >= self.next_at))
    }

    /// Record a refusal at `now`: the next try after 1, 2, 4, 8, 16, then 32 s.
    fn failed(&mut self, now: Option<u64>, cause: PortError) {
        let wait = 1_u64
            .checked_shl(self.failures)
            .and_then(|factor| factor.checked_mul(SECOND))
            .map_or(MAX_RETRY_NANOS, |wait| wait.min(MAX_RETRY_NANOS));
        self.failures = self.failures.saturating_add(1);
        self.cause = Some(cause);
        // A steady source that failed leaves the next try due at once.
        let Some(now) = now else {
            (self.last_try, self.next_at) = (0, 0);
            return;
        };
        self.last_try = now;
        self.next_at = now.saturating_add(wait);
    }

    /// A subscriber left: it may have freed space, so the next try is due a second after
    /// the last.
    fn left(&mut self) {
        if self.failures > 0 {
            self.next_at = self.next_at.min(self.last_try.saturating_add(SECOND));
        }
    }
}

/// A waiting subscriber whose admission is due, as planned under the port lock.
#[derive(Debug, Clone, Copy)]
struct Due {
    slot: usize,
    generation: u64,
    /// The slots of its unit's chunk in the current class.
    slots: usize,
}

/// A publisher's port.
#[derive(Debug)]
pub(crate) struct Port {
    /// The subscriber epoch the readers were taken at; `u64::MAX` before.
    epoch: u64,
    readers: [Reader; HOLDERS],
    /// Sorted by base index; at most [`MAX_CHUNKS`], allocated once.
    chunks: Vec<Chunk>,
    /// The regions of subscribers that left, until the next release.
    departed: Vec<RegionFile>,
    next_serial: u64,
    /// The slot class: the slots of loans and of every owned chunk.
    slot_size: usize,
    max_payload: usize,
    /// The latched slot: its chunk's serial and its place in the chunk.
    latched: Option<(u64, usize)>,
    /// Bit `j` set while subscriber slot `j` is admitted.
    admitted: u64,
    /// The slots of a base chunk: the latch and the loans.
    base_slots: usize,
    /// The tries of a slot class growth, apart from those of each waiting slot.
    class_retry: Retry,
    /// The payload of a class that can never fit, until the subscriber table changes: a
    /// loan that needs it or a larger one is refused with no try; a smaller one is tried.
    never_class: Option<usize>,
    /// The steady time of the next probe of the admitted subscribers' nodes.
    probe_at: u64,
    /// The steady time before which a loan does not probe or release.
    housekeep_at: u64,
    /// The depths and slot sizes whose held queue was warned of.
    held: Vec<(usize, usize)>,
    /// The steady time before which a loan does not try the reservation lock again.
    busy_until: u64,
}

impl Port {
    /// The port of `settings` as `id`, with its base chunk made: the latch and the loans in
    /// slots of the initial payload. `None` when the stream is gone.
    ///
    /// # Errors
    /// The error of a base chunk that cannot be made, logged.
    pub(super) fn open(settings: &PublisherSettings, id: u64) -> Result<Option<Self>, PortError> {
        let payload = settings.initial_payload;
        let shape = ChunkShape {
            serial: 1,
            base: 0,
            slots: settings.max_loans.saturating_add(1),
            slot_size: slot_size(payload),
            max_payload: payload,
        };
        let stream = settings.control.directory();
        let made = SlotChunk::make(stream, id, shape, RESERVE_TRIES_CREATE).map_err(|refused| {
            log::error!(target: "hypha/transport",
                "hypha_shm: topic '{}': the publisher is refused: its base chunk of {} bytes \
                 cannot be made: {}", settings.topic, shape.bytes(), refused.reason);
            refused.error
        })?;
        let Some(file) = made else { return Ok(None) };
        let mut chunks = Vec::with_capacity(MAX_CHUNKS);
        chunks.push(Chunk { file, owner: Owner::Base });
        Ok(Some(Self {
            epoch: u64::MAX,
            readers: std::array::from_fn(|_| Reader::Free),
            chunks,
            departed: Vec::new(),
            next_serial: 2,
            slot_size: shape.slot_size,
            max_payload: payload,
            latched: None,
            admitted: 0,
            base_slots: shape.slots,
            class_retry: Retry::default(),
            never_class: None,
            probe_at: 0,
            housekeep_at: 0,
            held: Vec::new(),
            busy_until: 0,
        }))
    }

    fn region(&self, slot: usize) -> Option<&RegionFile> {
        match self.readers.get(slot) {
            Some(Reader::Admitted { region, .. }) => Some(region),
            _ => None,
        }
    }

    fn ring(&self, slot: usize) -> Option<Ring<'_>> {
        self.region(slot)?.ring()
    }

    fn holds_of(&self, slot: usize) -> Option<&[AtomicU64]> {
        self.region(slot)?.holds()
    }

    /// The hold bitset of every admitted subscriber.
    fn holds(&self) -> Holds<'_> {
        let mut holds: Holds<'_> = [None; HOLDERS];
        for (slot, view) in holds.iter_mut().enumerate() {
            *view = self.holds_of(slot);
        }
        holds
    }

    fn masks<'a>(&'a self, chunk: &'a Chunk) -> Option<Masks<'a>> {
        let shape = chunk.file.shape;
        Masks::new(&chunk.file.flags, shape.base, shape.slots, &self.holds())
    }

    fn find(&self, serial: u64) -> Option<&Chunk> {
        self.chunks.iter().find(|chunk| chunk.serial() == serial)
    }

    /// True for a chunk a loan claims in: an owned one, which is of the current class (a class
    /// growth leaves every chunk of the old class unowned).
    const fn serves(chunk: &Chunk) -> bool {
        !matches!(chunk.owner, Owner::Unowned(_))
    }

    /// Take the changes of the subscriber table: a new or regenerated entry waits; an
    /// admitted subscriber that left loses its unit (`SHM-K6`).
    pub(super) fn sync(&mut self, shared: &Shared) {
        let epoch = shared.control.subscriber_epoch();
        if epoch == self.epoch {
            return;
        }
        self.epoch = epoch;
        // A change of the table may make room: a try that could never fit is due again.
        self.never_class = None;
        for reader in &mut self.readers {
            if let Reader::Waiting { retry, .. } = reader {
                retry.parked = false;
            }
        }
        let mut now = None;
        for slot in 0..HOLDERS {
            let entry = shared.control.subscriber(slot);
            let Some(reader) = self.readers.get_mut(slot) else { continue };
            if reader.generation() == entry.map(|entry| entry.generation) {
                continue;
            }
            let next = entry.map_or(Reader::Free, |entry| Reader::Waiting {
                generation: entry.generation,
                node: entry.node,
                depth: entry.depth.clamp(1, MAX_QUEUE),
                retry: Retry::default(),
            });
            if let Reader::Admitted { region, .. } = std::mem::replace(reader, next) {
                let now = *now.get_or_insert_with(|| shared.now());
                self.leave(shared, slot, region, now);
            }
        }
    }

    /// Subscriber slot `slot` left (`SHM-K6`): its ring is reset to generation 0, so a peer
    /// still mapping it pops nothing, its region leaves the hold bitsets a free slot is read
    /// in (`SHM-P4`) and waits for the next release, its chunk is unowned since `now`, and
    /// every waiting slot's next try is due a second after its last.
    fn leave(&mut self, shared: &Shared, slot: usize, region: RegionFile, now: Option<u64>) {
        if let Some(ring) = region.ring() {
            ring.reset(0);
        }
        self.departed.push(region);
        self.admitted &= !bit(slot);
        shared.control.set_admitted(shared.entry, self.admitted);
        for chunk in &mut self.chunks {
            if chunk.owner == Owner::Reader(slot) {
                chunk.owner = Owner::Unowned(now);
            }
        }
        for reader in &mut self.readers {
            if let Reader::Waiting { retry, .. } = reader {
                retry.left();
            }
        }
    }

    /// The waiting slots whose try is due at `now`, smallest unit first.
    fn due(&self, now: Option<u64>) -> Vec<Due> {
        let mut due: Vec<Due> = (0..HOLDERS).filter_map(|slot| self.due_slot(slot, now)).collect();
        due.sort_by_key(|due| due.slots);
        due
    }

    /// Subscriber slot `slot` when it waits and its try is due at `now`.
    fn due_slot(&self, slot: usize, now: Option<u64>) -> Option<Due> {
        match self.readers.get(slot)? {
            Reader::Waiting { generation, depth, retry, .. } if retry.due(now) => Some(Due {
                slot,
                generation: *generation,
                slots: unit_slots(*depth, self.slot_size),
            }),
            _ => None,
        }
    }

    /// True while a waiting slot's try is due at `now`.
    pub(super) fn has_due(&self, now: Option<u64>) -> bool {
        (0..HOLDERS).any(|slot| self.due_slot(slot, now).is_some())
    }

    /// [`Self::has_due`] for a loan: not within [`BUSY_DELAY_NANOS`] of a loan that found the
    /// reservation lock held, so a stream of loans tries it once in that time.
    pub(super) fn has_due_at_loan(&self, now: Option<u64>) -> bool {
        now.is_none_or(|now| now >= self.busy_until) && self.has_due(now)
    }

    /// Another node held the reservation lock at `now`: a loan tries again after
    /// [`BUSY_DELAY_NANOS`].
    pub(super) fn reserve_busy(&mut self, now: Option<u64>) {
        self.busy_until = now.map_or(0, |now| now.saturating_add(BUSY_DELAY_NANOS));
    }

    /// The retry of waiting slot `slot`.
    fn retry_of(&mut self, slot: usize) -> Option<&mut Retry> {
        match self.readers.get_mut(slot) {
            Some(Reader::Waiting { retry, .. }) => Some(retry),
            _ => None,
        }
    }

    /// The place of an unowned chunk of the current class with exactly `slots` slots: a
    /// unit of that size adopts it and makes no chunk.
    fn adoptable(&self, slots: usize) -> Option<usize> {
        self.chunks.iter().position(|chunk| {
            matches!(chunk.owner, Owner::Unowned(_))
                && chunk.file.shape.slot_size == self.slot_size
                && chunk.file.shape.slots == slots
        })
    }

    /// The serial of the chunk at `at`.
    fn serial_at(&self, at: usize) -> Option<u64> {
        self.chunks.get(at).map(Chunk::serial)
    }

    /// The shape of a new chunk of `slots` slots in the current class, beside the chunks
    /// and the `taken` ranges.
    ///
    /// # Errors
    /// [`GrowthStatus::TableFull`] when the table or the serials are full,
    /// [`GrowthStatus::NoIndexRange`] when no range of the index space fits.
    fn shape(
        &mut self,
        taken: &[(usize, usize)],
        slots: usize,
        slot_size: usize,
        max_payload: usize,
    ) -> Result<ChunkShape, Refused> {
        if self.chunks.len().saturating_add(taken.len()) >= MAX_CHUNKS {
            return Err(Refused::with(
                GrowthStatus::TableFull,
                format!("the port holds the {MAX_CHUNKS} chunks it may"),
            ));
        }
        let Some(base) = self.free_range(taken, slots) else {
            return Err(Refused::with(
                GrowthStatus::NoIndexRange,
                format!("no free range of {slots} indices of the {INDEX_SPACE} a port has"),
            ));
        };
        let serial = self.next_serial;
        if serial > MAX_SERIAL {
            return Err(Refused::with(GrowthStatus::TableFull, "no serial left".to_owned()));
        }
        self.next_serial = serial.saturating_add(1);
        Ok(ChunkShape { serial, base, slots, slot_size, max_payload })
    }

    /// Admit subscriber slot `slot` of `generation` with its `region` (`SHM-K3`), when it
    /// still waits at `generation`: its chunk is `chunk`, or an unowned one of its size it
    /// adopts. Its ring is reset to its generation, the latched slot pushed, `ADMITTED` and
    /// its hint set and it is woken: the tries it waited with. `None`, and the files go to
    /// the release, when the slot left or was taken again meanwhile.
    fn admit(
        &mut self,
        shared: &Shared,
        due: Due,
        region: RegionFile,
        chunk: Option<SlotChunk>,
    ) -> Option<Retry> {
        let now = shared.now();
        let waits = match self.readers.get(due.slot) {
            Some(Reader::Waiting { generation, node, depth, .. })
                if *generation == due.generation =>
            {
                Some((*node, *depth))
            }
            _ => None,
        };
        let adopted = chunk.is_none().then(|| self.adoptable(due.slots)).flatten();
        let Some((node, depth)) = waits.filter(|_| chunk.is_some() || adopted.is_some()) else {
            self.release_unit(region, chunk, now);
            return None;
        };
        let generation = due.generation;
        match (chunk, adopted) {
            (Some(file), _) => self.install(file, Owner::Reader(due.slot)),
            (None, Some(at)) => {
                if let Some(chunk) = self.chunks.get_mut(at) {
                    chunk.owner = Owner::Reader(due.slot);
                }
            }
            (None, None) => {}
        }
        let queue = effective_queue(depth, self.slot_size);
        if let Some(ring) = region.ring() {
            ring.reset(generation);
        }
        let admitted = Reader::Admitted { generation, node, depth, queue, region };
        let retry = match self
            .readers
            .get_mut(due.slot)
            .map(|reader| std::mem::replace(reader, admitted))
        {
            Some(Reader::Waiting { retry, .. }) => retry,
            _ => Retry::default(),
        };
        self.push_latched(shared, due.slot, queue);
        // A subscriber just admitted lives: the first probe of a port is due 5 s later.
        if self.probe_at == 0 {
            self.probe_at = now.map_or(0, |now| now.saturating_add(PROBE_INTERVAL_NANOS));
        }
        self.admitted |= bit(due.slot);
        shared.control.set_admitted(shared.entry, self.admitted);
        shared.control.bump_chunks_of(due.slot);
        // Once per depth and slot class of the port: a churn of subscribers warns once.
        if queue < depth && !self.held.contains(&(depth, self.slot_size)) {
            self.held.push((depth, self.slot_size));
            log::warn!(target: "hypha/transport",
                "hypha_shm: topic '{}': a queue of {depth} samples is held to {queue} in slots of \
                 {} bytes: a queue holds at most {MAX_QUEUE_BYTES} bytes of samples; a full queue \
                 drops its oldest sample, counted",
                shared.topic, self.slot_size);
        }
        shared.wake(due.slot);
        Some(retry)
    }

    /// True while a waiting slot's or the class's last try was refused.
    fn refusing(&self) -> bool {
        self.class_retry.failures > 0
            || self
                .readers
                .iter()
                .any(|reader| matches!(reader, Reader::Waiting { retry, .. } if retry.failures > 0))
    }

    /// Push the latched slot on the ring of the subscriber just admitted at `slot`.
    fn push_latched(&self, shared: &Shared, slot: usize, queue: usize) {
        let latched = self.latched.and_then(|(serial, local)| {
            let chunk = self.find(serial)?;
            let masks = self.masks(chunk)?;
            masks
                .set(local, slot)
                .then(|| entry(serial, chunk.file.shape.base.saturating_add(local)))
        });
        let (Some(latched), Some(ring), Some(holds)) =
            (latched, self.ring(slot), self.holds_of(slot))
        else {
            return;
        };
        // COVERAGE: the ring was just reset, so this push evicts nothing and its eviction
        // never runs; it stays so a ring a faulty peer refilled meanwhile still frees what
        // it evicts.
        let intact = ring.push(u64::try_from(queue).unwrap_or(1), latched, |old| {
            clear_hold(holds, decode(old).1);
        });
        shared.report_queue(intact, slot);
    }

    /// Hand the files of a unit whose subscriber left meanwhile to the release.
    fn release_unit(&mut self, region: RegionFile, chunk: Option<SlotChunk>, now: Option<u64>) {
        self.departed.push(region);
        if let Some(file) = chunk {
            self.install(file, Owner::Unowned(now));
        }
    }

    /// Take each admitted subscriber's queue at the current slot size, after a class growth.
    fn requeue(&mut self) {
        let slot_size = self.slot_size;
        for reader in &mut self.readers {
            if let Reader::Admitted { depth, queue, .. } = reader {
                *queue = effective_queue(*depth, slot_size);
            }
        }
    }

    /// Claim the lowest free slot of an owned chunk of the current class for a loan.
    pub(super) fn claim(&self) -> Option<Claimed> {
        for chunk in self.chunks.iter().filter(|chunk| Self::serves(chunk)) {
            let Some(masks) = self.masks(chunk) else { continue };
            for local in 0..masks.slots() {
                if !masks.claim(local) {
                    continue;
                }
                // COVERAGE: the slot was claimed from a zero mask, so no view of it is
                // alive: a loan drops its view before it releases its bit. Only a second
                // thread racing that drop could find the view taken; the slot is then
                // handed back unclaimed.
                let Some(view) = chunk.file.pool.slot_mut(local) else {
                    masks.unloan(local);
                    continue;
                };
                return Some((chunk.serial(), view));
            }
        }
        None
    }

    /// Give back the loaned slot `local` of the chunk of `serial`, whose view is dropped.
    pub(super) fn unloan(&self, serial: u64, local: usize) {
        if let Some(masks) = self.find(serial).and_then(|chunk| self.masks(chunk)) {
            masks.unloan(local);
        }
    }

    /// Hand the loaned slot `local` of the chunk of `serial`, sealed, to every admitted
    /// subscriber and push it on their rings. A send admits nobody and makes no file.
    pub(super) fn deliver(&mut self, shared: &Shared, serial: u64, local: usize) {
        self.sync(shared);
        let previous = if shared.latched { self.latched.replace((serial, local)) } else { None };
        let Some(chunk) = self.find(serial) else { return };
        let Some(masks) = self.masks(chunk) else { return };
        let admitted = self.admitted;
        let reached = (0..HOLDERS).filter(move |slot| admitted & bit(*slot) != 0);
        masks.hand_over(local, reached.clone(), shared.latched);
        if let Some((serial, local)) = previous
            && let Some(masks) = self.find(serial).and_then(|chunk| self.masks(chunk))
        {
            masks.unlatch(local);
        }
        let pushed = entry(serial, chunk.file.shape.base.saturating_add(local));
        for slot in reached {
            let queue = match self.readers.get(slot) {
                Some(Reader::Admitted { queue, .. }) => *queue,
                _ => continue,
            };
            let (Some(ring), Some(holds)) = (self.ring(slot), self.holds_of(slot)) else {
                continue;
            };
            let intact = ring.push(u64::try_from(queue).unwrap_or(1), pushed, |old| {
                clear_hold(holds, decode(old).1);
            });
            shared.report_queue(intact, slot);
            shared.wake(slot);
        }
    }

    /// The lowest base index of a free range of `slots` indices, beside the chunks and the
    /// `taken` ranges.
    fn free_range(&self, taken: &[(usize, usize)], slots: usize) -> Option<usize> {
        let chunks =
            self.chunks.iter().map(|chunk| (chunk.file.shape.base, chunk.file.shape.slots));
        free_range(chunks.chain(taken.iter().copied()).collect(), slots)
    }

    /// True when no slot of `chunk` is loaned, latched or held (`SHM-K2`).
    fn is_free(&self, chunk: &Chunk) -> bool {
        self.masks(chunk).is_some_and(|masks| masks.free_slots() == masks.slots())
    }

    /// Insert `file` by its base index, owned by `owner`.
    fn install(&mut self, file: SlotChunk, owner: Owner) {
        let at = self
            .chunks
            .iter()
            .position(|chunk| chunk.file.shape.base > file.shape.base)
            .unwrap_or(self.chunks.len());
        self.chunks.insert(at, Chunk { file, owner });
    }

    /// The unowned chunks of the current class the cache keeps (§6.5 Release): one for each
    /// waiting slot that can adopt it, and beyond those the one unowned last.
    fn cache(&self) -> Vec<u64> {
        let mut wanted: Vec<usize> = self
            .readers
            .iter()
            .filter_map(|reader| match reader {
                Reader::Waiting { depth, .. } => Some(unit_slots(*depth, self.slot_size)),
                _ => None,
            })
            .collect();
        let mut cached: Vec<(u64, u64, usize)> = self
            .chunks
            .iter()
            .filter_map(|chunk| match chunk.owner {
                Owner::Unowned(since) if chunk.file.shape.slot_size == self.slot_size => {
                    Some((since.unwrap_or(u64::MAX), chunk.serial(), chunk.file.shape.slots))
                }
                _ => None,
            })
            .collect();
        cached.sort_unstable_by(|a, b| b.cmp(a));
        let mut kept = Vec::new();
        cached.retain(|&(_, serial, slots)| {
            let Some(at) = wanted.iter().position(|wanted| *wanted == slots) else { return true };
            wanted.swap_remove(at);
            kept.push(serial);
            false
        });
        kept.extend(cached.first().map(|&(_, serial, _)| serial));
        kept
    }

    /// Take what the release rule lets go at `now` (§6.5 Release): every departed region,
    /// and each free unowned chunk of an older class, or unowned 10 s, or past the cache
    /// ([`Self::cache`]), or at once under `pressure`. An unowned time not read yet is stamped
    /// with `now`.
    fn releasable(
        &mut self,
        now: Option<u64>,
        pressure: bool,
        keep: Option<u64>,
    ) -> (Vec<Chunk>, Vec<RegionFile>) {
        let kept = self.cache();
        let mut released = Vec::new();
        let mut at = 0;
        while let Some(chunk) = self.chunks.get(at) {
            let Owner::Unowned(since) = chunk.owner else {
                at = at.saturating_add(1);
                continue;
            };
            let since = since.or(now);
            let older = chunk.file.shape.slot_size != self.slot_size;
            let expired = since
                .zip(now)
                .is_some_and(|(since, now)| now.saturating_sub(since) >= SHRINK_AFTER_NANOS);
            let capped = !kept.contains(&chunk.serial());
            let wanted = keep == Some(chunk.serial());
            if (older || expired || capped || pressure) && !wanted && self.is_free(chunk) {
                released.push(self.chunks.remove(at));
                continue;
            }
            if let Some(chunk) = self.chunks.get_mut(at) {
                chunk.owner = Owner::Unowned(since);
            }
            at = at.saturating_add(1);
        }
        (released, std::mem::take(&mut self.departed))
    }

    /// Make the probe due at the next call: the registry was busy.
    fn probe_again(&mut self) {
        self.probe_at = 0;
    }

    /// True, at most once a second of steady time, when a loan should probe and release as
    /// the tick does: a region or a chunk waits for the release, or a probe is due.
    pub(super) fn housekeeping_due(&mut self, now: Option<u64>) -> bool {
        let Some(now) = now.filter(|now| *now >= self.housekeep_at) else { return false };
        let work = !self.departed.is_empty()
            || self.chunks.iter().any(|chunk| matches!(chunk.owner, Owner::Unowned(_)))
            || (self.admitted != 0 && now >= self.probe_at);
        if work {
            self.housekeep_at = now.saturating_add(SECOND);
        }
        work
    }

    /// The nodes of the admitted subscribers when their probe is due at `now` (`SHM-K7`).
    fn probe_due(&mut self, now: u64) -> Vec<u64> {
        if now < self.probe_at {
            return Vec::new();
        }
        self.probe_at = now.saturating_add(PROBE_INTERVAL_NANOS);
        let mut nodes: Vec<u64> = self
            .readers
            .iter()
            .filter_map(|reader| match reader {
                Reader::Admitted { node, .. } => Some(*node),
                _ => None,
            })
            .collect();
        nodes.sort_unstable();
        nodes.dedup();
        nodes
    }
}

/// The lowest base index of a range of `slots` indices of the index space that none of the
/// `used` ranges (a base and a count each) overlaps.
fn free_range(mut used: Vec<(usize, usize)>, slots: usize) -> Option<usize> {
    used.sort_unstable();
    let mut start = 0_usize;
    for (base, count) in used {
        if base >= start.saturating_add(slots) {
            break;
        }
        start = start.max(base.saturating_add(count));
    }
    (start.saturating_add(slots) <= INDEX_SPACE).then_some(start)
}

mod admission;
#[cfg(test)]
mod view;

#[cfg(test)]
pub(crate) use admission::{AFTER_MAKE, GROWTH_WAITS, SHRINK_RUNS};
#[cfg(test)]
pub(super) use admission::{Run, Wait, grow, grow_class_for};
pub(super) use admission::{prepare_loan, tend};
