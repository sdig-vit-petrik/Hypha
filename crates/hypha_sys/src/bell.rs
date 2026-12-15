//! The wait word of a `WaitSet` (`docs/architecture/shm-transport.md` section 7): a futex on Linux,
//! `os_sync_wait_on_address` on macOS (14.4 or later).
//!
//! A [`Bell`] is a mapped page of a file that the `WaitSet`'s owner and every sender map. Its
//! first 32-bit word counts rings; the second says the owner has gone. A sender
//! [`rings`](Bell::ring): one atomic increment and one wake call. The owner reads
//! [`current`](Bell::current) first, then looks for work, then
//! [`waits`](Bell::wait) with the value it read: a ring after the read changes the word, so
//! the wait returns at once and no ring is lost.
//!
//! A process stop must end a wait that no sender rings (a signal handler runs on any thread).
//! A bell that [`enrolls`](Bell::enroll_for_stop) is rung by [`ring_all`], which the SIGINT
//! and SIGTERM handler and a node's shutdown call.
//!
//! The wait and the wake are the only operating-system calls here, each in one private
//! function of `os`, so that another system's implementation takes its place without a
//! change of the safe API.
//!
//! Apple documents no `os_sync_*` call as async-signal-safe: its header and the `sigaction`
//! man page of the SDK do not list one. A signal handler therefore does not wake on macOS
//! ([`ring_all`] counts the rings only there); the wait of macOS ends after
//! `os::STOP_POLL` instead, so a `WaitSet` whose thread the signal did not interrupt sees
//! the stop at its next turn.

use std::fs::File;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use crate::shm::{RawMapping, page_size};

/// The byte offset of the ring counter.
const SEQUENCE: usize = 0;

/// The byte offset of the closed flag.
const CLOSED: usize = 4;

/// The bytes of a bell the words use.
const USED: usize = 8;

/// How many bells of one process can enroll for [`ring_all`].
const ENROLLED: usize = 256;

/// The addresses of the enrolled wait words; 0 is a free slot. Fixed in size, no lock, no
/// allocation: [`ring_all`] reads it in a signal handler.
static WAITERS: [AtomicUsize; ENROLLED] = [const { AtomicUsize::new(0) }; ENROLLED];

/// How many [`ring_all`] calls are running. A bell leaves the table, then waits for it to be
/// zero, before it unmaps its word.
static RINGING: AtomicUsize = AtomicUsize::new(0);

/// What ended a [`Bell::wait`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Waited {
    /// The word had changed already, or a ring woke the wait.
    Rung,
    /// The timeout passed.
    TimedOut,
    /// A signal interrupted the wait.
    Interrupted,
}

/// A mapped wait word.
#[derive(Debug)]
pub struct Bell {
    raw: RawMapping,
    /// The slot of [`WAITERS`] that holds this bell's counter, once it enrolled.
    enrolled: Option<usize>,
}

impl Bell {
    /// Map the page at the start of `file`, shared. The file must be one page long at least.
    ///
    /// # Errors
    /// The `mmap` failure, or `InvalidInput` for a file shorter than a page.
    pub fn map(file: &File) -> std::io::Result<Self> {
        let page = usize::try_from(page_size())
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
        if page < USED {
            // COVERAGE: `USED` is a few words and every page size of a supported host is 4 KiB or
            // more, so no test can make a page smaller.
            return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
        }
        Ok(Self { raw: RawMapping::map(file, 0, page, true)?, enrolled: None })
    }

    /// Have [`ring_all`] ring this bell until it drops: a process stop wakes its waiter.
    ///
    /// # Errors
    /// `QuotaExceeded` when [`ENROLLED`] bells of this process are enrolled already.
    pub fn enroll_for_stop(&mut self) -> std::io::Result<()> {
        if self.enrolled.is_some() {
            return Ok(());
        }
        let address = std::ptr::from_ref(self.word(SEQUENCE)).expose_provenance();
        let free = WAITERS.iter().position(|slot| {
            slot.compare_exchange(0, address, Ordering::SeqCst, Ordering::SeqCst).is_ok()
        });
        self.enrolled =
            Some(free.ok_or_else(|| std::io::Error::from(std::io::ErrorKind::QuotaExceeded))?);
        Ok(())
    }

    /// The 32-bit word at byte `offset`; `offset` is [`SEQUENCE`] or [`CLOSED`].
    fn word(&self, offset: usize) -> &AtomicU32 {
        #[expect(
            clippy::cast_ptr_alignment,
            reason = "the mapping starts on a page and both offsets are multiples of 4"
        )]
        let address = self.raw.start.as_ptr().wrapping_add(offset).cast::<AtomicU32>();
        // SAFETY: `map` made the mapping a page long, at least `USED` bytes, and both offsets
        // end inside it; the mapping starts on a page, so the address is aligned for
        // `AtomicU32`; every bit pattern is a valid `AtomicU32`; no other view of this mapping
        // exists, so every access to it is a 32-bit atomic; the borrow ends before the
        // mapping drops.
        unsafe { &*address }
    }

    /// The ring counter: read it before looking for work, and pass it to [`Self::wait`].
    #[must_use]
    pub fn current(&self) -> u32 {
        self.word(SEQUENCE).load(Ordering::Acquire)
    }

    /// Count a ring and wake the waiter. One atomic increment and one system call.
    ///
    /// # Errors
    /// The failure of the wake call.
    pub fn ring(&self) -> std::io::Result<()> {
        let sequence = self.word(SEQUENCE);
        sequence.fetch_add(1, Ordering::AcqRel);
        os::wake(sequence)
    }

    /// Wait until the counter differs from `seen`, a ring wakes the wait, or `timeout`
    /// passes (`None`: no limit). `seen` is the value [`Self::current`] gave before the
    /// caller looked for work.
    ///
    /// A signal whose handler restarts system calls (`SA_RESTART`) does not end a wait with
    /// no timeout; give a timeout where a signal must be seen.
    ///
    /// # Errors
    /// The failure of the wait call, other than an interrupting signal.
    pub fn wait(&self, seen: u32, timeout: Option<Duration>) -> std::io::Result<Waited> {
        os::wait(self.word(SEQUENCE), seen, timeout)
    }

    /// Say that the owner is open (`false`) or has gone (`true`). A sender that reads a gone
    /// owner stops ringing.
    pub fn set_closed(&self, closed: bool) {
        self.word(CLOSED).store(u32::from(closed), Ordering::Release);
    }

    /// True once the owner said it has gone.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.word(CLOSED).load(Ordering::Acquire) != 0
    }
}

impl Drop for Bell {
    fn drop(&mut self) {
        let Some(slot) = self.enrolled.and_then(|index| WAITERS.get(index)) else { return };
        slot.store(0, Ordering::SeqCst);
        // A `ring_all` that read the address may still be using it; the mapping goes after.
        // COVERAGE: the loop runs only while another thread is inside `ring_all` with this bell's
        // address; a test would need a stop signal to land in that window.
        while RINGING.load(Ordering::SeqCst) != 0 {
            std::hint::spin_loop();
        }
    }
}

/// Bytes of the header and of each slot in a [`BellTable`]: one 64-byte cache line each.
pub const BELL_SLOT_BYTES: usize = 64;

/// Bytes a [`BellTable`] of `slots` slots takes: one 64-byte header plus `slots` slots.
#[must_use]
pub const fn bell_table_bytes(slots: usize) -> Option<usize> {
    match slots.checked_add(1) {
        Some(total) => total.checked_mul(BELL_SLOT_BYTES),
        None => None,
    }
}

/// Fixed shared-memory table of `WaitSet` bells (`docs/architecture/shm-transport.md` §7).
///
/// The first 64 bytes hold 8 `AtomicU64` header words (magic, graph epoch). Each slot
/// `0..slots` occupies its own 64-byte cache line with strictly disjoint atomic widths:
/// - bytes `0..4`: `AtomicU32` ring counter (`sequence`, the futex / `os_sync` wait word)
/// - bytes `4..8`: `AtomicU32` flags (open, graph-watching)
/// - bytes `8..16`: `AtomicU64` slot field 0 (generation)
/// - bytes `16..24`: `AtomicU64` slot field 1 (owner node id)
///
/// One mapping per domain serves every `WaitSet` and `GraphWatch` without per-WaitSet
/// files, dynamic mappings, or `SIGKILL` VMA leaks (#771).
#[derive(Debug)]
pub struct BellTable {
    raw: RawMapping,
    slots: usize,
}

impl BellTable {
    /// Map a bell table of `slots` slots from the start of `file`.
    ///
    /// # Errors
    /// `InvalidInput` when `slots` is zero or the file is shorter than [`bell_table_bytes`],
    /// or the `mmap` failure.
    pub fn map(file: &File, slots: usize) -> std::io::Result<Self> {
        let invalid = || std::io::Error::from(std::io::ErrorKind::InvalidInput);
        if slots == 0 {
            return Err(invalid());
        }
        let len = bell_table_bytes(slots).ok_or_else(invalid)?;
        Ok(Self { raw: RawMapping::map(file, 0, len, true)?, slots })
    }

    /// Number of bell slots in the table.
    #[must_use]
    pub const fn slots(&self) -> usize {
        self.slots
    }

    fn slot_offset(&self, slot: usize) -> Option<usize> {
        (slot < self.slots).then(|| slot.checked_add(1)?.checked_mul(BELL_SLOT_BYTES)).flatten()
    }

    fn word_u32(&self, byte_offset: usize) -> Option<&AtomicU32> {
        if byte_offset.checked_add(size_of::<AtomicU32>())? > self.raw.len {
            // COVERAGE: every offset comes from `slot_offset` or the 8 header words, which stay
            // inside the table that `map` sized, so the word is inside the mapping.
            return None;
        }
        #[expect(
            clippy::cast_ptr_alignment,
            reason = "page-aligned mapping and offsets are multiples of 4"
        )]
        let address = self.raw.start.as_ptr().wrapping_add(byte_offset).cast::<AtomicU32>();
        // SAFETY: range is inside the live mapping, 4-byte aligned, and only ever accessed as
        // `AtomicU32` (bytes 0..8 of each slot); borrow ends before the mapping drops.
        Some(unsafe { &*address })
    }

    fn word_u64(&self, byte_offset: usize) -> Option<&AtomicU64> {
        if byte_offset.checked_add(size_of::<AtomicU64>())? > self.raw.len {
            // COVERAGE: every offset comes from `slot_offset` or the 8 header words, which stay
            // inside the table that `map` sized, so the word is inside the mapping.
            return None;
        }
        #[expect(
            clippy::cast_ptr_alignment,
            reason = "page-aligned mapping and offsets are multiples of 8"
        )]
        let address = self.raw.start.as_ptr().wrapping_add(byte_offset).cast::<AtomicU64>();
        // SAFETY: range is inside the live mapping, 8-byte aligned, and only ever accessed as
        // `AtomicU64` (header bytes 0..64, or slot bytes 8..24); borrow ends before drop.
        Some(unsafe { &*address })
    }

    /// Header word `index` (`0..8`) of the table.
    #[must_use]
    pub fn header_u64(&self, index: usize) -> Option<&AtomicU64> {
        (index < 8).then(|| self.word_u64(index.checked_mul(size_of::<AtomicU64>())?)).flatten()
    }

    /// Flags word of `slot`.
    #[must_use]
    pub fn slot_flags(&self, slot: usize) -> Option<&AtomicU32> {
        self.word_u32(self.slot_offset(slot)?.checked_add(CLOSED)?)
    }

    /// Metadata `AtomicU64` word `field` (`0` = generation, `1` = owner node) of `slot`.
    #[must_use]
    pub fn slot_u64(&self, slot: usize, field: usize) -> Option<&AtomicU64> {
        if field >= 2 {
            return None;
        }
        let base = self.slot_offset(slot)?.checked_add(USED)?;
        self.word_u64(base.checked_add(field.checked_mul(size_of::<AtomicU64>())?)?)
    }

    fn sequence(&self, slot: usize) -> Option<&AtomicU32> {
        self.word_u32(self.slot_offset(slot)?.checked_add(SEQUENCE)?)
    }

    /// Current ring counter of `slot`.
    #[must_use]
    pub fn current(&self, slot: usize) -> Option<u32> {
        Some(self.sequence(slot)?.load(Ordering::Acquire))
    }

    /// Increment the ring counter of `slot` and wake waiters.
    ///
    /// # Errors
    /// `InvalidInput` if `slot` is out of range, or the OS wake failure.
    pub fn ring(&self, slot: usize) -> std::io::Result<()> {
        let sequence = self
            .sequence(slot)
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
        sequence.fetch_add(1, Ordering::AcqRel);
        os::wake(sequence)
    }

    /// Wait on `slot`'s ring counter while it holds `seen`, up to `timeout`.
    ///
    /// # Errors
    /// `InvalidInput` if `slot` is out of range, or the OS wait failure.
    pub fn wait(
        &self,
        slot: usize,
        seen: u32,
        timeout: Option<Duration>,
    ) -> std::io::Result<Waited> {
        let sequence = self
            .sequence(slot)
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
        os::wait(sequence, seen, timeout)
    }

    /// Enroll `slot` for process-stop wake-ups via [`ring_all`] until the returned guard
    /// drops.
    ///
    /// # Errors
    /// `InvalidInput` if `slot` is out of range; `QuotaExceeded` when [`ENROLLED`] bells of
    /// this process are already enrolled.
    pub fn enroll_for_stop(self: &Arc<Self>, slot: usize) -> std::io::Result<StopEnrollment> {
        let sequence = self
            .sequence(slot)
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
        let address = std::ptr::from_ref(sequence).expose_provenance();
        let free = WAITERS.iter().position(|entry| {
            entry.compare_exchange(0, address, Ordering::SeqCst, Ordering::SeqCst).is_ok()
        });
        let enrolled =
            free.ok_or_else(|| std::io::Error::from(std::io::ErrorKind::QuotaExceeded))?;
        Ok(StopEnrollment { _table: Arc::clone(self), enrolled })
    }
}

/// Keeps one [`BellTable`] slot enrolled in [`WAITERS`] for [`ring_all`] until drop.
///
/// The enrollment is cleared and in-flight [`ring_all`] calls finish before `_table` drops.
#[derive(Debug)]
pub struct StopEnrollment {
    enrolled: usize,
    _table: Arc<BellTable>,
}

impl Drop for StopEnrollment {
    fn drop(&mut self) {
        // COVERAGE: `enrolled` is a place that `enroll_for_stop` found in `WAITERS`, so it is in
        // range; the loop runs only while another thread is inside `ring_all` with this bell's
        // address, and a test would need a stop signal to land in that window.
        if let Some(slot) = WAITERS.get(self.enrolled) {
            slot.store(0, Ordering::SeqCst);
            while RINGING.load(Ordering::SeqCst) != 0 {
                std::hint::spin_loop();
            }
        }
    }
}

/// Ring every enrolled bell of this process. On Linux async-signal-safe: atomics and one wake
/// call each, no lock, no allocation. A failed wake is ignored: nothing can be done about it.
/// On macOS it makes no wake call when `from_handler`: no wake call there is documented as
/// async-signal-safe, so a waiter finds the new count at its next wait (`os::STOP_POLL`).
pub fn ring_all(from_handler: bool) {
    RINGING.fetch_add(1, Ordering::SeqCst);
    for slot in &WAITERS {
        let address = slot.load(Ordering::SeqCst);
        if address != 0 {
            ring_address(address, from_handler);
        }
    }
    RINGING.fetch_sub(1, Ordering::SeqCst);
}

/// Ring the counter word at `address`, which a [`Bell`] enrolled.
fn ring_address(address: usize, from_handler: bool) {
    let word = std::ptr::with_exposed_provenance::<AtomicU32>(address);
    // SAFETY: `address` is the counter word of a mapped bell, aligned. The bell leaves
    // `WAITERS` and waits for `RINGING` to reach zero before it unmaps, and the caller raised
    // `RINGING` before it read `address`, so the mapping is live for this call.
    let word = unsafe { &*word };
    word.fetch_add(1, Ordering::AcqRel);
    if !(from_handler && os::WAKE_UNSAFE_IN_HANDLER) {
        let _ = os::wake(word);
    }
}

/// The futex calls of Linux.
#[cfg(target_os = "linux")]
mod os {
    use std::sync::atomic::AtomicU32;
    use std::time::Duration;

    use super::Waited;

    /// `FUTEX_WAKE` is a system call and async-signal-safe.
    pub(super) const WAKE_UNSAFE_IN_HANDLER: bool = false;

    /// The `futex` limit of a timeout, to the nanosecond.
    pub(super) fn timespec_of(timeout: Duration) -> libc::timespec {
        libc::timespec {
            tv_sec: libc::time_t::try_from(timeout.as_secs()).unwrap_or(libc::time_t::MAX),
            tv_nsec: libc::c_long::from(timeout.subsec_nanos()),
        }
    }

    /// `FUTEX_WAIT` on `word` while it holds `seen`, shared between processes. The timeout is
    /// relative, on the monotonic clock.
    pub(super) fn wait(
        word: &AtomicU32,
        seen: u32,
        timeout: Option<Duration>,
    ) -> std::io::Result<Waited> {
        let limit = timeout.map(timespec_of);
        let limit_pointer = limit.as_ref().map_or(std::ptr::null(), std::ptr::from_ref);
        // SAFETY: `word` is a live, aligned 32-bit word and `limit` lives on this stack frame
        // for the whole call; the system call reads the word and the timeout and writes
        // nothing; the unused arguments are null and zero.
        let result = unsafe {
            libc::syscall(
                libc::SYS_futex,
                word.as_ptr(),
                libc::c_long::from(libc::FUTEX_WAIT),
                libc::c_long::from(seen),
                limit_pointer,
                std::ptr::null::<u32>(),
                0 as libc::c_long,
            )
        };
        if result == 0 {
            return Ok(Waited::Rung);
        }
        let cause = std::io::Error::last_os_error();
        match cause.raw_os_error() {
            Some(libc::EAGAIN) => Ok(Waited::Rung),
            Some(libc::ETIMEDOUT) => Ok(Waited::TimedOut),
            Some(libc::EINTR) => Ok(Waited::Interrupted),
            // COVERAGE: the word and the timeout are valid for the whole call, so the kernel
            // refuses with no other error (EFAULT, EINVAL, ENOSYS) than one a test cannot make.
            _ => Err(cause),
        }
    }

    /// `FUTEX_WAKE` of every waiter on `word`, shared between processes.
    pub(super) fn wake(word: &AtomicU32) -> std::io::Result<()> {
        // SAFETY: `word` is a live, aligned 32-bit word; the system call only looks up the
        // waiters of its address and neither reads nor writes through it; the unused
        // arguments are null and zero.
        let result = unsafe {
            libc::syscall(
                libc::SYS_futex,
                word.as_ptr(),
                libc::c_long::from(libc::FUTEX_WAKE),
                libc::c_long::from(i32::MAX),
                std::ptr::null::<libc::timespec>(),
                std::ptr::null::<u32>(),
                0 as libc::c_long,
            )
        };
        if result >= 0 {
            Ok(())
        } else {
            // COVERAGE: a valid word makes the wake succeed; EFAULT and ENOSYS cannot be made.
            Err(std::io::Error::last_os_error())
        }
    }
}

/// The `os_sync_wait_on_address` calls of macOS 14.4 and later (`<os/os_sync_wait_on_address.h>`).
#[cfg(target_os = "macos")]
mod os {
    use std::ffi::{c_int, c_void};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    use super::Waited;

    /// Apple lists no `os_sync_*` call as async-signal-safe, so a handler does not wake.
    pub(super) const WAKE_UNSAFE_IN_HANDLER: bool = true;

    /// The longest a wait lasts: a stop that no wake announced (a signal on another thread)
    /// is seen after this much at most. `Bell::wait` returns `TimedOut` then; the caller
    /// looks for work and for the stop, and waits again.
    const STOP_POLL: Duration = Duration::from_secs(1);

    /// `OS_CLOCK_MACH_ABSOLUTE_TIME`, the one clock of the timeout calls.
    const CLOCK_MACH_ABSOLUTE_TIME: u32 = 32;
    /// `OS_SYNC_WAIT_ON_ADDRESS_SHARED` and `OS_SYNC_WAKE_BY_ADDRESS_SHARED`: the word is in
    /// memory that several processes map.
    const SHARED: u32 = 1;
    /// The size of the wait word, in bytes.
    const WORD_BYTES: usize = 4;

    unsafe extern "C" {
        fn os_sync_wait_on_address_with_timeout(
            addr: *mut c_void,
            value: u64,
            size: usize,
            flags: u32,
            clockid: u32,
            timeout_ns: u64,
        ) -> c_int;
        fn os_sync_wake_by_address_all(addr: *mut c_void, size: usize, flags: u32) -> c_int;
    }

    /// Wait on `word` while it holds `seen`, shared between processes, for `timeout` at most
    /// ([`STOP_POLL`] when none or longer).
    pub(super) fn wait(
        word: &AtomicU32,
        seen: u32,
        timeout: Option<Duration>,
    ) -> std::io::Result<Waited> {
        let timeout = timeout.map_or(STOP_POLL, |timeout| timeout.min(STOP_POLL));
        if timeout.is_zero() {
            // The call refuses a zero timeout: look at the word, as a zero wait does.
            let changed = word.load(Ordering::Acquire) != seen;
            return Ok(if changed { Waited::Rung } else { Waited::TimedOut });
        }
        let nanoseconds = u64::try_from(timeout.as_nanos()).unwrap_or(u64::MAX);
        // SAFETY: `word` is a live, aligned 32-bit word; the call reads it and nothing else;
        // the flags, the size and the clock are the documented ones.
        let result = unsafe {
            os_sync_wait_on_address_with_timeout(
                word.as_ptr().cast(),
                u64::from(seen),
                WORD_BYTES,
                SHARED,
                CLOCK_MACH_ABSOLUTE_TIME,
                nanoseconds,
            )
        };
        if result >= 0 {
            return Ok(Waited::Rung);
        }
        let cause = std::io::Error::last_os_error();
        match cause.raw_os_error() {
            Some(libc::ETIMEDOUT) => Ok(Waited::TimedOut),
            // The header: an interruption, or a transient failure (low memory) that the caller
            // is to retry after it reads the word again, which every caller does.
            Some(libc::EINTR | libc::EFAULT | libc::ENOMEM) => Ok(Waited::Interrupted),
            // The word, size, flags and clock are valid for the whole call, so the kernel
            // refuses with no other error (EINVAL) than one a test cannot make.
            _ => Err(cause),
        }
    }

    /// Wake every waiter on `word`, shared between processes.
    pub(super) fn wake(word: &AtomicU32) -> std::io::Result<()> {
        // SAFETY: `word` is a live, aligned 32-bit word; the call looks up the waiters of its
        // address and neither reads nor writes through it.
        let result =
            unsafe { os_sync_wake_by_address_all(word.as_ptr().cast(), WORD_BYTES, SHARED) };
        if result == 0 {
            return Ok(());
        }
        let cause = std::io::Error::last_os_error();
        // ENOENT: no waiter, which a ring finds most of the time.
        if cause.raw_os_error() == Some(libc::ENOENT) {
            return Ok(());
        }
        // A valid word makes the wake succeed; EINVAL cannot be made.
        Err(cause)
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::time::Duration;

    use super::{Bell, Waited};

    fn bell_file(label: &str) -> (std::path::PathBuf, File) {
        let path =
            std::env::temp_dir().join(format!("hypha_sys_bell_{label}_{}", std::process::id()));
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .expect("create");
        file.set_len(crate::shm::page_size()).expect("size");
        (path, file)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_timeout_reaches_the_futex_to_the_nanosecond() {
        use super::os::timespec_of;
        let cases: [(Duration, libc::time_t, libc::c_long); 4] = [
            (Duration::ZERO, 0, 0),
            (Duration::from_nanos(1_300_000), 0, 1_300_000),
            (Duration::new(2, 999_999_999), 2, 999_999_999),
            (Duration::MAX, libc::time_t::MAX, 999_999_999),
        ];
        for (timeout, seconds, nanos) in cases {
            let limit = timespec_of(timeout);
            assert_eq!((limit.tv_sec, limit.tv_nsec), (seconds, nanos));
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "the bell maps a file, which Miri cannot")]
    fn a_wait_on_the_current_value_times_out_and_one_on_an_old_value_returns_at_once() {
        let (path, file) = bell_file("values");
        let bell = Bell::map(&file).expect("map");
        let seen = bell.current();
        assert_eq!(bell.wait(seen, Some(Duration::ZERO)).expect("wait"), Waited::TimedOut);
        assert_eq!(bell.wait(seen, Some(Duration::from_nanos(1))).expect("wait"), Waited::TimedOut);
        bell.ring().expect("ring");
        assert_eq!(bell.current(), seen.wrapping_add(1), "a ring counts once");
        assert_eq!(bell.wait(seen, None).expect("wait"), Waited::Rung, "a ring since `seen`");
        assert_eq!(
            bell.wait(bell.current(), Some(Duration::ZERO)).expect("wait"),
            Waited::TimedOut
        );
        std::fs::remove_file(path).expect("remove");
    }

    #[test]
    #[cfg_attr(miri, ignore = "the bell maps a file, which Miri cannot")]
    fn the_closed_flag_is_shared_and_can_be_cleared() {
        let (path, file) = bell_file("closed");
        let owner = Bell::map(&file).expect("map");
        let sender = Bell::map(&file).expect("map the same file again");
        assert!(!sender.is_closed(), "a new file is open");
        owner.set_closed(true);
        assert!(sender.is_closed());
        owner.set_closed(false);
        assert!(!sender.is_closed());
        std::fs::remove_file(path).expect("remove");
    }

    #[test]
    fn a_file_shorter_than_a_page_is_refused() {
        let (path, file) = bell_file("short");
        file.set_len(16).expect("shrink");
        assert!(Bell::map(&file).is_err());
        std::fs::remove_file(path).expect("remove");
    }

    #[test]
    #[cfg_attr(miri, ignore = "the bell maps a file, which Miri cannot")]
    fn bell_table_rings_waits_and_enrolls_for_stop() {
        use std::sync::Arc;
        use std::sync::atomic::Ordering;

        let path =
            std::env::temp_dir().join(format!("hypha_sys_bell_table_{}", std::process::id()));
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .expect("create");
        let len = super::bell_table_bytes(4).expect("size");
        file.set_len(u64::try_from(len).expect("len")).expect("resize");

        assert!(super::BellTable::map(&file, 0).is_err(), "zero slots refused");
        let table = Arc::new(super::BellTable::map(&file, 4).expect("map"));
        assert_eq!(table.slots(), 4);
        assert!(table.header_u64(8).is_none());
        assert!(table.slot_flags(4).is_none());
        assert!(table.slot_u64(0, 2).is_none());

        let header = table.header_u64(0).expect("header");
        header.store(42, Ordering::Release);
        assert_eq!(header.load(Ordering::Acquire), 42);
        table.slot_flags(2).expect("flags").store(3, Ordering::Release);
        table.slot_u64(2, 0).expect("gen").store(7, Ordering::Release);
        table.slot_u64(2, 1).expect("owner").store(9, Ordering::Release);
        assert_eq!(table.slot_flags(2).expect("flags").load(Ordering::Acquire), 3);
        assert_eq!(table.slot_u64(2, 0).expect("gen").load(Ordering::Acquire), 7);
        assert_eq!(table.slot_u64(2, 1).expect("owner").load(Ordering::Acquire), 9);

        let seen = table.current(2).expect("current");
        assert_eq!(table.wait(2, seen, Some(Duration::ZERO)).expect("wait"), Waited::TimedOut);
        table.ring(2).expect("ring");
        assert_eq!(table.current(2), Some(seen.wrapping_add(1)));
        assert_eq!(table.wait(2, seen, None).expect("wait"), Waited::Rung);

        let enrolled = table.enroll_for_stop(2).expect("enroll");
        let before = table.current(2).expect("before");
        super::ring_all(false);
        assert_eq!(table.current(2), Some(before.wrapping_add(1)));
        drop(enrolled);
        std::fs::remove_file(path).expect("remove");
    }

    /// A bell enrolls once: asking again takes no second place of the process's few.
    #[test]
    #[cfg_attr(miri, ignore = "the bell maps a file, which Miri cannot")]
    fn a_bell_enrolled_again_takes_no_second_place() {
        let (path, file) = bell_file("enroll_again");
        let mut bell = Bell::map(&file).expect("map");
        for _ in 0..300 {
            bell.enroll_for_stop().expect("the bell holds its place");
        }
        drop(bell);
        std::fs::remove_file(path).expect("remove");
    }

    /// The bytes of a table are one header and a line a slot, or none for a size that does not
    /// fit.
    #[test]
    fn the_bytes_of_a_table_are_a_header_and_a_line_a_slot() {
        assert_eq!(super::bell_table_bytes(3), Some(4 * super::BELL_SLOT_BYTES));
        assert_eq!(super::bell_table_bytes(usize::MAX), None, "one more slot overflows");
        assert_eq!(super::bell_table_bytes(usize::MAX / 2), None, "the bytes overflow");
    }
}
