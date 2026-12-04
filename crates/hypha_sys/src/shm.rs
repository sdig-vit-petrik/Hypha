//! Shared memory of the native transport (`hypha_shm`): a mapped file region, the atomic
//! and byte views into it, and the slots a publisher writes.
//!
//! The transport's protocol decides who may write what (`docs/design/shm-transport.md`,
//! SHM-P1..P4). This module guarantees what Rust needs regardless of the protocol:
//!
//! - every view lies inside its mapping, is aligned, and lives no longer than it;
//! - an atomic view is made only of a writable mapping, so an atomic operation never
//!   faults on a read-only page;
//! - a byte view reads bytes that are always initialized: a mapping of a file holds the
//!   file's bytes, zero where nothing was written;
//! - a writable slot view ([`SlotMut`]) is unique within the process: a slot is claimed
//!   before it is handed out and released when the view drops. No other process maps the
//!   payload of a publisher writable, so no other `&mut` to the same bytes exists.
//!
//! What it cannot guarantee is that another process keeps to the protocol. A process that
//! breaks it can change bytes a reader is reading; the reader then sees different bytes,
//! never uninitialized ones, and the frame's checksum refuses them.

use std::fs::File;
use std::os::fd::AsRawFd as _;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// A shared mapping of a region of a file. Unmapped on drop.
#[derive(Debug)]
pub struct Mapping {
    start: NonNull<u8>,
    len: usize,
    writable: bool,
}

// SAFETY: the mapping is plain memory owned by this value; every view into it is
// either atomic or follows the claim rules of this module, so sharing it between
// threads adds no data race the views do not already exclude.
unsafe impl Send for Mapping {}
// SAFETY: as for `Send`: `&Mapping` hands out only atomic views, byte views of memory
// that is always initialized, and unique slot views (through `SlotPool`).
unsafe impl Sync for Mapping {}

impl Mapping {
    /// Map `len` bytes of `file` from `offset`, shared. `writable` maps them read-write,
    /// else read-only. `offset` must be a multiple of the page size, and the file must be
    /// at least `offset + len` bytes long (a shorter file would fault on access).
    ///
    /// # Errors
    /// The `mmap` failure, `InvalidInput` for a zero `len`, a misaligned `offset`, or a
    /// file shorter than the region.
    pub fn map(file: &File, offset: u64, len: usize, writable: bool) -> std::io::Result<Self> {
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
        Ok(Self { start, len, writable })
    }

    /// The bytes mapped.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// True for an empty mapping; never, since `map` refuses one.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The pointer to `count` values of `T` at `offset`, when the range lies inside the
    /// mapping, is aligned for `T`, and the mapping is writable.
    fn typed<T>(&self, offset: usize, count: usize) -> Option<NonNull<T>> {
        let bytes = count.checked_mul(size_of::<T>())?;
        let end = offset.checked_add(bytes)?;
        if !self.writable || end > self.len || count == 0 {
            return None;
        }
        let address = self.start.as_ptr().wrapping_add(offset);
        let aligned = (address as usize).checked_rem(align_of::<T>()) == Some(0);
        aligned.then(|| NonNull::new(address.cast::<T>())).flatten()
    }

    /// `count` 64-bit atomics at `offset`. `None` when the range is outside the mapping,
    /// misaligned, empty, or the mapping is read-only.
    #[must_use]
    pub fn atomics_u64(&self, offset: usize, count: usize) -> Option<&[AtomicU64]> {
        let start = self.typed::<AtomicU64>(offset, count)?;
        // SAFETY: the range is inside the live mapping and aligned (`typed`); every bit
        // pattern is a valid `AtomicU64`; the memory is only ever accessed atomically or
        // through the other views of this module, which never overlap an atomic range by
        // the layout of the transport; the borrow ends before the mapping drops.
        Some(unsafe { std::slice::from_raw_parts(start.as_ptr(), count) })
    }

    /// `count` 32-bit atomics at `offset`, as [`Self::atomics_u64`].
    #[must_use]
    pub fn atomics_u32(&self, offset: usize, count: usize) -> Option<&[AtomicU32]> {
        let start = self.typed::<AtomicU32>(offset, count)?;
        // SAFETY: as in `atomics_u64`, for `AtomicU32`.
        Some(unsafe { std::slice::from_raw_parts(start.as_ptr(), count) })
    }

    /// The `len` bytes at `offset`, read as they are; `None` outside the mapping.
    ///
    /// The bytes are always initialized. Another process that breaks the transport's
    /// protocol may change them while they are read (see the module).
    #[must_use]
    pub fn bytes(&self, offset: usize, len: usize) -> Option<&[u8]> {
        let end = offset.checked_add(len)?;
        if end > self.len {
            return None;
        }
        let address = self.start.as_ptr().wrapping_add(offset);
        // SAFETY: the range is inside the live mapping; a mapped file region holds
        // initialized bytes; the borrow ends before the mapping drops.
        Some(unsafe { std::slice::from_raw_parts(address, len) })
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: the region was mapped by `map` with this start and length, and every
        // view borrows `self`, so none outlives this call.
        unsafe { libc::munmap(self.start.as_ptr().cast(), self.len) };
    }
}

/// The slots of a publisher's payload, mapped writable by this process alone.
///
/// A slot is handed out as one [`SlotMut`] at a time: the in-process claim flag makes the
/// `&mut [u8]` unique.
#[derive(Debug)]
pub struct SlotPool {
    map: Mapping,
    slot_size: usize,
    claimed: Box<[AtomicBool]>,
}

impl SlotPool {
    /// The pool of `map`, cut into slots of `slot_size` bytes.
    ///
    /// # Errors
    /// `InvalidInput` when `map` is read-only or `slot_size` is zero.
    pub fn new(map: Mapping, slot_size: usize) -> std::io::Result<Self> {
        let slots = map.len.checked_div(slot_size).unwrap_or(0);
        if !map.writable || slots == 0 {
            return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
        }
        let claimed = (0..slots).map(|_| AtomicBool::new(false)).collect();
        Ok(Self { map, slot_size, claimed })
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
        let offset = index.checked_mul(self.slot_size)?;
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
        self.pool.map.bytes(self.offset, self.pool.slot_size).unwrap_or_default()
    }

    /// The slot's bytes, to write into.
    pub fn as_mut_bytes(&mut self) -> &mut [u8] {
        let address = self.pool.map.start.as_ptr().wrapping_add(self.offset);
        // SAFETY: `SlotPool::new` checked the map is writable and `slot_mut` that the slot
        // lies inside it (index < slots, slots * slot_size <= len). The claim flag makes
        // this the one view of the slot in the process, and `&mut self` the one borrow of
        // it; no other process maps the payload writable (module contract). The bytes are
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
    // SAFETY: `geteuid` cannot fail and touches no memory of ours.
    let uid = unsafe { libc::geteuid() };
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
/// `/dev/shm`).
///
/// # Errors
/// The failure of `posix_fallocate`, `ENOSPC` when the file system is full.
#[cfg(target_os = "linux")]
pub fn preallocate(file: &File, offset: u64, len: u64) -> std::io::Result<()> {
    let invalid = |_| std::io::Error::from(std::io::ErrorKind::InvalidInput);
    let offset = libc::off_t::try_from(offset).map_err(invalid)?;
    let len = libc::off_t::try_from(len).map_err(invalid)?;
    // SAFETY: a plain system call on a valid open file descriptor; no memory is passed.
    let result = unsafe { libc::posix_fallocate(file.as_raw_fd(), offset, len) };
    if result == 0 { Ok(()) } else { Err(std::io::Error::from_raw_os_error(result)) }
}

/// The free and the total bytes of the file system that holds `path`: what a process that
/// is not the superuser may still use, and the whole size.
///
/// # Errors
/// The failure of `statvfs`, or `InvalidInput` for a path with a NUL byte.
#[cfg(target_os = "linux")]
pub fn space_of(path: &std::path::Path) -> std::io::Result<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt as _;

    let path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` is a NUL-terminated string that lives through the call, and `stat` is
    // a writable `statvfs` the call fills when it returns 0.
    let result = unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `statvfs` returned 0, so it filled every field of `stat`.
    let stat = unsafe { stat.assume_init() };
    // The fields are 64-bit on the 64-bit Linux targets of hypha.
    let free = stat.f_bavail.saturating_mul(stat.f_frsize);
    let total = stat.f_blocks.saturating_mul(stat.f_frsize);
    Ok((free, total))
}

#[cfg(test)]
#[expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "a failed setup is a test failure"
)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    use super::{Mapping, SlotPool, page_size};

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

    #[cfg(target_os = "linux")]
    #[test]
    fn the_space_of_a_directory_is_read_and_a_missing_path_is_refused() {
        let (free, total) = super::space_of(&std::env::temp_dir()).expect("space");
        assert!(total > 0 && free <= total, "free {free} of {total}");
        assert!(super::space_of(std::path::Path::new("/hypha-no-such-path")).is_err());
    }

    #[test]
    fn two_mappings_of_one_file_share_their_atomics() {
        let page = page_size();
        let (path, file) = file_of(page * 2, "share");
        let first = Mapping::map(&file, 0, 64, true).expect("map");
        let second = Mapping::map(&file, 0, 64, true).expect("map");
        first.atomics_u64(8, 2).expect("view")[1].store(7, Ordering::Release);
        assert_eq!(second.atomics_u64(16, 1).expect("view")[0].load(Ordering::Acquire), 7);
        assert_eq!(second.bytes(16, 1), Some(&[7_u8][..]));
        std::fs::remove_file(path).expect("remove");
    }

    #[test]
    fn a_view_outside_the_map_misaligned_or_read_only_is_refused() {
        let page = page_size();
        let (path, file) = file_of(page, "refuse");
        let map = Mapping::map(&file, 0, 64, true).expect("map");
        assert!(map.atomics_u64(64, 1).is_none(), "past the end");
        assert!(map.atomics_u64(4, 1).is_none(), "misaligned");
        assert!(map.atomics_u32(0, 0).is_none(), "empty");
        assert!(map.bytes(60, 5).is_none(), "past the end");
        assert!(map.bytes(usize::MAX, 2).is_none(), "overflowing");
        let read_only = Mapping::map(&file, 0, 64, false).expect("map");
        assert!(read_only.atomics_u64(0, 1).is_none(), "read-only");
        assert!(Mapping::map(&file, 1, 8, false).is_err(), "unaligned offset");
        let past = usize::try_from(page).expect("page") + 1;
        assert!(Mapping::map(&file, 0, past, false).is_err(), "past the file");
        std::fs::remove_file(path).expect("remove");
    }

    #[test]
    fn a_slot_is_claimed_once_until_its_view_drops() {
        let page = page_size();
        let (path, file) = file_of(page, "slots");
        let map = Mapping::map(&file, 0, 64, true).expect("map");
        let pool = Arc::new(SlotPool::new(map, 16).expect("pool"));
        assert_eq!(pool.slots(), 4);
        let mut slot = pool.slot_mut(1).expect("free");
        assert!(pool.slot_mut(1).is_none(), "claimed");
        assert!(pool.slot_mut(4).is_none(), "outside");
        slot.as_mut_bytes().fill(9);
        assert_eq!(slot.as_bytes(), &[9_u8; 16]);
        drop(slot);
        assert!(pool.slot_mut(1).is_some(), "released");
        let reader = Mapping::map(&file, 0, 64, false).expect("map");
        assert_eq!(reader.bytes(16, 16), Some(&[9_u8; 16][..]));
        std::fs::remove_file(path).expect("remove");
    }
}
