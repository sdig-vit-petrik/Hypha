//! The owner masks of a publisher's slots (`docs/architecture/shm-transport.md` §6.2).
//!
//! Each slot has a mask of `words_per_slot` 64-bit words: bit `j` for subscriber slot
//! `j`, then the loan bit, then the latch bit. A slot whose mask is zero is free.
//!
//! - SHM-P1: only the publisher sets bits, and only on a slot it claimed from zero.
//! - SHM-P2: a holder clears only its own bit, with a Release `fetch_and`.
//! - SHM-P3: the publisher reuses a slot only after an Acquire read of a zero mask, so
//!   every reader's last read of it happens before the publisher writes it again.
//! - SHM-P4: a dead or replaced subscriber `j` is reclaimed by clearing bit `j` in every
//!   mask.

use crate::atomic::{AtomicU64, Ordering};

/// The mask words of one slot of a stream that admits `subscribers` subscriber slots.
pub(crate) const fn words_per_slot(subscribers: usize) -> usize {
    subscribers.saturating_add(2).div_ceil(64)
}

/// The masks of every slot of one pool, viewed in place.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Masks<'a> {
    words: &'a [AtomicU64],
    per_slot: usize,
    /// The loan bit: the slot is lent to the publisher's caller.
    loan_bit: usize,
    /// The latch bit: the publisher keeps the slot for a late subscriber.
    latch_bit: usize,
}

/// Where bit `bit` of a mask lies: the word and the bit in it.
fn locate(bit: usize) -> (usize, u64) {
    let word = bit.checked_div(64).unwrap_or(0);
    let shift = u32::try_from(bit.checked_rem(64).unwrap_or(0)).unwrap_or(0);
    (word, 1_u64.checked_shl(shift).unwrap_or(0))
}

impl<'a> Masks<'a> {
    /// The masks of a pool in `words`, of a stream of `subscribers` subscriber slots.
    pub(crate) fn new(words: &'a [AtomicU64], subscribers: usize) -> Option<Self> {
        let per_slot = words_per_slot(subscribers);
        if per_slot == 0 || words.len().checked_rem(per_slot) != Some(0) {
            return None;
        }
        Some(Self {
            words,
            per_slot,
            loan_bit: subscribers,
            latch_bit: subscribers.saturating_add(1),
        })
    }

    /// How many slots the masks cover.
    pub(crate) fn slots(&self) -> usize {
        self.words.len().checked_div(self.per_slot).unwrap_or(0)
    }

    fn mask(&self, slot: usize) -> Option<&'a [AtomicU64]> {
        let start = slot.checked_mul(self.per_slot)?;
        self.words.get(start..start.checked_add(self.per_slot)?)
    }

    fn word(&self, slot: usize, bit: usize) -> Option<(&'a AtomicU64, u64)> {
        let (word, flag) = locate(bit);
        self.mask(slot)?.get(word).map(|word| (word, flag))
    }

    /// True when no one holds `slot` (SHM-P3: an Acquire read).
    pub(crate) fn is_free(&self, slot: usize) -> bool {
        self.mask(slot)
            .is_some_and(|mask| mask.iter().all(|word| word.load(Ordering::Acquire) == 0))
    }

    /// Publisher: claim a free `slot` for a loan. False when someone holds it.
    pub(crate) fn claim(&self, slot: usize) -> bool {
        self.is_free(slot) && self.set(slot, self.loan_bit)
    }

    /// Publisher: hand a loaned `slot` to its holders: subscriber bit `holder` for each
    /// given, and the latch bit when `latched`; then drop the loan bit. The loan bit is
    /// dropped last, so the mask is never zero in between.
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
            self.set(slot, self.latch_bit);
        }
        self.clear(slot, self.loan_bit);
    }

    /// Publisher: set `bit` of `slot` (SHM-P1). False for a bit outside the mask.
    pub(crate) fn set(&self, slot: usize, bit: usize) -> bool {
        let Some((word, flag)) = self.word(slot, bit) else { return false };
        word.fetch_or(flag, Ordering::AcqRel);
        true
    }

    /// A holder: clear its `bit` of `slot` (SHM-P2). True when the bit was set.
    pub(crate) fn clear(&self, slot: usize, bit: usize) -> bool {
        let Some((word, flag)) = self.word(slot, bit) else { return false };
        word.fetch_and(!flag, Ordering::Release) & flag != 0
    }

    /// Publisher: drop the loan of `slot` without sending it.
    pub(crate) fn unloan(&self, slot: usize) {
        self.clear(slot, self.loan_bit);
    }

    /// Publisher: stop latching `slot`.
    pub(crate) fn unlatch(&self, slot: usize) {
        self.clear(slot, self.latch_bit);
    }

    /// Publisher: reclaim subscriber slot `holder` in every mask (SHM-P4). Returns how many
    /// slots it held.
    pub(crate) fn reclaim(&self, holder: usize) -> usize {
        (0..self.slots()).filter(|slot| self.clear(*slot, holder)).count()
    }

    /// How many slots are free now.
    pub(crate) fn free_slots(&self) -> usize {
        (0..self.slots()).filter(|slot| self.is_free(*slot)).count()
    }
}

#[cfg(all(test, not(loom)))]
#[expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "a failed check stops the test with its message"
)]
mod tests {
    use core::sync::atomic::AtomicU64;

    use super::{Masks, words_per_slot};

    fn words(slots: usize, subscribers: usize) -> Vec<AtomicU64> {
        (0..slots.saturating_mul(words_per_slot(subscribers))).map(|_| AtomicU64::new(0)).collect()
    }

    #[test]
    fn a_mask_has_one_bit_per_subscriber_slot_and_two_more() {
        assert_eq!(words_per_slot(19), 1);
        assert_eq!(words_per_slot(62), 1);
        assert_eq!(words_per_slot(63), 2);
        assert_eq!(words_per_slot(259), 5);
    }

    /// SHM-P1..P3: a claimed slot is held until its last holder lets go.
    #[test]
    fn a_slot_is_free_again_only_when_every_holder_let_go() {
        let words = words(2, 70);
        let masks = Masks::new(&words, 70).expect("masks");
        assert_eq!(masks.slots(), 2);
        assert!(masks.claim(1));
        assert!(!masks.claim(1), "a loaned slot is not claimed twice");
        masks.hand_over(1, [0, 65], true);
        assert!(!masks.is_free(1));
        assert!(masks.clear(1, 0));
        assert!(!masks.clear(1, 0), "a holder clears its bit once");
        assert!(masks.clear(1, 65));
        assert!(!masks.is_free(1), "the latch still holds it");
        masks.unlatch(1);
        assert!(masks.is_free(1));
        assert_eq!(masks.free_slots(), 2);
    }

    /// SHM-P4: a dead subscriber's bits are cleared everywhere, the others' stay.
    #[test]
    fn a_dead_subscriber_is_reclaimed_in_every_mask() {
        let words = words(4, 3);
        let masks = Masks::new(&words, 3).expect("masks");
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
        let words = words(1, 3);
        let masks = Masks::new(&words, 3).expect("masks");
        assert!(!masks.set(1, 0), "no slot 1");
        assert!(!masks.set(0, 64), "no bit 64");
        assert!(Masks::new(&words[..0], 3).is_some_and(|masks| masks.slots() == 0));
    }

    /// A pool whose words are not a whole number of masks is no pool.
    #[test]
    fn a_pool_that_is_not_whole_masks_is_refused() {
        let words = words(2, 70);
        assert_eq!(words.len(), 4, "two words a slot");
        assert!(Masks::new(&words[..3], 70).is_none());
        assert!(Masks::new(&words[..1], 70).is_none());
        assert!(Masks::new(&words[..2], 70).is_some_and(|masks| masks.slots() == 1));
    }
}
