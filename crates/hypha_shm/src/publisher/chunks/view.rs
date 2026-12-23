//! The views of a port that the tests of this crate read.

use super::{Masks, Owner, Port, Reader, Ring};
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
                owners: match chunk.owner {
                    Owner::Reader(slot) => crate::layout::slot_bit(slot),
                    _ => 0,
                },
                base_chunk: chunk.owner == Owner::Base,
            })
            .collect()
    }

    /// The subscriber slot and generation of each region the port maps: the admitted
    /// subscribers', then those whose subscriber left and that wait for the release.
    pub(in crate::publisher) fn regions(&self) -> Vec<(usize, u64)> {
        let admitted = self.readers.iter().filter_map(|reader| match reader {
            Reader::Admitted { region, .. } => Some((region.slot, region.generation)),
            _ => None,
        });
        admitted
            .chain(self.departed.iter().map(|region| (region.slot, region.generation)))
            .collect()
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
        self.region(slot).map(|region| read(region.words()))
    }

    /// Set every hold word of every admitted subscriber's region to `value`: what a faulty
    /// subscriber can write. The loan and latch bits are on the publisher's heap.
    pub(in crate::publisher) fn set_all_holds(&self, value: u64) {
        for hold in self.holds().into_iter().flatten() {
            for word in hold.shared {
                word.store(value, crate::atomic::Ordering::Release);
            }
        }
    }

    pub(in crate::publisher) fn waiting_slots(&self) -> Vec<usize> {
        (0..self.readers.len())
            .filter(|slot| matches!(self.readers.get(*slot), Some(Reader::Waiting { .. })))
            .collect()
    }

    /// Why a chunk of one slot is refused when the port takes `more` chunks first, if it is.
    pub(in crate::publisher) fn refusal_after(&mut self, more: usize) -> Option<String> {
        self.shape(&vec![(0, 1); more], 1, 64, 8).err().map(|refused| refused.reason)
    }

    /// Make the next chunk take serial `serial`.
    pub(in crate::publisher) fn set_next_serial(&mut self, serial: u64) {
        self.next_serial = serial;
    }
}

/// A failed growth's next try is due after its wait on steady time, not before.
#[test]
fn a_failed_try_is_due_after_its_wait() {
    let mut retry = super::Retry::default();
    assert!(retry.due(0), "no failure: always due");
    retry.failed(10, hypha_core::port::PortError::ResourceLimit);
    assert!(!retry.due(10), "not within its wait");
    assert!(retry.due(10 + super::SECOND), "after a second");
}

/// A free range may end at the last index of the index space, not past it; it never
/// overlaps a used range.
#[test]
fn a_free_range_fits_the_index_space_to_its_last_index() {
    use crate::layout::INDEX_SPACE;
    let rows = [
        (vec![], 4, Some(0)),
        (vec![(0, INDEX_SPACE - 4)], 4, Some(INDEX_SPACE - 4)),
        (vec![(0, INDEX_SPACE - 4)], 5, None),
        (vec![(0, 3), (5, 2)], 2, Some(3)),
        (vec![(5, 2), (0, 3)], 3, Some(7)),
    ];
    for (used, slots, expected) in rows {
        assert_eq!(super::free_range(used.clone(), slots), expected, "{used:?} {slots}");
    }
}
