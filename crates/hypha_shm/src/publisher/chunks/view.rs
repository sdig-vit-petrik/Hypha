//! The views of a port that the tests of this crate read.

use super::{Masks, Owner, Port, Reader, Ring, bit};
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
                    Owner::Reader(slot) => bit(slot),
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
        (0..self.readers.len())
            .filter(|slot| matches!(self.readers.get(*slot), Some(Reader::Waiting { .. })))
            .collect()
    }

    /// Make the next chunk take serial `serial`.
    pub(in crate::publisher) fn set_next_serial(&mut self, serial: u64) {
        self.next_serial = serial;
    }
}

/// A failed growth's next try is due after its wait on steady time; with a steady source that
/// failed it is due at once, so a refused subscriber is never left waiting for a clock.
#[test]
fn a_failed_try_is_due_after_its_wait_or_at_once_without_a_steady_time() {
    let mut retry = super::Retry::default();
    assert!(retry.due(Some(0)) && retry.due(None), "no failure: always due");
    retry.failed(Some(10), hypha_core::port::PortError::ResourceLimit);
    assert!(!retry.due(Some(10)), "not within its wait");
    assert!(retry.due(Some(10 + super::SECOND)), "after a second");
    assert!(retry.due(None), "a steady source that failed leaves it due");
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
