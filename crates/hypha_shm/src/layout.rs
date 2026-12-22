//! The byte layout of a stream's control segment and of a publisher port's chunks
//! (`docs/architecture/shm-transport.md` §5.2, §6.1). Every field is a little-endian 64-bit
//! word; a segment or chunk is written whole into a fresh file before it is renamed into
//! place, so no process maps a half-written one.

use hypha_wire::frame::FrameHeader;

use crate::masks::hold_words;
use crate::ring::ring_words;

/// The magic word of a control segment: `HYCTL006`.
pub(crate) const CONTROL_MAGIC: u64 = u64::from_le_bytes(*b"HYCTL006");

/// The magic word of a slot chunk: `HYSLT001`.
pub(crate) const SLOT_CHUNK_MAGIC: u64 = u64::from_le_bytes(*b"HYSLT001");

/// The bytes of a word.
pub(crate) const WORD: usize = 8;

/// The header words of a control segment.
pub(crate) mod control {
    /// The magic word.
    pub(crate) const MAGIC: usize = 0;
    /// Entries of the publisher table: the publishers a stream admits.
    pub(crate) const MAX_PUBLISHERS: usize = 1;
    /// Subscriber slots the stream admits.
    pub(crate) const SUBSCRIBERS: usize = 2;
    /// The deepest queue a subscriber may ask for: the capacity of every ring.
    pub(crate) const MAX_DEPTH: usize = 3;
    /// The schema hash of the stream.
    pub(crate) const SCHEMA_HASH: usize = 4;
    /// Bumped on every change of the publisher table.
    pub(crate) const PUBLISHER_EPOCH: usize = 5;
    /// Bumped on every change of the subscriber table.
    pub(crate) const SUBSCRIBER_EPOCH: usize = 6;
    /// The bytes of text: the stream name and the creator, one a line.
    pub(crate) const TEXT_LEN: usize = 7;
    /// Header words.
    pub(crate) const HEADER_WORDS: usize = 16;
    /// The words of the text area: 1 KiB.
    pub(crate) const TEXT_WORDS: usize = 128;
    /// The words of one publisher entry.
    pub(crate) const PUBLISHER_WORDS: usize = 4;
    /// The words of one subscriber entry.
    pub(crate) const SUBSCRIBER_WORDS: usize = 8;
}

/// The words of a publisher entry.
pub(crate) mod publisher_entry {
    /// [`super::PortState`].
    pub(crate) const STATE: usize = 0;
    /// The node that owns the port.
    pub(crate) const NODE: usize = 1;
    /// The port's id: its chunks are `p<id>.*`.
    pub(crate) const PORT: usize = 2;
    /// Bit `j` set while subscriber slot `j` is admitted at the generation the publisher saw
    /// (`SHM-K3`). Written by the publisher without the registry lock.
    pub(crate) const ADMITTED: usize = 3;

    use super::PortState;
    use crate::atomic::{AtomicU64, Ordering};

    /// Read the entry in `words`, when not free: its state, node and port. Writers change
    /// an entry under the registry lock alone; this reader takes no lock. It reads `PORT`
    /// and `STATE` before and after `NODE`, and reads again when either changed, so an entry
    /// freed and taken for another port during the read never gives a mix of the two.
    /// `None` after 16 changed reads.
    pub(crate) fn read(words: &[AtomicU64]) -> Option<(PortState, u64, u64)> {
        let read = |field: usize| words.get(field).map_or(0, |word| word.load(Ordering::Acquire));
        // COVERAGE: the retry runs out only when the entry changes between its two reads
        // sixteen times in a row, which needs another process that rewrites it without
        // pause; one thread cannot stage that. The entry is then left out of the listing.
        for _ in 0..16 {
            let port = read(PORT);
            let state = PortState::of(read(STATE));
            if state == PortState::Free {
                return None;
            }
            let node = read(NODE);
            if PortState::of(read(STATE)) == state && read(PORT) == port {
                return Some((state, node, port));
            }
        }
        None
    }

    /// Writer: take the free entry in `words` for `port` on `node`, no subscriber admitted.
    /// `STATE` is stored last, so a reader that sees the entry active sees
    /// all its fields.
    pub(crate) fn take(words: &[AtomicU64], node: u64, port: u64) {
        for (field, value) in
            [(NODE, node), (PORT, port), (ADMITTED, 0), (STATE, PortState::Active.word())]
        {
            if let Some(word) = words.get(field) {
                word.store(value, Ordering::Release);
            }
        }
    }

    /// Writer: set the state of the entry in `words`; `Free` removes it.
    pub(crate) fn set_state(words: &[AtomicU64], state: PortState) {
        if let Some(word) = words.get(STATE) {
            word.store(state.word(), Ordering::Release);
        }
    }
}

/// The words of a subscriber entry.
pub(crate) mod subscriber_entry {
    /// [`super::PortState`].
    pub(crate) const STATE: usize = 0;
    /// Bumped each time the entry is taken; rings are set up per generation.
    pub(crate) const GENERATION: usize = 1;
    /// The node that owns the port.
    pub(crate) const NODE: usize = 2;
    /// The port's id.
    pub(crate) const PORT: usize = 3;
    /// The depth of the subscriber's queues.
    pub(crate) const DEPTH: usize = 4;
    /// The chunk hint: a publisher bumps it after it admits this entry and after it releases
    /// a file (`SHM-K4`). Written by publishers without the registry lock.
    pub(crate) const CHUNKS: usize = 5;
    /// The id of the `WaitSet` to wake, 0 for none.
    pub(crate) const WAKER: usize = 6;
    /// 1 while a wake-up is pending.
    pub(crate) const PENDING: usize = 7;

    use super::PortState;
    use crate::atomic::{AtomicU64, Ordering};

    /// The fields of an active entry, read as one snapshot.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) struct Snapshot {
        pub(crate) generation: u64,
        pub(crate) node: u64,
        pub(crate) port: u64,
        pub(crate) depth: u64,
    }

    /// Read the entry in `words`, when active. Writers change an entry under the registry
    /// lock alone; this reader takes no lock. It reads `GENERATION` and `STATE` before and
    /// after the fields, and reads again when either changed, so a remove and re-add during
    /// the read never gives a mix of two entries. `None` after 16 changed reads.
    pub(crate) fn read(words: &[AtomicU64]) -> Option<Snapshot> {
        let read = |field: usize| words.get(field).map_or(0, |word| word.load(Ordering::Acquire));
        // Each attempt ends the read with `Some(answer)`, or gives `None` to read again. Only a
        // remove and re-add during the read makes it read again, which one thread cannot stage
        // (the loom model of that remove does); 16 of them in a row count as not active.
        (0..16)
            .find_map(|_| {
                let generation = read(GENERATION);
                if PortState::of(read(STATE)) != PortState::Active {
                    return Some(None);
                }
                let (node, port, depth) = (read(NODE), read(PORT), read(DEPTH));
                let unchanged = PortState::of(read(STATE)) == PortState::Active
                    && read(GENERATION) == generation;
                unchanged.then_some(Some(Snapshot { generation, node, port, depth }))
            })
            .flatten()
    }

    /// Writer: take the free entry in `words` for a port; its new generation, never 0 (a
    /// ring of generation 0 has no subscriber), stored as it is returned. The generation
    /// is stored before the fields and the fields before `STATE`, so a reader that sees a
    /// new field sees the new generation, and one that sees the entry active sees the
    /// fields. Writers hold the registry lock, so the generation is not raced.
    pub(crate) fn take(words: &[AtomicU64], node: u64, port: u64, depth: u64) -> u64 {
        let generation = words.get(GENERATION).map_or(1, |word| {
            let next = word.load(Ordering::Acquire).wrapping_add(1).max(1);
            word.store(next, Ordering::Release);
            next
        });
        for (field, value) in [
            (NODE, node),
            (PORT, port),
            (DEPTH, depth),
            (WAKER, 0),
            (PENDING, 0),
            (STATE, PortState::Active.word()),
        ] {
            if let Some(word) = words.get(field) {
                word.store(value, Ordering::Release);
            }
        }
        generation
    }

    /// Writer: free the entry in `words` and stop its wake-ups.
    pub(crate) fn free(words: &[AtomicU64]) {
        for field in [STATE, WAKER] {
            if let Some(word) = words.get(field) {
                word.store(0, Ordering::Release);
            }
        }
    }
}

/// The state of a table entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub(crate) enum PortState {
    /// No port.
    Free = 0,
    /// A live port.
    Active = 1,
}

impl PortState {
    /// The encoded word for this port state.
    pub(crate) const fn word(self) -> u64 {
        match self {
            Self::Free => 0,
            Self::Active => 1,
        }
    }

    /// The state a word names; `Free` for any other value.
    pub(crate) const fn of(word: u64) -> Self {
        match word {
            1 => Self::Active,
            _ => Self::Free,
        }
    }
}

/// The bit of subscriber slot `slot` in a word of slots, as `ADMITTED` holds it. A stream
/// has 64 subscriber slots: a slot past them is a broken invariant.
pub(crate) fn slot_bit(slot: usize) -> u64 {
    u32::try_from(slot)
        .ok()
        .and_then(|shift| 1_u64.checked_shl(shift))
        .unwrap_or_else(|| hypha_sys::fail_stop("a subscriber slot past the 64 of a stream"))
}

/// The shape of a control segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ControlShape {
    pub(crate) max_publishers: usize,
    pub(crate) subscribers: usize,
}

impl ControlShape {
    /// The first word of the publisher table.
    #[expect(clippy::unused_self, reason = "read like the other offsets")]
    pub(crate) const fn publishers_at(&self) -> usize {
        control::HEADER_WORDS.saturating_add(control::TEXT_WORDS)
    }

    /// The first word of the subscriber table.
    pub(crate) const fn subscribers_at(&self) -> usize {
        self.publishers_at()
            .saturating_add(self.max_publishers.saturating_mul(control::PUBLISHER_WORDS))
    }

    /// The words of the whole segment.
    pub(crate) const fn words(&self) -> usize {
        self.subscribers_at()
            .saturating_add(self.subscribers.saturating_mul(control::SUBSCRIBER_WORDS))
    }
}

/// The header words of a slot chunk, `p<id>.s<serial>`: written before its rename and never
/// changed. A subscriber reads them once with `read_exact_at`.
pub(crate) mod chunk {
    /// The magic word.
    pub(crate) const MAGIC: usize = 0;
    /// The port's id.
    pub(crate) const PORT: usize = 1;
    /// The chunk's serial, from 1, never reused within the port.
    pub(crate) const SERIAL: usize = 2;
    /// The global index of the chunk's first slot.
    pub(crate) const BASE: usize = 3;
    /// Slots in the chunk.
    pub(crate) const SLOTS: usize = 4;
    /// Bytes of one slot.
    pub(crate) const SLOT_SIZE: usize = 5;
    /// The largest payload a slot holds.
    pub(crate) const MAX_PAYLOAD: usize = 6;
    /// The bytes of the header: slot 0 starts here.
    pub(crate) const HEADER_BYTES: usize = 64;
}

/// The global indices of a port: every slot chunk takes a range of them.
pub(crate) const INDEX_SPACE: usize = 32_768;

/// The bits of a ring entry that hold the global index; the serial is above them.
pub(crate) const INDEX_BITS: u32 = 16;

/// The most chunks a port holds at once: the base and the unit chunks of a topic with every
/// subscriber slot taken, in the class that ends and in the one a growth makes.
pub(crate) const MAX_CHUNKS: usize =
    hypha_core::port::qos::MAX_SUBSCRIBERS.saturating_add(1).saturating_mul(2);

/// The largest serial a ring entry carries.
pub(crate) const MAX_SERIAL: u64 = (1_u64 << 48).saturating_sub(1);

/// The ring entry that names global `index` of the chunk of `serial`; never 0.
pub(crate) fn entry(serial: u64, index: usize) -> u64 {
    let index = u64::try_from(index).unwrap_or(u64::MAX) & INDEX_MASK;
    // The shift is a constant below 64: it never wraps.
    serial.wrapping_shl(INDEX_BITS) | index
}

/// The bits of the index in a ring entry.
const INDEX_MASK: u64 = (1_u64 << INDEX_BITS).saturating_sub(1);

/// The serial and the global index a ring entry names.
pub(crate) fn decode(entry: u64) -> (u64, usize) {
    let index = usize::try_from(entry & INDEX_MASK).unwrap_or(usize::MAX);
    (entry.wrapping_shr(INDEX_BITS), index)
}

/// The entries of every ring: the deepest queue a subscriber may ask for.
pub(crate) const RING_CAPACITY: usize = 256;

/// The words of a subscriber region: its ring, then its hold bitset over the index space.
pub(crate) const REGION_WORDS: usize = RING_WORDS.saturating_add(hold_words(INDEX_SPACE));

/// The words of a region before its hold bitset: the ring.
pub(crate) const RING_WORDS: usize = ring_words(RING_CAPACITY);

/// The bytes of a subscriber region file on pages of `page` bytes: its words rounded up to
/// a page.
pub(crate) const fn region_bytes(page: usize) -> usize {
    let page = if page == 0 { WORD } else { page };
    REGION_WORDS.saturating_mul(WORD).div_ceil(page).saturating_mul(page)
}

/// The bytes of a slot that holds `payload` bytes: the frame header and the payload,
/// aligned to a word.
pub(crate) fn slot_size(payload: usize) -> usize {
    FrameHeader::ENCODED_LEN.saturating_add(payload).div_ceil(WORD).saturating_mul(WORD)
}

/// The bytes of a slot chunk of `slots` slots of `slot_size` bytes: its header and slots.
pub(crate) fn chunk_bytes(slots: usize, slot_size: usize) -> usize {
    slots.saturating_mul(slot_size).saturating_add(chunk::HEADER_BYTES)
}

#[cfg(all(test, not(loom)))]
mod tests {
    use super::{ControlShape, REGION_WORDS, control, decode, entry, region_bytes, slot_size};

    #[test]
    fn a_slot_holds_the_frame_header_and_the_payload_aligned_to_a_word() {
        assert_eq!(slot_size(0), 56);
        assert_eq!(slot_size(1), 64);
        assert_eq!(slot_size(8), 64);
        assert_eq!(slot_size(50_000), 50_056);
    }

    #[test]
    fn the_control_segment_has_912_words() {
        let shape = ControlShape { max_publishers: 64, subscribers: 64 };
        assert_eq!(shape.publishers_at(), control::HEADER_WORDS + control::TEXT_WORDS);
        assert_eq!(shape.subscribers_at(), shape.publishers_at() + 64 * 4);
        assert_eq!(shape.words(), 912);
    }

    /// A region is 6176 bytes: 8 KiB on 4 KiB pages, one page on 16 and 64 KiB pages.
    #[test]
    fn a_region_is_its_ring_and_a_bitset_of_the_index_space_rounded_to_a_page() {
        assert_eq!(REGION_WORDS * 8, 6176);
        assert_eq!(region_bytes(4096), 8192);
        assert_eq!(region_bytes(16_384), 16_384);
        assert_eq!(region_bytes(65_536), 65_536);
    }

    #[test]
    fn a_ring_entry_carries_the_serial_and_the_global_index() {
        for (serial, index) in [(1, 0), (2, 32_767), ((1_u64 << 48) - 1, 16_128)] {
            let word = entry(serial, index);
            assert_ne!(word, 0, "entry 0 never occurs");
            assert_eq!(decode(word), (serial, index));
        }
    }
}
