//! Slot ownership masks of a publisher's slot chunk (`docs/architecture/shm-transport.md` §6.2).
//!
//! Ownership is split across hardware-isolated places, so a subscriber maps only its own
//! region writable:
//! - Publisher-private flags of each slot chunk, on the publisher's heap: 2 bits per slot
//!   (`loan` and `latch`), at the slot's place in its chunk.
//! - Per-subscriber hold bitsets, one in each subscriber's own region: 1 bit per index of
//!   the port's index space, at the slot's global index (`index / 64`, bit `index % 64`).
//! - The publisher's record of the slots it handed to each subscriber ([`Handed`]), on the
//!   publisher's heap: 1 bit per index, as a hold bitset.
//!
//! Rules (they hold over global indices):
//! - SHM-P1: only the publisher sets bits, and only on a slot it claimed from zero.
//! - SHM-P2: a subscriber clears only its own hold bit in its own region, with `Release`.
//! - SHM-P3: the publisher reuses a slot only after an `Acquire` read of zero across its own
//!   loan/latch bits and the hold bit of every subscriber it handed the slot to.
//! - SHM-P4: a subscriber that left or died is reclaimed by taking its region out of the holds
//!   the publisher reads; a new subscriber of the slot gets a region of its own.
//! - SHM-P5: a hold bit counts only for a slot of the publisher's record, and a subscriber
//!   holds at most its queue and the samples it may borrow ([`Hold::exceeds`]).

use core::cell::Cell;

use crate::atomic::{AtomicU64, Ordering};

/// The hold bitsets a mask view reads: one per subscriber slot of a stream.
pub(crate) const HOLDERS: usize = 64;

/// The holds of a port, one per subscriber slot; `None` for a slot whose region is not
/// mapped.
pub(crate) type Holds<'a> = [Option<Hold<'a>>; HOLDERS];

/// The publisher's own record of the slots it handed to one subscriber (SHM-P5): 1 bit per
/// index of the port's index space, on the publisher's heap, where no subscriber writes.
/// It is read and written under the port lock alone; the cells let a view of the port
/// write it.
#[derive(Debug)]
pub(crate) struct Handed {
    words: Box<[Cell<u64>]>,
    /// The bits set in `words`.
    count: Cell<usize>,
}

impl Handed {
    /// An empty record over `indices` indices.
    pub(crate) fn new(indices: usize) -> Self {
        let words = (0..hold_words(indices)).map(|_| Cell::new(0)).collect();
        Self { words, count: Cell::new(0) }
    }

    /// Set or clear the bit `bit` of word `word`, and keep the count.
    fn mark(&self, word: usize, bit: u64, handed: bool) {
        let Some(own) = self.words.get(word) else { return };
        let before = own.get();
        let after = if handed { before | bit } else { before & !bit };
        own.set(after);
        let count = self.count.get();
        self.count.set(match (before & bit != 0, handed) {
            (false, true) => count.saturating_add(1),
            (true, false) => count.saturating_sub(1),
            _ => count,
        });
    }
}

/// The count of set bits in `word`.
fn ones(word: u64) -> usize {
    usize::try_from(word.count_ones()).unwrap_or(0)
}

/// One subscriber's holds as its publisher reads them: the hold bitset in the subscriber's
/// region, which the subscriber writes, and the publisher's record of what it handed out.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Hold<'a> {
    pub(crate) shared: &'a [AtomicU64],
    pub(crate) handed: &'a Handed,
}

impl Hold<'_> {
    /// True while the subscriber holds global `index`: the publisher handed it out and the
    /// subscriber has not cleared its bit (SHM-P3, SHM-P5). The subscriber's region is read
    /// only for a slot of the record.
    fn holds(&self, index: usize) -> bool {
        let (word, bit) = locate_hold(index);
        self.handed.words.get(word).is_some_and(|own| own.get() & bit != 0)
            && self.shared.get(word).is_some_and(|held| held.load(Ordering::Acquire) & bit != 0)
    }

    /// Publisher: hand global `index` to the subscriber (SHM-P1). False outside the bitset.
    fn hand(&self, index: usize) -> bool {
        let (word, bit) = locate_hold(index);
        let Some(held) = self.shared.get(word) else { return false };
        self.handed.mark(word, bit, true);
        held.fetch_or(bit, Ordering::AcqRel);
        true
    }

    /// Publisher: take global `index` back, as the eviction of its ring entry does.
    pub(crate) fn take_back(&self, index: usize) {
        let (word, bit) = locate_hold(index);
        self.handed.mark(word, bit, false);
        clear_hold(self.shared, index);
    }

    /// The slots the subscriber holds now. The record loses each slot whose bit the
    /// subscriber cleared; the words past its last set bit are not read.
    fn held(&self) -> usize {
        let mut unseen = self.handed.count.get();
        let mut held = 0_usize;
        for (own, theirs) in self.handed.words.iter().zip(self.shared) {
            if unseen == 0 {
                break;
            }
            let handed = own.get();
            if handed == 0 {
                continue;
            }
            let kept = handed & theirs.load(Ordering::Acquire);
            own.set(kept);
            unseen = unseen.saturating_sub(ones(handed));
            held = held.saturating_add(ones(kept));
        }
        let held = held.saturating_add(unseen);
        self.handed.count.set(held);
        held
    }

    /// True when the subscriber holds more than `limit` slots (SHM-P5). A subscriber that
    /// keeps the rules holds at most its queue and the samples it may borrow after a send.
    pub(crate) fn exceeds(&self, limit: usize) -> bool {
        self.handed.count.get() > limit && self.held() > limit
    }
}

/// Words of publisher-private loan/latch flags for `slots` slots (2 bits per slot).
pub(crate) const fn pub_flag_words(slots: usize) -> usize {
    slots.div_ceil(32)
}

/// Words of a hold bitset over `indices` indices (1 bit per index).
pub(crate) const fn hold_words(indices: usize) -> usize {
    indices.div_ceil(64)
}

/// Word index and bit mask of global index `index` inside a hold bitset.
fn locate_hold(index: usize) -> (usize, u64) {
    let word = index.checked_div(64).unwrap_or(0);
    let shift = u32::try_from(index.checked_rem(64).unwrap_or(0)).unwrap_or(0);
    (word, 1_u64.checked_shl(shift).unwrap_or(0))
}

/// Word index and `(loan_mask, latch_mask)` of local `slot` inside a chunk's flags.
fn locate_pub_flags(slot: usize) -> (usize, u64, u64) {
    let word = slot.checked_div(32).unwrap_or(0);
    let shift = u32::try_from(slot.checked_rem(32).unwrap_or(0).saturating_mul(2)).unwrap_or(0);
    let loan = 1_u64.checked_shl(shift).unwrap_or(0);
    let latch = 1_u64.checked_shl(shift.saturating_add(1)).unwrap_or(0);
    (word, loan, latch)
}

/// Subscriber: clear its own hold bit for global `index` inside its region (SHM-P2).
/// Returns true when the bit was set.
pub(crate) fn clear_hold(words: &[AtomicU64], index: usize) -> bool {
    let (word, flag) = locate_hold(index);
    words.get(word).is_some_and(|w| w.fetch_and(!flag, Ordering::Release) & flag != 0)
}

/// Zero a whole hold bitset, as a fresh region of a new generation is. Returns how many
/// indices it held.
#[cfg(test)]
pub(crate) fn reclaim_holds(words: &[AtomicU64]) -> usize {
    words.iter().fold(0_usize, |total, word| {
        let prev = word.swap(0, Ordering::Release);
        total.saturating_add(ones(prev))
    })
}

/// Publisher-side view of one slot chunk: its flags and the holds of every mapped region.
/// A slot is named by its place in the chunk; its hold bit sits at `base + slot`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Masks<'a> {
    pub_flags: &'a [AtomicU64],
    base: usize,
    slots: usize,
    holds: Holds<'a>,
}

impl<'a> Masks<'a> {
    /// View the chunk of `slots` slots from global index `base`, with its flags and the
    /// holds of the mapped regions. `None` when the flags are short or a bitset or a record
    /// does not reach the chunk's last index.
    pub(crate) fn new(
        pub_flags: &'a [AtomicU64],
        base: usize,
        slots: usize,
        holds: &Holds<'a>,
    ) -> Option<Self> {
        if pub_flags.len() < pub_flag_words(slots) {
            return None;
        }
        let needed = hold_words(base.checked_add(slots)?);
        let short =
            |hold: &Hold<'_>| hold.shared.len() < needed || hold.handed.words.len() < needed;
        if holds.iter().flatten().any(short) {
            return None;
        }
        Some(Self { pub_flags, base, slots, holds: *holds })
    }

    /// Tests and loom models: a chunk from index 0 and one subscriber for each record of
    /// `handed`, their bitsets packed one after another in `sub_holds`, each of
    /// `hold_words(slots)` words.
    #[cfg(test)]
    pub(crate) fn compact(
        pub_flags: &'a [AtomicU64],
        sub_holds: &'a [AtomicU64],
        handed: &'a [Handed],
        slots: usize,
    ) -> Option<Self> {
        let stride = hold_words(slots);
        if handed.len() > HOLDERS || sub_holds.len() < handed.len().checked_mul(stride)? {
            return None;
        }
        let mut holds: Holds<'a> = [None; HOLDERS];
        for ((holder, view), handed) in holds.iter_mut().enumerate().zip(handed) {
            let start = holder.checked_mul(stride)?;
            let shared = sub_holds.get(start..start.checked_add(stride)?)?;
            *view = Some(Hold { shared, handed });
        }
        Self::new(pub_flags, 0, slots, &holds)
    }

    /// How many slots the chunk holds.
    pub(crate) const fn slots(&self) -> usize {
        self.slots
    }

    /// The global index of local `slot`.
    fn index(&self, slot: usize) -> usize {
        self.base.saturating_add(slot)
    }

    /// True when neither the publisher (`loan`/`latch`) nor any subscriber it handed `slot`
    /// to holds it (SHM-P3: `Acquire` reads).
    pub(crate) fn is_free(&self, slot: usize) -> bool {
        if slot >= self.slots {
            return false;
        }
        let (pword, loan, latch) = locate_pub_flags(slot);
        let Some(flags) = self.pub_flags.get(pword) else { return false };
        if flags.load(Ordering::Acquire) & (loan | latch) != 0 {
            return false;
        }
        let index = self.index(slot);
        self.holds.iter().flatten().all(|hold| !hold.holds(index))
    }

    /// Publisher: claim a free `slot` for a loan. False when someone holds it.
    pub(crate) fn claim(&self, slot: usize) -> bool {
        if !self.is_free(slot) {
            return false;
        }
        let (pword, loan, _) = locate_pub_flags(slot);
        let Some(flags) = self.pub_flags.get(pword) else { return false };
        flags.fetch_or(loan, Ordering::AcqRel);
        true
    }

    /// Publisher: hand a loaned `slot` to `holders` and optionally latch it, then drop the
    /// loan bit last so the slot is never free in between (SHM-P1).
    pub(crate) fn hand_over(
        &self,
        slot: usize,
        holders: impl IntoIterator<Item = usize>,
        latched: bool,
    ) {
        for holder in holders {
            self.set(slot, holder);
        }
        if latched {
            let (pword, _, latch) = locate_pub_flags(slot);
            if let Some(flags) = self.pub_flags.get(pword) {
                flags.fetch_or(latch, Ordering::AcqRel);
            }
        }
        self.unloan(slot);
    }

    fn holds_of(&self, holder: usize) -> Option<Hold<'a>> {
        self.holds.get(holder).copied().flatten()
    }

    /// Publisher: hand `slot` to subscriber `holder`: its place in the record, then its
    /// hold bit (SHM-P1).
    pub(crate) fn set(&self, slot: usize, holder: usize) -> bool {
        slot < self.slots && self.holds_of(holder).is_some_and(|hold| hold.hand(self.index(slot)))
    }

    /// Clear subscriber `holder`'s hold bit for `slot`, as the subscriber does (SHM-P2).
    /// True when set.
    #[cfg(test)]
    pub(crate) fn clear(&self, slot: usize, holder: usize) -> bool {
        if slot >= self.slots {
            return false;
        }
        let index = self.index(slot);
        self.holds_of(holder).is_some_and(|hold| clear_hold(hold.shared, index))
    }

    /// Publisher: drop the loan of `slot` without sending it.
    pub(crate) fn unloan(&self, slot: usize) {
        if slot >= self.slots {
            return;
        }
        let (pword, loan, _) = locate_pub_flags(slot);
        if let Some(flags) = self.pub_flags.get(pword) {
            flags.fetch_and(!loan, Ordering::Release);
        }
    }

    /// Publisher: stop latching `slot`.
    pub(crate) fn unlatch(&self, slot: usize) {
        if slot >= self.slots {
            return;
        }
        let (pword, _, latch) = locate_pub_flags(slot);
        if let Some(flags) = self.pub_flags.get(pword) {
            flags.fetch_and(!latch, Ordering::Release);
        }
    }

    /// Zero subscriber slot `holder`'s bitset across the whole index space, as a fresh
    /// region of a new generation is. Returns how many indices it held.
    #[cfg(test)]
    pub(crate) fn reclaim(&self, holder: usize) -> usize {
        self.holds_of(holder).map_or(0, |hold| reclaim_holds(hold.shared))
    }

    /// How many slots are free now (SHM-P3 reads).
    pub(crate) fn free_slots(&self) -> usize {
        (0..self.slots).filter(|slot| self.is_free(*slot)).count()
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use core::sync::atomic::AtomicU64;

    use super::{HOLDERS, Handed, Hold, Holds, Masks, clear_hold, hold_words, pub_flag_words};

    /// The flags of `slots` slots, and the hold bitsets and the records of `subscribers`.
    fn make(slots: usize, subscribers: usize) -> (Vec<AtomicU64>, Vec<AtomicU64>, Vec<Handed>) {
        let pf = (0..pub_flag_words(slots)).map(|_| AtomicU64::new(0)).collect();
        let sh =
            (0..subscribers.saturating_mul(hold_words(slots))).map(|_| AtomicU64::new(0)).collect();
        (pf, sh, (0..subscribers).map(|_| Handed::new(slots)).collect())
    }

    #[test]
    fn word_counts_cover_all_slots() {
        assert_eq!(pub_flag_words(1), 1);
        assert_eq!(pub_flag_words(32), 1);
        assert_eq!(pub_flag_words(33), 2);
        assert_eq!(hold_words(1), 1);
        assert_eq!(hold_words(64), 1);
        assert_eq!(hold_words(65), 2);
    }

    /// SHM-P1..P3: a claimed slot is held until its last holder lets go.
    #[test]
    fn a_slot_is_free_again_only_when_every_holder_let_go() {
        let (pf, sh, handed) = make(70, 64);
        let masks = Masks::compact(&pf, &sh, &handed, 70).expect("masks");
        assert_eq!(masks.slots(), 70);
        assert!(masks.claim(65));
        assert!(!masks.claim(65), "a loaned slot is not claimed twice");
        masks.hand_over(65, [0, 63], true);
        assert!(!masks.is_free(65));
        assert!(masks.clear(65, 0));
        assert!(!masks.clear(65, 0), "a holder clears its bit once");
        let sub63_offset = 63 * hold_words(70);
        assert!(clear_hold(&sh[sub63_offset..sub63_offset + hold_words(70)], 65));
        assert!(!masks.is_free(65), "the latch still holds it");
        masks.unlatch(65);
        assert!(masks.is_free(65));
        assert_eq!(masks.free_slots(), 70);
    }

    /// A chunk that starts at a global index past 0 sets and reads the hold bits at its
    /// global indices: two chunks of one port share each region's bitset and never each
    /// other's bits.
    #[test]
    fn a_chunk_holds_its_slots_at_their_global_indices() {
        let flags_a: Vec<AtomicU64> = (0..1).map(|_| AtomicU64::new(0)).collect();
        let flags_b: Vec<AtomicU64> = (0..1).map(|_| AtomicU64::new(0)).collect();
        let region: Vec<AtomicU64> = (0..hold_words(200)).map(|_| AtomicU64::new(0)).collect();
        let handed = Handed::new(200);
        let mut holds: Holds<'_> = [None; HOLDERS];
        holds[5] = Some(Hold { shared: &region, handed: &handed });
        let first = Masks::new(&flags_a, 0, 3, &holds).expect("a chunk at 0");
        let second = Masks::new(&flags_b, 130, 3, &holds).expect("a chunk at 130");
        assert!(second.claim(1));
        second.hand_over(1, [5], false);
        assert!(first.is_free(1), "the first chunk's slot 1 is index 1, not 131");
        assert!(!second.is_free(1));
        assert!(clear_hold(&region, 131), "the bit is at global index 131");
        assert!(second.is_free(1));
        assert!(Masks::new(&flags_b, 260, 3, &holds).is_none(), "a bitset short of the chunk");
    }

    /// SHM-P4: a dead subscriber's hold bitset is cleared everywhere, others' stay.
    #[test]
    fn a_dead_subscriber_is_reclaimed_in_every_mask() {
        let (pf, sh, handed) = make(4, 3);
        let masks = Masks::compact(&pf, &sh, &handed, 4).expect("masks");
        for slot in 0..4 {
            assert!(masks.claim(slot));
            let holders: &[usize] = if slot == 0 { &[2, 1] } else { &[2] };
            masks.hand_over(slot, holders.iter().copied(), false);
        }
        assert_eq!(masks.reclaim(2), 4);
        assert_eq!(masks.free_slots(), 3, "slot 0 is still held by subscriber 1");
        assert!(masks.clear(0, 1));
        assert_eq!(masks.free_slots(), 4);
    }

    /// SHM-P5 (#949): a hold bit the publisher did not set holds no slot, and a subscriber
    /// holds at most what it was handed and has not let go of.
    #[test]
    fn a_hold_bit_counts_only_for_a_slot_the_publisher_handed_out() {
        let (pf, sh, handed) = make(130, 2);
        let masks = Masks::compact(&pf, &sh, &handed, 130).expect("masks");
        let hold = masks.holds_of(0).expect("subscriber 0");
        // What a faulty subscriber can do: every bit of its own bitset.
        for word in hold.shared {
            word.store(u64::MAX, core::sync::atomic::Ordering::Release);
        }
        assert_eq!(masks.free_slots(), 130, "no slot was handed out");
        assert!(!hold.exceeds(0), "and it holds none");

        for slot in [0, 64, 129] {
            assert!(masks.claim(slot));
            masks.hand_over(slot, [0, 1], false);
        }
        masks.set(129, 0);
        assert_eq!(masks.free_slots(), 127, "a slot handed twice is held once");
        assert!(hold.exceeds(2), "three slots handed and held");
        assert!(!hold.exceeds(3));

        // The subscriber lets go of one, the publisher evicts another: each leaves the record,
        // and a bit set again for it holds nothing.
        assert!(masks.clear(64, 0));
        assert!(hold.exceeds(1) && !hold.exceeds(2), "two are left");
        hold.take_back(0);
        for word in hold.shared {
            word.store(u64::MAX, core::sync::atomic::Ordering::Release);
        }
        assert!(hold.exceeds(0) && !hold.exceeds(1), "one is left");
        assert!(masks.clear(64, 1) && masks.clear(0, 1));
        assert!(masks.is_free(0) && masks.is_free(64));
        assert_eq!(masks.free_slots(), 129, "slot 129 is held by both");
    }

    #[test]
    fn a_bit_or_slot_outside_the_masks_is_refused() {
        let (pf, sh, handed) = make(1, 3);
        let masks = Masks::compact(&pf, &sh, &handed, 1).expect("masks");
        assert!(!masks.set(1, 0), "no slot 1");
        assert!(!masks.set(0, 3), "no subscriber 3");
        assert!(Masks::compact(&pf[..0], &sh, &handed, 1).is_none());
        assert!(Masks::compact(&pf, &sh[..2], &handed, 1).is_none());
        let short = [Handed::new(0)];
        assert!(Masks::compact(&pf, &sh, &short, 1).is_none(), "a record short of the chunk");
        assert!(!masks.is_free(1), "no slot 1");
        assert!(!masks.clear(1, 0), "no slot 1");
        // The bits of slot 1 sit in the word of slot 0's flags: a chunk of one slot leaves them.
        let (word, loan, latch) = super::locate_pub_flags(1);
        pf[word].fetch_or(loan | latch, core::sync::atomic::Ordering::AcqRel);
        masks.unloan(1);
        masks.unlatch(1);
        let left = pf[word].load(core::sync::atomic::Ordering::Acquire);
        assert_eq!(left & (loan | latch), loan | latch, "a slot past the chunk is left alone");
    }
}
