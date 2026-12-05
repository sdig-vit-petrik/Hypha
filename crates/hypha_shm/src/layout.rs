//! The byte layout of a stream's control segment and of a publisher's segment
//! (`docs/design/shm-transport.md` §5.2, §6.1). Every field is a little-endian 64-bit
//! word; a segment is written whole into a fresh file before it is renamed into place, so
//! no process maps a half-written one.

use hypha_wire::frame::{FrameHeader, FrameMetadata};

use crate::masks::words_per_slot;
use crate::ring::ring_words;

/// The magic word of a control segment: `HYCTL001`.
pub(crate) const CONTROL_MAGIC: u64 = u64::from_le_bytes(*b"HYCTL001");

/// The magic word of a publisher segment: `HYPUB001`.
pub(crate) const PUBLISHER_MAGIC: u64 = u64::from_le_bytes(*b"HYPUB001");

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
            (STATE, PortState::Active as u64),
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
    /// The latched slot plus one; 0 for none.
    pub(crate) const LATCH: usize = 6;
    /// The largest payload a slot holds.
    pub(crate) const MAX_PAYLOAD: usize = 7;
    /// Header words.
    pub(crate) const HEADER_WORDS: usize = 16;
}

/// The bytes of the frame header at the start of every slot: the `hypha_wire` header.
pub(crate) const FRAME_HEADER_BYTES: usize = 56;

/// Write `header` into the first [`FRAME_HEADER_BYTES`] of `slot`, little-endian: magic,
/// flags, the five metadata words, the CRC and `payload_len`.
pub(crate) fn encode_header(header: &FrameHeader, slot: &mut [u8]) {
    let m = header.metadata;
    let words: [&[u8]; 9] = [
        &header.magic.to_le_bytes(),
        &header.flags.to_le_bytes(),
        &m.schema_hash.to_le_bytes(),
        &m.publisher_id.to_le_bytes(),
        &m.sequence.to_le_bytes(),
        &m.transport_sent_nanos.to_le_bytes(),
        &m.framework_sent_nanos.to_le_bytes(),
        &header.crc.to_le_bytes(),
        &header.payload_len.to_le_bytes(),
    ];
    let mut at = 0_usize;
    for word in words {
        let end = at.saturating_add(word.len());
        if let Some(target) = slot.get_mut(at..end) {
            target.copy_from_slice(word);
        }
        at = end;
    }
}

/// The header [`encode_header`] wrote at the start of `slot`; zeros for a short slot,
/// which the frame check refuses.
pub(crate) fn decode_header(slot: &[u8]) -> FrameHeader {
    let mut at = 0_usize;
    let mut take = |len: usize| {
        let end = at.saturating_add(len);
        let bytes = slot.get(at..end).unwrap_or_default();
        at = end;
        let mut word = [0_u8; 8];
        if let Some(target) = word.get_mut(..bytes.len()) {
            target.copy_from_slice(bytes);
        }
        u64::from_le_bytes(word)
    };
    let narrow = |value: u64| u32::try_from(value).unwrap_or(0);
    let magic = narrow(take(4));
    let flags = narrow(take(4));
    let metadata = FrameMetadata {
        schema_hash: take(8),
        publisher_id: take(8),
        sequence: take(8),
        transport_sent_nanos: take(8),
        framework_sent_nanos: take(8),
    };
    let crc = narrow(take(4));
    let payload_len = narrow(take(4));
    FrameHeader { magic, flags, metadata, payload_len, crc }
}

/// The bytes of a slot that holds `payload` bytes: the frame header and the payload,
/// aligned to a word.
pub(crate) fn slot_size(payload: usize) -> usize {
    FRAME_HEADER_BYTES.saturating_add(payload).div_ceil(WORD).saturating_mul(WORD)
}

/// The shape of a publisher segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SegmentShape {
    pub(crate) slots: usize,
    pub(crate) slot_size: usize,
    pub(crate) subscribers: usize,
    pub(crate) ring_capacity: usize,
    /// The page size of the host: the payload starts on a page.
    pub(crate) page: usize,
}

impl SegmentShape {
    /// The first word of the masks.
    #[expect(clippy::unused_self, reason = "read like the other offsets")]
    pub(crate) const fn masks_at(&self) -> usize {
        segment::HEADER_WORDS
    }

    /// The words of the masks.
    pub(crate) const fn mask_words(&self) -> usize {
        self.slots.saturating_mul(words_per_slot(self.subscribers))
    }

    /// The first word of the rings.
    pub(crate) const fn rings_at(&self) -> usize {
        self.masks_at().saturating_add(self.mask_words())
    }

    /// The words of one ring.
    pub(crate) const fn ring_words(&self) -> usize {
        ring_words(self.ring_capacity)
    }

    /// The words of the control part.
    pub(crate) const fn control_words(&self) -> usize {
        self.rings_at().saturating_add(self.subscribers.saturating_mul(self.ring_words()))
    }

    /// The byte offset of the payload: the control part rounded up to a page.
    pub(crate) fn payload_offset(&self) -> usize {
        let bytes = self.control_words().saturating_mul(WORD);
        bytes.div_ceil(self.page.max(1)).saturating_mul(self.page.max(1))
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
    use hypha_wire::frame::{FrameMetadata, TopicCode, seal};

    use super::{ControlShape, SegmentShape, control, decode_header, encode_header, slot_size};

    #[test]
    fn a_header_reads_back_as_written_and_a_short_slot_reads_as_zeros() {
        let metadata = FrameMetadata {
            schema_hash: 1,
            publisher_id: 2,
            sequence: u64::MAX,
            transport_sent_nanos: 4,
            framework_sent_nanos: 5,
        };
        let header = seal(TopicCode::of("/t"), metadata, 1, b"abc");
        let mut slot = [0_u8; 64];
        encode_header(&header, &mut slot);
        assert_eq!(decode_header(&slot), header);
        assert_eq!(decode_header(&slot[..10]).payload_len, 0);
    }

    #[test]
    fn a_slot_holds_the_frame_header_and_the_payload_aligned_to_a_word() {
        assert_eq!(slot_size(0), 56);
        assert_eq!(slot_size(1), 64);
        assert_eq!(slot_size(8), 64);
        assert_eq!(slot_size(50_000), 50_056);
    }

    #[test]
    fn the_tables_and_rings_follow_one_another() {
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
        assert_eq!(segment.rings_at(), 16 + 649);
        assert_eq!(segment.control_words(), 16 + 649 + 19 * 36);
        assert_eq!(segment.payload_offset(), 12_288, "10 584 bytes rounded up to a page");
        assert_eq!(segment.total_bytes(), 12_288 + 649 * 64);
    }
}
