//! Slot ownership masks of a publisher's slot chunk (`docs/architecture/shm-transport.md` §6.2).
//!
//! Ownership is split across hardware-isolated places, so a subscriber maps only its own
//! region writable:
//! - Publisher-private flags of each slot chunk, on the publisher's heap: 2 bits per slot
//!   (`loan` and `latch`), at the slot's place in its chunk.
//! - Per-subscriber hold bitsets, one in each subscriber's own region: 1 bit per index of
//!   the port's index space, at the slot's global index (`index / 64`, bit `index % 64`).
//!
//! Rules (they hold over global indices):
//! - SHM-P1: only the publisher sets bits, and only on a slot it claimed from zero.
//! - SHM-P2: a subscriber clears only its own hold bit in its own region, with `Release`.
//! - SHM-P3: the publisher reuses a slot only after an `Acquire` read of zero across its own
//!   loan/latch bits and every mapped region's hold bit for that slot.
//! - SHM-P4: a dead or replaced subscriber `j` is reclaimed by clearing its entire hold bitset.

use crate::atomic::{AtomicU64, Ordering};

/// The hold bitsets a mask view reads: one per subscriber slot of a stream.
pub(crate) const HOLDERS: usize = 64;

/// The hold bitsets of a port, one per subscriber slot; `None` for a slot whose region is
/// not mapped.
pub(crate) type Holds<'a> = [Option<&'a [AtomicU64]>; HOLDERS];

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
        total.saturating_add(usize::try_from(prev.count_ones()).unwrap_or(0))
    })
}

/// Publisher-side view of one slot chunk: its flags and the hold bitset of every mapped
/// region. A slot is named by its place in the chunk; its hold bit sits at `base + slot`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Masks<'a> {
    pub_flags: &'a [AtomicU64],
    base: usize,
    slots: usize,
    holds: Holds<'a>,
}

impl<'a> Masks<'a> {
    /// View the chunk of `slots` slots from global index `base`, with its flags and the
    /// hold bitsets of the mapped regions. `None` when the flags are short or a bitset does
    /// not reach the chunk's last index.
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
        if holds.iter().flatten().any(|words| words.len() < needed) {
            return None;
        }
        Some(Self { pub_flags, base, slots, holds: *holds })
    }

    /// Tests and loom models: a chunk from index 0 and `subscribers` bitsets packed one
    /// after another in `sub_holds`, each of `hold_words(slots)` words.
    #[cfg(test)]
    pub(crate) fn compact(
        pub_flags: &'a [AtomicU64],
        sub_holds: &'a [AtomicU64],
        slots: usize,
        subscribers: usize,
    ) -> Option<Self> {
        let stride = hold_words(slots);
        if subscribers > HOLDERS || sub_holds.len() < subscribers.checked_mul(stride)? {
            return None;
        }
        let mut holds: Holds<'a> = [None; HOLDERS];
        for (holder, view) in holds.iter_mut().enumerate().take(subscribers) {
            let start = holder.checked_mul(stride)?;
            *view = sub_holds.get(start..start.checked_add(stride)?);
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

    /// True when neither the publisher (`loan`/`latch`) nor any mapped region holds `slot`
    /// (SHM-P3: `Acquire` reads).
    pub(crate) fn is_free(&self, slot: usize) -> bool {
        if slot >= self.slots {
            return false;
        }
        let (pword, loan, latch) = locate_pub_flags(slot);
        let Some(flags) = self.pub_flags.get(pword) else { return false };
        if flags.load(Ordering::Acquire) & (loan | latch) != 0 {
            return false;
        }
        let (hword, hbit) = locate_hold(self.index(slot));
        self.holds.iter().flatten().all(|holds| {
            holds.get(hword).is_some_and(|word| word.load(Ordering::Acquire) & hbit == 0)
        })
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

    fn holds_of(&self, holder: usize) -> Option<&'a [AtomicU64]> {
        self.holds.get(holder).copied().flatten()
    }

    /// Publisher: set subscriber `holder`'s hold bit for `slot` (SHM-P1).
    pub(crate) fn set(&self, slot: usize, holder: usize) -> bool {
        if slot >= self.slots {
            return false;
        }
        let (hword, hbit) = locate_hold(self.index(slot));
        let Some(word) = self.holds_of(holder).and_then(|holds| holds.get(hword)) else {
            return false;
        };
        word.fetch_or(hbit, Ordering::AcqRel);
        true
    }

    /// Clear subscriber `holder`'s hold bit for `slot` (SHM-P2 / eviction). True when set.
    #[cfg(test)]
    pub(crate) fn clear(&self, slot: usize, holder: usize) -> bool {
        if slot >= self.slots {
            return false;
        }
        let index = self.index(slot);
        self.holds_of(holder).is_some_and(|holds| clear_hold(holds, index))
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
        self.holds_of(holder).map_or(0, reclaim_holds)
    }

    /// How many slots are free now (SHM-P3 reads).
    pub(crate) fn free_slots(&self) -> usize {
        (0..self.slots).filter(|slot| self.is_free(*slot)).count()
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use core::sync::atomic::AtomicU64;

    use super::{HOLDERS, Holds, Masks, clear_hold, hold_words, pub_flag_words};

    fn make(slots: usize, subscribers: usize) -> (Vec<AtomicU64>, Vec<AtomicU64>) {
        let pf = (0..pub_flag_words(slots)).map(|_| AtomicU64::new(0)).collect();
        let sh =
            (0..subscribers.saturating_mul(hold_words(slots))).map(|_| AtomicU64::new(0)).collect();
        (pf, sh)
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
        let (pf, sh) = make(70, 64);
        let masks = Masks::compact(&pf, &sh, 70, 64).expect("masks");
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
        let mut holds: Holds<'_> = [None; HOLDERS];
        holds[5] = Some(&region);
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
        let (pf, sh) = make(4, 3);
        let masks = Masks::compact(&pf, &sh, 4, 3).expect("masks");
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

    #[test]
    fn a_bit_or_slot_outside_the_masks_is_refused() {
        let (pf, sh) = make(1, 3);
        let masks = Masks::compact(&pf, &sh, 1, 3).expect("masks");
        assert!(!masks.set(1, 0), "no slot 1");
        assert!(!masks.set(0, 3), "no subscriber 3");
        assert!(Masks::compact(&pf[..0], &sh, 1, 3).is_none());
        assert!(Masks::compact(&pf, &sh[..2], 1, 3).is_none());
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
