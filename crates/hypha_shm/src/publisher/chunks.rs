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
use crate::chunk::{ChunkShape, Refused, RegionFile, SlotChunk};
use crate::layout::{INDEX_SPACE, MAX_CHUNKS, MAX_SERIAL, decode, entry, slot_bit, slot_size};
use crate::masks::{HOLDERS, Handed, Hold, Holds, Masks};
use crate::ring::Ring;
use crate::transport::SECOND;

/// The steady nanoseconds between two warnings of a failed growth.
pub(super) const WARNING_INTERVAL_NANOS: u64 = 60 * SECOND;

/// The longest wait between two tries of a refused growth.
const MAX_RETRY_NANOS: u64 = 32 * SECOND;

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
        depth: usize,
        retry: Retry,
    },
    /// Served: every send reaches the ring of its region.
    Admitted {
        generation: u64,
        depth: usize,
        queue: usize,
        region: RegionFile,
        /// The slots handed to it (`SHM-P5`).
        handed: Handed,
    },
    /// Expelled (`SHM-P5`): it held more slots than it may. It owns nothing and is served
    /// again when its entry takes another generation.
    Expelled {
        generation: u64,
    },
}

impl Reader {
    const fn generation(&self) -> Option<u64> {
        match self {
            Self::Free => None,
            Self::Waiting { generation, .. }
            | Self::Admitted { generation, .. }
            | Self::Expelled { generation } => Some(*generation),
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
    /// Nobody: it goes at the first housekeeping where it is free.
    Unowned,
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
}

impl Retry {
    const fn due(&self, now: u64) -> bool {
        self.failures == 0 || now >= self.next_at
    }

    /// Record a refusal at `now`: the next try after 1, 2, 4, 8, 16, then 32 s.
    fn failed(&mut self, now: u64, cause: PortError) {
        let wait = 1_u64
            .checked_shl(self.failures)
            .and_then(|factor| factor.checked_mul(SECOND))
            .map_or(MAX_RETRY_NANOS, |wait| wait.min(MAX_RETRY_NANOS));
        self.failures = self.failures.saturating_add(1);
        self.cause = Some(cause);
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
    /// The regions of subscribers that left, until the next release: room for one of each
    /// slot, so a send that sees a leave does not allocate.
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
    /// The steady time before which a housekeeping with no due admission does nothing.
    housekeep_at: u64,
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
        let made = SlotChunk::make(stream, id, shape).map_err(|refused| {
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
            departed: Vec::with_capacity(HOLDERS),
            next_serial: 2,
            slot_size: shape.slot_size,
            max_payload: payload,
            latched: None,
            admitted: 0,
            base_slots: shape.slots,
            class_retry: Retry::default(),
            housekeep_at: 0,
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

    /// The holds of admitted subscriber slot `slot`: its region's bitset and the record of
    /// what it was handed.
    fn hold_of(&self, slot: usize) -> Option<Hold<'_>> {
        match self.readers.get(slot) {
            Some(Reader::Admitted { region, handed, .. }) => {
                Some(Hold { shared: region.holds()?, handed })
            }
            _ => None,
        }
    }

    /// The holds of every admitted subscriber.
    fn holds(&self) -> Holds<'_> {
        let mut holds: Holds<'_> = [None; HOLDERS];
        for (slot, view) in holds.iter_mut().enumerate() {
            *view = self.hold_of(slot);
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
        !matches!(chunk.owner, Owner::Unowned)
    }

    /// Take the changes of the subscriber table: a new or regenerated entry waits; an
    /// admitted subscriber that left loses its unit (`SHM-K6`).
    pub(super) fn sync(&mut self, shared: &Shared) {
        let epoch = shared.control.subscriber_epoch();
        if epoch == self.epoch {
            return;
        }
        self.epoch = epoch;
        for slot in 0..HOLDERS {
            let entry = shared.control.subscriber(slot);
            let Some(reader) = self.readers.get_mut(slot) else { continue };
            if reader.generation() == entry.map(|entry| entry.generation) {
                continue;
            }
            let next = entry.map_or(Reader::Free, |entry| Reader::Waiting {
                generation: entry.generation,
                depth: entry.depth.clamp(1, MAX_QUEUE),
                retry: Retry::default(),
            });
            if let Reader::Admitted { region, .. } = std::mem::replace(reader, next) {
                self.leave(shared, slot, region);
            }
        }
    }

    /// Expel admitted subscriber slot `slot` (`SHM-P5`): it holds more slots than its queue
    /// and the samples it may borrow, so its process wrote into its region or lost track of
    /// its samples. It leaves as a subscriber that left does (`SHM-K6`), and is admitted
    /// again when its entry takes another generation.
    fn expel(&mut self, shared: &Shared, slot: usize) {
        let Some(reader) = self.readers.get_mut(slot) else { return };
        let Reader::Admitted { generation, queue, .. } = *reader else { return };
        let expelled = Reader::Expelled { generation };
        let Reader::Admitted { region, .. } = std::mem::replace(reader, expelled) else { return };
        let node = shared.control.subscriber(slot).map_or(0, |entry| entry.node);
        log::error!(target: "hypha/transport",
            "hypha_shm: topic '{}': subscriber slot {slot} of {} holds more samples of this \
             publisher than its queue of {queue} and the {MAX_BORROWED_SAMPLES} it may borrow: its \
             process wrote into its region or lost track of its samples. This publisher stops \
             serving it until that subscriber is created again; every other subscriber keeps \
             every frame",
            shared.topic, crate::registry::node_label(shared.session.directory(), node));
        self.leave(shared, slot, region);
    }

    /// Subscriber slot `slot` left (`SHM-K6`): its ring is reset to generation 0, so a peer
    /// still mapping it pops nothing, its region leaves the hold bitsets a free slot is read
    /// in (`SHM-P4`) and waits for the next release, its chunk is unowned, and every waiting
    /// slot's next try is due a second after its last.
    fn leave(&mut self, shared: &Shared, slot: usize, region: RegionFile) {
        if let Some(ring) = region.ring() {
            ring.reset(0);
        }
        self.departed.push(region);
        self.admitted &= !slot_bit(slot);
        shared.control.set_admitted(shared.entry, self.admitted);
        for chunk in &mut self.chunks {
            if chunk.owner == Owner::Reader(slot) {
                chunk.owner = Owner::Unowned;
            }
        }
        for reader in &mut self.readers {
            if let Reader::Waiting { retry, .. } = reader {
                retry.left();
            }
        }
    }

    /// The waiting slots whose try is due at `now`, smallest unit first.
    fn due(&self, now: u64) -> Vec<Due> {
        let mut due: Vec<Due> = (0..HOLDERS).filter_map(|slot| self.due_slot(slot, now)).collect();
        due.sort_by_key(|due| due.slots);
        due
    }

    /// Subscriber slot `slot` when it waits and its try is due at `now`.
    fn due_slot(&self, slot: usize, now: u64) -> Option<Due> {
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
    pub(super) fn has_due(&self, now: u64) -> bool {
        (0..HOLDERS).any(|slot| self.due_slot(slot, now).is_some())
    }

    /// The retry of waiting slot `slot`.
    fn retry_of(&mut self, slot: usize) -> Option<&mut Retry> {
        match self.readers.get_mut(slot) {
            Some(Reader::Waiting { retry, .. }) => Some(retry),
            // COVERAGE: `fail` is asked for the retry of a slot that waited when its admission
            // began. It stops waiting only when another thread syncs the port after its
            // subscriber left, inside the make of that unit; one thread cannot stage that.
            _ => None,
        }
    }

    /// The shape of a new chunk of `slots` slots of `slot_size` bytes, at an index range beside
    /// those of the port's chunks and the `taken` ones.
    ///
    /// # Errors
    /// A resource limit when the table or the serials are full, or when no range of the
    /// index space fits.
    fn shape(
        &mut self,
        taken: &[(usize, usize)],
        slots: usize,
        slot_size: usize,
        max_payload: usize,
    ) -> Result<ChunkShape, Refused> {
        if self.chunks.len().saturating_add(taken.len()) >= MAX_CHUNKS {
            return Err(Refused::limit(format!("the port holds the {MAX_CHUNKS} chunks it may")));
        }
        let Some(base) = self.free_range(taken, slots) else {
            // COVERAGE: the base chunk and the units of 64 subscribers at the deepest queue (256
            // and 2 slots) take about half of the 32768 indices; only a class growth that keeps
            // the old chunks beside the new ones comes near the rest, and no test stages that.
            return Err(Refused::limit(format!(
                "no free range of {slots} indices of the {INDEX_SPACE} a port has"
            )));
        };
        let serial = self.next_serial;
        if serial > MAX_SERIAL {
            return Err(Refused::limit("no serial left".to_owned()));
        }
        self.next_serial = serial.saturating_add(1);
        Ok(ChunkShape { serial, base, slots, slot_size, max_payload })
    }

    /// Admit subscriber slot `slot` of `generation` with its `region` and `chunk`
    /// (`SHM-K3`), when it still waits at `generation`: reset its ring to its generation, push
    /// the latched slot, set `ADMITTED` and its hint, and wake it. Returns the refused tries it
    /// waited through. `None` when the subscriber left or its slot was taken again meanwhile:
    /// the files then go to the release.
    fn admit(
        &mut self,
        shared: &Shared,
        due: Due,
        region: RegionFile,
        chunk: SlotChunk,
    ) -> Option<Retry> {
        let waits = match self.readers.get(due.slot) {
            Some(Reader::Waiting { generation, depth, .. }) if *generation == due.generation => {
                Some(*depth)
            }
            _ => None,
        };
        let Some(depth) = waits else {
            self.release_unit(region, chunk);
            return None;
        };
        let generation = due.generation;
        self.install(chunk, Owner::Reader(due.slot));
        let queue = effective_queue(depth, self.slot_size);
        if let Some(ring) = region.ring() {
            ring.reset(generation);
        }
        let handed = Handed::new(INDEX_SPACE);
        let admitted = Reader::Admitted { generation, depth, queue, region, handed };
        let retry = match self
            .readers
            .get_mut(due.slot)
            .map(|reader| std::mem::replace(reader, admitted))
        {
            Some(Reader::Waiting { retry, .. }) => retry,
            // COVERAGE: this method checked a few lines above, with the same `&mut self`, that
            // the slot waits at this generation, so it still waits here.
            _ => Retry::default(),
        };
        self.push_latched(shared, due.slot, queue);
        self.admitted |= slot_bit(due.slot);
        shared.control.set_admitted(shared.entry, self.admitted);
        shared.control.bump_chunks_of(due.slot);
        if queue < depth {
            log::warn!(target: "hypha/transport",
                "hypha_shm: topic '{}': a queue of {depth} samples is held to {queue} in slots of \
                 {} bytes: a queue holds at most {MAX_QUEUE_BYTES} bytes of samples; a full queue \
                 drops its oldest sample, counted",
                shared.topic, self.slot_size);
        }
        shared.wake(due.slot);
        Some(retry)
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
        let (Some(latched), Some(ring), Some(hold)) =
            (latched, self.ring(slot), self.hold_of(slot))
        else {
            return;
        };
        // COVERAGE: the ring was just reset, so this push evicts nothing and its eviction
        // never runs; it stays so a ring a faulty peer refilled meanwhile still frees what
        // it evicts.
        let intact = ring.push(u64::try_from(queue).unwrap_or(1), latched, |old| {
            hold.take_back(decode(old).1);
        });
        shared.report_queue(intact, slot);
    }

    /// Hand the files of a unit whose subscriber left meanwhile to the release.
    fn release_unit(&mut self, region: RegionFile, chunk: SlotChunk) {
        self.departed.push(region);
        self.install(chunk, Owner::Unowned);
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
    /// subscriber and push it on their rings. A send admits nobody and makes no file. A
    /// subscriber that then holds more slots than it may is expelled (`SHM-P5`).
    pub(super) fn deliver(&mut self, shared: &Shared, serial: u64, local: usize) {
        self.sync(shared);
        let previous = if shared.latched { self.latched.replace((serial, local)) } else { None };
        let Some(chunk) = self.find(serial) else { return };
        let Some(masks) = self.masks(chunk) else { return };
        let admitted = self.admitted;
        let reached = (0..HOLDERS).filter(move |slot| admitted & slot_bit(*slot) != 0);
        masks.hand_over(local, reached.clone(), shared.latched);
        if let Some((serial, local)) = previous
            && let Some(masks) = self.find(serial).and_then(|chunk| self.masks(chunk))
        {
            masks.unlatch(local);
        }
        let pushed = entry(serial, chunk.file.shape.base.saturating_add(local));
        let mut exceeding = 0_u64;
        for slot in reached {
            let queue = match self.readers.get(slot) {
                Some(Reader::Admitted { queue, .. }) => *queue,
                // COVERAGE: `admitted` has a bit only for a slot whose reader is `Admitted`; both
                // change together under the port lock the caller holds.
                _ => continue,
            };
            let (Some(ring), Some(hold)) = (self.ring(slot), self.hold_of(slot)) else {
                // COVERAGE: an admitted reader's region is mapped whole, so its ring and hold
                // words are in range; a faulty peer cannot shrink the publisher's own mapping.
                continue;
            };
            let intact = ring.push(u64::try_from(queue).unwrap_or(1), pushed, |old| {
                hold.take_back(decode(old).1);
            });
            shared.report_queue(intact, slot);
            // The ring holds its queue at most and the subscriber borrows its limit at most.
            if hold.exceeds(queue.saturating_add(MAX_BORROWED_SAMPLES)) {
                exceeding |= slot_bit(slot);
            }
            shared.wake(slot);
        }
        for slot in (0..HOLDERS).filter(|slot| exceeding & slot_bit(*slot) != 0) {
            self.expel(shared, slot);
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

    /// Take what the release lets go (§6.5 Release): every departed region, and each
    /// unowned chunk that is free.
    fn releasable(&mut self) -> (Vec<Chunk>, Vec<RegionFile>) {
        let mut released = Vec::new();
        let mut at = 0;
        while let Some(chunk) = self.chunks.get(at) {
            if chunk.owner == Owner::Unowned && self.is_free(chunk) {
                released.push(self.chunks.remove(at));
            } else {
                at = at.saturating_add(1);
            }
        }
        (released, self.departed.drain(..).collect())
    }

    /// True, at most once a second of steady time, when a housekeeping with no due admission
    /// has work: a region or a chunk waits for the release, or the probe is due.
    pub(super) fn housekeeping_due(&mut self, now: u64, probe_due: bool) -> bool {
        if now < self.housekeep_at {
            return false;
        }
        let work = !self.departed.is_empty()
            || self.chunks.iter().any(|chunk| chunk.owner == Owner::Unowned)
            || probe_due;
        if work {
            self.housekeep_at = now.saturating_add(SECOND);
        }
        work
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
pub(super) use admission::{grow_class, housekeep};
