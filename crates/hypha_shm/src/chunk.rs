//! The files of a publisher port: slot chunks and region chunks
//! (`docs/architecture/shm-transport.md` §6.1).
//!
//! A port is its control-segment entry and its chunks, one file a chunk. Mapped memory
//! never moves: a port grows by adding a chunk and shrinks by releasing one.
//!
//! - A slot chunk `p<id>.s<serial>` holds a 64-byte header and its slots. It is written,
//!   sized, reserved whole and renamed before any ring entry names it (`SHM-K1`).
//! - A region chunk `p<id>.r<rank>` holds the page-aligned regions of the subscriber slots
//!   of its rank: each region a ring and a hold bitset over the port's index space. It has
//!   no header.
//!
//! A chunk is made under the temporary name `p<pid>-<n>.new` and renamed into place; a
//! temporary that drops unplaced is unlinked. The publisher closes each file once it is
//! mapped, so a port holds no descriptor. A subscriber maps its own region writable and
//! nothing else of a region chunk, and slot chunks read-only (`SHM-D2`).

use std::fs::File;
use std::os::unix::fs::FileExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use hypha_core::port::PortError;
use hypha_sys::shm::{AtomicMapping, ReadMapping, SlotPool};
use hypha_wire::frame::FrameHeader;

use crate::control::corrupted;
use crate::layout::{
    GrowthStatus, INDEX_SPACE, RING_WORDS, SLOT_CHUNK_MAGIC, WORD, chunk, chunk_bytes, rank_base,
    rank_len, rank_of, region_stride,
};
use crate::masks::{clear_hold, hold_words, pub_flag_words};
use crate::registry::create_private;
use crate::ring::Ring;

/// The path of slot chunk `serial` of port `port` in the stream directory `stream`.
pub(crate) fn slot_chunk_path(stream: &Path, port: u64, serial: u64) -> PathBuf {
    stream.join(format!("p{port}.s{serial}"))
}

/// The path of region chunk `rank` of port `port` in the stream directory `stream`.
pub(crate) fn region_chunk_path(stream: &Path, port: u64, rank: usize) -> PathBuf {
    stream.join(format!("p{port}.r{rank}"))
}

/// The port in `name` when it is the name of a placed chunk, `p<port>.s<serial>` or
/// `p<port>.r<rank>`; a temporary is none.
pub(crate) fn port_of_name(name: &str) -> Option<u64> {
    let (port, rest) = name.strip_prefix('p')?.split_once('.')?;
    let number = rest.strip_prefix('s').or_else(|| rest.strip_prefix('r'))?;
    number.parse::<u64>().ok()?;
    port.parse().ok()
}

/// The pid in `name` when it is the name of a chunk temporary, `p<pid>-<n>.new`; a reclaim
/// removes those of a dead pid.
pub(crate) fn temporary_pid(name: &str) -> Option<i32> {
    let (pid, count) = name.strip_prefix('p')?.strip_suffix(".new")?.split_once('-')?;
    count.parse::<u64>().ok()?;
    pid.parse().ok()
}

/// The page size of the host.
pub(crate) fn page() -> usize {
    usize::try_from(hypha_sys::shm::page_size()).unwrap_or(4096)
}

/// Why a chunk could not be made: the status its publisher stores, the error and the
/// reason its caller logs, throttled.
#[derive(Debug)]
pub(crate) struct Refused {
    pub(crate) status: GrowthStatus,
    pub(crate) error: PortError,
    pub(crate) reason: String,
}

impl Refused {
    /// The refusal of a file operation `what` that failed with `cause`.
    fn of(what: &str, cause: &std::io::Error) -> Self {
        use std::io::ErrorKind::{OutOfMemory, QuotaExceeded, StorageFull, WouldBlock};
        let status = match cause.kind() {
            StorageFull | QuotaExceeded => GrowthStatus::NoSpace,
            OutOfMemory | WouldBlock => GrowthStatus::NoMemory,
            _ if cause.raw_os_error().is_some_and(is_emfile) => GrowthStatus::NoDescriptor,
            _ => GrowthStatus::Backend,
        };
        Self::with(status, format!("{what}: {cause}"))
    }

    /// A refusal of `status` for `reason`.
    pub(crate) fn with(status: GrowthStatus, reason: String) -> Self {
        let error = match status {
            GrowthStatus::Backend => PortError::Backend(crate::registry::BACKEND_REGISTRY),
            _ => PortError::ResourceLimit,
        };
        Self { status, error, reason }
    }
}

impl From<Refused> for PortError {
    fn from(refused: Refused) -> Self {
        log::error!(target: "hypha/transport", "hypha_shm: {}", refused.reason);
        refused.error
    }
}

/// True for the error numbers of a process or system out of file descriptors.
const fn is_emfile(code: i32) -> bool {
    // EMFILE is 24 and ENFILE 23 on Linux and macOS.
    code == 24 || code == 23
}

#[cfg(test)]
thread_local! {
    /// Chunk creations of this thread still to refuse, and the status they take
    /// ([`inject_refusals`]).
    static INJECTED: std::cell::Cell<(u32, GrowthStatus)> =
        const { std::cell::Cell::new((0, GrowthStatus::NoSpace)) };
}

/// Refuse the next `count` chunk creations of this thread with `status`, as a full
/// `/dev/shm` or a resource limit would, before any file is made; 0 ends the refusals.
#[cfg(test)]
pub(crate) fn inject_refusals(count: u32, status: GrowthStatus) {
    INJECTED.set((count, status));
}

#[cfg(test)]
thread_local! {
    /// Chunks of more bytes than this are refused on this thread, as a `/dev/shm` with that
    /// much room left would ([`refuse_above`]).
    static ABOVE: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
}

/// Refuse every chunk of this thread larger than `bytes` with a full `/dev/shm`; `usize::MAX`
/// ends it.
#[cfg(test)]
pub(crate) fn refuse_above(bytes: usize) {
    ABOVE.set(bytes);
}

/// The injected refusals of this thread still to come.
#[cfg(test)]
pub(crate) fn injected_left() -> u32 {
    INJECTED.get().0
}

#[cfg(test)]
fn refuse_injected() -> Option<Refused> {
    let (left, status) = INJECTED.get();
    (left > 0).then(|| {
        INJECTED.set((left.saturating_sub(1), status));
        Refused::with(status, "an injected refusal".to_owned())
    })
}

/// Chunk files made by this process, a test's count of file creations.
#[cfg(test)]
pub(crate) static CREATED: AtomicU64 = AtomicU64::new(0);

/// A chunk file under its temporary name, unlinked when it drops unplaced.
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

/// Make the file `target` in the stream directory `stream`: `len` bytes, the byte ranges
/// `reserve` reserved, the words `header` written, then mapped by `map` and renamed into
/// place. `None` when the stream is gone. The file is closed when this returns.
fn make<T>(
    stream: &Path,
    target: &Path,
    len: usize,
    reserve: &[(usize, usize)],
    header: &[(usize, u64)],
    map: impl FnOnce(&File) -> std::io::Result<T>,
) -> Result<Option<T>, Refused> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    #[cfg(test)]
    if let Some(refused) = refuse_injected() {
        return Err(refused);
    }
    #[cfg(test)]
    if len > ABOVE.get() {
        return Err(Refused::with(GrowthStatus::NoSpace, format!("no room for {len} bytes")));
    }
    let name = format!("p{}-{}.new", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    let path = stream.join(name);
    let file = match create_private(&path) {
        Ok(file) => file,
        // macOS answers `EINVAL` in place of `ENOENT` for a directory that its last port is
        // removing at this moment: with a name and flags that are always valid, it says the
        // same thing.
        Err(cause)
            if matches!(
                cause.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidInput
            ) =>
        {
            return Ok(None);
        }
        Err(cause) => return Err(Refused::of("cannot create a chunk", &cause)),
    };
    let mut temporary = Temporary { path, placed: false };
    #[cfg(test)]
    {
        crate::registry::count::note_reservation();
        CREATED.fetch_add(1, Ordering::Relaxed);
    }
    let bytes = u64::try_from(len).unwrap_or(u64::MAX);
    // A size the file system cannot hold at all is a resource limit, as a full one is.
    file.set_len(bytes).map_err(|cause| {
        Refused::with(
            GrowthStatus::NoSpace,
            format!(
                "cannot size a chunk of {len} bytes in {}: {cause}; free {}",
                stream.display(),
                crate::domain::SHARED_MEMORY_ROOT
            ),
        )
    })?;
    for &(at, count) in reserve {
        let (at, count) =
            (u64::try_from(at).unwrap_or(u64::MAX), u64::try_from(count).unwrap_or(u64::MAX));
        crate::registry::step();
        hypha_sys::shm::preallocate(&file, at, count).map_err(|cause| {
            Refused::of(
                &format!(
                    "cannot reserve {count} bytes of {} for a chunk",
                    crate::domain::SHARED_MEMORY_ROOT
                ),
                &cause,
            )
        })?;
    }
    for &(index, value) in header {
        let at = u64::try_from(index.saturating_mul(WORD)).unwrap_or(u64::MAX);
        file.write_all_at(&value.to_le_bytes(), at)
            .map_err(|cause| Refused::of("cannot write a chunk", &cause))?;
    }
    let mapped = map(&file).map_err(|cause| Refused::of("cannot map a chunk", &cause))?;
    crate::registry::step();
    match std::fs::rename(&temporary.path, target) {
        Ok(()) => temporary.placed = true,
        Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(cause) => return Err(Refused::of("cannot place a chunk", &cause)),
    }
    Ok(Some(mapped))
}

/// Unlink a chunk file; a file already gone counts as unlinked.
pub(crate) fn remove(path: &Path) {
    crate::registry::step();
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => {}
        Err(cause) => log::warn!(target: "hypha/transport",
            "hypha_shm: cannot remove {}: {cause}; it stays until `hypha clean`", path.display()),
    }
}

/// The shape of a slot chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChunkShape {
    pub(crate) serial: u64,
    /// The global index of slot 0.
    pub(crate) base: usize,
    pub(crate) slots: usize,
    pub(crate) slot_size: usize,
    pub(crate) max_payload: usize,
}

impl ChunkShape {
    /// The bytes of the chunk's file.
    pub(crate) fn bytes(&self) -> usize {
        chunk_bytes(self.slots, self.slot_size)
    }
}

/// A slot chunk as its publisher holds it: the writable slots and, on the heap, the loan
/// and latch bits of each slot, which no other process reads.
#[derive(Debug)]
pub(crate) struct SlotChunk {
    pub(crate) shape: ChunkShape,
    pub(crate) pool: Arc<SlotPool>,
    pub(crate) flags: Box<[AtomicU64]>,
}

impl SlotChunk {
    /// Make slot chunk `shape` of port `port` in the stream directory `stream`, reserved
    /// whole. `None` when the stream is gone.
    ///
    /// # Errors
    /// The [`Refused`] of the step that failed; the temporary is unlinked.
    pub(crate) fn make(
        stream: &Path,
        port: u64,
        shape: ChunkShape,
    ) -> Result<Option<Self>, Refused> {
        let len = shape.bytes();
        let header = [
            (chunk::MAGIC, SLOT_CHUNK_MAGIC),
            (chunk::PORT, port),
            (chunk::SERIAL, shape.serial),
            (chunk::BASE, u64::try_from(shape.base).unwrap_or(u64::MAX)),
            (chunk::SLOTS, u64::try_from(shape.slots).unwrap_or(u64::MAX)),
            (chunk::SLOT_SIZE, u64::try_from(shape.slot_size).unwrap_or(u64::MAX)),
            (chunk::MAX_PAYLOAD, u64::try_from(shape.max_payload).unwrap_or(u64::MAX)),
        ];
        let target = slot_chunk_path(stream, port, shape.serial);
        let pool = make(stream, &target, len, &[(0, len)], &header, |file| {
            SlotPool::map(file, 0, len, chunk::HEADER_BYTES, shape.slot_size)
        })?;
        Ok(pool.map(|pool| Self {
            shape,
            pool: Arc::new(pool),
            flags: (0..pub_flag_words(shape.slots)).map(|_| AtomicU64::new(0)).collect(),
        }))
    }
}

/// A region chunk as its publisher maps it: every region of its rank, writable.
#[derive(Debug)]
pub(crate) struct RegionChunk {
    pub(crate) rank: usize,
    map: AtomicMapping,
    stride: usize,
}

impl RegionChunk {
    /// Make region chunk `rank` of port `port` in the stream directory `stream`, on pages of
    /// `page` bytes. Each region's first page is reserved, or the whole chunk when `whole`
    /// (a slot chunk took an index whose hold word lies past the first page). `None` when
    /// the stream is gone.
    ///
    /// # Errors
    /// The [`Refused`] of the step that failed; the temporary is unlinked.
    pub(crate) fn make(
        stream: &Path,
        port: u64,
        rank: usize,
        page: usize,
        whole: bool,
    ) -> Result<Option<Self>, Refused> {
        let stride = region_stride(page);
        let len = rank_len(rank).saturating_mul(stride);
        let reserve: Vec<(usize, usize)> = if whole || stride <= page {
            vec![(0, len)]
        } else {
            (0..rank_len(rank)).map(|at| (at.saturating_mul(stride), page)).collect()
        };
        let target = region_chunk_path(stream, port, rank);
        let map =
            make(stream, &target, len, &reserve, &[], |file| AtomicMapping::map(file, 0, len))?;
        Ok(map.map(|map| Self { rank, map, stride }))
    }

    /// The bytes the chunk maps.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.map.len()
    }

    /// The byte offset of subscriber slot `slot`'s region, when it is of this rank.
    fn offset(&self, slot: usize) -> Option<usize> {
        (rank_of(slot) == self.rank)
            .then(|| slot.checked_sub(rank_base(self.rank))?.checked_mul(self.stride))
            .flatten()
    }

    /// The ring of subscriber slot `slot`.
    pub(crate) fn ring(&self, slot: usize) -> Option<Ring<'_>> {
        Ring::new(self.map.atomics_u64(self.offset(slot)?, RING_WORDS)?)
    }

    /// The first `words` words of subscriber slot `slot`'s hold bitset.
    pub(crate) fn holds(&self, slot: usize, words: usize) -> Option<&[AtomicU64]> {
        let at = self.offset(slot)?.checked_add(RING_WORDS.saturating_mul(WORD))?;
        self.map.atomics_u64(at, words)
    }

    /// Every word of the chunk, for the fault tests to write into.
    #[cfg(test)]
    pub(crate) fn words(&self) -> &[AtomicU64] {
        let words = self.len().checked_div(WORD).expect("a word is 8 bytes");
        self.map.atomics_u64(0, words).expect("the chunk's words")
    }
}

/// Reserve the second page of every region of region chunk `rank` of port `port` on pages
/// of `page` bytes, before a slot chunk takes an index whose hold word lies there.
///
/// # Errors
/// The [`Refused`] of the open or the reservation.
pub(crate) fn reserve_high(
    stream: &Path,
    port: u64,
    rank: usize,
    page: usize,
) -> Result<(), Refused> {
    let stride = region_stride(page);
    if stride <= page {
        return Ok(());
    }
    let path = region_chunk_path(stream, port, rank);
    let file = crate::registry::open_private(&path, false)
        .map_err(|cause| Refused::of("cannot open a region chunk", &cause))?;
    for at in 0..rank_len(rank) {
        let start =
            u64::try_from(at.saturating_mul(stride).saturating_add(page)).unwrap_or(u64::MAX);
        let count = u64::try_from(stride.saturating_sub(page)).unwrap_or(u64::MAX);
        crate::registry::step();
        hypha_sys::shm::preallocate(&file, start, count).map_err(|cause| {
            Refused::of("cannot reserve the second page of a subscriber region", &cause)
        })?;
    }
    Ok(())
}

/// The error of a mapping a subscriber could not make: a resource limit when the system is
/// out of memory or address space, or refuses to lock more (`HYPHA_MLOCK=1` locks each
/// mapping against `RLIMIT_MEMLOCK` when it is made), else a backend error.
fn mapping_failed(what: &str, cause: &std::io::Error) -> PortError {
    use std::io::ErrorKind::{OutOfMemory, WouldBlock};
    if matches!(cause.kind(), OutOfMemory | WouldBlock) {
        // The subscriber names the failure once and tries again after a second.
        log::debug!(target: "hypha/transport", "hypha_shm: {what}: {cause}");
        PortError::ResourceLimit
    } else {
        quiet(what, cause)
    }
}

/// The error of a file a subscriber cannot open or read now (no descriptor left, a transient
/// failure): a backend error, logged at debug only. The subscriber names it once and tries
/// again each second, so a failure that lasts writes no line per receive.
fn quiet(what: &str, cause: &std::io::Error) -> PortError {
    log::debug!(target: "hypha/transport", "hypha_shm: {what}: {cause}");
    PortError::Backend(crate::registry::BACKEND_REGISTRY)
}

/// A slot chunk as a subscriber maps it: read-only, whole.
#[derive(Debug)]
pub(crate) struct ChunkView {
    pub(crate) shape: ChunkShape,
    map: ReadMapping,
}

impl ChunkView {
    /// Open slot chunk `serial` of port `port` in the stream directory `stream`. `None`
    /// when the file is gone.
    ///
    /// # Errors
    /// [`PortError::ResourceLimit`] when the system has no memory or address space for the
    /// mapping; [`PortError::Backend`] with [`crate::control::BACKEND_CORRUPTED`] for a chunk
    /// that is not of this build or not of this port and serial, with the code of the
    /// registry for one that cannot be opened or read now.
    pub(crate) fn open(stream: &Path, port: u64, serial: u64) -> Result<Option<Self>, PortError> {
        #[cfg(test)]
        if let Some(cause) = refuse_view() {
            return Err(cause);
        }
        let path = slot_chunk_path(stream, port, serial);
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(cause) => return Err(quiet("cannot open a slot chunk", &cause)),
        };
        let mut header = [0_u8; chunk::HEADER_BYTES];
        match file.read_exact_at(&mut header, 0) {
            Ok(()) => {}
            Err(cause) if cause.kind() == std::io::ErrorKind::UnexpectedEof => {
                return Err(corrupted(&path, "is too short"));
            }
            Err(cause) => return Err(quiet("cannot read a slot chunk", &cause)),
        }
        let word = |index: usize| {
            let at = index.saturating_mul(WORD);
            header
                .get(at..at.saturating_add(WORD))
                .and_then(|bytes| <[u8; WORD]>::try_from(bytes).ok())
                .map_or(0, u64::from_le_bytes)
        };
        let size = |index: usize| usize::try_from(word(index)).unwrap_or(usize::MAX);
        if word(chunk::MAGIC) != SLOT_CHUNK_MAGIC {
            return Err(corrupted(&path, "has no slot chunk magic"));
        }
        let shape = ChunkShape {
            serial: word(chunk::SERIAL),
            base: size(chunk::BASE),
            slots: size(chunk::SLOTS),
            slot_size: size(chunk::SLOT_SIZE),
            max_payload: size(chunk::MAX_PAYLOAD),
        };
        let fits = shape.base.checked_add(shape.slots).is_some_and(|end| end <= INDEX_SPACE);
        if word(chunk::PORT) != port
            || shape.serial != serial
            || shape.slots == 0
            || !fits
            || shape.slot_size < FrameHeader::ENCODED_LEN
            || shape.slots.checked_mul(shape.slot_size).is_none()
        {
            return Err(corrupted(&path, "has another layout"));
        }
        let len = shape.bytes();
        let file_len =
            file.metadata().map_err(|cause| quiet("cannot read a slot chunk", &cause))?.len();
        if file_len < u64::try_from(len).unwrap_or(u64::MAX) {
            return Err(corrupted(&path, "is shorter than its slots"));
        }
        let map = ReadMapping::map(&file, 0, len)
            .map_err(|cause| mapping_failed("cannot map a slot chunk", &cause))?;
        Ok(Some(Self { shape, map }))
    }

    /// The bytes of the slot of global `index`; `None` outside the chunk.
    pub(crate) fn slot_bytes(&self, index: usize) -> Option<&[u8]> {
        let local = index.checked_sub(self.shape.base).filter(|at| *at < self.shape.slots)?;
        let at = local.checked_mul(self.shape.slot_size)?.checked_add(chunk::HEADER_BYTES)?;
        self.map.bytes(at, self.shape.slot_size)
    }
}

#[cfg(test)]
thread_local! {
    /// Slot chunk opens of this thread still to refuse with a resource limit.
    static REFUSED_VIEWS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Refuse the next `count` slot chunk opens of this thread with a resource limit, as a
/// subscriber under `RLIMIT_MEMLOCK` or out of address space meets; 0 ends them.
#[cfg(test)]
pub(crate) fn refuse_views(count: u32) {
    REFUSED_VIEWS.set(count);
}

/// The refused opens of this thread still to come.
#[cfg(test)]
pub(crate) fn refused_views_left() -> u32 {
    REFUSED_VIEWS.get()
}

#[cfg(test)]
fn refuse_view() -> Option<PortError> {
    let left = REFUSED_VIEWS.get();
    (left > 0).then(|| {
        REFUSED_VIEWS.set(left.saturating_sub(1));
        PortError::ResourceLimit
    })
}

/// A subscriber's own region of a publisher's port: its ring and its hold bitset, mapped
/// writable alone (`SHM-D2`).
#[derive(Debug)]
pub(crate) struct RegionView {
    map: AtomicMapping,
}

impl RegionView {
    /// Open subscriber slot `slot`'s region of port `port` in the stream directory `stream`.
    /// `None` when the region chunk is not there (yet) or does not reach the slot.
    ///
    /// # Errors
    /// [`PortError::ResourceLimit`] when the system has no memory or address space for the
    /// mapping, [`PortError::Backend`] for a file that cannot be opened now.
    pub(crate) fn open(stream: &Path, port: u64, slot: usize) -> Result<Option<Self>, PortError> {
        let rank = rank_of(slot);
        let path = region_chunk_path(stream, port, rank);
        let file = match crate::registry::open_private(&path, false) {
            Ok(file) => file,
            Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(cause) => return Err(quiet("cannot open a region chunk", &cause)),
        };
        let stride = region_stride(page());
        let Some(at) = slot.checked_sub(rank_base(rank)).and_then(|at| at.checked_mul(stride))
        else {
            return Ok(None);
        };
        let len = file.metadata().map_err(|cause| quiet("cannot read a region chunk", &cause))?;
        if len.len() < u64::try_from(at.saturating_add(stride)).unwrap_or(u64::MAX) {
            return Err(corrupted(&path, "is shorter than its regions"));
        }
        let offset = u64::try_from(at).unwrap_or(u64::MAX);
        let map = AtomicMapping::map(&file, offset, stride)
            .map_err(|cause| mapping_failed("cannot map a subscriber region", &cause))?;
        Ok(Some(Self { map }))
    }

    /// The subscriber's ring.
    pub(crate) fn ring(&self) -> Option<Ring<'_>> {
        Ring::new(self.map.atomics_u64(0, RING_WORDS)?)
    }

    /// Clear the subscriber's hold bit of global `index` (SHM-P2): true when it was set.
    pub(crate) fn release_hold(&self, index: usize) -> bool {
        let at = RING_WORDS.saturating_mul(WORD);
        self.map
            .atomics_u64(at, hold_words(INDEX_SPACE))
            .is_some_and(|words| clear_hold(words, index))
    }
}

/// Unlink every chunk of port `port` in the stream directory `stream`: the chunks of a
/// removed or dead port.
///
/// # Errors
/// The message of a chunk that exists and cannot be removed.
pub(crate) fn remove_port_files(stream: &Path, port: u64) -> Result<(), String> {
    for entry in crate::registry::entries_of(stream)? {
        let name = entry.file_name();
        if name.to_str().and_then(port_of_name) == Some(port) {
            crate::registry::remove_file_if_present(&entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use hypha_core::port::PortError;

    use super::{ChunkShape, SlotChunk, port_of_name, slot_chunk_path, temporary_pid};
    use crate::layout::{GrowthStatus, slot_size};
    use crate::test_log::{install, logged};

    fn stream_directory(label: &str) -> PathBuf {
        let directory = Path::new(crate::domain::SHARED_MEMORY_ROOT)
            .join(format!("hypha_shm_chunk_{label}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("create");
        directory
    }

    fn shape(slots: usize, slot_size: usize) -> ChunkShape {
        ChunkShape { serial: 4, base: 8, slots, slot_size, max_payload: 8 }
    }

    /// A chunk is made whole under a temporary name and renamed to `p<port>.s<serial>`; its
    /// slots start after the 64-byte header, and no temporary stays.
    #[test]
    fn a_chunk_is_placed_whole_and_its_slots_follow_the_header() {
        let directory = stream_directory("placed");
        let made = SlotChunk::make(&directory, 7, shape(3, slot_size(8))).expect("make");
        let chunk = made.expect("a stream");
        let path = slot_chunk_path(&directory, 7, 4);
        assert_eq!(std::fs::metadata(&path).expect("placed").len(), 64 + 3 * 64);
        let names: Vec<String> = std::fs::read_dir(&directory)
            .expect("list")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["p7.s4"], "the chunk alone, no temporary");
        let mut slot = chunk.pool.slot_mut(0).expect("slot 0");
        slot.as_mut_bytes().fill(0xAB);
        drop(slot);
        let view = super::ChunkView::open(&directory, 7, 4).expect("open").expect("present");
        assert_eq!(view.slot_bytes(8).map(|bytes| bytes[0]), Some(0xAB), "global index 8");
        assert!(view.slot_bytes(7).is_none() && view.slot_bytes(11).is_none());
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A chunk whose size the file system cannot hold at all is refused as a resource limit
    /// (`NoSpace`), with the stream in the reason, and no file stays.
    #[test]
    fn a_chunk_of_an_impossible_size_is_refused_and_leaves_no_file() {
        install();
        let directory = stream_directory("impossible");
        let refused =
            SlotChunk::make(&directory, 5, shape(usize::MAX / 128, 64)).expect_err("too big");
        assert_eq!(
            (refused.error, refused.status),
            (PortError::ResourceLimit, GrowthStatus::NoSpace)
        );
        assert!(refused.reason.contains(&directory.display().to_string()), "{}", refused.reason);
        assert_eq!(std::fs::read_dir(&directory).expect("list").count(), 0);
        let _logged: PortError = refused.into();
        assert!(logged(log::Level::Error, "cannot size a chunk"));
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A stream removed under a chunk gives `None`: its files went with it.
    #[test]
    fn a_chunk_of_a_removed_stream_is_none() {
        let directory = stream_directory("removed");
        std::fs::remove_dir_all(&directory).expect("remove");
        assert!(SlotChunk::make(&directory, 1, shape(1, 64)).expect("no refusal").is_none());
    }

    /// The names a reclaim reads: the port of a placed chunk, the pid of a temporary.
    #[test]
    fn a_chunk_name_gives_its_port_and_a_temporary_its_pid() {
        assert_eq!(port_of_name("p12.s3"), Some(12));
        assert_eq!(port_of_name("p12.r0"), Some(12));
        assert_eq!(port_of_name("p12"), None);
        assert_eq!(port_of_name("p12.x3"), None);
        assert_eq!(port_of_name("p12-3.new"), None);
        assert_eq!(temporary_pid("p4242-7.new"), Some(4242));
        assert_eq!(temporary_pid("p12.s3"), None);
    }
}
