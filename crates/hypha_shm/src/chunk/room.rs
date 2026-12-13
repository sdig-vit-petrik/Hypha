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
    // The margin of the group with the least headroom; a file that passes the smallest limit
    // of the walk, less its own margin, can never fit.
    let margin = memory_margin(limit.limit);
    let never = bytes.saturating_add(memory_margin(limit.smallest)) > limit.smallest;
    if !never && bytes.saturating_add(margin) <= limit.headroom {
        return Ok(());
    }
    let reason = format!(
        "a file of {bytes} bytes {} the memory limit of {} bytes of control group {} ({} bytes \
         free, {margin} kept free): a page of {} counts against it, and past it the kernel's OOM \
         killer ends a process of the group",
        if never { "can never fit" } else { "does not fit" },
        if never { limit.smallest } else { limit.limit },
        limit.group.display(),
        limit.headroom,
        crate::domain::SHARED_MEMORY_ROOT
    );
    Err(Refused { never, ..Refused::with(GrowthStatus::NoSpace, reason) })
}

/// The longest wait for another reservation of the domain: a reservation of 65 MiB takes about
/// 8 ms. Past it the reservation is refused as `NoSpace`, tried again on the usual retries.
pub(crate) const RESERVE_WAIT: std::time::Duration = std::time::Duration::from_millis(100);

/// The domain's reservation lock, held from the room check to the end of the reservation
/// (`reserve.lock` in the domain directory of `stream`; in `stream` itself for a stream
/// directory outside a domain, as unit tests make).
///
/// `None` when the directory is gone, with its stream.
///
/// # Errors
/// A [`Refused`] of `NoSpace`, `busy`, after [`RESERVE_WAIT`] while another process or thread
/// reserves; the refusal of a lock file that cannot be opened.
pub(crate) fn reserve_lock(stream: &Path) -> Result<Option<File>, Refused> {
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
    let started = std::time::Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(std::fs::TryLockError::WouldBlock) if started.elapsed() < RESERVE_WAIT => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                let reason = format!(
                    "another reservation of the domain held its lock for {} ms",
                    RESERVE_WAIT.as_millis()
                );
                return Err(Refused { busy: true, ..Refused::with(GrowthStatus::NoSpace, reason) });
            }
            Err(std::fs::TryLockError::Error(cause)) => {
                return Err(Refused::of("cannot lock the reservation lock", &cause));
            }
        }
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
