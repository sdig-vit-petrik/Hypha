//! Shared memory of the native transport (`hypha_shm`): typed mapped file regions and
//! the slots a publisher writes.
//!
//! Each mapping has one fixed role so safe code cannot alias incompatible views of the
//! same region (`docs/architecture/shm-transport.md` §8):
//!
//! - [`AtomicMapping`]: a read-write mapping viewed only as 64-bit atomics
//!   (`&[AtomicU64]`), never as plain bytes or mixed-width atomics;
//! - [`ReadMapping`]: a `PROT_READ` mapping viewed only as initialized bytes (`&[u8]`);
//! - [`SlotPool`]: a read-write payload mapping cut into slots, handing out at most one
//!   [`SlotMut`] per slot at a time via an in-process claim flag.
//!
//! Every view lies inside its mapping, is aligned, and lives no longer than the mapping.
//! What this module cannot enforce across processes is that another process obeys the
//! transport's protocol (SHM-P1..P4). A peer that breaks it can change bytes a reader is
//! reading; the reader still sees initialized bytes and the wire CRC refuses them.

use std::fs::File;
use std::os::fd::AsRawFd as _;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Internal shared mapping of a file region. Unmapped on drop.
#[derive(Debug)]
pub(crate) struct RawMapping {
    pub(crate) start: NonNull<u8>,
    pub(crate) len: usize,
}

// SAFETY: `RawMapping` is private and only exposed through `AtomicMapping` (atomic views),
// `ReadMapping` (read-only byte views of initialized file memory), and `SlotPool` (unique
// per-slot views gated by an atomic claim flag).
unsafe impl Send for RawMapping {}
// SAFETY: as for `Send`: none of the three public wrappers allows unsynchronized aliasing
// within the process.
unsafe impl Sync for RawMapping {}

impl RawMapping {
    pub(crate) fn map(
        file: &File,
        offset: u64,
        len: usize,
        writable: bool,
    ) -> std::io::Result<Self> {
        let invalid = || std::io::Error::from(std::io::ErrorKind::InvalidInput);
        let file_len = file.metadata()?.len();
        let end = offset.checked_add(u64::try_from(len).map_err(|_| invalid())?);
        let fits = end.is_some_and(|end| end <= file_len);
        let aligned = offset.checked_rem(page_size()).is_some_and(|rest| rest == 0);
        if len == 0 || !fits || !aligned {
            return Err(invalid());
        }
        let offset = libc::off_t::try_from(offset).map_err(|_| invalid())?;
        let protection =
            if writable { libc::PROT_READ | libc::PROT_WRITE } else { libc::PROT_READ };
        // SAFETY: a fresh shared mapping of a valid open file descriptor; the kernel picks
        // the address, so no existing memory is replaced. The region lies inside the file.
        let address = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                protection,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                offset,
            )
        };
        if address == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error());
        }
        let start = NonNull::new(address.cast::<u8>()).ok_or_else(invalid)?;
        Ok(Self { start, len })
    }
}

impl Drop for RawMapping {
    fn drop(&mut self) {
        // SAFETY: the region was mapped by `map` with this start and length, and every
        // view borrows its wrapper, so none outlives this call.
        unsafe { libc::munmap(self.start.as_ptr().cast(), self.len) };
    }
}

/// A read-write shared mapping viewed exclusively as 64-bit atomics (`AtomicU64`).
///
/// No byte view or other atomic width is exposed on this type, so safe code cannot
/// alias non-atomic reads or mixed-width atomics against it.
#[derive(Debug)]
pub struct AtomicMapping {
    raw: RawMapping,
}

impl AtomicMapping {
    /// Map `len` bytes of `file` from `offset`, shared and writable, for 64-bit atomic
    /// access. `offset` must be a multiple of the page size, and the file must be at least
    /// `offset + len` bytes long.
    ///
    /// # Errors
    /// The `mmap` failure, `InvalidInput` for a zero `len`, a misaligned `offset`, or a
    /// file shorter than the region.
    pub fn map(file: &File, offset: u64, len: usize) -> std::io::Result<Self> {
        Ok(Self { raw: RawMapping::map(file, offset, len, true)? })
    }

    /// The bytes mapped.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.raw.len
    }

    /// True for an empty mapping; never, since `map` refuses one.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.raw.len == 0
    }

    /// `count` 64-bit atomics at byte `offset`. `None` when the range is outside the
    /// mapping, misaligned, or empty.
    #[must_use]
    pub fn atomics_u64(&self, offset: usize, count: usize) -> Option<&[AtomicU64]> {
        let bytes = count.checked_mul(size_of::<AtomicU64>())?;
        let end = offset.checked_add(bytes)?;
        if end > self.raw.len || count == 0 {
            return None;
        }
        let start = Self::aligned_ptr::<AtomicU64>(self.raw.start.as_ptr().wrapping_add(offset))?;
        // SAFETY: the range is inside the live writable mapping and aligned for `AtomicU64`;
        // every bit pattern is a valid `AtomicU64`; `AtomicMapping` exposes no other view
        // type, so all accesses through this mapping are 64-bit atomic; the borrow ends
        // before the mapping drops.
        Some(unsafe { std::slice::from_raw_parts(start.as_ptr(), count) })
    }

    fn aligned_ptr<T>(address: *mut u8) -> Option<NonNull<T>> {
        let aligned = (address as usize).checked_rem(align_of::<T>()) == Some(0);
        aligned.then(|| NonNull::new(address.cast::<T>())).flatten()
    }
}

/// A read-only (`PROT_READ`) shared mapping of a file region, viewed as bytes.
#[derive(Debug)]
pub struct ReadMapping {
    raw: RawMapping,
}

impl ReadMapping {
    /// Map `len` bytes of `file` from `offset`, shared and read-only (`PROT_READ`).
    /// `offset` must be a multiple of the page size, and the file must be at least
    /// `offset + len` bytes long.
    ///
    /// # Errors
    /// The `mmap` failure, `InvalidInput` for a zero `len`, a misaligned `offset`, or a
    /// file shorter than the region.
    pub fn map(file: &File, offset: u64, len: usize) -> std::io::Result<Self> {
        Ok(Self { raw: RawMapping::map(file, offset, len, false)? })
    }

    /// The bytes mapped.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.raw.len
    }

    /// True for an empty mapping; never, since `map` refuses one.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.raw.len == 0
    }

    /// The `len` bytes at `offset`; `None` outside the mapping.
    ///
    /// The bytes are always initialized. Another process that breaks the transport's
    /// protocol may change them while they are read (see the module).
    #[must_use]
    pub fn bytes(&self, offset: usize, len: usize) -> Option<&[u8]> {
        let end = offset.checked_add(len)?;
        if end > self.raw.len {
            return None;
        }
        let address = self.raw.start.as_ptr().wrapping_add(offset);
        // SAFETY: the range is inside the live `PROT_READ` mapping; a mapped file region
        // holds initialized bytes; the borrow ends before the mapping drops.
        Some(unsafe { std::slice::from_raw_parts(address, len) })
    }
}

/// The slots of a publisher's payload, mapped writable by this process alone.
///
/// A slot is handed out as one [`SlotMut`] at a time: the in-process claim flag makes the
/// `&mut [u8]` unique.
#[derive(Debug)]
pub struct SlotPool {
    raw: RawMapping,
    slot_size: usize,
    /// The byte of the mapping where slot 0 starts.
    first: usize,
    claimed: Box<[AtomicBool]>,
}

impl SlotPool {
    /// Map `len` bytes of `file` from `offset`, shared and writable, and cut the bytes from
    /// `first` on into slots of `slot_size` bytes. The bytes before `first` (a chunk's header)
    /// are mapped and never handed out.
    ///
    /// # Errors
    /// The `mmap` failure, or `InvalidInput` when `offset` is misaligned, the region
    /// exceeds the file, `first` lies past `len`, `slot_size` is zero, or fewer than one slot
    /// fits.
    pub fn map(
        file: &File,
        offset: u64,
        len: usize,
        first: usize,
        slot_size: usize,
    ) -> std::io::Result<Self> {
        let slots =
            len.checked_sub(first).and_then(|rest| rest.checked_div(slot_size)).unwrap_or(0);
        if slots == 0 {
            return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
        }
        let raw = RawMapping::map(file, offset, len, true)?;
        let claimed = (0..slots).map(|_| AtomicBool::new(false)).collect();
        Ok(Self { raw, slot_size, first, claimed })
    }

    /// How many slots the pool holds.
    #[must_use]
    pub fn slots(&self) -> usize {
        self.claimed.len()
    }

    /// The bytes of one slot.
    #[must_use]
    pub const fn slot_size(&self) -> usize {
        self.slot_size
    }

    /// Claim slot `index` for writing. `None` when it is outside the pool or already
    /// claimed in this process.
    #[must_use]
    pub fn slot_mut(self: &Arc<Self>, index: usize) -> Option<SlotMut> {
        let flag = self.claimed.get(index)?;
        if flag.swap(true, Ordering::Acquire) {
            return None;
        }
        let offset = index.checked_mul(self.slot_size)?.checked_add(self.first)?;
        Some(SlotMut { pool: Arc::clone(self), index, offset })
    }
}

/// One slot of a [`SlotPool`], claimed for writing; released on drop.
#[derive(Debug)]
pub struct SlotMut {
    pool: Arc<SlotPool>,
    index: usize,
    offset: usize,
}

impl SlotMut {
    /// The slot's index in its pool.
    #[must_use]
    pub const fn index(&self) -> usize {
        self.index
    }

    /// The slot's bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        let address = self.pool.raw.start.as_ptr().wrapping_add(self.offset);
        // SAFETY: `SlotPool::map` verified `first + slots * slot_size <= len` and `slot_mut`
        // verified `index < slots` and claimed this slot exclusively. The bytes are
        // initialized and the borrow ends before `self` drops.
        unsafe { std::slice::from_raw_parts(address, self.pool.slot_size) }
    }

    /// The slot's bytes, to write into.
    pub fn as_mut_bytes(&mut self) -> &mut [u8] {
        let address = self.pool.raw.start.as_ptr().wrapping_add(self.offset);
        // SAFETY: `SlotPool::map` checked the mapping is writable and `slot_mut` that the
        // slot lies inside it (`index < slots`, `first + slots * slot_size <= len`). The claim flag
        // makes this the one view of the slot in the process, and `&mut self` the one borrow
        // of it; no other process maps the payload writable (module contract). The bytes are
        // initialized, and the borrow ends before the pool, which this value holds, drops.
        unsafe { std::slice::from_raw_parts_mut(address, self.pool.slot_size) }
    }
}

impl Drop for SlotMut {
    fn drop(&mut self) {
        if let Some(flag) = self.pool.claimed.get(self.index) {
            flag.store(false, Ordering::Release);
        }
    }
}

/// The effective user and group id of this process.
#[must_use]
pub fn effective_ids() -> (u32, u32) {
    let uid = crate::effective_uid();
    // SAFETY: `getegid` cannot fail and touches no memory of ours.
    let gid = unsafe { libc::getegid() };
    (uid, gid)
}

/// The page size of the host.
#[must_use]
pub fn page_size() -> u64 {
    // SAFETY: `sysconf` reads a constant of the system and touches no memory of ours.
    let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    u64::try_from(size).ok().filter(|size| *size > 0).unwrap_or(4096)
}

/// Reserve the blocks of the `len` bytes of `file` at `offset`, growing it to their end, so
/// a later write into a mapping of them cannot fail for want of space (no SIGBUS on a full
/// file system).
///
/// On macOS the blocks back the range only in a file that ends at `offset`: `fcntl`
/// `F_PREALLOCATE` has no position inside a file, and puts them past its end. In a file that
/// is sized already, a write into the range takes new blocks beside them.
///
/// # Errors
/// The failure of `posix_fallocate` or `F_PREALLOCATE`: `ENOSPC` when the file system is full,
/// and `FileTooLarge` for a range that no file can hold.
pub fn preallocate(file: &File, offset: u64, len: u64) -> std::io::Result<()> {
    let too_large = || std::io::Error::from(std::io::ErrorKind::FileTooLarge);
    let end = offset.checked_add(len).ok_or_else(too_large)?;
    let _ = libc::off_t::try_from(end).map_err(|_| too_large())?;
    let start = libc::off_t::try_from(offset).map_err(|_| too_large())?;
    let bytes = libc::off_t::try_from(len).map_err(|_| too_large())?;
    reserve(file, start, bytes)
}

#[cfg(target_os = "linux")]
fn reserve(file: &File, offset: libc::off_t, len: libc::off_t) -> std::io::Result<()> {
    // SAFETY: a plain system call on a valid open file descriptor; no memory is passed.
    let result = unsafe { libc::posix_fallocate(file.as_raw_fd(), offset, len) };
    if result == 0 { Ok(()) } else { Err(std::io::Error::from_raw_os_error(result)) }
}

#[cfg(target_os = "macos")]
fn reserve(file: &File, offset: libc::off_t, len: libc::off_t) -> std::io::Result<()> {
    let mut store = libc::fstore_t {
        fst_flags: libc::F_ALLOCATEALL,
        fst_posmode: libc::F_PEOFPOSMODE,
        fst_offset: 0,
        fst_length: len,
        fst_bytesalloc: 0,
    };
    // SAFETY: `F_PREALLOCATE` reads and writes the `fstore_t` this call passes, a live local,
    // and nothing else; the descriptor is valid.
    let result = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_PREALLOCATE, &raw mut store) };
    if result == -1 {
        return Err(std::io::Error::last_os_error());
    }
    // `posix_fallocate` grows the file to the end of the range, and never shortens it.
    let end = u64::try_from(offset.saturating_add(len)).unwrap_or(u64::MAX);
    if file.metadata()?.len() < end {
        file.set_len(end)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    use super::{AtomicMapping, ReadMapping, SlotPool, page_size, preallocate};

    fn file_of(len: u64, label: &str) -> (std::path::PathBuf, std::fs::File) {
        let path =
            std::env::temp_dir().join(format!("hypha_sys_shm_{label}_{}", std::process::id()));
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .expect("create");
        file.set_len(len).expect("size");
        (path, file)
    }

    /// A reservation grows a file to the end of its range and never shortens one that is
    /// longer; a range that cannot be expressed is refused.
    #[test]
    fn a_reservation_grows_a_file_to_the_end_of_its_range_and_never_shortens_it() {
        let page = page_size();
        let (path, file) = file_of(0, "reserve");
        preallocate(&file, 0, page).expect("a page");
        assert_eq!(file.metadata().expect("metadata").len(), page);
        preallocate(&file, page, page).expect("the next page");
        assert_eq!(file.metadata().expect("metadata").len(), page * 2);
        preallocate(&file, 0, page).expect("a page already there");
        assert_eq!(file.metadata().expect("metadata").len(), page * 2, "never shortened");
        let refused = preallocate(&file, u64::MAX, 1).expect_err("an offset past the signed range");
        assert_eq!(refused.kind(), std::io::ErrorKind::FileTooLarge);
        let max_offset = u64::try_from(libc::off_t::MAX).expect("positive off_t limit");
        let overflow =
            preallocate(&file, max_offset, 1).expect_err("a range past the signed limit");
        assert_eq!(overflow.kind(), std::io::ErrorKind::FileTooLarge);
        std::fs::remove_file(path).expect("remove");
    }

    #[test]
    #[cfg_attr(miri, ignore = "Miri does not support file-backed memory mappings")]
    fn two_atomic_mappings_of_one_file_share_their_atomics() {
        let page = page_size();
        let (path, file) = file_of(page * 2, "share");
        let first = AtomicMapping::map(&file, 0, 64).expect("map");
        let second = AtomicMapping::map(&file, 0, 64).expect("map");
        first.atomics_u64(8, 2).expect("view")[1].store(7, Ordering::Release);
        assert_eq!(second.atomics_u64(16, 1).expect("view")[0].load(Ordering::Acquire), 7);
        std::fs::remove_file(path).expect("remove");
    }

    #[test]
    #[cfg_attr(miri, ignore = "Miri does not support file-backed memory mappings")]
    fn a_view_outside_the_map_misaligned_or_empty_is_refused() {
        let page = page_size();
        let (path, file) = file_of(page, "refuse");
        let map = AtomicMapping::map(&file, 0, 64).expect("map");
        assert!(map.atomics_u64(64, 1).is_none(), "past the end");
        assert!(map.atomics_u64(4, 1).is_none(), "misaligned");
        assert!(map.atomics_u64(0, 0).is_none(), "empty");
        let read_only = ReadMapping::map(&file, 0, 64).expect("map");
        assert!(read_only.bytes(60, 5).is_none(), "past the end");
        assert!(read_only.bytes(usize::MAX, 2).is_none(), "overflowing");
        assert!(ReadMapping::map(&file, 1, 8).is_err(), "unaligned offset");
        let past = usize::try_from(page).expect("page") + 1;
        assert!(ReadMapping::map(&file, 0, past).is_err(), "past the file");
        assert!(SlotPool::map(&file, 0, 64, 0, 0).is_err(), "zero slot size");
        assert!(SlotPool::map(&file, 0, 64, 65, 8).is_err(), "a first slot past the mapping");
        assert!(SlotPool::map(&file, 0, 64, 56, 16).is_err(), "no slot after the first byte");
        std::fs::remove_file(path).expect("remove");
    }

    #[test]
    #[cfg_attr(miri, ignore = "Miri does not support file-backed memory mappings")]
    fn a_writable_map_of_a_file_opened_read_only_is_refused_by_the_kernel() {
        let page = page_size();
        let (path, _file) = file_of(page, "read_only_file");
        let read_only = std::fs::File::open(&path).expect("open read-only");
        let error = AtomicMapping::map(&read_only, 0, 64).expect_err("no write access");
        assert_eq!(error.raw_os_error(), Some(libc::EACCES));
        let error = SlotPool::map(&read_only, 0, 64, 0, 16).expect_err("no write access");
        assert_eq!(error.raw_os_error(), Some(libc::EACCES));
        assert!(ReadMapping::map(&read_only, 0, 64).is_ok(), "reading needs no write access");
        std::fs::remove_file(path).expect("remove");
    }

    #[test]
    #[cfg_attr(miri, ignore = "Miri does not support file-backed memory mappings")]
    fn a_mapping_reports_the_length_it_maps_and_is_never_empty() {
        let page = page_size();
        let (path, file) = file_of(page, "lengths");
        let atomics = AtomicMapping::map(&file, 0, 64).expect("map");
        assert_eq!((atomics.len(), atomics.is_empty()), (64, false));
        let reader = ReadMapping::map(&file, 0, 128).expect("map");
        assert_eq!((reader.len(), reader.is_empty()), (128, false));
        let pool = SlotPool::map(&file, 0, 64, 0, 16).expect("pool");
        assert_eq!((pool.slots(), pool.slot_size()), (4, 16));
        let headed = SlotPool::map(&file, 0, 64, 16, 16).expect("pool");
        assert_eq!(headed.slots(), 3, "the bytes before the first slot hold none");
        std::fs::remove_file(path).expect("remove");
    }

    #[test]
    #[cfg_attr(miri, ignore = "Miri does not support file-backed memory mappings")]
    fn a_slot_is_claimed_once_until_its_view_drops() {
        let page = page_size();
        let (path, file) = file_of(page, "slots");
        let pool = Arc::new(SlotPool::map(&file, 0, 80, 16, 16).expect("pool"));
        assert_eq!(pool.slots(), 4);
        let mut slot = pool.slot_mut(1).expect("free");
        assert!(pool.slot_mut(1).is_none(), "claimed");
        assert!(pool.slot_mut(4).is_none(), "outside");
        slot.as_mut_bytes().fill(9);
        assert_eq!(slot.as_bytes(), &[9_u8; 16]);
        drop(slot);
        assert!(pool.slot_mut(1).is_some(), "released");
        let reader = ReadMapping::map(&file, 0, 80).expect("map");
        assert_eq!(reader.bytes(32, 16), Some(&[9_u8; 16][..]), "slot 1 starts after the first");
        assert_eq!(reader.bytes(0, 16), Some(&[0_u8; 16][..]), "the header stays untouched");
        std::fs::remove_file(path).expect("remove");
    }
}
