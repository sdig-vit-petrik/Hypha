//! The files of a publisher port: slot chunks and subscriber regions
//! (`docs/architecture/shm-transport.md` §6.1).
//!
//! A port is its control-segment entry, its slot chunks and its regions, one file each.
//! Mapped memory never moves: a port grows by adding a file and shrinks by releasing one.
//!
//! - A slot chunk `p<id>.s<serial>` holds a 64-byte header and its slots.
//! - A region `p<id>.g<slot>-<generation>` holds one subscriber generation's ring and hold
//!   bitset over the port's index space. It has no header and is never reused.
//!
//! A file is made under the temporary name `t<id>-<n>.new`: sized, reserved whole, written,
//! mapped ([`Prepared`]), then renamed into place by a [`Placement`] that unlinks every
//! file it placed unless the whole set is placed (`SHM-K1`, `SHM-K3`). A temporary that
//! drops unplaced is unlinked. The publisher closes each file once it is mapped, so a port
//! holds no descriptor. A subscriber maps its own region writable and slot chunks
//! read-only (`SHM-D2`).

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
    GrowthStatus, INDEX_SPACE, RING_WORDS, SLOT_CHUNK_MAGIC, WORD, chunk, chunk_bytes, region_bytes,
};
use crate::masks::{clear_hold, hold_words, pub_flag_words};
use crate::registry::create_private;
use crate::ring::Ring;

/// The path of slot chunk `serial` of port `port` in the stream directory `stream`.
pub(crate) fn slot_chunk_path(stream: &Path, port: u64, serial: u64) -> PathBuf {
    stream.join(format!("p{port}.s{serial}"))
}

/// The path of the region of subscriber slot `slot` at `generation` of port `port`.
pub(crate) fn region_path(stream: &Path, port: u64, slot: usize, generation: u64) -> PathBuf {
    stream.join(format!("p{port}.g{slot}-{generation}"))
}

/// The port in `name` when it is the name of one of a port's files: a slot chunk
/// `p<port>.s<serial>`, a region `p<port>.g<slot>-<generation>` or a temporary
/// `t<port>-<n>.new`. A reclaim removes the files of a dead or unlisted port by it.
pub(crate) fn port_of_name(name: &str) -> Option<u64> {
    let number = |text: &str| text.parse::<u64>().ok();
    if let Some(temporary) = name.strip_prefix('t') {
        let (port, count) = temporary.strip_suffix(".new")?.split_once('-')?;
        number(count)?;
        return number(port);
    }
    let (port, rest) = name.strip_prefix('p')?.split_once('.')?;
    if let Some(serial) = rest.strip_prefix('s') {
        number(serial)?;
    } else {
        let (slot, generation) = rest.strip_prefix('g')?.split_once('-')?;
        number(slot)?;
        number(generation)?;
    }
    number(port)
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
    /// True when the file can never fit: it is larger than the volume or the memory limit.
    pub(crate) never: bool,
}

impl Refused {
    /// The refusal of a file operation `what` that failed with `cause`.
    pub(crate) fn of(what: &str, cause: &std::io::Error) -> Self {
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
        Self { status, error, reason, never: false }
    }
}

/// The memory a reservation leaves free under a memory limit of `limit` bytes: an eighth of
/// it, at most 16 MiB, for the process's own pages.
pub(crate) const fn memory_margin(limit: u64) -> u64 {
    let eighth = limit / 8;
    if eighth < 16 << 20 { eighth } else { 16 << 20 }
}

/// Refuse a reservation of `len` bytes in `stream` that its volume or the memory limit of
/// this process cannot hold: a tmpfs page counts against the memory control group of the
/// process that reserves it, and the kernel answers a reservation past that limit with the
/// OOM killer, not an error. `limit` is that limit, if any. A file larger than the whole
/// volume, or than the limit less its margin, can never fit.
fn check_room(
    stream: &Path,
    len: usize,
    limit: Option<hypha_sys::MemoryLimit>,
) -> Result<(), Refused> {
    let bytes = u64::try_from(len).unwrap_or(u64::MAX);
    let volume = hypha_sys::filesystem_space(stream).map_or(u64::MAX, |space| space.total);
    if bytes > volume {
        let reason = format!(
            "a file of {bytes} bytes can never fit {}, whose volume holds {volume} bytes in all",
            stream.display()
        );
        return Err(Refused { never: true, ..Refused::with(GrowthStatus::NoSpace, reason) });
    }
    let Some(limit) = limit else { return Ok(()) };
    let margin = memory_margin(limit.limit);
    let never = bytes.saturating_add(margin) > limit.limit;
    if !never && bytes.saturating_add(margin) <= limit.headroom {
        return Ok(());
    }
    let reason = format!(
        "a file of {bytes} bytes {} the memory limit of {} bytes of control group {} ({} bytes \
         free, {margin} kept free): a page of {} counts against it, and the kernel would kill \
         the process past it",
        if never { "can never fit" } else { "does not fit" },
        limit.limit,
        limit.group.display(),
        limit.headroom,
        crate::domain::SHARED_MEMORY_ROOT
    );
    Err(Refused { never, ..Refused::with(GrowthStatus::NoSpace, reason) })
}

#[cfg(test)]
thread_local! {
    /// The `/proc/self/cgroup` text and the control group root this thread's reservations
    /// read in place of the process's own ([`fake_cgroup`]).
    static CGROUP: std::cell::RefCell<Option<(String, PathBuf)>> = const { std::cell::RefCell::new(None) };
}

/// Read the memory limit of this thread's reservations from `groups` and the tree at
/// `root`, a fake control group; `None` reads the process's own again.
#[cfg(test)]
pub(crate) fn fake_cgroup(fake: Option<(String, PathBuf)>) {
    CGROUP.set(fake);
}

/// The memory limit a reservation of this thread is charged to.
fn memory_limit() -> Option<hypha_sys::MemoryLimit> {
    #[cfg(test)]
    if let Some(limit) = CGROUP.with_borrow(|fake| {
        fake.as_ref().map(|(groups, root)| hypha_sys::memory_limit_in(groups, root))
    }) {
        return limit;
    }
    hypha_sys::memory_limit()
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
    /// File creations of this thread to let through, then to refuse, and the status the
    /// refusals take ([`inject_refusals`], [`inject_refusal_after`]).
    static INJECTED: std::cell::Cell<(u32, u32, GrowthStatus)> =
        const { std::cell::Cell::new((0, 0, GrowthStatus::NoSpace)) };
    /// Files of this thread larger than this are refused, as a `/dev/shm` with that much
    /// room left would ([`refuse_above`]).
    static ABOVE: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
    /// Renames of this thread to let through before one is refused ([`refuse_place_after`]).
    static PLACES: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

/// Refuse the next `count` file creations of this thread with `status`, as a full
/// `/dev/shm` or a resource limit would, before any file is made; 0 ends the refusals.
#[cfg(test)]
pub(crate) fn inject_refusals(count: u32, status: GrowthStatus) {
    INJECTED.set((0, count, status));
}

/// Let `skip` file creations of this thread through, then refuse one with `status`.
#[cfg(test)]
pub(crate) fn inject_refusal_after(skip: u32, status: GrowthStatus) {
    INJECTED.set((skip, 1, status));
}

/// Refuse every file of this thread larger than `bytes` with a full `/dev/shm`;
/// `usize::MAX` ends it.
#[cfg(test)]
pub(crate) fn refuse_above(bytes: usize) {
    ABOVE.set(bytes);
}

/// Let `skip` renames of this thread through, then refuse one, as a failed `rename` would.
#[cfg(test)]
pub(crate) fn refuse_place_after(skip: u32) {
    PLACES.set(Some(skip));
}

/// The injected refusals of this thread still to come.
#[cfg(test)]
pub(crate) fn injected_left() -> u32 {
    INJECTED.get().1
}

#[cfg(test)]
fn refuse_injected(len: usize) -> Option<Refused> {
    if len > ABOVE.get() {
        return Some(Refused::with(GrowthStatus::NoSpace, format!("no room for {len} bytes")));
    }
    let (skip, left, status) = INJECTED.get();
    if skip > 0 {
        INJECTED.set((skip.saturating_sub(1), left, status));
        return None;
    }
    (left > 0).then(|| {
        INJECTED.set((0, left.saturating_sub(1), status));
        Refused::with(status, "an injected refusal".to_owned())
    })
}

#[cfg(test)]
fn refuse_place() -> Option<Refused> {
    let skip = PLACES.get()?;
    PLACES.set(skip.checked_sub(1));
    (skip == 0).then(|| Refused::with(GrowthStatus::Backend, "an injected rename refusal".into()))
}

#[cfg(test)]
thread_local! {
    /// The files this thread placed, in order.
    pub(crate) static PLACED: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Reservations refused for the volume or the memory limit, a test's count.
#[cfg(test)]
pub(crate) static ROOM_REFUSALS: AtomicU64 = AtomicU64::new(0);

/// Port files made by this process, a test's count of file creations.
#[cfg(test)]
pub(crate) static CREATED: AtomicU64 = AtomicU64::new(0);

/// A port file under its temporary name, unlinked when it drops unplaced.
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

/// A port file made, reserved, written and mapped under its temporary name; a
/// [`Placement`] renames it into place. It is unlinked when it drops unplaced.
#[derive(Debug)]
pub(crate) struct Prepared<T> {
    temporary: Temporary,
    target: PathBuf,
    mapped: T,
}

/// Make the file `target` of port `port` in the stream directory `stream` under a
/// temporary name: `len` bytes, reserved whole, the words `header` written, then mapped by
/// `map`. `None` when the stream is gone. The file is closed when this returns.
fn prepare<T>(
    stream: &Path,
    port: u64,
    target: PathBuf,
    len: usize,
    header: &[(usize, u64)],
    map: impl FnOnce(&File) -> std::io::Result<T>,
) -> Result<Option<Prepared<T>>, Refused> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    #[cfg(test)]
    if let Some(refused) = refuse_injected(len) {
        return Err(refused);
    }
    #[cfg(test)]
    if let Err(refused) = check_room(stream, len, memory_limit()) {
        ROOM_REFUSALS.fetch_add(1, Ordering::Relaxed);
        return Err(refused);
    }
    #[cfg(not(test))]
    check_room(stream, len, memory_limit())?;
    let path = stream.join(format!("t{port}-{}.new", NEXT.fetch_add(1, Ordering::Relaxed)));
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
        Err(cause) => return Err(Refused::of("cannot create a port file", &cause)),
    };
    let temporary = Temporary { path, placed: false };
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
                "cannot size a port file of {len} bytes in {}: {cause}; free {}",
                stream.display(),
                crate::domain::SHARED_MEMORY_ROOT
            ),
        )
    })?;
    crate::registry::step();
    hypha_sys::shm::preallocate(&file, 0, bytes).map_err(|cause| {
        Refused::of(
            &format!("cannot reserve {len} bytes of {}", crate::domain::SHARED_MEMORY_ROOT),
            &cause,
        )
    })?;
    for &(index, value) in header {
        let at = u64::try_from(index.saturating_mul(WORD)).unwrap_or(u64::MAX);
        file.write_all_at(&value.to_le_bytes(), at)
            .map_err(|cause| Refused::of("cannot write a port file", &cause))?;
    }
    let mapped = map(&file).map_err(|cause| Refused::of("cannot map a port file", &cause))?;
    Ok(Some(Prepared { temporary, target, mapped }))
}

/// Renames prepared files into place, all or none: the files it placed are unlinked when it
/// drops before [`Placement::commit`].
#[derive(Debug, Default)]
pub(crate) struct Placement {
    placed: Vec<PathBuf>,
}

impl Placement {
    /// Rename `file` into place: its mapping, or `None` when the stream is gone.
    ///
    /// # Errors
    /// The [`Refused`] of a rename that failed; the temporary is unlinked.
    pub(crate) fn place<T>(&mut self, file: Prepared<T>) -> Result<Option<T>, Refused> {
        let Prepared { mut temporary, target, mapped } = file;
        #[cfg(test)]
        if let Some(refused) = refuse_place() {
            return Err(refused);
        }
        crate::registry::step();
        match std::fs::rename(&temporary.path, &target) {
            Ok(()) => temporary.placed = true,
            Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(cause) => return Err(Refused::of("cannot place a port file", &cause)),
        }
        #[cfg(test)]
        PLACED.with_borrow_mut(|placed| placed.push(target.clone()));
        self.placed.push(target);
        Ok(Some(mapped))
    }

    /// Keep every file placed.
    pub(crate) fn commit(mut self) {
        self.placed.clear();
    }
}

impl Drop for Placement {
    fn drop(&mut self) {
        for path in &self.placed {
            remove(path);
        }
    }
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
    /// Prepare slot chunk `shape` of port `port` in the stream directory `stream`, reserved
    /// whole. `None` when the stream is gone.
    ///
    /// # Errors
    /// The [`Refused`] of the step that failed; the temporary is unlinked.
    pub(crate) fn prepare(
        stream: &Path,
        port: u64,
        shape: ChunkShape,
    ) -> Result<Option<Prepared<Self>>, Refused> {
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
        prepare(stream, port, target, len, &header, |file| {
            let pool = SlotPool::map(file, 0, len, chunk::HEADER_BYTES, shape.slot_size)?;
            Ok(Self {
                shape,
                pool: Arc::new(pool),
                flags: (0..pub_flag_words(shape.slots)).map(|_| AtomicU64::new(0)).collect(),
            })
        })
    }

    /// Make and place slot chunk `shape`, as [`Self::prepare`] then a [`Placement`].
    ///
    /// # Errors
    /// The [`Refused`] of the step that failed; no file stays.
    pub(crate) fn make(
        stream: &Path,
        port: u64,
        shape: ChunkShape,
    ) -> Result<Option<Self>, Refused> {
        let Some(prepared) = Self::prepare(stream, port, shape)? else { return Ok(None) };
        let mut placement = Placement::default();
        let made = placement.place(prepared)?;
        placement.commit();
        Ok(made)
    }
}

/// A subscriber region as its publisher maps it, writable: the ring and the hold bitset of
/// one subscriber slot at one generation.
#[derive(Debug)]
pub(crate) struct RegionFile {
    pub(crate) slot: usize,
    pub(crate) generation: u64,
    map: AtomicMapping,
}

impl RegionFile {
    /// Prepare the region of subscriber slot `slot` at `generation` of port `port` in the
    /// stream directory `stream`, reserved whole. `None` when the stream is gone.
    ///
    /// # Errors
    /// The [`Refused`] of the step that failed; the temporary is unlinked.
    pub(crate) fn prepare(
        stream: &Path,
        port: u64,
        slot: usize,
        generation: u64,
    ) -> Result<Option<Prepared<Self>>, Refused> {
        let len = region_bytes(page());
        let target = region_path(stream, port, slot, generation);
        prepare(stream, port, target, len, &[], |file| {
            Ok(Self { slot, generation, map: AtomicMapping::map(file, 0, len)? })
        })
    }

    /// The path of the file.
    pub(crate) fn path(&self, stream: &Path, port: u64) -> PathBuf {
        region_path(stream, port, self.slot, self.generation)
    }

    /// The ring.
    pub(crate) fn ring(&self) -> Option<Ring<'_>> {
        Ring::new(self.map.atomics_u64(0, RING_WORDS)?)
    }

    /// The hold bitset over the index space.
    pub(crate) fn holds(&self) -> Option<&[AtomicU64]> {
        self.map.atomics_u64(RING_WORDS.saturating_mul(WORD), hold_words(INDEX_SPACE))
    }

    /// Every word of the region, for the fault tests to write into.
    #[cfg(test)]
    pub(crate) fn words(&self) -> &[AtomicU64] {
        let words = self.map.len().checked_div(WORD).expect("a word is 8 bytes");
        self.map.atomics_u64(0, words).expect("the region's words")
    }
}

/// Why a subscriber cannot open or map a port file now: the error its receive returns and
/// the system's text, which it logs once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ViewError {
    pub(crate) error: PortError,
    pub(crate) text: String,
}

impl ViewError {
    /// A file `path` that cannot be opened, read or mapped now: a resource limit when the
    /// process or the system has no descriptor (`EMFILE`, `ENFILE`), memory or address space
    /// left (`ENOMEM`), or refuses to lock more (`EAGAIN`: `HYPHA_MLOCK=1` locks each mapping
    /// against `RLIMIT_MEMLOCK` when it is made), else a backend error.
    pub(crate) fn quiet(path: &Path, cause: &std::io::Error) -> Self {
        use std::io::ErrorKind::{OutOfMemory, WouldBlock};
        let limited = matches!(cause.kind(), OutOfMemory | WouldBlock)
            || cause.raw_os_error().is_some_and(is_emfile);
        let error = if limited {
            PortError::ResourceLimit
        } else {
            PortError::Backend(crate::registry::BACKEND_REGISTRY)
        };
        Self { error, text: format!("{}: {cause}", path.display()) }
    }

    /// A file `path` a faulty peer or another build wrote, logged by [`corrupted`].
    fn corrupt(path: &Path, what: &str) -> Self {
        Self { error: corrupted(path, what), text: format!("{} {what}", path.display()) }
    }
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
    /// A [`ViewError`] of [`PortError::ResourceLimit`] when the system has no memory or
    /// address space for the mapping; of [`PortError::Backend`] with
    /// [`crate::control::BACKEND_CORRUPTED`] for a chunk that is not of this build or not of
    /// this port and serial, with the code of the registry for one that cannot be opened or
    /// read now.
    pub(crate) fn open(stream: &Path, port: u64, serial: u64) -> Result<Option<Self>, ViewError> {
        #[cfg(test)]
        if let Some(cause) = refuse_view() {
            return Err(cause);
        }
        let path = slot_chunk_path(stream, port, serial);
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(cause) => return Err(ViewError::quiet(&path, &cause)),
        };
        let mut header = [0_u8; chunk::HEADER_BYTES];
        match file.read_exact_at(&mut header, 0) {
            Ok(()) => {}
            Err(cause) if cause.kind() == std::io::ErrorKind::UnexpectedEof => {
                return Err(ViewError::corrupt(&path, "is too short"));
            }
            Err(cause) => return Err(ViewError::quiet(&path, &cause)),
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
            return Err(ViewError::corrupt(&path, "has no slot chunk magic"));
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
            return Err(ViewError::corrupt(&path, "has another layout"));
        }
        let len = shape.bytes();
        let file_len = file.metadata().map_err(|cause| ViewError::quiet(&path, &cause))?.len();
        if file_len < u64::try_from(len).unwrap_or(u64::MAX) {
            return Err(ViewError::corrupt(&path, "is shorter than its slots"));
        }
        let map =
            ReadMapping::map(&file, 0, len).map_err(|cause| ViewError::quiet(&path, &cause))?;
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
fn refuse_view() -> Option<ViewError> {
    let left = REFUSED_VIEWS.get();
    (left > 0).then(|| {
        REFUSED_VIEWS.set(left.saturating_sub(1));
        ViewError { error: PortError::ResourceLimit, text: "an injected refusal".to_owned() }
    })
}

/// A subscriber's own region of a publisher's port: its ring and its hold bitset, mapped
/// writable alone (`SHM-D2`).
#[derive(Debug)]
pub(crate) struct RegionView {
    map: AtomicMapping,
}

impl RegionView {
    /// Open the region of subscriber slot `slot` at `generation` of port `port` in the
    /// stream directory `stream`. `None` when the publisher has not made it (yet).
    ///
    /// # Errors
    /// A [`ViewError`] of [`PortError::ResourceLimit`] when the system has no memory or
    /// address space for the mapping, of [`PortError::Backend`] for a file that cannot be
    /// opened now or is shorter than a region.
    pub(crate) fn open(
        stream: &Path,
        port: u64,
        slot: usize,
        generation: u64,
    ) -> Result<Option<Self>, ViewError> {
        let path = region_path(stream, port, slot, generation);
        let file = match crate::registry::open_private(&path, false) {
            Ok(file) => file,
            Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(cause) => return Err(ViewError::quiet(&path, &cause)),
        };
        let len = region_bytes(page());
        let file_len = file.metadata().map_err(|cause| ViewError::quiet(&path, &cause))?.len();
        if file_len < u64::try_from(len).unwrap_or(u64::MAX) {
            return Err(ViewError::corrupt(&path, "is shorter than a region"));
        }
        let map =
            AtomicMapping::map(&file, 0, len).map_err(|cause| ViewError::quiet(&path, &cause))?;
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

/// Unlink every file of port `port` in the stream directory `stream`, its temporaries
/// included: the files of a removed or dead port.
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
pub(crate) mod tests;
