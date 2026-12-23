//! The safely-overflowing ring of one connection: a publisher pushes slot indices, one
//! subscriber pops them, and a push to a full ring evicts the oldest entry
//! (`docs/architecture/shm-transport.md` §6.3).
//!
//! `tail` is written by the publisher alone. `head` is advanced by compare-and-swap by
//! both sides: by the subscriber to take an entry, by the publisher to evict one. The side
//! whose swap wins owns the entry (SHM-R1). Both counters only grow (SHM-R2). The push's
//! Release store of `tail` and the pop's Acquire load of it order the slot's bytes before
//! its index is read (SHM-R3). An eviction is counted (SHM-R4).
//!
//! The ring's words lie in memory every subscriber maps writable, so a faulty peer can
//! write any value into them. No push or pop leaves more entries than the capacity, so
//! such a ring is corrupt: a pop takes nothing from it and the next push empties it, and
//! no loop over it runs more than once per entry of the capacity (SHM-R5).

use crate::atomic::{AtomicU64, Ordering};

/// The words before a ring's entries: generation, head, tail, drops.
pub(crate) const RING_HEADER_WORDS: usize = 4;

/// The words one ring of `capacity` entries takes.
pub(crate) const fn ring_words(capacity: usize) -> usize {
    RING_HEADER_WORDS.saturating_add(capacity)
}

/// One ring, viewed in place.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Ring<'a> {
    /// The subscriber generation the publisher set the ring up for; 0 before.
    generation: &'a AtomicU64,
    head: &'a AtomicU64,
    tail: &'a AtomicU64,
    drops: &'a AtomicU64,
    entries: &'a [AtomicU64],
}

impl<'a> Ring<'a> {
    /// The ring in `words`: [`RING_HEADER_WORDS`] then at least one entry.
    pub(crate) fn new(words: &'a [AtomicU64]) -> Option<Self> {
        let [generation, head, tail, drops, entries @ ..] = words else {
            return None;
        };
        if entries.is_empty() {
            return None;
        }
        Some(Self { generation, head, tail, drops, entries })
    }

    /// The entries the ring holds at most.
    pub(crate) fn capacity(&self) -> u64 {
        u64::try_from(self.entries.len()).unwrap_or(u64::MAX)
    }

    fn entry(&self, position: u64) -> Option<&'a AtomicU64> {
        let index = position.checked_rem(self.capacity())?;
        self.entries.get(usize::try_from(index).ok()?)
    }

    /// The subscriber generation the ring is set up for.
    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// The entries evicted since the ring was set up.
    #[cfg(test)]
    pub(crate) fn drops(&self) -> u64 {
        self.drops.load(Ordering::Relaxed)
    }

    /// The entries a pop can take, oldest first, left in the ring: a test's view of what
    /// a subscriber has queued.
    #[cfg(test)]
    pub(crate) fn entries(&self) -> Vec<u64> {
        let Some((head, count)) = self.counters(|| {}) else { return Vec::new() };
        (0..count)
            .filter_map(|at| self.entry(head.wrapping_add(at)))
            .map(|entry| entry.load(Ordering::Relaxed))
            .collect()
    }

    /// True while the ring holds no entry a pop can take: it is empty, or corrupt (SHM-R5).
    pub(crate) fn is_empty(&self) -> bool {
        self.counters(|| {}).is_none()
    }

    /// The entries a pop can take now: none for a ring that is empty, or corrupt (SHM-R5).
    pub(crate) fn queued(&self) -> usize {
        self.counters(|| {}).map_or(0, |(_, count)| usize::try_from(count).unwrap_or(usize::MAX))
    }

    /// The head and the count of held entries, when a pop can take one: `None` for a ring
    /// that is empty or corrupt (SHM-R5).
    ///
    /// The two counters are two reads. A push into a full ring evicts and appends between
    /// them, so a head read before it and a tail read after it are more than the capacity
    /// apart although the ring never held that many. The head is therefore read again:
    /// a head that did not move means the tail was read while it stood, and the difference
    /// is a count the ring held. A head that moved is read again, at most once per entry of
    /// the capacity, since a ring of intact words loses the head that often at most while
    /// its tail stands; a head that still moves then is a peer's, and the ring gives nothing.
    /// `between` runs between the read of the head and of the tail, for the interleaving tests.
    fn counters(&self, mut between: impl FnMut()) -> Option<(u64, u64)> {
        let mut head = self.head.load(Ordering::Acquire);
        let mut moved = 0_u64;
        loop {
            between();
            let tail = self.tail.load(Ordering::Acquire);
            let again = self.head.load(Ordering::Acquire);
            if again == head {
                let count = tail.wrapping_sub(head);
                return self.holds(count).then_some((head, count));
            }
            if moved >= self.capacity() {
                return None;
            }
            moved = moved.saturating_add(1);
            head = again;
        }
    }

    /// True for a count of held entries a push or pop can leave: one up to the capacity.
    /// More than the capacity is a corrupt ring (SHM-R5).
    fn holds(&self, held: u64) -> bool {
        held != 0 && held <= self.capacity()
    }

    /// Publisher: set the ring up, empty, for subscriber `generation`; 0 once its subscriber
    /// left, so that a peer that still maps the ring pops nothing from it.
    pub(crate) fn reset(&self, generation: u64) {
        let tail = self.tail.load(Ordering::Relaxed);
        self.head.store(tail, Ordering::Relaxed);
        self.drops.store(0, Ordering::Relaxed);
        self.generation.store(generation, Ordering::Release);
    }

    /// Publisher: append `slot`, keeping at most `depth` entries (at least one, at most
    /// the capacity). A full ring first evicts its oldest entry and hands it to `evicted`.
    /// False when the ring was corrupt and was emptied first (SHM-R5): the entries it held
    /// are lost, and their slots stay held by this subscriber until its entry is reclaimed.
    pub(crate) fn push(&self, depth: u64, slot: u64, evicted: impl FnMut(u64)) -> bool {
        self.push_interleaved(depth, slot, evicted, || {})
    }

    /// [`Self::push`] with `between` run after the oldest entry is read and before it is
    /// taken: the interleaving tests put a pop there.
    fn push_interleaved(
        &self,
        depth: u64,
        slot: u64,
        mut evicted: impl FnMut(u64),
        mut between: impl FnMut(),
    ) -> bool {
        let depth = depth.clamp(1, self.capacity());
        let tail = self.tail.load(Ordering::Relaxed);
        // A lost swap means a pop took the oldest entry; a won swap evicts one. Neither can
        // happen more than `capacity` times on an intact ring (SHM-R5, #759).
        let mut steps = 0_u64;
        let mut intact = true;
        loop {
            let head = self.head.load(Ordering::Acquire);
            let queued = tail.wrapping_sub(head);
            if queued < depth {
                break;
            }
            if queued > self.capacity() || steps > self.capacity() {
                // SHM-R5: no push or pop leaves these words; a peer wrote them.
                self.head.store(tail, Ordering::Release);
                intact = false;
                break;
            }
            let Some(oldest) = self.entry(head) else { return false };
            let oldest = oldest.load(Ordering::Relaxed);
            between();
            let taken = self
                .head
                .compare_exchange(head, head.wrapping_add(1), Ordering::AcqRel, Ordering::Acquire)
                .is_ok();
            steps = steps.saturating_add(1);
            if taken {
                self.drops.fetch_add(1, Ordering::Relaxed);
                evicted(oldest);
            }
        }
        if let Some(entry) = self.entry(tail) {
            entry.store(slot, Ordering::Relaxed);
            self.tail.store(tail.wrapping_add(1), Ordering::Release);
        }
        intact
    }

    /// Subscriber: take the oldest entry, or `None` when the ring is empty or corrupt
    /// (SHM-R5).
    pub(crate) fn pop(&self) -> Option<u64> {
        self.pop_interleaved(|| {}, || {})
    }

    /// Subscriber: the oldest entry, left in the ring; `None` when the ring is empty or
    /// corrupt (SHM-R5). A pop after it may take another entry: a push can evict this one
    /// meanwhile. A subscriber peeks to map the chunk an entry names before it pops (SHM-K5).
    pub(crate) fn peek(&self) -> Option<u64> {
        self.peek_interleaved(|| {})
    }

    /// [`Self::peek`] with `between` run after the entry is read and before the head is read
    /// again: the interleaving tests put an eviction and a push there.
    fn peek_interleaved(&self, between: impl FnMut()) -> Option<u64> {
        self.oldest(|| {}, between, |head| self.head.load(Ordering::Acquire) == head)
    }

    /// [`Self::pop`] with `between_reads` run between the reads of the two counters, and
    /// `between` run after the entry is read and before it is taken: the interleaving tests
    /// put a push there.
    fn pop_interleaved(&self, between_reads: impl FnMut(), between: impl FnMut()) -> Option<u64> {
        self.oldest(between_reads, between, |head| {
            self.head
                .compare_exchange(head, head.wrapping_add(1), Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        })
    }

    /// The oldest entry, once `stood` says that the head it was read at still stands: until
    /// then an eviction may have taken it and a push written a newer one into its place, and
    /// the ring still holds an entry.
    fn oldest(
        &self,
        mut between_reads: impl FnMut(),
        mut between: impl FnMut(),
        stood: impl Fn(u64) -> bool,
    ) -> Option<u64> {
        // SHM-R5 (#758): a ring of intact words moves the head at most `capacity` times under
        // a read; a peer that keeps mutating `head` must not spin the subscriber indefinitely.
        for _ in 0..=self.capacity() {
            let (head, _) = self.counters(&mut between_reads)?;
            let entry = self.entry(head)?.load(Ordering::Relaxed);
            between();
            if stood(head) {
                return Some(entry);
            }
        }
        None
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use core::sync::atomic::{AtomicU64, Ordering};

    use std::cell::RefCell;

    use super::{RING_HEADER_WORDS, Ring, ring_words};

    fn words(capacity: usize) -> Vec<AtomicU64> {
        (0..ring_words(capacity)).map(|_| AtomicU64::new(0)).collect()
    }

    /// SHM-R1, SHM-R4: a full ring evicts its oldest entry, counts it, and keeps order.
    #[test]
    fn a_full_ring_evicts_the_oldest_and_counts_it() {
        let words = words(4);
        let ring = Ring::new(&words).expect("ring");
        ring.reset(1);
        let mut evicted = Vec::new();
        for slot in 0..6 {
            ring.push(3, slot, |old| evicted.push(old));
        }
        assert_eq!(evicted, [0, 1, 2]);
        assert_eq!(ring.drops(), 3);
        assert_eq!(
            [ring.pop(), ring.pop(), ring.pop(), ring.pop()],
            [Some(3), Some(4), Some(5), None]
        );
        assert!(ring.is_empty());
    }

    /// A depth outside 1..=capacity is held to it.
    #[test]
    fn a_depth_is_held_to_the_capacity() {
        let words = words(2);
        let ring = Ring::new(&words).expect("ring");
        let mut evicted = 0;
        for slot in 0..5 {
            ring.push(0, slot, |_| evicted += 1);
        }
        assert_eq!((evicted, ring.pop(), ring.pop()), (4, Some(4), None), "depth 0 keeps one");
        for slot in 0..5 {
            ring.push(99, slot, |_| evicted += 1);
        }
        assert_eq!(evicted, 7, "depth 99 keeps the two of the capacity");
    }

    /// SHM-R1: a pop that read the oldest entry loses it to an eviction that takes it
    /// first; the pop then takes the next entry, never the evicted one, and never twice.
    #[test]
    fn a_pop_that_loses_to_an_eviction_takes_the_next_entry() {
        let words = words(2);
        let ring = Ring::new(&words).expect("ring");
        ring.push(2, 10, |_| {});
        ring.push(2, 11, |_| {});
        let evicted = RefCell::new(Vec::new());
        let mut pushed = false;
        let popped = ring.pop_interleaved(
            || {},
            || {
                if !std::mem::replace(&mut pushed, true) {
                    ring.push(2, 12, |old| evicted.borrow_mut().push(old));
                }
            },
        );
        assert_eq!(evicted.into_inner(), [10], "the publisher took the oldest");
        assert_eq!(popped, Some(11), "the pop retried and took the next");
        assert_eq!(ring.pop(), Some(12));
        assert_eq!(ring.pop(), None);
    }

    /// A push into a full ring between a pop's reads of the head and of the tail moves both
    /// counters. The pop reads them again and takes the oldest entry that is left; it does
    /// not take the full ring for a corrupt one and give nothing (#743).
    #[test]
    fn a_pop_whose_reads_straddle_a_push_into_a_full_ring_still_takes_an_entry() {
        let words = words(2);
        let ring = Ring::new(&words).expect("ring");
        ring.push(2, 10, |_| {});
        ring.push(2, 11, |_| {});
        let evicted = RefCell::new(Vec::new());
        let mut pushed = false;
        let popped = ring.pop_interleaved(
            || {
                if !std::mem::replace(&mut pushed, true) {
                    ring.push(2, 12, |old| evicted.borrow_mut().push(old));
                }
            },
            || {},
        );
        assert_eq!(evicted.into_inner(), [10], "the push evicted the oldest");
        assert_eq!(popped, Some(11), "the pop read the counters again");
        assert_eq!((ring.pop(), ring.pop()), (Some(12), None));
    }

    /// The same straddle seen by `is_empty`: a full ring is never reported empty.
    #[test]
    fn a_full_ring_is_not_empty_while_a_push_evicts() {
        let words = words(1);
        let ring = Ring::new(&words).expect("ring");
        ring.push(1, 10, |_| {});
        let mut pushed = false;
        let counters = ring.counters(|| {
            if !std::mem::replace(&mut pushed, true) {
                ring.push(1, 11, |_| {});
            }
        });
        assert_eq!(counters.map(|(_, held)| held), Some(1), "one entry, read consistently");
        assert!(!ring.is_empty());
    }

    /// SHM-R5: a peer that moves the head at every read gives the pop no consistent pair of
    /// counters; after one more try than the capacity the pop gives nothing and returns.
    #[test]
    fn a_head_that_moves_at_every_read_ends_the_pop() {
        let words = words(3);
        let ring = Ring::new(&words).expect("ring");
        for slot in 0..3 {
            ring.push(3, slot, |_| {});
        }
        let mut moves = 0_u64;
        let popped = ring.pop_interleaved(
            || {
                moves = moves.wrapping_add(1);
                words[HEAD].store(moves & 1, Ordering::Relaxed);
            },
            || {},
        );
        assert_eq!(popped, None);
        assert_eq!(moves, 4, "the capacity plus one reads");
    }

    /// SHM-R1: an eviction that read the oldest entry loses it to a pop that takes it
    /// first; the push then finds room and evicts nothing.
    #[test]
    fn an_eviction_that_loses_to_a_pop_evicts_nothing() {
        let words = words(2);
        let ring = Ring::new(&words).expect("ring");
        ring.push(2, 10, |_| {});
        ring.push(2, 11, |_| {});
        let mut popped = None;
        let mut evicted = Vec::new();
        ring.push_interleaved(
            2,
            12,
            |old| evicted.push(old),
            || {
                if popped.is_none() {
                    popped = ring.pop();
                }
            },
        );
        assert_eq!(popped, Some(10));
        assert!(evicted.is_empty(), "the pop made room");
        assert_eq!(ring.drops(), 0);
        assert_eq!((ring.pop(), ring.pop(), ring.pop()), (Some(11), Some(12), None));
    }

    /// A ring has its four header words and at least one entry, or it is no ring.
    #[test]
    fn a_ring_needs_a_header_and_an_entry() {
        let words = words(1);
        assert_eq!(words.len(), RING_HEADER_WORDS + 1);
        assert!(Ring::new(&[]).is_none());
        assert!(Ring::new(&words[..RING_HEADER_WORDS - 1]).is_none(), "a short header");
        assert!(Ring::new(&words[..RING_HEADER_WORDS]).is_none(), "no entry");
        assert!(Ring::new(&words).is_some_and(|ring| ring.capacity() == 1));
    }

    /// A reset empties the ring for a new generation, whatever it held.
    #[test]
    fn a_reset_empties_the_ring_for_a_new_generation() {
        let words = words(3);
        let ring = Ring::new(&words).expect("ring");
        ring.reset(4);
        ring.push(3, 1, |_| {});
        ring.push(3, 2, |_| {});
        ring.reset(5);
        assert_eq!((ring.generation(), ring.pop(), ring.drops()), (5, None, 0));
    }

    /// SHM-K5: a peek whose head an eviction moved after the entry was read looks again: the
    /// entry it read may already be overwritten by a newer push, and the ring still holds one.
    #[test]
    fn a_peek_whose_head_moved_gives_the_entry_that_is_the_oldest_now() {
        let words = words(2);
        let ring = Ring::new(&words).expect("ring");
        ring.reset(1);
        ring.push(2, 1, |_| {});
        ring.push(2, 2, |_| {});
        let mut newer = Some(3);
        let peeked = ring.peek_interleaved(|| {
            if let Some(slot) = newer.take() {
                ring.push(2, slot, |_| {});
            }
        });
        assert_eq!(peeked, Some(2), "entry 1 was evicted and its place rewritten");
        assert_eq!(ring.peek(), Some(2));
    }

    /// The words of the header, by index: generation, head, tail, drops.
    const HEAD: usize = 1;
    const TAIL: usize = 2;

    /// SHM-R5: a ring whose head passed its tail, or whose tail ran more than the capacity
    /// ahead, gives no entry; the next push empties it, says so, and the ring works again.
    #[test]
    fn a_ring_of_out_of_range_words_gives_nothing_and_a_push_empties_it() {
        // The counters wrap, so `u64::MAX..3` would be four entries; `u64::MAX..5` is six.
        for (head, tail) in [(9, 4), (4, 4 + (1 << 40)), (u64::MAX, 5), (0, u64::MAX)] {
            let words = words(4);
            let ring = Ring::new(&words).expect("ring");
            ring.reset(1);
            words[HEAD].store(head, Ordering::Relaxed);
            words[TAIL].store(tail, Ordering::Relaxed);
            assert!(ring.is_empty(), "{head}..{tail} holds no entry a pop can take");
            assert_eq!(ring.pop(), None, "{head}..{tail}");
            let mut evicted = Vec::new();
            assert!(!ring.push(4, 7, |old| evicted.push(old)), "{head}..{tail} is reported");
            assert!(evicted.is_empty(), "no entry of a corrupt ring is handed back");
            assert_eq!(ring.drops(), 0, "the loss shows as a sequence gap, not a drop");
            assert_eq!((ring.pop(), ring.pop()), (Some(7), None), "{head}..{tail}");
            assert!(ring.push(4, 8, |_| {}), "the ring is intact again");
        }
    }

    /// SHM-R5: a peer that keeps moving the head within range makes every swap of an
    /// eviction fail; after more lost swaps than a ring of intact words allows, the push
    /// empties the ring and returns.
    #[test]
    fn an_eviction_that_keeps_losing_its_swap_empties_the_ring_and_returns() {
        let words = words(3);
        let ring = Ring::new(&words).expect("ring");
        for slot in 0..3 {
            assert!(ring.push(3, slot, |_| {}));
        }
        let oldest = words[HEAD].load(Ordering::Relaxed);
        let mut moves = 0_u64;
        let mut evicted = Vec::new();
        let intact = ring.push_interleaved(
            1,
            9,
            |old| evicted.push(old),
            || {
                moves = moves.wrapping_add(1);
                words[HEAD].store(oldest.wrapping_add(moves & 1), Ordering::Relaxed);
            },
        );
        assert!(!intact);
        assert!(evicted.is_empty(), "no swap succeeded");
        assert_eq!(moves, 4, "the capacity plus one lost swaps");
        assert_eq!((ring.pop(), ring.pop()), (Some(9), None));
    }

    /// SHM-R1, SHM-R3 under real concurrency: every pushed index is either popped or
    /// evicted, exactly once, and the popped ones keep their order.
    #[test]
    fn under_concurrency_every_entry_is_taken_once() {
        let pushes: u64 = if cfg!(miri) { 200 } else { 200_000 };
        let words = words(8);
        let ring = Ring::new(&words).expect("ring");
        let (evicted, popped) = std::thread::scope(|scope| {
            let consumer = scope.spawn(|| {
                let mut popped = Vec::new();
                let mut idle = 0_u32;
                while idle < 1_000 {
                    if let Some(slot) = ring.pop() {
                        popped.push(slot);
                        idle = 0;
                    } else {
                        idle += 1;
                        std::thread::yield_now();
                    }
                }
                popped
            });
            let mut evicted = Vec::new();
            for slot in 0..pushes {
                ring.push(8, slot, |old| evicted.push(old));
            }
            (evicted, consumer.join().expect("consumer"))
        });
        let mut rest = Vec::new();
        while let Some(slot) = ring.pop() {
            rest.push(slot);
        }
        assert!(popped.windows(2).all(|pair| pair[0] < pair[1]), "order kept");
        let mut all: Vec<u64> =
            popped.into_iter().chain(rest).chain(evicted.iter().copied()).collect();
        all.sort_unstable();
        assert_eq!(all, (0..pushes).collect::<Vec<_>>(), "each entry taken exactly once");
        assert_eq!(ring.drops(), u64::try_from(evicted.len()).expect("count"));
    }

    /// SHM-R5 (#758): a peer that keeps moving `head` makes every pop CAS fail; after
    /// `capacity + 1` attempts the pop gives up and returns `None` instead of spinning forever.
    #[test]
    fn a_pop_that_keeps_losing_its_swap_returns_none_within_capacity_retries() {
        let words = words(3);
        let ring = Ring::new(&words).expect("ring");
        assert!(ring.push(3, 10, |_| {}));
        assert!(ring.push(3, 11, |_| {}));
        let mut attempts = 0_u64;
        let got = ring.pop_interleaved(
            || {},
            || {
                attempts = attempts.wrapping_add(1);
                // Keep advancing both head and tail by 1 so the ring stays non-empty and
                // every CAS on `head` fails.
                let h = words[HEAD].load(Ordering::Relaxed);
                let t = words[TAIL].load(Ordering::Relaxed);
                words[HEAD].store(h.wrapping_add(1), Ordering::Relaxed);
                words[TAIL].store(t.wrapping_add(1), Ordering::Relaxed);
            },
        );
        assert_eq!(got, None, "bounded pop returns None under continuous head tampering");
        assert_eq!(attempts, 4, "capacity + 1 CAS attempts at most");
    }

    /// SHM-R5 (#759): when a ring holds more entries than `depth` (still within `capacity`),
    /// `push` evicts every excess entry so at most `depth` entries remain after the push.
    #[test]
    fn a_push_evicts_all_excess_entries_when_queued_exceeds_depth() {
        let words = words(4);
        let ring = Ring::new(&words).expect("ring");
        for slot in [10, 11, 12] {
            assert!(ring.push(4, slot, |_| {}));
        }
        let mut evicted = Vec::new();
        assert!(ring.push(1, 99, |old| evicted.push(old)));
        assert_eq!(evicted, [10, 11, 12], "all excess entries evicted before appending");
        assert_eq!((ring.pop(), ring.pop()), (Some(99), None), "depth 1 holds only the new entry");
    }
}
