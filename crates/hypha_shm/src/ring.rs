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

    /// The entries a pop can take: 0 for a ring that is empty or corrupt (SHM-R5).
    pub(crate) fn held(&self) -> u64 {
        self.counters(|| {}).map_or(0, |(_, count)| count)
    }

    /// True while the ring holds no entry a pop can take: it is empty, or corrupt (SHM-R5).
    pub(crate) fn is_empty(&self) -> bool {
        self.counters(|| {}).is_none()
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

    /// Publisher: set the ring up, empty, for subscriber `generation`. The caller has
    /// released every entry the ring held (SHM-P4) and no subscriber of an older
    /// generation pops it.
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

    /// [`Self::pop`] with `between_reads` run between the reads of the two counters, and
    /// `between` run after the entry is read and before it is taken: the interleaving tests
    /// put a push there.
    fn pop_interleaved(
        &self,
        mut between_reads: impl FnMut(),
        mut between: impl FnMut(),
    ) -> Option<u64> {
        // SHM-R5 (#758): a ring of intact words lets at most `capacity` swaps fail; a peer
        // that keeps mutating `head` must not spin the subscriber indefinitely.
        let mut lost_swaps = 0_u64;
        loop {
            let (head, _) = self.counters(&mut between_reads)?;
            let entry = self.entry(head)?.load(Ordering::Relaxed);
            between();
            let taken = self
                .head
                .compare_exchange(head, head.wrapping_add(1), Ordering::AcqRel, Ordering::Acquire)
                .is_ok();
            if taken {
                return Some(entry);
            }
            if lost_swaps >= self.capacity() {
                return None;
            }
            lost_swaps = lost_swaps.saturating_add(1);
        }
    }
}

/// The first of the rings `range` of one subscriber to read: the first that `has_entries`,
/// once no ring before it in `range` has one. The rings are in the order their ports were
/// made, and a publisher that grows sends on a port only after it retired the port before
/// (§6.5). An entry seen in a ring therefore says that the earlier rings of that publisher
/// take no more, so a second look at them finds every entry sent before it. Without that
/// look, a frame that reached an earlier ring after the scan passed it would be read
/// after a later one (#743). Each step back names an earlier ring, so the loop ends.
pub(crate) fn first_in_order(
    range: core::ops::Range<usize>,
    mut has_entries: impl FnMut(usize) -> bool,
) -> Option<usize> {
    let mut found = range.clone().find(|at| has_entries(*at))?;
    while let Some(earlier) = (range.start..found).find(|at| has_entries(*at)) {
        found = earlier;
    }
    Some(found)
}

/// What [`take_in_order`] found.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Taken<T> {
    Entry(T),
    Empty,
    /// No entry was taken, and a ring with entries was passed over because its reader
    /// holds the most samples it may.
    AtLimit,
}

/// Take the next entry of a subscriber's rings, in the order of each publisher.
///
/// The rings are in the order their ports were made; `publishers[at]` names the node whose
/// port ring `at` is. Each look starts again at the first ring ([`first_in_order`]), so a
/// ring that gained entries after an earlier look is never passed over. A ring with entries
/// that cannot be read now is stuck for the rest of the call: its reader is at its borrow
/// limit (`at_limit`), or `budget` pops gave nothing to take. A stuck ring holds back every
/// later ring of its node, so no frame of a successor passes one queued before it (#743).
/// `held[at]` marks a ring that is held back from the start: an earlier port of its node
/// is not open yet.
///
/// `pop` answers `None` when the ring is empty, `Some(None)` for an entry the receive
/// skips (a slot outside the pool, history), and `Some(Some(_))` for one it takes. The call
/// ends: each pass spends a pop of a ring's budget or makes a ring stuck.
pub(crate) fn take_in_order<T>(
    publishers: &[u64],
    held: &[bool],
    budget: usize,
    mut has_entries: impl FnMut(usize) -> bool,
    mut at_limit: impl FnMut(usize) -> bool,
    mut pop: impl FnMut(usize) -> Option<Option<T>>,
) -> Taken<T> {
    let count = publishers.len();
    let mut stuck: Vec<bool> =
        (0..count).map(|at| held.get(at).copied().unwrap_or(false)).collect();
    let mut left = vec![budget; count];
    let mut limited = false;
    loop {
        let held_back = |at: usize| {
            let node = publishers.get(at);
            stuck.get(..=at).is_none_or(|before| {
                before.iter().zip(publishers).any(|(stuck, other)| *stuck && Some(other) == node)
            })
        };
        let Some(at) = first_in_order(0..count, |at| !held_back(at) && has_entries(at)) else {
            return if limited { Taken::AtLimit } else { Taken::Empty };
        };
        let spent = left.get(at).is_none_or(|pops| *pops == 0);
        if spent || at_limit(at) {
            limited = limited || !spent;
            if let Some(stuck) = stuck.get_mut(at) {
                *stuck = true;
            }
            continue;
        }
        if let Some(pops) = left.get_mut(at) {
            *pops = pops.saturating_sub(1);
        }
        if let Some(Some(entry)) = pop(at) {
            return Taken::Entry(entry);
        }
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use core::sync::atomic::{AtomicU64, Ordering};
    use std::cell::RefCell;

    use std::collections::VecDeque;

    use super::{RING_HEADER_WORDS, Ring, Taken, ring_words, take_in_order};

    fn words(capacity: usize) -> Vec<AtomicU64> {
        (0..ring_words(capacity)).map(|_| AtomicU64::new(0)).collect()
    }

    /// The answers of each ring, one per look: `first_in_order` names the first ring with an
    /// entry, and steps back to an earlier ring that got one after the scan passed it.
    #[test]
    fn the_first_ring_in_order_is_looked_at_again_before_a_later_one_is_read() {
        type Case<'a> = (&'a [&'a [bool]], usize, Option<usize>);
        let cases: [Case<'_>; 5] = [
            (&[&[false], &[false]], 0, None),
            (&[&[true], &[true]], 0, Some(0)),
            (&[&[false, false], &[true]], 0, Some(1)),
            (&[&[false, true, true], &[true]], 0, Some(0)),
            (&[&[true], &[false, false], &[true]], 1, Some(2)),
        ];
        for (answers, from, expected) in cases {
            let looks = RefCell::new(vec![0_usize; answers.len()]);
            let found = super::first_in_order(from..answers.len(), |at| {
                let look = looks.borrow()[at];
                looks.borrow_mut()[at] = look.saturating_add(1);
                answers[at][look.min(answers[at].len().saturating_sub(1))]
            });
            assert_eq!(found, expected, "{answers:?} from {from}");
        }
    }

    /// Rings as queues of entries: `Some(n)` is taken, `None` skipped (history, a slot
    /// outside the pool). `on_pop(at, rings)` runs after each pop, as a publisher would.
    fn take_from(
        nodes: &[u64],
        held: &[bool],
        budget: usize,
        rings: &[&[Option<u32>]],
        at_limit: &[bool],
        mut on_pop: impl FnMut(usize, &mut [VecDeque<Option<u32>>]),
    ) -> Taken<u32> {
        let queues = RefCell::new(
            rings.iter().map(|ring| ring.iter().copied().collect()).collect::<Vec<VecDeque<_>>>(),
        );
        take_in_order(
            nodes,
            held,
            budget,
            |at| queues.borrow().get(at).is_some_and(|queue| !queue.is_empty()),
            |at| at_limit.get(at).copied().unwrap_or(false),
            |at| {
                let mut queues = queues.borrow_mut();
                let entry = queues.get_mut(at)?.pop_front()?;
                on_pop(at, &mut queues);
                Some(entry)
            },
        )
    }

    /// A ring with entries that cannot be read now (its reader at the borrow limit, its
    /// budget of pops spent, an earlier port of its node not open) holds back the later
    /// rings of its node, and of no other node (#743).
    #[test]
    fn a_ring_that_cannot_be_read_holds_back_the_later_rings_of_its_node() {
        use Taken::{AtLimit, Empty, Entry};
        type Case<'a> =
            (&'a [u64], &'a [bool], usize, &'a [&'a [Option<u32>]], &'a [bool], Taken<u32>);
        let cases: [Case<'_>; 8] = [
            (&[1, 1], &[], 2, &[&[], &[]], &[false, false], Empty),
            (&[1, 1], &[], 2, &[&[Some(1)], &[Some(2)]], &[false, false], Entry(1)),
            (&[1, 1], &[], 2, &[&[], &[Some(2)]], &[false, false], Entry(2)),
            (&[1, 1], &[], 2, &[&[Some(1)], &[Some(2)]], &[true, false], AtLimit),
            (&[1, 2], &[], 2, &[&[Some(1)], &[Some(2)]], &[true, false], Entry(2)),
            (&[1, 1], &[false, true], 2, &[&[], &[Some(2)]], &[false, false], Empty),
            (&[1, 1], &[], 2, &[&[None, None], &[Some(2)]], &[false, false], Entry(2)),
            (&[1, 1], &[], 2, &[&[None, None, Some(1)], &[Some(2)]], &[false, false], Empty),
        ];
        for (nodes, held, budget, rings, at_limit, expected) in cases {
            let taken = take_from(nodes, held, budget, rings, at_limit, |_, _| {});
            assert_eq!(taken, expected, "{nodes:?} {held:?} {rings:?} {at_limit:?}");
        }
    }

    /// Node 1 sends frame 1 on its old port and frame 2 on its new one while the receive
    /// pops a frame of node 2's port between them that it skips as history. The receive
    /// looks at the old port again and takes frame 1 first: it once went on from the port
    /// it had skipped, and took frame 2 (the kill storm on Linux, #743).
    #[test]
    fn a_skipped_entry_does_not_let_a_later_port_pass_an_earlier_one() {
        let taken =
            take_from(&[1, 2, 1], &[], 4, &[&[], &[None], &[]], &[false; 3], |at, rings| {
                if at == 1 {
                    rings[0].push_back(Some(1));
                    rings[2].push_back(Some(2));
                }
            });
        assert_eq!(taken, Taken::Entry(1));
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
