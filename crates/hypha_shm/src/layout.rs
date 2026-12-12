//! The byte layout of a stream's control segment and of a publisher's segment
//! (`docs/architecture/shm-transport.md` §5.2, §6.1). Every field is a little-endian 64-bit
//! word; a segment is written whole into a fresh file before it is renamed into place, so
//! no process maps a half-written one.

use hypha_wire::frame::FrameHeader;

use crate::masks::{hold_words, pub_flag_words};
use crate::ring::ring_words;

/// The magic word of a control segment: `HYCTL002`.
pub(crate) const CONTROL_MAGIC: u64 = u64::from_le_bytes(*b"HYCTL002");

/// The magic word of a publisher segment: `HYPUB002`.
pub(crate) const PUBLISHER_MAGIC: u64 = u64::from_le_bytes(*b"HYPUB002");

/// The bytes of a word.
pub(crate) const WORD: usize = 8;

/// The header words of a control segment.
pub(crate) mod control {
    /// The magic word.
    pub(crate) const MAGIC: usize = 0;
    /// Publishers the stream admits.
    pub(crate) const MAX_PUBLISHERS: usize = 1;
    /// Subscriber slots the stream admits, observers included.
    pub(crate) const SUBSCRIBERS: usize = 2;
    /// The deepest queue of the stream's policy: the capacity of every ring.
    pub(crate) const MAX_DEPTH: usize = 3;
    /// The schema hash of the stream.
    pub(crate) const SCHEMA_HASH: usize = 4;
    /// Bumped on every change of the publisher table.
    pub(crate) const PUBLISHER_EPOCH: usize = 5;
    /// Bumped on every change of the subscriber table.
    pub(crate) const SUBSCRIBER_EPOCH: usize = 6;
    /// The bytes of text: the stream name, the policy stamp and the creator, one a line.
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
    /// The port's id: its segment is `p<id>`.
    pub(crate) const PORT: usize = 2;
    /// Stable logical publisher identity across pool growth (#761).
    pub(crate) const PUBLISHER: usize = 3;

    use super::PortState;
    use crate::atomic::{AtomicU64, Ordering};

    /// Read the entry in `words`, when not free: its state, node, port, and publisher id.
    /// Writers change an entry under the registry lock alone; this reader takes no lock. It
    /// reads `PORT` and `STATE` before and after `NODE` and `PUBLISHER`, and reads again when
    /// either changed, so an entry freed and taken for another port during the read never
    /// gives a mix of the two. `None` after 16 changed reads.
    pub(crate) fn read(words: &[AtomicU64]) -> Option<(PortState, u64, u64, u64)> {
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
            let publisher = read(PUBLISHER);
            if PortState::of(read(STATE)) == state && read(PORT) == port {
                return Some((state, node, port, publisher));
            }
        }
        None
    }

    /// Writer: take the free entry in `words` for `port` of logical `publisher` on `node`.
    /// `STATE` is stored last, so a reader that sees the entry active sees all its fields.
    pub(crate) fn take(words: &[AtomicU64], node: u64, port: u64, publisher: u64) {
        for (field, value) in
            [(NODE, node), (PORT, port), (PUBLISHER, publisher), (STATE, PortState::Active.word())]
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
    /// 1 for an undeclared subscriber (an observer).
    pub(crate) const OBSERVER: usize = 5;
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
        pub(crate) observer: bool,
    }

    /// Read the entry in `words`, when active. Writers change an entry under the registry
    /// lock alone; this reader takes no lock. It reads `GENERATION` and `STATE` before and
    /// after the fields, and reads again when either changed, so a remove and re-add during
    /// the read never gives a mix of two entries. `None` after 16 changed reads.
    pub(crate) fn read(words: &[AtomicU64]) -> Option<Snapshot> {
        let read = |field: usize| words.get(field).map_or(0, |word| word.load(Ordering::Acquire));
        for _ in 0..16 {
            let generation = read(GENERATION);
            if PortState::of(read(STATE)) != PortState::Active {
                return None;
            }
            let (node, port, depth) = (read(NODE), read(PORT), read(DEPTH));
            let observer = read(OBSERVER) != 0;
            // COVERAGE: only a remove and re-add during the read fails this check, which one
            // thread cannot stage; the loom model of that remove does. The read retries.
            if PortState::of(read(STATE)) == PortState::Active && read(GENERATION) == generation {
                return Some(Snapshot { generation, node, port, depth, observer });
            }
        }
        // COVERAGE: sixteen removes and re-adds during sixteen reads need a writer that does
        // nothing else; the entry then counts as not active until the next read.
        None
    }

    /// Writer: take the free entry in `words` for a port; its new generation, never 0 (a
    /// ring of generation 0 has no subscriber), stored as it is returned. The generation
    /// is stored before the fields and the fields before `STATE`, so a reader that sees a
    /// new field sees the new generation, and one that sees the entry active sees the
    /// fields. Writers hold the registry lock, so the generation is not raced.
    pub(crate) fn take(
        words: &[AtomicU64],
        node: u64,
        port: u64,
        depth: u64,
        observer: bool,
    ) -> u64 {
        let generation = words.get(GENERATION).map_or(1, |word| {
            let next = word.load(Ordering::Acquire).wrapping_add(1).max(1);
            word.store(next, Ordering::Release);
            next
        });
        for (field, value) in [
            (NODE, node),
            (PORT, port),
            (DEPTH, depth),
            (OBSERVER, u64::from(observer)),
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
    /// A publisher port replaced by a larger one (growth): its queued samples are still
    /// read, it sends no more.
    Retired = 2,
}

impl PortState {
    /// The encoded word for this port state.
    pub(crate) const fn word(self) -> u64 {
        match self {
            Self::Free => 0,
            Self::Active => 1,
            Self::Retired => 2,
        }
    }

    /// The state a word names; `Free` for any other value.
    pub(crate) const fn of(word: u64) -> Self {
        match word {
            1 => Self::Active,
            2 => Self::Retired,
            _ => Self::Free,
        }
    }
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

/// The header words of a publisher segment.
pub(crate) mod segment {
    /// The magic word.
    pub(crate) const MAGIC: usize = 0;
    /// Slots in the pool.
    pub(crate) const SLOTS: usize = 1;
    /// Bytes of one slot.
    pub(crate) const SLOT_SIZE: usize = 2;
    /// Subscriber slots of the stream.
    pub(crate) const SUBSCRIBERS: usize = 3;
    /// Entries of each ring.
    pub(crate) const RING_CAPACITY: usize = 4;
    /// The byte offset of the payload: the size of the control part.
    pub(crate) const PAYLOAD_OFFSET: usize = 5;
    /// Byte stride of each page-aligned per-subscriber control region (`HYPUB002`).
    pub(crate) const SUB_REGION_BYTES: usize = 6;
    /// The largest payload a slot holds.
    pub(crate) const MAX_PAYLOAD: usize = 7;
    /// Header words.
    pub(crate) const HEADER_WORDS: usize = 16;
}

/// The bytes of a slot that holds `payload` bytes: the frame header and the payload,
/// aligned to a word.
pub(crate) fn slot_size(payload: usize) -> usize {
    FrameHeader::ENCODED_LEN.saturating_add(payload).div_ceil(WORD).saturating_mul(WORD)
}

/// The shape of a publisher segment (`HYPUB002`: page-aligned publisher control + one
/// page-aligned control region per subscriber + page-aligned payload).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SegmentShape {
    pub(crate) slots: usize,
    pub(crate) slot_size: usize,
    pub(crate) subscribers: usize,
    pub(crate) ring_capacity: usize,
    /// The page size of the host: every region starts on a page boundary.
    pub(crate) page: usize,
}

impl SegmentShape {
    /// First word of publisher-private loan/latch flags (inside page 0).
    #[expect(clippy::unused_self, reason = "read like the other offsets")]
    pub(crate) const fn pub_flags_at(&self) -> usize {
        segment::HEADER_WORDS
    }

    /// Words of publisher-private loan/latch flags (2 bits per slot).
    pub(crate) const fn pub_flag_words(&self) -> usize {
        pub_flag_words(self.slots)
    }

    /// Bytes of the publisher-private control region (header + `pub_flags`, rounded up to a
    /// host page). Subscribers never map this region writable.
    pub(crate) fn pub_region_bytes(&self) -> usize {
        let words = self.pub_flags_at().saturating_add(self.pub_flag_words());
        let bytes = words.saturating_mul(WORD);
        let page = self.page.max(WORD);
        bytes.div_ceil(page).saturating_mul(page)
    }

    /// Words of one subscriber's ring.
    pub(crate) const fn ring_words(&self) -> usize {
        ring_words(self.ring_capacity)
    }

    /// Words of one subscriber's private hold bitset (1 bit per slot).
    pub(crate) const fn hold_words(&self) -> usize {
        hold_words(self.slots)
    }

    /// Bytes of one subscriber's page-aligned control region (its ring + hold bitset).
    pub(crate) fn sub_region_bytes(&self) -> usize {
        let words = self.ring_words().saturating_add(self.hold_words());
        let bytes = words.saturating_mul(WORD);
        let page = self.page.max(WORD);
        bytes.div_ceil(page).saturating_mul(page)
    }

    /// Words of one subscriber's page-aligned control region.
    pub(crate) fn sub_region_words(&self) -> usize {
        self.sub_region_bytes().checked_div(WORD).unwrap_or(0)
    }

    /// Byte offset of subscriber `index`'s isolated control region.
    pub(crate) fn sub_offset(&self, index: usize) -> Option<usize> {
        (index < self.subscribers)
            .then(|| {
                self.pub_region_bytes().checked_add(index.checked_mul(self.sub_region_bytes())?)
            })
            .flatten()
    }

    /// Word index of subscriber `index`'s ring inside the publisher's full control mapping.
    #[cfg(test)]
    pub(crate) fn sub_ring_word(&self, index: usize) -> Option<usize> {
        self.sub_offset(index)?.checked_div(WORD)
    }

    /// Word index of subscriber `index`'s hold bitset inside the publisher's full control mapping.
    #[cfg(test)]
    pub(crate) fn sub_holds_word(&self, index: usize) -> Option<usize> {
        self.sub_ring_word(index)?.checked_add(self.ring_words())
    }

    /// The byte offset of the payload: right after the last subscriber control region.
    pub(crate) fn payload_offset(&self) -> usize {
        self.pub_region_bytes()
            .saturating_add(self.subscribers.saturating_mul(self.sub_region_bytes()))
    }

    /// The bytes of the payload part.
    pub(crate) const fn payload_bytes(&self) -> usize {
        self.slots.saturating_mul(self.slot_size)
    }

    /// The bytes of the whole segment.
    pub(crate) fn total_bytes(&self) -> usize {
        self.payload_offset().saturating_add(self.payload_bytes())
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use super::{ControlShape, SegmentShape, control, slot_size};

    #[test]
    fn a_slot_holds_the_frame_header_and_the_payload_aligned_to_a_word() {
        assert_eq!(slot_size(0), 56);
        assert_eq!(slot_size(1), 64);
        assert_eq!(slot_size(8), 64);
        assert_eq!(slot_size(50_000), 50_056);
    }

    #[test]
    fn the_tables_and_per_subscriber_regions_are_page_aligned() {
        let shape = ControlShape { max_publishers: 8, subscribers: 19 };
        assert_eq!(shape.publishers_at(), control::HEADER_WORDS + control::TEXT_WORDS);
        assert_eq!(shape.subscribers_at(), shape.publishers_at() + 8 * 4);
        assert_eq!(shape.words(), shape.subscribers_at() + 19 * 8);
        let segment = SegmentShape {
            slots: 649,
            slot_size: 64,
            subscribers: 19,
            ring_capacity: 32,
            page: 4096,
        };
        // Header (16) + pub_flags (ceil(649/32) = 21) = 37 words = 296 bytes -> 1 page (4096).
        assert_eq!(segment.pub_region_bytes(), 4096);
        // Per subscriber: ring (36) + holds (ceil(649/64) = 11) = 47 words = 376 bytes -> 1 page.
        assert_eq!(segment.sub_region_bytes(), 4096);
        assert_eq!(segment.sub_offset(0), Some(4096));
        assert_eq!(segment.sub_offset(18), Some(4096 + 18 * 4096));
        assert_eq!(segment.sub_offset(19), None);
        assert_eq!(segment.payload_offset(), 20 * 4096);
        assert_eq!(segment.total_bytes(), 20 * 4096 + 649 * 64);
    }
}
