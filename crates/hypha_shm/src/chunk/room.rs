//! The room a port file needs (`docs/architecture/shm-transport.md` §6.5 Failure): the volume
//! and the memory limit of the publisher's control group, checked under the domain's
//! reservation lock.

use std::fs::File;
use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;
#[cfg(test)]
use std::sync::atomic::AtomicU64;

use super::Refused;
use crate::layout::GrowthStatus;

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
pub(crate) fn check_room(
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
    // A file that passes the smallest limit of the walk, less its margin, can never fit; any
    // other must fit each group with its own margin.
    let never = bytes.saturating_add(memory_margin(limit.smallest)) > limit.smallest;
    let refusing = limit
        .groups
        .iter()
        .find(|group| never || bytes.saturating_add(memory_margin(group.limit)) > group.headroom);
    let Some(group) = refusing else { return Ok(()) };
    let reason = format!(
        "a file of {bytes} bytes {} the memory limit of {} bytes of control group {} ({} bytes \
         free, {} kept free): a page of {} counts against it, and past it the kernel's OOM \
         killer ends a process of the group",
        if never { "can never fit" } else { "does not fit" },
        if never { limit.smallest } else { group.limit },
        group.group.display(),
        group.headroom,
        memory_margin(group.limit),
        crate::domain::SHARED_MEMORY_ROOT
    );
    Err(Refused { never, ..Refused::with(GrowthStatus::NoSpace, reason) })
}

/// The tries for the reservation lock of the graph event and the housekeeping tick, shared by
/// all the admissions of one: about 100 ms (a reservation of 65 MiB takes about 8 ms). A loan
/// tries once and never waits.
pub(crate) const RESERVE_TRIES_TICK: u32 = 100;

/// The tries for the reservation lock of a publisher's creation, which is no send: about 2 s.
pub(crate) const RESERVE_TRIES_CREATE: u32 = 2000;

/// The reservation lock of a domain, held: the room checks and the reservations of a unit,
/// a class growth or a base chunk happen under it, and no other node's in between.
#[derive(Debug)]
pub(crate) struct Reservation {
    _file: File,
}

/// Take the domain's reservation lock (`reserve.lock` in the domain directory of `stream`;
/// in `stream` itself for a stream directory outside a domain, as unit tests make). One try,
/// then one more each millisecond while `tries` lasts, which this spends: a loan passes 0
/// and never waits; the admissions of one tick share their budget. `None` when the
/// directory is gone, with its stream.
///
/// # Errors
/// A [`Refused`] of [`GrowthStatus::Busy`] while another holder keeps it past the tries;
/// the refusal of a lock file that cannot be opened.
pub(crate) fn reserve(stream: &Path, tries: &mut u32) -> Result<Option<Reservation>, Refused> {
    let domain = stream
        .parent()
        .filter(|streams| streams.file_name().is_some_and(|name| name == "streams"))
        .and_then(Path::parent)
        .unwrap_or(stream);
    let file = match crate::registry::open_private(&domain.join("reserve.lock"), true) {
        Ok(file) => file,
        Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(cause) => return Err(Refused::of("cannot open the reservation lock", &cause)),
    };
    loop {
        #[cfg(test)]
        LOCK_TRIES.with(|count| count.set(count.get().saturating_add(1)));
        match file.try_lock() {
            Ok(()) => return Ok(Some(Reservation { _file: file })),
            Err(std::fs::TryLockError::WouldBlock) if *tries > 0 => {
                *tries = tries.saturating_sub(1);
                #[cfg(test)]
                busy_hook();
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                let reason = "another node of the domain holds the reservation lock".to_owned();
                return Err(Refused::with(GrowthStatus::Busy, reason));
            }
            Err(std::fs::TryLockError::Error(cause)) => {
                return Err(Refused::of("cannot lock the reservation lock", &cause));
            }
        }
    }
}

#[cfg(test)]
thread_local! {
    /// The tries of this thread for the reservation lock, a test's count.
    pub(crate) static LOCK_TRIES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Run on this thread at each busy try that will be tried again ([`BUSY`]).
    pub(crate) static BUSY: std::cell::RefCell<Option<Box<dyn FnMut()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn busy_hook() {
    if let Some(mut hook) = BUSY.with_borrow_mut(Option::take) {
        hook();
        BUSY.with_borrow_mut(|slot| {
            if slot.is_none() {
                *slot = Some(hook);
            }
        });
    }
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
pub(crate) fn memory_limit() -> Option<hypha_sys::MemoryLimit> {
    #[cfg(test)]
    if let Some(limit) = CGROUP.with_borrow(|fake| {
        fake.as_ref().map(|(groups, root)| hypha_sys::memory_limit_in(groups, root))
    }) {
        return limit;
    }
    hypha_sys::memory_limit()
}

/// A test's hook: run once on this thread after the room check of a file of at least the
/// bytes it names passed, before the file is reserved.
#[cfg(test)]
type AfterCheck = std::cell::RefCell<Option<(usize, Box<dyn FnOnce()>)>>;

#[cfg(test)]
thread_local! {
    pub(crate) static AFTER_CHECK: AfterCheck = const { std::cell::RefCell::new(None) };
}

/// Run the hook of [`AFTER_CHECK`] when a file of `len` bytes reaches it.
#[cfg(test)]
pub(crate) fn after_check(len: usize) {
    let hook = AFTER_CHECK
        .with_borrow_mut(|hook| hook.take_if(|(least, _)| len >= *least).map(|(_, run)| run));
    if let Some(run) = hook {
        run();
    }
}

/// Reservations refused for the volume or the memory limit, a test's count.
#[cfg(test)]
pub(crate) static ROOM_REFUSALS: AtomicU64 = AtomicU64::new(0);
