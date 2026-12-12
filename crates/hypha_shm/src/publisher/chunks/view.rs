//! The views of a port that the tests of this crate read.

use super::{Masks, Port, RANKS, Ring, rank_base, rank_of};
use crate::atomic::AtomicU64;

impl Port {
    /// The masks of every chunk.
    pub(in crate::publisher) fn chunk_masks(&self) -> impl Iterator<Item = Masks<'_>> + '_ {
        self.chunks.iter().filter_map(|chunk| self.masks(chunk))
    }

    pub(in crate::publisher) fn chunk_infos(&self) -> Vec<crate::publisher::tests::ChunkInfo> {
        self.chunks
            .iter()
            .map(|chunk| crate::publisher::tests::ChunkInfo {
                serial: chunk.serial(),
                base: chunk.file.shape.base,
                slots: chunk.file.shape.slots,
                slot_size: chunk.file.shape.slot_size,
                owners: chunk.owners,
                base_chunk: chunk.base,
            })
            .collect()
    }

    pub(in crate::publisher) fn ranks(&self) -> Vec<usize> {
        (0..RANKS).filter(|rank| self.regions.get(*rank).is_some_and(Option::is_some)).collect()
    }

    pub(in crate::publisher) fn with_ring<R>(
        &self,
        slot: usize,
        read: impl FnOnce(&Ring<'_>) -> R,
    ) -> Option<R> {
        self.ring(slot).map(|ring| read(&ring))
    }

    pub(in crate::publisher) fn with_region<R>(
        &self,
        slot: usize,
        read: impl FnOnce(&[AtomicU64]) -> R,
    ) -> Option<R> {
        let region = self.region(slot)?;
        let stride = crate::layout::region_stride(self.page).checked_div(crate::layout::WORD)?;
        let start = slot.checked_sub(rank_base(rank_of(slot)))?.checked_mul(stride)?;
        region.words().get(start..start.checked_add(stride)?).map(read)
    }

    pub(in crate::publisher) fn set_all_masks(&self, value: u64) {
        use crate::atomic::Ordering;
        for chunk in &self.chunks {
            for word in &chunk.file.flags {
                word.store(value, Ordering::Release);
            }
        }
        for holds in self.holds().into_iter().flatten() {
            for word in holds {
                word.store(value, Ordering::Release);
            }
        }
    }

    pub(in crate::publisher) fn waiting_slots(&self) -> Vec<usize> {
        self.waiting().map(|(slot, ..)| slot).collect()
    }
}
