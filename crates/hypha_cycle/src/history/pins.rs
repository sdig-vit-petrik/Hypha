//! Which samples read in place keep their transport slot (#255): the ledger of one source.
//!
//! A source reads a large sample in its subscriber's slot instead of copying it into the
//! history. The subscriber has few slots: a drain first gives back the slots of the samples
//! its binding does not read again, and copies the oldest out when a receive finds no slot
//! free.

use std::sync::{Arc, Weak};

use super::PinnedPayload;

/// The samples of one source that are still in place, oldest first.
#[derive(Default)]
pub struct PinLedger {
    pins: Vec<Weak<PinnedPayload>>,
}

impl PinLedger {
    /// Track `payload`, read in place.
    pub fn track(&mut self, payload: &Arc<PinnedPayload>) {
        self.pins.push(Arc::downgrade(payload));
    }

    /// The samples tracked whose bytes are still in their slot.
    #[must_use]
    pub fn in_place(&self) -> usize {
        self.pins.iter().filter(|pin| pin.upgrade().is_some_and(|pin| pin.in_place())).count()
    }

    /// True when no sample is in place.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pins.is_empty()
    }

    /// Give back the slot of each sample a queued binding took.
    pub fn release_taken(&mut self) {
        self.release(PinnedPayload::is_taken);
    }

    /// Give back the slot of each sample a `Latest` binding does not read again: it does not
    /// hold it as its value, and it is not `newest`, which it reads next when nothing newer
    /// arrives.
    pub fn release_superseded(&mut self, newest: Option<&Arc<PinnedPayload>>) {
        self.release(|pin| {
            let is_newest = newest.is_some_and(|newest| std::ptr::eq(Arc::as_ptr(newest), pin));
            !pin.is_held() && !is_newest
        });
    }

    /// Give back the slot of each sample in place that is `spent`, and forget every sample
    /// that is not in place any more.
    fn release(&mut self, spent: impl Fn(&PinnedPayload) -> bool) {
        self.pins.retain(|pin| {
            pin.upgrade()
                .filter(|pin| pin.in_place())
                .is_some_and(|pin| !(spent(&pin) && pin.release()))
        });
    }

    /// Copy the oldest sample in place out of its slot. False when none is in place.
    pub fn copy_oldest(&mut self) -> bool {
        let copied =
            self.pins.iter().position(|pin| pin.upgrade().is_some_and(|pin| pin.copy_out()));
        let gone = copied.map_or(self.pins.len(), |at| at.saturating_add(1));
        self.pins.drain(..gone);
        copied.is_some()
    }
}
