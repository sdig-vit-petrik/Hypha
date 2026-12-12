//! A publisher's port: its chunks, its regions and the state of each subscriber slot
//! (`docs/architecture/shm-transport.md` §6.5).
//!
//! A port grows by adding a chunk and shrinks by releasing one; mapped memory never moves.
//! The base chunk holds the latch and the loans. Each admitted subscriber owns a chunk of
//! its queue plus 2 in the current slot class, so the owned slots of the class are at least
//! `1 + L + Σ(q_i + 2)` and a loan finds a slot. A subscriber waits until its region and
//! its chunk exist, then is admitted (`SHM-K3`). Files are made with no port lock held and
//! under the growth mutex, at a loan and at the graph event, never at a send; a failed
//! growth is tried again on the session's steady time, after 1, 2, 4, 8, 16 then every 32
//! s. An unowned chunk is released 10 s after it lost its last owner, once free (`SHM-K2`);
//! a region chunk 10 s after its rank emptied, under the registry lock (`SHM-K6`).

use hypha_core::port::PortError;
use hypha_core::port::qos::{MAX_BORROWED_SAMPLES, MAX_QUEUE, MAX_QUEUE_BYTES, effective_queue};

use super::{Claimed, PublisherSettings, Shared};
use crate::atomic::AtomicU64;
use crate::chunk::{ChunkShape, Refused, RegionChunk, SlotChunk, page, slot_chunk_path};
use crate::layout::{
    GrowthStatus, INDEX_SPACE, MAX_CHUNKS, MAX_SERIAL, RANKS, decode, entry, high_index, rank_base,
    rank_len, rank_of, slot_size,
};
use crate::masks::{HOLDERS, Holds, Masks, clear_hold, hold_words, reclaim_holds};
use crate::ring::Ring;

/// The steady nanoseconds of a second.
const SECOND: u64 = 1_000_000_000;

/// The steady nanoseconds between two warnings of a failed growth of one publisher.
pub(super) const WARNING_INTERVAL_NANOS: u64 = 60 * SECOND;

/// An unowned chunk, and a region chunk whose rank emptied, stay this long before they go:
/// a subscriber that reconnects meanwhile reuses them and makes no file.
pub(crate) const SHRINK_AFTER_NANOS: u64 = 10 * SECOND;

/// The longest wait between two tries of a failed growth.
const MAX_RETRY_NANOS: u64 = 32 * SECOND;

/// The bit of subscriber slot `slot` in a word of slots.
fn bit(slot: usize) -> u64 {
    u32::try_from(slot)
        .ok()
        .and_then(|shift| 1_u64.checked_shl(shift))
        .unwrap_or_else(|| hypha_sys::fail_stop("a subscriber slot past the 64 of a stream"))
}

/// The state of one subscriber slot, as the port took it from the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reader {
    Free,
    /// In the table, not admitted: its region or its chunk is missing.
    Waiting {
        generation: u64,
        depth: usize,
    },
    /// Served: every send reaches its ring.
    Admitted {
        generation: u64,
        depth: usize,
        queue: usize,
    },
}

impl Reader {
    fn generation(self) -> Option<u64> {
        match self {
            Self::Free => None,
            Self::Waiting { generation, .. } | Self::Admitted { generation, .. } => {
                Some(generation)
            }
        }
    }
}

/// One slot chunk of the port and who owns it.
#[derive(Debug)]
struct Chunk {
    file: SlotChunk,
    /// The subscriber slots that own it.
    owners: u64,
    /// True while it holds the publisher's latch and loans: the base chunk of the class.
    base: bool,
    /// The steady time it lost its last owner.
    unowned_since: Option<u64>,
}

impl Chunk {
    const fn owned(&self) -> bool {
        self.owners != 0 || self.base
    }

    const fn serial(&self) -> u64 {
        self.file.shape.serial
    }
}

/// The tries of a failed growth: due on the session's steady time, never by loans.
#[derive(Debug, Default)]
struct Retry {
    /// Failed tries in a row.
    failures: u32,
    /// The steady time of the next try.
    next_at: u64,
    /// The steady time of the last try.
    last_try: u64,
    /// The cause of the last failure, for a loan that needs the growth.
    cause: Option<PortError>,
    /// True once a failure was warned of, until a growth succeeds.
    warned: bool,
}

impl Retry {
    fn due(&self, now: Option<u64>) -> bool {
        self.failures == 0 || now.is_none_or(|now| now >= self.next_at)
    }

    /// Record a failure at `now`: the next try after 1, 2, 4, 8, 16, then 32 s.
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

/// The files a growth makes, decided under the port lock and made without it.
#[derive(Debug, Default)]
struct Plan {
    /// Region chunks to reserve the second page of, before a chunk takes such an index.
    high_ranks: Vec<usize>,
    /// Region chunks to make.
    regions: Vec<usize>,
    /// Make new region chunks whole.
    whole: bool,
    /// Slot chunks to make, and who owns each.
    chunks: Vec<(ChunkShape, Owner)>,
    /// Free unowned chunks taken off a full table, to unlink outside the port lock.
    released: Vec<Chunk>,
}

/// The owner a slot chunk is made for.
#[derive(Debug, Clone, Copy)]
enum Owner {
    /// A subscriber, at the generation it waits or is admitted with.
    Reader { slot: usize, generation: u64 },
    /// The publisher's latch and loans in a new slot class.
    Base,
}

/// The files a growth made.
#[derive(Debug, Default)]
struct Made {
    high: bool,
    regions: Vec<RegionChunk>,
    chunks: Vec<(SlotChunk, Owner)>,
}

/// A publisher's port.
#[derive(Debug)]
pub(crate) struct Port {
    page: usize,
    /// The subscriber epoch the readers were taken at; `u64::MAX` before.
    epoch: u64,
    readers: [Reader; HOLDERS],
    /// Sorted by base index; at most [`MAX_CHUNKS`], allocated once.
    chunks: Vec<Chunk>,
    regions: [Option<RegionChunk>; RANKS],
    /// The steady time each rank lost its last subscriber, while it keeps its region.
    rank_idle_since: [Option<u64>; RANKS],
    /// True once the second page of every region is reserved (4 KiB pages).
    high_reserved: bool,
    next_serial: u64,
    /// The slot class: the slots of loans and of every owned chunk.
    slot_size: usize,
    max_payload: usize,
    /// The latched slot: its chunk's serial and its place in the chunk.
    latched: Option<(u64, usize)>,
    /// Bit `j` set while subscriber slot `j` is admitted.
    admitted: u64,
    /// True while a class growth is made: no subscriber is admitted meanwhile.
    growing_class: bool,
    /// The slots of a base chunk: the latch and the loans.
    base_slots: usize,
    /// The steady time a loan next looks for something to release: a chunk that a reader
    /// pins is not scanned at every loan.
    shrink_check_at: u64,
    /// The tries of the admission of waiting subscribers.
    retry: Retry,
    /// The tries of a slot class growth, apart: a refused admission never fails a large loan.
    class_retry: Retry,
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
        let Some(file) = SlotChunk::make(settings.control.directory(), id, shape)? else {
            return Ok(None);
        };
        let mut chunks = Vec::with_capacity(MAX_CHUNKS);
        chunks.push(Chunk { file, owners: 0, base: true, unowned_since: None });
        Ok(Some(Self {
            page: page(),
            epoch: u64::MAX,
            readers: [Reader::Free; HOLDERS],
            chunks,
            regions: Default::default(),
            rank_idle_since: [None; RANKS],
            high_reserved: false,
            next_serial: 2,
            slot_size: shape.slot_size,
            max_payload: payload,
            latched: None,
            admitted: 0,
            growing_class: false,
            base_slots: shape.slots,
            shrink_check_at: 0,
            retry: Retry::default(),
            class_retry: Retry::default(),
        }))
    }

    /// The words of each region's hold bitset the port may touch: those of its first page
    /// until the second is reserved.
    fn hold_limit(&self) -> usize {
        let indices = if self.high_reserved { INDEX_SPACE } else { high_index(self.page) };
        hold_words(indices)
    }

    fn region(&self, slot: usize) -> Option<&RegionChunk> {
        self.regions.get(rank_of(slot)).and_then(Option::as_ref)
    }

    fn ring(&self, slot: usize) -> Option<Ring<'_>> {
        self.region(slot)?.ring(slot)
    }

    fn holds_of(&self, slot: usize) -> Option<&[AtomicU64]> {
        self.region(slot)?.holds(slot, self.hold_limit())
    }

    /// The hold bitset of every mapped region.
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

    /// True for a chunk a loan claims in: owned, of the current class.
    fn serves(&self, chunk: &Chunk) -> bool {
        chunk.owned() && chunk.file.shape.slot_size == self.slot_size
    }

    /// Take the changes of the subscriber table: a subscriber that left is reclaimed
    /// (SHM-P4) and its chunks lose it as owner; a new one waits.
    pub(super) fn sync(&mut self, shared: &Shared) {
        let epoch = shared.control.subscriber_epoch();
        if epoch == self.epoch {
            return;
        }
        self.epoch = epoch;
        let mut now = None;
        for slot in 0..HOLDERS {
            let entry = shared.control.subscriber(slot);
            let current = self.readers.get(slot).copied().unwrap_or(Reader::Free);
            if current.generation() == entry.map(|entry| entry.generation) {
                continue;
            }
            match current {
                Reader::Admitted { .. } => {
                    let now = *now.get_or_insert_with(|| shared.now().unwrap_or(u64::MAX));
                    self.leave(shared, slot, now);
                }
                // A waiting subscriber that leaves may free room for another.
                Reader::Waiting { .. } => self.retry.left(),
                Reader::Free => {}
            }
            // A rank with a subscriber again starts its idle time anew at its next leave.
            if entry.is_some()
                && let Some(idle) = self.rank_idle_since.get_mut(rank_of(slot))
            {
                *idle = None;
            }
            if let Some(reader) = self.readers.get_mut(slot) {
                *reader = entry.map_or(Reader::Free, |entry| Reader::Waiting {
                    generation: entry.generation,
                    depth: entry.depth.clamp(1, MAX_QUEUE),
                });
            }
        }
    }

    /// Subscriber slot `slot` left: free what it held (SHM-P4), empty its ring, and take it
    /// off its chunks' owners.
    fn leave(&mut self, shared: &Shared, slot: usize, now: u64) {
        if let Some(holds) = self.holds_of(slot) {
            reclaim_holds(holds);
        }
        if let Some(ring) = self.ring(slot) {
            ring.reset(0);
        }
        self.admitted &= !bit(slot);
        shared.control.set_admitted(shared.entry, self.admitted);
        for chunk in &mut self.chunks {
            if chunk.owners & bit(slot) != 0 {
                chunk.owners &= !bit(slot);
                if !chunk.owned() {
                    chunk.unowned_since = Some(now);
                }
            }
        }
        self.retry.left();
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

    /// True when subscriber slot `slot` owns a chunk of the current class.
    fn owns_current(&self, slot: usize) -> bool {
        self.chunks.iter().any(|chunk| chunk.owners & bit(slot) != 0 && self.serves(chunk))
    }

    /// The waiting subscriber slots.
    fn waiting(&self) -> impl Iterator<Item = (usize, u64, usize)> + '_ {
        self.readers.iter().enumerate().filter_map(|(slot, reader)| match *reader {
            Reader::Waiting { generation, depth } => Some((slot, generation, depth)),
            _ => None,
        })
    }

    /// True while a subscriber waits.
    pub(super) fn has_waiting(&self) -> bool {
        self.waiting().next().is_some()
    }

    /// Admit each waiting subscriber whose region exists and that owns a chunk, or adopts
    /// an unowned one of its exact size: no file is made, so a send may call it.
    pub(super) fn admit_ready(&mut self, shared: &Shared) {
        if self.growing_class {
            return;
        }
        for slot in 0..HOLDERS {
            let Some(Reader::Waiting { generation, depth }) = self.readers.get(slot).copied()
            else {
                continue;
            };
            if self.region(slot).is_none() {
                continue;
            }
            if !self.owns_current(slot) {
                let slots =
                    effective_queue(depth, self.slot_size).saturating_add(MAX_BORROWED_SAMPLES);
                let slot_size = self.slot_size;
                let Some(chunk) = self.chunks.iter_mut().find(|chunk| {
                    !chunk.owned()
                        && chunk.file.shape.slot_size == slot_size
                        && chunk.file.shape.slots == slots
                }) else {
                    continue;
                };
                chunk.owners |= bit(slot);
                chunk.unowned_since = None;
            }
            self.admit(shared, slot, generation, depth);
        }
    }

    /// Admit subscriber slot `slot` of `generation` (`SHM-K3`): clear its hold bits, reset
    /// its ring to its generation, push the latched slot, mark it admitted, wake it.
    fn admit(&mut self, shared: &Shared, slot: usize, generation: u64, depth: usize) {
        let queue = effective_queue(depth, self.slot_size);
        let (Some(holds), Some(ring)) = (self.holds_of(slot), self.ring(slot)) else { return };
        reclaim_holds(holds);
        ring.reset(generation);
        let latched = self.latched.and_then(|(serial, local)| {
            let chunk = self.find(serial)?;
            let masks = self.masks(chunk)?;
            masks
                .set(local, slot)
                .then(|| entry(serial, chunk.file.shape.base.saturating_add(local)))
        });
        // COVERAGE: the ring was just reset, so this push evicts nothing and its eviction
        // never runs; it stays so a ring a faulty peer refilled meanwhile still frees what
        // it evicts.
        if let Some(latched) = latched {
            let intact = ring.push(u64::try_from(queue).unwrap_or(1), latched, |old| {
                clear_hold(holds, decode(old).1);
            });
            shared.report_queue(intact, slot);
        }
        self.admitted |= bit(slot);
        shared.control.set_admitted(shared.entry, self.admitted);
        if let Some(reader) = self.readers.get_mut(slot) {
            *reader = Reader::Admitted { generation, depth, queue };
        }
        if queue < depth {
            log::warn!(target: "hypha/transport",
                "hypha_shm: topic '{}': the queue of {depth} samples of subscriber slot {slot} is held \
                 to {queue} for messages of {} bytes: a queue holds at most {MAX_QUEUE_BYTES} bytes \
                 of samples; a full queue drops its oldest sample, counted",
                shared.topic, self.max_payload);
        }
        shared.wake(slot);
    }

    /// Claim the lowest free slot of an owned chunk of the current class for a loan.
    pub(super) fn claim(&self) -> Option<Claimed> {
        for chunk in self.chunks.iter().filter(|chunk| self.serves(chunk)) {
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
    /// subscriber and push it on their rings. A subscriber the send finds waiting is
    /// admitted first when no file must be made for it.
    pub(super) fn deliver(&mut self, shared: &Shared, serial: u64, local: usize) {
        self.sync(shared);
        self.admit_ready(shared);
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

    /// True when a chunk or a region may be released: one that lost its owners, one of an
    /// older class, or a region whose rank has no subscriber.
    fn may_shrink(&self) -> bool {
        self.chunks.iter().any(|chunk| !self.serves(chunk))
            || (0..RANKS).any(|rank| {
                self.regions.get(rank).is_some_and(Option::is_some) && !self.rank_active(rank)
            })
    }

    /// True while a subscriber slot of rank `rank` is waiting or admitted.
    fn rank_active(&self, rank: usize) -> bool {
        let start = rank_base(rank);
        self.readers.iter().skip(start).take(rank_len(rank)).any(|reader| *reader != Reader::Free)
    }

    /// The lowest base index of a free range of `slots` indices, beside the chunks and the
    /// `taken` ranges.
    fn free_range(&self, taken: &[(usize, usize)], slots: usize) -> Option<usize> {
        let mut used: Vec<(usize, usize)> = self
            .chunks
            .iter()
            .map(|chunk| (chunk.file.shape.base, chunk.file.shape.slots))
            .chain(taken.iter().copied())
            .collect();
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

    fn take_serial(&mut self) -> Option<u64> {
        let serial = self.next_serial;
        (serial <= MAX_SERIAL).then(|| {
            self.next_serial = serial.saturating_add(1);
            serial
        })
    }

    /// Release free unowned chunks, oldest first, until `more` fit the record table.
    ///
    /// # Errors
    /// [`GrowthStatus::TableFull`] when no chunk can go.
    fn make_room(&mut self, more: usize, released: &mut Vec<Chunk>) -> Result<(), Refused> {
        while self.chunks.len().saturating_add(more) > MAX_CHUNKS {
            let oldest = self
                .chunks
                .iter()
                .enumerate()
                .filter(|(_, chunk)| !self.serves(chunk) && self.is_free(chunk))
                .min_by_key(|(_, chunk)| chunk.serial())
                .map(|(at, _)| at);
            let Some(at) = oldest else {
                return Err(Refused::with(
                    GrowthStatus::TableFull,
                    format!("the port holds the {MAX_CHUNKS} chunks it may"),
                ));
            };
            released.push(self.chunks.remove(at));
        }
        Ok(())
    }

    /// True when no slot of `chunk` is held or latched (`SHM-K2`).
    fn is_free(&self, chunk: &Chunk) -> bool {
        self.latched.is_none_or(|(serial, _)| serial != chunk.serial())
            && self.masks(chunk).is_some_and(|masks| masks.free_slots() == masks.slots())
    }

    /// Plan the slot chunks of `wanted` (a size and an owner each) and the regions of the
    /// `ranks`, and the reservation of the regions' second pages if a chunk needs it. A
    /// chunk that finds no index range or serial is left out and named in the refusal.
    fn plan(
        &mut self,
        ranks: Vec<usize>,
        wanted: &[(usize, Owner)],
        slot_size: usize,
        max_payload: usize,
    ) -> (Plan, Option<Refused>) {
        let mut plan = Plan { regions: ranks, ..Plan::default() };
        let mut refused = self.make_room(wanted.len(), &mut plan.released).err();
        let mut taken: Vec<(usize, usize)> = Vec::new();
        if refused.is_none() {
            for &(slots, owner) in wanted {
                let Some(base) = self.free_range(&taken, slots) else {
                    refused = Some(Refused::with(
                        GrowthStatus::NoIndexRange,
                        format!("no free range of {slots} indices of the {INDEX_SPACE} a port has"),
                    ));
                    continue;
                };
                let Some(serial) = self.take_serial() else {
                    refused =
                        Some(Refused::with(GrowthStatus::TableFull, "no serial left".to_owned()));
                    continue;
                };
                taken.push((base, slots));
                let shape = ChunkShape { serial, base, slots, slot_size, max_payload };
                plan.chunks.push((shape, owner));
            }
        }
        let high = high_index(self.page);
        if !self.high_reserved
            && taken.iter().any(|(base, slots)| base.saturating_add(*slots) > high)
        {
            plan.high_ranks = (0..RANKS)
                .filter(|rank| self.regions.get(*rank).is_some_and(Option::is_some))
                .collect();
            plan.whole = true;
        }
        plan.whole |= self.high_reserved;
        (plan, refused)
    }

    /// Take the files a growth made at `now`: regions first, then the chunks, each owned
    /// by its reader if it still waits at the planned generation.
    fn install(&mut self, made: Made, now: u64) {
        self.high_reserved |= made.high;
        for region in made.regions {
            if let Some(place) = self.regions.get_mut(region.rank) {
                *place = Some(region);
            }
        }
        for (file, owner) in made.chunks {
            let (owners, base) = match owner {
                Owner::Reader { slot, generation } => {
                    // The slot may have been taken again while the chunk was made: the new
                    // subscriber gets a chunk of its own queue, not this one.
                    let holds = self
                        .readers
                        .get(slot)
                        .is_some_and(|reader| reader.generation() == Some(generation));
                    (if holds { bit(slot) } else { 0 }, false)
                }
                Owner::Base => (0, true),
            };
            let at = self
                .chunks
                .iter()
                .position(|chunk| chunk.file.shape.base > file.shape.base)
                .unwrap_or(self.chunks.len());
            let unowned_since = (owners == 0 && !base).then_some(now);
            self.chunks.insert(at, Chunk { file, owners, base, unowned_since });
        }
    }
}

/// Unlink the files of chunks taken off the table, then bump `CHUNKS` (`SHM-K4`); each
/// mapping goes when its chunk drops (`SHM-K2`).
fn release_chunks(shared: &Shared, chunks: &[Chunk]) {
    for chunk in chunks {
        release_chunk(shared, chunk);
    }
    if !chunks.is_empty() {
        shared.control.bump_chunks();
    }
}

/// Unlink a released chunk's file; its mapping goes when it drops (`SHM-K2`).
fn release_chunk(shared: &Shared, chunk: &Chunk) {
    crate::chunk::remove(&slot_chunk_path(
        shared.control.directory(),
        shared.port_id,
        chunk.serial(),
    ));
}

mod admission;
#[cfg(test)]
mod view;

#[cfg(test)]
pub(crate) use admission::GROWTH_WAITS;
#[cfg(test)]
pub(crate) use admission::{AFTER_MAKE, BEFORE_REGION_RELEASE, SHRINK_RUNS};
#[cfg(test)]
pub(super) use admission::{Wait, grow};
pub(super) use admission::{prepare_loan, tend};
