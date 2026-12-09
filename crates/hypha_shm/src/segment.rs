//! A publisher port's segment: its slot masks, its rings and its payload slots
//! (`docs/architecture/shm-transport.md` §6.1).
//!
//! The file `streams/<key>/p<port>` is sized whole but sparse: its
//! control part is reserved before it is mapped, and each payload slot the first time the
//! publisher claims it, so a write into it never raises SIGBUS (SHM-D1) and a pool costs
//! only the slots it used. The control part is mapped read-write by the publisher and every
//! subscriber; the payload part read-write by the publisher alone and read-only by every
//! subscriber (SHM-D2).

use std::fs::{File, OpenOptions};
use std::os::unix::fs::FileExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use hypha_core::port::PortError;
use hypha_sys::shm::{AtomicMapping, ReadMapping, SlotPool};
use hypha_wire::frame::FrameHeader;

use crate::control::corrupted;
use crate::layout::{PUBLISHER_MAGIC, SegmentShape, WORD, segment};
use crate::masks::Masks;
use crate::registry::{create_private, failed};
use crate::ring::Ring;

/// The path of port `port`'s segment in the stream directory `stream`.
pub(crate) fn segment_path(stream: &Path, port: u64) -> PathBuf {
    stream.join(format!("p{port}"))
}

/// The error of a mapping a subscriber could not make: a resource limit when the system is
/// out of memory or address space, or refuses to lock more (`HYPHA_MLOCK=1` locks each
/// mapping against `RLIMIT_MEMLOCK` when it is made), else a backend error.
fn mapping_failed(what: &str, cause: &std::io::Error) -> PortError {
    use std::io::ErrorKind::{OutOfMemory, WouldBlock};
    if matches!(cause.kind(), OutOfMemory | WouldBlock) {
        // The subscriber retries at each receive and names the failure once (`refresh`).
        log::debug!(target: "hypha/transport", "hypha_shm: {what}: {cause}");
        PortError::ResourceLimit
    } else {
        failed(what, cause)
    }
}

impl Prepared {
    /// Give the segment port `port`'s name in the stream directory `stream`. `None` when the
    /// stream was removed since [`Segment::prepare`]: its files went with it.
    ///
    /// # Errors
    /// [`PortError::Backend`] when the file cannot be renamed.
    pub(crate) fn place(
        mut self,
        stream: &Path,
        port: u64,
    ) -> Result<Option<(Segment, SlotPool)>, PortError> {
        crate::registry::step();
        match std::fs::rename(&self.temporary.path, segment_path(stream, port)) {
            Ok(()) => self.temporary.placed = true,
            Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(cause) => return Err(failed("cannot place a publisher segment", cause)),
        }
        Ok(Some((self.segment, self.pool)))
    }
}

/// The control part of a mapped segment.
#[derive(Debug)]
pub(crate) struct Segment {
    control: AtomicMapping,
    shape: SegmentShape,
    max_payload: usize,
    /// The publisher's handle of the file, to reserve slots with; `None` for a subscriber.
    file: Option<File>,
}

/// The port in `name` when it is the name of a placed segment, `p<port>`
/// ([`segment_path`]); a temporary is none.
pub(crate) fn port_of_name(name: &str) -> Option<u64> {
    name.strip_prefix('p')?.parse().ok()
}

/// The pid in `name` when it is the name of a segment temporary, `p<pid>-<n>.new`
/// ([`Segment::prepare`]); a reclaim removes those of a dead pid.
pub(crate) fn temporary_pid(name: &str) -> Option<i32> {
    let (pid, count) = name.strip_prefix('p')?.strip_suffix(".new")?.split_once('-')?;
    count.parse::<u64>().ok()?;
    pid.parse().ok()
}

/// A segment file under its temporary name, unlinked when it drops unplaced.
#[derive(Debug)]
struct Temporary {
    path: PathBuf,
    placed: bool,
}

impl Drop for Temporary {
    fn drop(&mut self) {
        if !self.placed {
            crate::registry::step();
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// A publisher segment that is sized, reserved, written and mapped, but not yet in the
/// stream: it holds no port id. [`Self::place`] gives it one, in a single `rename`.
#[derive(Debug)]
pub(crate) struct Prepared {
    segment: Segment,
    pool: SlotPool,
    temporary: Temporary,
}

impl Segment {
    /// Prepare a segment of `shape` for payloads of `max_payload` bytes under a temporary
    /// name in the stream directory `stream`: the control part and the writable slots. It
    /// takes no registry lock, so a pool of gigabytes costs the other nodes nothing. When
    /// `preallocate_all` is true (`HYPHA_BOUNDED_MEMORY=1`), every payload slot is reserved
    /// up front so no loan later invokes `posix_fallocate` or fails with `ENOSPC`.
    ///
    /// The temporary name is `p<pid>-<n>.new`; a crash leaves it for the reclaim of a dead
    /// node, which removes the `.new` files of a stream. `None` when `stream` is gone.
    ///
    /// # Errors
    /// [`PortError::ResourceLimit`] when `/dev/shm` has no room for it, [`PortError::Backend`]
    /// when it cannot be written or mapped.
    pub(crate) fn prepare(
        stream: &Path,
        shape: SegmentShape,
        max_payload: usize,
        preallocate_all: bool,
    ) -> Result<Option<Prepared>, PortError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let name = format!("p{}-{}.new", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = stream.join(name);
        let file = match create_private(&path) {
            Ok(file) => file,
            // macOS answers `EINVAL` in place of `ENOENT` for a directory that its last
            // port is removing at this moment: with a name and flags that are always
            // valid, it says the same thing.
            Err(cause)
                if matches!(
                    cause.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidInput
                ) =>
            {
                return Ok(None);
            }
            Err(cause) => return Err(failed("cannot create a publisher segment", cause)),
        };
        let temporary = Temporary { path, placed: false };
        #[cfg(test)]
        crate::registry::count::note_reservation();
        let total = u64::try_from(shape.total_bytes()).unwrap_or(u64::MAX);
        let control_bytes = u64::try_from(shape.payload_offset()).unwrap_or(u64::MAX);
        let reserve_bytes = if preallocate_all { total } else { control_bytes };
        let sized =
            file.set_len(total).and_then(|()| hypha_sys::shm::preallocate(&file, 0, reserve_bytes));
        if let Err(cause) = sized {
            log::error!(target: "hypha/transport",
                "hypha_shm: cannot reserve {reserve_bytes} bytes of shared memory for a \
                 publisher of {}: {cause}; free {}",
                stream.display(), crate::domain::SHARED_MEMORY_ROOT);
            return Err(PortError::ResourceLimit);
        }
        let header = [
            (segment::MAGIC, usize::MAX),
            (segment::SLOTS, shape.slots),
            (segment::SLOT_SIZE, shape.slot_size),
            (segment::SUBSCRIBERS, shape.subscribers),
            (segment::RING_CAPACITY, shape.ring_capacity),
            (segment::PAYLOAD_OFFSET, shape.payload_offset()),
            (segment::MAX_PAYLOAD, max_payload),
        ];
        for (index, value) in header {
            let value = if index == segment::MAGIC {
                PUBLISHER_MAGIC
            } else {
                u64::try_from(value).unwrap_or(u64::MAX)
            }
            .to_le_bytes();
            let at = u64::try_from(index.saturating_mul(WORD)).unwrap_or(0);
            file.write_all_at(&value, at)
                .map_err(|cause| failed("cannot write a publisher segment", cause))?;
        }
        let control = AtomicMapping::map(&file, 0, shape.payload_offset())
            .map_err(|cause| failed("cannot map a publisher segment", cause))?;
        let offset = u64::try_from(shape.payload_offset()).unwrap_or(u64::MAX);
        let pool = SlotPool::map(&file, offset, shape.payload_bytes(), shape.slot_size)
            .map_err(|cause| failed("cannot map the slots of a publisher", cause))?;
        let segment = Self { control, shape, max_payload, file: Some(file) };
        Ok(Some(Prepared { segment, pool, temporary }))
    }

    /// Reserve the pages of payload slot `slot`, before the publisher first writes it.
    ///
    /// # Errors
    /// The failure of `posix_fallocate` (`ENOSPC`: `/dev/shm` is full), or `InvalidInput`
    /// for a subscriber's segment or a slot past the pool.
    pub(crate) fn reserve_slot(&self, slot: usize) -> std::io::Result<()> {
        let invalid = || std::io::Error::from(std::io::ErrorKind::InvalidInput);
        let file = self.file.as_ref().ok_or_else(invalid)?;
        if slot >= self.shape.slots {
            return Err(invalid());
        }
        let at = slot
            .checked_mul(self.shape.slot_size)
            .and_then(|offset| offset.checked_add(self.shape.payload_offset()))
            .and_then(|at| u64::try_from(at).ok())
            .ok_or_else(invalid)?;
        let len = u64::try_from(self.shape.slot_size).map_err(|_| invalid())?;
        hypha_sys::shm::preallocate(file, at, len)
    }

    /// Open port `port`'s segment in the stream directory `stream` as a subscriber: the
    /// control part and the read-only slots. `None` when it is gone. The segment must state
    /// the `subscribers` and `ring_capacity` of the stream's control segment: its own header
    /// is no more than a claim.
    ///
    /// # Errors
    /// [`PortError::ResourceLimit`] when the system has no memory or address space for a
    /// mapping (`ENOMEM`, or `EAGAIN` under `RLIMIT_MEMLOCK`): the segment is sound and
    /// may open later. [`PortError::Backend`] with [`crate::control::BACKEND_CORRUPTED`] for
    /// a segment that is not one of this build or states another shape than its stream, with
    /// the code of the registry for one that cannot be opened or mapped now.
    pub(crate) fn open(
        stream: &Path,
        port: u64,
        subscribers: usize,
        ring_capacity: usize,
    ) -> Result<Option<(Self, ReadMapping)>, PortError> {
        let path = segment_path(stream, port);
        let file = match OpenOptions::new().read(true).write(true).open(&path) {
            Ok(file) => file,
            Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(cause) => return Err(failed("cannot open a publisher segment", cause)),
        };
        let mut header = [0_u8; segment::HEADER_WORDS * WORD];
        match file.read_exact_at(&mut header, 0) {
            Ok(()) => {}
            Err(cause) if cause.kind() == std::io::ErrorKind::UnexpectedEof => {
                return Err(corrupted(&path, "is too short"));
            }
            Err(cause) => return Err(failed("cannot read a publisher segment", cause)),
        }
        let word = |index: usize| {
            let at = index.saturating_mul(WORD);
            header.get(at..at.saturating_add(WORD)).and_then(|bytes| bytes.try_into().ok()).map_or(
                0,
                |bytes: [u8; WORD]| {
                    usize::try_from(u64::from_le_bytes(bytes)).unwrap_or(usize::MAX)
                },
            )
        };
        if u64::try_from(word(segment::MAGIC)).ok() != Some(PUBLISHER_MAGIC) {
            return Err(corrupted(&path, "has no publisher magic"));
        }
        let page = usize::try_from(hypha_sys::shm::page_size()).unwrap_or(4096);
        let shape = SegmentShape {
            slots: word(segment::SLOTS),
            slot_size: word(segment::SLOT_SIZE),
            subscribers: word(segment::SUBSCRIBERS),
            ring_capacity: word(segment::RING_CAPACITY),
            page,
        };
        let payload_bytes = shape.slots.checked_mul(shape.slot_size);
        let total_bytes = payload_bytes.and_then(|bytes| shape.payload_offset().checked_add(bytes));
        let (Some(payload_bytes), Some(total_bytes)) = (payload_bytes, total_bytes) else {
            return Err(corrupted(&path, "has another layout"));
        };
        if shape.slots == 0
            || shape.payload_offset() != word(segment::PAYLOAD_OFFSET)
            || shape.slot_size < FrameHeader::ENCODED_LEN
            || shape.subscribers != subscribers
            || shape.ring_capacity != ring_capacity
        {
            return Err(corrupted(&path, "has another layout"));
        }
        let file_len = file
            .metadata()
            .map_err(|cause| failed("cannot read a publisher segment", cause))?
            .len();
        if file_len < u64::try_from(total_bytes).unwrap_or(u64::MAX) {
            return Err(corrupted(&path, "is shorter than its slots"));
        }
        let control = AtomicMapping::map(&file, 0, shape.payload_offset())
            .map_err(|cause| mapping_failed("cannot map a publisher segment", &cause))?;
        let offset = u64::try_from(shape.payload_offset()).unwrap_or(u64::MAX);
        let payload = ReadMapping::map(&file, offset, payload_bytes)
            .map_err(|cause| mapping_failed("cannot map the slots of a publisher", &cause))?;
        Ok(Some((
            Self { control, shape, max_payload: word(segment::MAX_PAYLOAD), file: None },
            payload,
        )))
    }

    /// The shape of the segment.
    pub(crate) const fn shape(&self) -> &SegmentShape {
        &self.shape
    }

    /// The largest payload a slot holds.
    pub(crate) const fn max_payload(&self) -> usize {
        self.max_payload
    }

    /// The masks of every slot.
    pub(crate) fn masks(&self) -> Option<Masks<'_>> {
        let words = self
            .control
            .atomics_u64(self.shape.masks_at().saturating_mul(WORD), self.shape.mask_words())?;
        Masks::new(words, self.shape.subscribers)
    }

    /// The ring of subscriber slot `index`.
    pub(crate) fn ring(&self, index: usize) -> Option<Ring<'_>> {
        if index >= self.shape.subscribers {
            return None;
        }
        let start =
            self.shape.rings_at().checked_add(index.checked_mul(self.shape.ring_words())?)?;
        Ring::new(self.control.atomics_u64(start.checked_mul(WORD)?, self.shape.ring_words())?)
    }

    /// Every word of the control part, for the fault tests to write into.
    #[cfg(test)]
    pub(crate) fn control_words(&self) -> &[AtomicU64] {
        let words = self.shape.payload_offset().checked_div(WORD).unwrap_or(0);
        self.control.atomics_u64(0, words).unwrap_or_default()
    }

    /// The byte offset of slot `slot` in the payload part.
    pub(crate) fn slot_offset(&self, slot: usize) -> Option<usize> {
        (slot < self.shape.slots).then(|| slot.checked_mul(self.shape.slot_size)).flatten()
    }

    /// Copy the sealed frame stored in `slot` into `dest`, returning its total byte length.
    /// Used when a growable latched publisher transfers its latched sample to a larger port (#760).
    pub(crate) fn copy_slot_frame(&self, slot: usize, dest: &mut [u8]) -> Option<usize> {
        let file = self.file.as_ref()?;
        let base = self.shape.payload_offset().checked_add(self.slot_offset(slot)?)?;
        let offset = u64::try_from(base).ok()?;
        let mut header_bytes = [0_u8; FrameHeader::ENCODED_LEN];
        file.read_exact_at(&mut header_bytes, offset).ok()?;
        let header = FrameHeader::read_from(&header_bytes);
        let total =
            FrameHeader::ENCODED_LEN.checked_add(usize::try_from(header.payload_len).ok()?)?;
        if total > self.shape.slot_size || total > dest.len() {
            return None;
        }
        let target = dest.get_mut(..total)?;
        file.read_exact_at(target, offset).ok()?;
        Some(total)
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::FileExt as _;
    use std::path::{Path, PathBuf};

    use hypha_core::port::PortError;

    use super::{Segment, WORD, segment, segment_path};
    use crate::layout::{SegmentShape, slot_size};
    use crate::test_log::{install, logged};

    fn stream_directory(label: &str) -> PathBuf {
        let directory = Path::new(crate::domain::SHARED_MEMORY_ROOT)
            .join(format!("hypha_shm_segment_{label}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("create");
        directory
    }

    fn shape() -> SegmentShape {
        SegmentShape {
            slots: 4,
            slot_size: slot_size(64),
            subscribers: 2,
            ring_capacity: 2,
            page: usize::try_from(hypha_sys::shm::page_size()).expect("a page"),
        }
    }

    /// Prepare a segment and place it as port `port`, as a publisher does.
    fn create(
        stream: &Path,
        port: u64,
        shape: SegmentShape,
        preallocate_all: bool,
    ) -> Result<(Segment, hypha_sys::shm::SlotPool), PortError> {
        let prepared = Segment::prepare(stream, shape, 64, preallocate_all)?.expect("a stream");
        Ok(prepared.place(stream, port)?.expect("placed"))
    }

    fn patch_word(path: &Path, index: usize, value: u64) {
        let file = std::fs::OpenOptions::new().write(true).open(path).expect("open");
        let at = index.checked_mul(WORD).and_then(|at| u64::try_from(at).ok()).expect("offset");
        file.write_all_at(&value.to_le_bytes(), at).expect("patch");
    }

    /// A publisher creates its segment, a subscriber opens the same shape read-only, and
    /// what lies outside the pool is refused: a slot past it, a ring past the table, and a
    /// reservation by a subscriber.
    #[test]
    fn a_segment_is_created_and_opened_and_refuses_what_lies_outside_it() {
        let directory = stream_directory("shape");
        let (publisher, _pool) = create(&directory, 3, shape(), false).expect("create");
        assert!(publisher.reserve_slot(3).is_ok());
        let past = publisher.reserve_slot(4).expect_err("a slot past the pool");
        assert_eq!(past.kind(), std::io::ErrorKind::InvalidInput);
        assert!(publisher.ring(1).is_some());
        assert!(publisher.ring(2).is_none(), "the stream has two subscriber slots");
        assert_eq!(publisher.slot_offset(3), Some(3 * shape().slot_size));
        assert_eq!(publisher.slot_offset(4), None);

        let (reader, _payload) =
            Segment::open(&directory, 3, 2, 2).expect("open").expect("present");
        assert_eq!(reader.shape(), publisher.shape());
        assert_eq!(reader.max_payload(), 64);
        let refused = reader.reserve_slot(0).expect_err("a subscriber reserves nothing");
        assert_eq!(refused.kind(), std::io::ErrorKind::InvalidInput);
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A pool whose size the file system cannot hold at all is refused as a resource limit,
    /// with the stream and the bytes in the line, and no half-written segment stays.
    #[test]
    fn a_segment_of_an_impossible_size_is_refused_and_leaves_no_file() {
        install();
        let directory = stream_directory("impossible");
        let huge = SegmentShape { slots: usize::MAX, ..shape() };
        let refused = create(&directory, 5, huge, false);
        assert_eq!(refused.err(), Some(PortError::ResourceLimit));
        let line = format!("for a publisher of {}", directory.display());
        assert!(logged(log::Level::Error, &line), "no line holds '{line}'");
        assert_eq!(std::fs::read_dir(&directory).expect("list").count(), 0);
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A pool the system has no address space for (`ENOMEM`; `EAGAIN` under `RLIMIT_MEMLOCK`
    /// is the same case) is a resource limit, not a corrupt segment: the file is sound.
    #[test]
    fn a_pool_that_cannot_be_mapped_is_a_resource_limit() {
        install();
        let directory = stream_directory("unmappable");
        let (segment, _pool) = create(&directory, 6, shape(), false).expect("create");
        let slots = u64::try_from(segment.shape().slots).expect("slots");
        let payload_offset = u64::try_from(segment.shape().payload_offset()).expect("offset");
        drop(segment);
        // Sparse, and 2^48 bytes of payload: more than 47 bits of address space hold.
        let slot_size = (1_u64 << 48).checked_div(slots).expect("a pool");
        let path = segment_path(&directory, 6);
        patch_word(&path, segment::SLOT_SIZE, slot_size);
        let file = std::fs::OpenOptions::new().write(true).open(&path).expect("open");
        file.set_len(payload_offset + (1_u64 << 48)).expect("a sparse file");
        assert_eq!(Segment::open(&directory, 6, 2, 2).err(), Some(PortError::ResourceLimit));
        let line = "cannot map the slots of a publisher";
        assert!(logged(log::Level::Debug, line), "no line holds '{line}'");
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A prepared segment waits under a `.new` name and is unlinked unless it is placed; a
    /// stream removed meanwhile gives `None`, at the start and at the placing.
    #[test]
    fn a_prepared_segment_is_unlinked_unless_placed_and_a_removed_stream_gives_none() {
        let directory = stream_directory("prepared");
        let temporaries = || {
            std::fs::read_dir(&directory)
                .expect("list")
                .flatten()
                .filter(|entry| entry.file_name().to_string_lossy().ends_with(".new"))
                .map(|entry| entry.path())
                .collect::<Vec<_>>()
        };
        let prepared = Segment::prepare(&directory, shape(), 64, false).expect("prepare");
        assert_eq!(temporaries().len(), 1, "the segment waits under its temporary name");
        assert!(!segment_path(&directory, 7).exists());
        drop(prepared);
        assert!(temporaries().is_empty(), "an unplaced segment is unlinked");

        let prepared = Segment::prepare(&directory, shape(), 64, false).expect("prepare");
        for path in temporaries() {
            std::fs::remove_file(path).expect("a removal of the stream's files");
        }
        assert!(prepared.expect("some").place(&directory, 7).expect("place").is_none());
        assert!(!segment_path(&directory, 7).exists());

        std::fs::remove_dir_all(&directory).expect("remove");
        assert!(Segment::prepare(&directory, shape(), 64, false).expect("prepare").is_none());
    }

    /// A segment a subscriber cannot open now is refused with code 0, one that is not of
    /// this build with code 22, which a subscriber does not try again; a line names each.
    #[test]
    fn a_segment_that_is_absent_unreadable_or_not_of_this_build_is_refused() {
        install();
        let directory = stream_directory("open");
        assert!(Segment::open(&directory, 1, 2, 2).expect("absent").is_none());

        std::fs::create_dir_all(segment_path(&directory, 2)).expect("a directory in place of it");
        assert_eq!(Segment::open(&directory, 2, 2, 2).err(), Some(PortError::Backend(0)));
        assert!(logged(log::Level::Error, "cannot open a publisher segment: Is a directory"));

        let rows: [(u64, usize, u64, &str); 3] = [
            (3, segment::MAGIC, 0, "has no publisher magic"),
            (4, segment::PAYLOAD_OFFSET, 1, "has another layout"),
            (5, segment::SLOT_SIZE, 8, "has another layout"),
        ];
        for (port, word, value, what) in rows {
            let (segment, _pool) = create(&directory, port, shape(), false).expect("create");
            drop(segment);
            let path = segment_path(&directory, port);
            patch_word(&path, word, value);
            assert_eq!(
                Segment::open(&directory, port, 2, 2).err(),
                Some(PortError::Backend(crate::control::BACKEND_CORRUPTED)),
                "{what}"
            );
            let line = format!("{}: {what}", path.display());
            assert!(logged(log::Level::Error, &line), "no line holds '{line}'");
        }

        // Truncated, 0-byte, 0-slot, and truncated-payload segments all return BACKEND_CORRUPTED (#766).
        std::fs::write(segment_path(&directory, 10), b"").expect("0-byte");
        assert_eq!(
            Segment::open(&directory, 10, 2, 2).err(),
            Some(PortError::Backend(crate::control::BACKEND_CORRUPTED))
        );
        std::fs::write(segment_path(&directory, 11), [0_u8; 32]).expect("short header");
        assert_eq!(
            Segment::open(&directory, 11, 2, 2).err(),
            Some(PortError::Backend(crate::control::BACKEND_CORRUPTED))
        );
        let (seg, _pool) = create(&directory, 12, shape(), false).expect("create");
        let payload_offset = u64::try_from(seg.shape().payload_offset()).expect("offset");
        drop(seg);
        let path12 = segment_path(&directory, 12);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path12)
            .expect("open")
            .set_len(payload_offset)
            .expect("truncate payload");
        assert_eq!(
            Segment::open(&directory, 12, 2, 2).err(),
            Some(PortError::Backend(crate::control::BACKEND_CORRUPTED))
        );
        let (seg, _pool) = create(&directory, 13, shape(), false).expect("create");
        drop(seg);
        patch_word(&segment_path(&directory, 13), segment::SLOTS, 0);
        assert_eq!(
            Segment::open(&directory, 13, 2, 2).err(),
            Some(PortError::Backend(crate::control::BACKEND_CORRUPTED))
        );
        std::fs::remove_dir_all(directory).expect("remove");
    }
}
