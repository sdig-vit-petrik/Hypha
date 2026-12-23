//! The control plane's lock, ids and nodes (`docs/architecture/shm-transport.md` §5.1).
//!
//! A node, a stream or an endpoint comes and goes under an exclusive `flock` of
//! `registry.lock`; the kernel drops it when its holder dies in any way. A publisher makes the
//! chunks of its port without it. A process waits for it at most [`LOCK_TIMEOUT`]: a frozen holder
//! makes the change fail, never hang.
//!
//! `registry.lock` is also a mapped table of words (a [`BellTable`] of one slot): header
//! word 0 is the id counter, word 1 the magic, word 2 the listing epoch. A holder rings the
//! slot when it lets the lock go, and a waiter sleeps on it, so nobody polls. A holder that
//! died rings nothing; its waiters try again after [`DEAD_HOLDER_CHECK`].
//!
//! A listing takes no lock. A writer makes the epoch odd while it changes the domain and
//! even after; a listing that saw one even epoch before and after it read a consistent
//! domain, and else reads again ([`read_unlocked`]).
//!
//! A node holds an exclusive `flock` on its file `nodes/<id>.node` for its life; the kernel
//! drops it when the process ends in any way (SHM-C1). A probe that can take a shared
//! lock of the file has found a dead node.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use hypha_core::port::PortError;
use hypha_sys::bell::{BellTable, bell_table_bytes};

/// The longest wait for the registry lock.
pub(crate) const LOCK_TIMEOUT: Duration = Duration::from_secs(2);

/// How long a waiter sleeps before it tries the lock again without a ring: the time a
/// holder that died, and rang nothing, keeps its waiters.
const DEAD_HOLDER_CHECK: Duration = Duration::from_millis(100);

/// How many times a listing reads the domain without the lock before it takes the shared
/// lock.
const UNLOCKED_READS: usize = 3;

/// The magic of the registry table (`HYREG001`), in header word 1.
const REGISTRY_MAGIC: u64 = u64::from_le_bytes(*b"HYREG001");

/// Header words of the registry table: the id counter (the first 8 bytes of the file, as
/// before the table), the magic and the listing epoch.
const WORD_NEXT_ID: usize = 0;
const WORD_MAGIC: usize = 1;
const WORD_EPOCH: usize = 2;

/// The one slot of the table: a holder rings it when it lets the lock go.
const RELEASE_SLOT: usize = 0;

/// Backend code of a registry that cannot be opened, read or written.
pub(crate) const BACKEND_REGISTRY: u32 = 0;

/// Backend code of a registry lock held by another process past [`LOCK_TIMEOUT`].
pub(crate) const BACKEND_LOCK_TIMEOUT: u32 = 20;

/// Log `what` failed with `cause` and return the registry's backend error.
pub(crate) fn failed(what: &str, cause: impl core::fmt::Display) -> PortError {
    log::error!(target: "hypha/transport", "hypha_shm: {what}: {cause}");
    PortError::Backend(BACKEND_REGISTRY)
}

/// A step that changes a file or a table of the domain. A process may die after any of
/// them, and what it leaves must be reclaimed. The crash tests end the process at a step
/// of their choice (`fault_tests::crash`); any other build does nothing here.
#[inline]
pub(crate) fn step() {
    #[cfg(test)]
    crate::fault_tests::crash::step();
}

/// Open a file of the domain for reading and writing, creating it with mode 0600.
pub(crate) fn open_private(path: &Path, create: bool) -> std::io::Result<File> {
    step();
    OpenOptions::new().read(true).write(true).create(create).truncate(false).mode(0o600).open(path)
}

/// Create a new file of the domain for reading and writing with mode 0600; an existing file
/// is an error.
pub(crate) fn create_private(path: &Path) -> std::io::Result<File> {
    step();
    OpenOptions::new().read(true).write(true).create_new(true).mode(0o600).open(path)
}

/// Remove `path`; a file already gone counts as removed.
pub(crate) fn remove_file_if_present(path: &Path) -> Result<(), String> {
    step();
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(cause) => Err(format!("cannot remove {}: {cause}", path.display())),
    }
}

/// The entries of the directory `path`; a directory that is missing has none.
pub(crate) fn entries_of(path: &Path) -> Result<Vec<std::fs::DirEntry>, String> {
    match std::fs::read_dir(path) {
        Ok(entries) => Ok(entries.flatten().collect()),
        Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(cause) => Err(format!("cannot list {}: {cause}", path.display())),
    }
}

/// The registry lock of one domain, held while this value lives.
#[derive(Debug)]
pub(crate) struct Registry {
    file: File,
    table: BellTable,
    access: Access,
    directory: PathBuf,
}

impl Drop for Registry {
    fn drop(&mut self) {
        step();
        if self.access == Access::Write
            && let Some(epoch) = self.table.header_u64(WORD_EPOCH)
        {
            epoch.fetch_add(1, Ordering::SeqCst);
        }
        // Unlocking a lock this descriptor holds does not fail; the close that follows drops
        // it anyway.
        let _ = self.file.unlock();
        // A waiter that misses the ring tries again after `DEAD_HOLDER_CHECK`.
        let _ = self.table.ring(RELEASE_SLOT);
        #[cfg(test)]
        count::unlocked();
    }
}

/// Header word `index` of the registry table, which a mapped table always has.
fn word(table: &BellTable, index: usize) -> Result<&AtomicU64, PortError> {
    table.header_u64(index).ok_or_else(|| failed("the registry table", "has no header"))
}

/// Open `registry.lock` of the domain in `directory` and map it as the registry table,
/// sizing it to a page and writing its magic on first use. A file of an older build, which
/// holds the id counter alone, keeps its counter.
///
/// # Errors
/// [`PortError::Backend`] when the file cannot be opened, sized or mapped, or holds
/// another magic.
fn open_table(directory: &Path) -> Result<(File, BellTable), PortError> {
    let path = directory.join("registry.lock");
    let file = open_private(&path, true)
        .map_err(|cause| failed("cannot open the registry lock", cause))?;
    let needed = u64::try_from(bell_table_bytes(1).unwrap_or(0)).unwrap_or(u64::MAX);
    let target = needed.max(hypha_sys::shm::page_size());
    let len =
        file.metadata().map_err(|cause| failed("cannot read the registry lock", cause))?.len();
    if len < target {
        hypha_sys::shm::preallocate(&file, 0, target)
            .map_err(|cause| failed("cannot size the registry lock", cause))?;
    }
    let table =
        BellTable::map(&file, 1).map_err(|cause| failed("cannot map the registry lock", cause))?;
    let magic = word(&table, WORD_MAGIC)?;
    match magic.compare_exchange(0, REGISTRY_MAGIC, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => {}
        Err(found) if found == REGISTRY_MAGIC => {}
        Err(_) => {
            log::error!(target: "hypha/transport",
                "hypha_shm: {} is no registry of this build: stop the domain's processes and run \
                 `hypha clean`", path.display());
            return Err(PortError::Backend(crate::control::BACKEND_CORRUPTED));
        }
    }
    Ok((file, table))
}

/// What the tests of a transport count of the registry lock, on their own thread.
#[cfg(test)]
pub(crate) mod count {
    use std::cell::Cell;

    use super::Access;

    thread_local! {
        static HELD: Cell<usize> = const { Cell::new(0) };
        static WRITES: Cell<u64> = const { Cell::new(0) };
        static RESERVED_UNDER_LOCK: Cell<bool> = const { Cell::new(false) };
        static WAITS: Cell<u64> = const { Cell::new(0) };
    }

    pub(super) fn locked(access: Access) {
        HELD.with(|held| held.set(held.get().saturating_add(1)));
        if access == Access::Write {
            WRITES.with(|writes| writes.set(writes.get().saturating_add(1)));
        }
    }

    pub(super) fn unlocked() {
        HELD.with(|held| held.set(held.get().saturating_sub(1)));
    }

    /// How many registry locks this thread holds.
    pub(crate) fn held() -> usize {
        HELD.with(Cell::get)
    }

    /// Note a wait of this thread for a lock another holder has.
    pub(super) fn note_wait() {
        WAITS.set(WAITS.get().saturating_add(1));
    }

    /// The waits of this thread for a lock another holder had.
    pub(crate) fn waits() -> u64 {
        WAITS.get()
    }

    /// How many times this thread has taken the write lock.
    pub(crate) fn writes() -> u64 {
        WRITES.with(Cell::get)
    }

    /// A segment is about to be sized and reserved: note whether this thread holds the lock.
    pub(crate) fn note_reservation() {
        if HELD.with(Cell::get) > 0 {
            RESERVED_UNDER_LOCK.with(|noted| noted.set(true));
        }
    }

    /// Whether a segment was reserved while this thread held the lock; clears the note.
    pub(crate) fn take_reserved_under_lock() -> bool {
        RESERVED_UNDER_LOCK.with(|noted| noted.replace(false))
    }
}

/// How the registry is locked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    /// A listing: other listings may run at the same time.
    Read,
    /// A change.
    Write,
}

impl Registry {
    /// Lock the registry of the domain in `directory`.
    ///
    /// # Errors
    /// [`PortError::Backend`] when the lock file cannot be opened, or another process held
    /// the lock past [`LOCK_TIMEOUT`].
    pub(crate) fn lock(directory: &Path, access: Access) -> Result<Self, PortError> {
        Self::acquire(directory, access, true)?.ok_or(PortError::Backend(BACKEND_LOCK_TIMEOUT))
    }

    /// Lock the registry of the domain in `directory` if no other holder has it: `None`
    /// while one does. It never waits, so a loan may call it.
    ///
    /// # Errors
    /// [`PortError::Backend`] when the lock file cannot be opened.
    pub(crate) fn try_lock(directory: &Path, access: Access) -> Result<Option<Self>, PortError> {
        Self::acquire(directory, access, false)
    }

    /// [`Self::lock`], or with `wait` false [`Self::try_lock`].
    fn acquire(directory: &Path, access: Access, wait: bool) -> Result<Option<Self>, PortError> {
        let (file, table) = open_table(directory)?;
        let started = Instant::now();
        loop {
            // Read before the try: a release after a refused try changes it, so the wait
            // below returns at once and no release is missed.
            let rings = table.current(RELEASE_SLOT).unwrap_or(0);
            let attempt = match access {
                Access::Read => file.try_lock_shared(),
                Access::Write => file.try_lock(),
            };
            match attempt {
                Ok(()) => {
                    #[cfg(test)]
                    count::locked(access);
                    step();
                    if access == Access::Write {
                        // Odd while the domain changes. A holder that died left it odd
                        // already, and its change is part of this one.
                        let epoch = word(&table, WORD_EPOCH)?;
                        if epoch.load(Ordering::SeqCst) % 2 == 0 {
                            epoch.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                    return Ok(Some(Self {
                        file,
                        table,
                        access,
                        directory: directory.to_path_buf(),
                    }));
                }
                Err(TryLockError::WouldBlock) if !wait => return Ok(None),
                Err(TryLockError::WouldBlock) if started.elapsed() >= LOCK_TIMEOUT => {
                    log::error!(target: "hypha/transport",
                        "hypha_shm: another process held the registry lock of {} for {} ms; it may be \
                         frozen. Stop it, or run `hypha clean` with the domain stopped",
                        directory.display(), LOCK_TIMEOUT.as_millis());
                    return Err(PortError::Backend(BACKEND_LOCK_TIMEOUT));
                }
                Err(TryLockError::WouldBlock) => {
                    #[cfg(test)]
                    count::note_wait();
                    let left = LOCK_TIMEOUT.saturating_sub(started.elapsed());
                    // A wait on a mapped word fails only with an error of the system call
                    // that a valid word cannot cause; the loop tries again.
                    let _ = table.wait(RELEASE_SLOT, rings, Some(left.min(DEAD_HOLDER_CHECK)));
                }
                // COVERAGE: flock on a regular file that was just opened fails only with
                // ENOLCK (no lock records left in the kernel) or EINTR; no test can make the
                // kernel refuse, and the caller gets Backend(0).
                Err(TryLockError::Error(cause)) => {
                    return Err(failed("cannot lock the registry", cause));
                }
            }
        }
    }

    /// The directory of the domain.
    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }

    /// A new id, never handed out before in this domain; never 0.
    ///
    /// # Errors
    /// [`PortError::Backend`] when the counter cannot be read or written.
    pub(crate) fn next_id(&self) -> Result<u64, PortError> {
        let counter = word(&self.table, WORD_NEXT_ID)?;
        let next = counter
            .load(Ordering::Acquire)
            .checked_add(1)
            .ok_or_else(|| failed("the id counter", "is exhausted"))?;
        counter.store(next, Ordering::Release);
        Ok(next)
    }
}

/// The listing epoch of one domain, mapped for reading: a poll costs one atomic load, no
/// system call. A subscriber that follows topics created later reads it to learn whether
/// the domain changed since it last matched its pattern.
#[derive(Debug)]
pub(crate) struct EpochView {
    table: BellTable,
}

impl EpochView {
    /// Map the registry table of the domain in `directory`.
    ///
    /// # Errors
    /// [`PortError::Backend`] as [`open_table`].
    pub(crate) fn open(directory: &Path) -> Result<Self, PortError> {
        let (_file, table) = open_table(directory)?;
        Ok(Self { table })
    }

    /// The epoch while no writer is changing the domain; `None` while one is (odd epoch).
    /// The domain changed since two reads that differ.
    pub(crate) fn settled(&self) -> Option<u64> {
        let epoch = word(&self.table, WORD_EPOCH).ok()?.load(Ordering::SeqCst);
        (epoch % 2 == 0).then_some(epoch)
    }
}

/// Leave the epoch of the domain in `directory` odd, as a writer that died mid-change does.
#[cfg(test)]
pub(crate) fn die_mid_change(directory: &Path) {
    let (_file, table) = open_table(directory).expect("the registry table");
    word(&table, WORD_EPOCH).expect("the epoch").fetch_add(1, Ordering::SeqCst);
}

/// Run `read` on the domain in `directory` without the registry lock, until it ran while no
/// writer changed the domain: the epoch was even, and the same, before and after. After
/// [`UNLOCKED_READS`] tries it runs under the shared lock, so a stream of writers, or one
/// that died mid-change, never keeps a listing from an answer.
///
/// # Errors
/// [`PortError::Backend`] when the registry table cannot be opened, or the error of a
/// `read` that no change of the domain could explain.
pub(crate) fn read_unlocked<T>(
    directory: &Path,
    mut read: impl FnMut() -> Result<T, PortError>,
) -> Result<T, PortError> {
    let (_file, table) = open_table(directory)?;
    let epoch = word(&table, WORD_EPOCH)?;
    for _ in 0..UNLOCKED_READS {
        let rings = table.current(RELEASE_SLOT).unwrap_or(0);
        let before = epoch.load(Ordering::SeqCst);
        if before % 2 == 1 {
            // As in `Registry::lock`, a failed wait only tries again.
            let _ = table.wait(RELEASE_SLOT, rings, Some(DEAD_HOLDER_CHECK));
            continue;
        }
        let answer = read();
        if epoch.load(Ordering::SeqCst) == before {
            return answer;
        }
    }
    let _registry = Registry::lock(directory, Access::Read)?;
    read()
}

/// The file of a node of this process; removed on drop.
#[derive(Debug)]
pub(crate) struct NodeFile {
    /// Locked exclusively while the node lives.
    _file: File,
    path: PathBuf,
    id: u64,
}

impl NodeFile {
    /// Register the node `name` in the locked `registry`.
    ///
    /// The file is made under another name, locked and written, and only then renamed to
    /// `<id>.node`. A listing probes node files without the registry lock: it never finds a
    /// node file that is not yet locked, which it would take for a dead node, and whose
    /// lock its probe would keep from the node.
    ///
    /// # Errors
    /// [`PortError::Backend`] when its file cannot be written or locked.
    pub(crate) fn register(registry: &Registry, name: &str) -> Result<Self, PortError> {
        let id = registry.next_id()?;
        let path = node_path(registry.directory(), id);
        let unlisted = path.with_extension("node.new");
        let mut file = create_private(&unlisted)
            .map_err(|cause| failed("cannot create the node file", cause))?;
        let executable = std::env::current_exe()
            .ok()
            .and_then(|path| path.file_name().map(|name| name.to_string_lossy().into_owned()))
            .unwrap_or_default();
        let placed = file
            .try_lock()
            .map_err(|cause| failed("cannot lock the node file", cause))
            .and_then(|()| {
                writeln!(file, "{name}\n{}\n{executable}", std::process::id())
                    .map_err(|cause| failed("cannot write the node file", cause))
            })
            .and_then(|()| {
                step();
                std::fs::rename(&unlisted, &path)
                    .map_err(|cause| failed("cannot place the node file", cause))
            });
        if let Err(cause) = placed {
            let _ = std::fs::remove_file(&unlisted);
            return Err(cause);
        }
        Ok(Self { _file: file, path, id })
    }

    /// The node's id.
    pub(crate) const fn id(&self) -> u64 {
        self.id
    }
}

impl Drop for NodeFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The path of node `id`'s file.
pub(crate) fn node_path(directory: &Path, id: u64) -> PathBuf {
    directory.join("nodes").join(format!("{id}.node"))
}

/// Node `id` as a log line names it: `node 'name'` from its file, or `node <id>` when the
/// file cannot be read now (gone, or no descriptor left).
pub(crate) fn node_label(directory: &Path, id: u64) -> String {
    std::fs::read_to_string(node_path(directory, id))
        .ok()
        .and_then(|text| text.lines().next().map(str::to_owned))
        .map_or_else(|| format!("node {id}"), |name| format!("node '{name}'"))
}

/// Whether a node's process lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Liveness {
    Alive,
    Dead,
    /// The file is gone: the node ended cleanly.
    Gone,
}

/// Probe node `id` (SHM-C1). Only a lock that can be taken says the node is dead: a file
/// that cannot be opened for another reason than its absence (no descriptor left, no
/// permission) gives no answer, so the node counts as alive and nothing of it is reclaimed.
pub(crate) fn probe(directory: &Path, id: u64) -> Liveness {
    let file = match File::open(node_path(directory, id)) {
        Ok(file) => file,
        Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => return Liveness::Gone,
        Err(_) => return Liveness::Alive,
    };
    match file.try_lock_shared() {
        Ok(()) => Liveness::Dead,
        Err(_) => Liveness::Alive,
    }
}

/// One node of a domain, as its file names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NodeRecord {
    pub(crate) id: u64,
    pub(crate) name: String,
    pub(crate) pid: i32,
    pub(crate) executable: String,
    pub(crate) liveness: Liveness,
}

/// Every node of the domain in `directory`, with its liveness.
///
/// # Errors
/// [`PortError::Backend`] when the node directory cannot be read.
pub(crate) fn nodes(directory: &Path) -> Result<Vec<NodeRecord>, PortError> {
    let entries = match std::fs::read_dir(directory.join("nodes")) {
        Ok(entries) => entries,
        Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(cause) => return Err(failed("cannot list the nodes", cause)),
    };
    let mut records = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(id) = name
            .to_str()
            .and_then(|name| name.strip_suffix(".node"))
            .and_then(|id| id.parse().ok())
        else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(entry.path()) else { continue };
        let mut lines = text.lines();
        let node_name = lines.next().unwrap_or_default().to_owned();
        let pid = lines.next().and_then(|pid| pid.parse().ok()).unwrap_or(0);
        let executable = lines.next().unwrap_or_default().to_owned();
        let liveness = probe(directory, id);
        if liveness == Liveness::Gone {
            // COVERAGE: the node's file must vanish between the read of its text and the
            // probe, a clean exit of that node in that gap; one thread cannot stage it, and
            // the node is then left out of the listing.
            continue;
        }
        records.push(NodeRecord { id, name: node_name, pid, executable, liveness });
    }
    records.sort_by_key(|record| record.id);
    Ok(records)
}

#[cfg(test)]
mod tests {
    use hypha_core::port::PortError;

    use std::sync::atomic::Ordering;

    use super::{
        Access, BACKEND_LOCK_TIMEOUT, Liveness, NodeFile, RELEASE_SLOT, Registry, WORD_EPOCH,
        WORD_MAGIC, nodes, open_table, probe, read_unlocked,
    };
    use crate::test_log::{install, logged};

    fn directory(label: &str) -> std::path::PathBuf {
        let directory =
            std::env::temp_dir().join(format!("hypha_shm_registry_{label}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(directory.join("nodes")).expect("create");
        directory
    }

    #[test]
    fn ids_grow_and_are_never_zero() {
        let directory = directory("ids");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        let first = registry.next_id().expect("id");
        let second = registry.next_id().expect("id");
        assert_eq!((first, second), (1, 2));
        drop(registry);
        let again = Registry::lock(&directory, Access::Write).expect("lock");
        assert_eq!(again.next_id().expect("id"), 3, "the counter lives in the file");
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// The id counter of a `registry.lock` of an older build, the file's first 8 bytes, goes
    /// on: no id repeats in a domain that a newer build joins.
    #[test]
    fn the_counter_of_an_older_registry_file_goes_on() {
        let directory = directory("older");
        std::fs::write(directory.join("registry.lock"), 41_u64.to_le_bytes()).expect("write");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        assert_eq!(registry.next_id().expect("id"), 42);
        drop(registry);
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A holder rings the release word each time it lets the lock go, read or write: that
    /// ring, not a poll, ends a waiter's sleep. The epoch is odd while a writer holds the
    /// lock, even after, and a reader leaves it as it is.
    #[test]
    fn a_release_rings_and_a_writer_makes_the_epoch_odd_while_it_holds() {
        let directory = directory("release");
        let (_file, table) = open_table(&directory).expect("table");
        let rings = || table.current(RELEASE_SLOT).expect("the release word");
        let epoch = || table.header_u64(WORD_EPOCH).expect("epoch").load(Ordering::SeqCst);
        let (rings_before, epoch_before) = (rings(), epoch());
        let writer = Registry::lock(&directory, Access::Write).expect("lock");
        assert_eq!(epoch(), epoch_before + 1, "odd while held");
        drop(writer);
        assert_eq!((rings(), epoch()), (rings_before + 1, epoch_before + 2));
        drop(Registry::lock(&directory, Access::Read).expect("shared"));
        assert_eq!((rings(), epoch()), (rings_before + 2, epoch_before + 2));
        // A writer that died left the epoch odd: the next keeps it odd, and makes it even.
        table.header_u64(WORD_EPOCH).expect("epoch").fetch_add(1, Ordering::SeqCst);
        let next = Registry::lock(&directory, Access::Write).expect("lock");
        assert_eq!(epoch(), epoch_before + 3);
        drop(next);
        assert_eq!(epoch(), epoch_before + 4);
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A listing reads without the lock, again when a writer changed the domain meanwhile,
    /// and under the shared lock when the epoch stays odd, as a writer that died leaves it.
    #[test]
    fn a_listing_reads_again_after_a_change_and_falls_back_to_the_shared_lock() {
        let directory = directory("listing_epoch");
        let (_file, table) = open_table(&directory).expect("table");
        let epoch = table.header_u64(WORD_EPOCH).expect("epoch");
        let mut reads = 0;
        assert_eq!(read_unlocked(&directory, || Ok(7)), Ok(7));
        let answer = read_unlocked(&directory, || {
            reads += 1;
            if reads == 1 {
                epoch.fetch_add(2, Ordering::SeqCst);
            }
            Ok(reads)
        });
        assert_eq!(answer, Ok(2), "the read a change overlapped is read again");
        epoch.fetch_add(1, Ordering::SeqCst);
        let mut locked_reads = 0;
        let answer = read_unlocked(&directory, || {
            locked_reads += 1;
            Ok(super::count::held())
        });
        assert_eq!((answer, locked_reads), (Ok(1), 1), "one read, under the shared lock");
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A `registry.lock` with another magic is no registry of this build: refused with code
    /// 22 and a line that says how to clear it.
    #[test]
    fn a_registry_file_of_another_kind_is_refused() {
        install();
        let directory = directory("magic");
        let (_file, table) = open_table(&directory).expect("table");
        table.header_u64(WORD_MAGIC).expect("magic").store(1, Ordering::SeqCst);
        let refused = Registry::lock(&directory, Access::Write).err();
        assert_eq!(refused, Some(PortError::Backend(crate::control::BACKEND_CORRUPTED)));
        assert!(logged(log::Level::Error, "is no registry of this build"));
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// SHM-C1: a node is alive while its file is locked, and gone once dropped.
    #[test]
    fn a_registered_node_is_listed_alive_until_it_drops() {
        let directory = directory("nodes");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        let node = NodeFile::register(&registry, "camera").expect("node");
        drop(registry);
        assert_eq!(probe(&directory, node.id()), Liveness::Alive);
        let listed = nodes(&directory).expect("nodes");
        assert_eq!(listed.len(), 1);
        assert_eq!((listed[0].name.as_str(), listed[0].liveness), ("camera", Liveness::Alive));
        assert_eq!(listed[0].pid, i32::try_from(std::process::id()).expect("pid"));
        let id = node.id();
        drop(node);
        assert_eq!(probe(&directory, id), Liveness::Gone);
        assert!(nodes(&directory).expect("nodes").is_empty());
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A node file is listed only once it is locked and written: the file a registration
    /// has not placed yet is no node of the listing, and none stays behind (#743).
    #[test]
    fn a_node_file_that_is_not_placed_yet_is_not_listed() {
        let directory = directory("placing");
        std::fs::write(super::node_path(&directory, 9).with_extension("node.new"), "")
            .expect("a file a registration has not placed yet");
        assert!(nodes(&directory).expect("nodes").is_empty(), "it is no node yet");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        let node = NodeFile::register(&registry, "camera").expect("node");
        drop(registry);
        let listed = nodes(&directory).expect("nodes");
        assert_eq!(listed.len(), 1);
        assert_eq!((listed[0].id, listed[0].liveness), (node.id(), Liveness::Alive));
        let unplaced = super::node_path(&directory, node.id()).with_extension("node.new");
        assert!(!unplaced.exists(), "the registration leaves no file under the other name");
        drop(node);
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// SHM-C1: a node file nobody locks is a dead node.
    #[test]
    fn an_unlocked_node_file_is_a_dead_node() {
        let directory = directory("dead");
        std::fs::write(super::node_path(&directory, 7), "ghost\n42\nexe\n").expect("write");
        assert_eq!(probe(&directory, 7), Liveness::Dead);
        let listed = nodes(&directory).expect("nodes");
        assert_eq!((listed[0].id, listed[0].liveness, listed[0].pid), (7, Liveness::Dead, 42));
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A node whose file cannot be placed leaves no file under either name, and its id is
    /// spent: the next node gets another.
    #[test]
    fn a_node_file_that_cannot_be_placed_leaves_no_file() {
        let directory = directory("unplaced");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        let next = registry.next_id().expect("id") + 1;
        let target = super::node_path(&directory, next);
        std::fs::create_dir_all(target.join("held")).expect("a directory in the way");
        let refused = NodeFile::register(&registry, "blocked").err();
        assert_eq!(refused, Some(PortError::Backend(0)));
        assert!(!target.with_extension("node.new").exists(), "the temporary is unlinked");
        assert!(target.is_dir(), "what was in the way stays");
        let placed = NodeFile::register(&registry, "free").expect("the next id is free");
        assert_eq!(placed.id(), next + 1);
        drop((placed, registry));
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// SHM-C: a lock another holder keeps is waited for to the timeout and then refused with
    /// code 20, never waited for without end: a frozen process of the domain blocks no
    /// other (§9, Deadlock). Shared locks do not wait for each other.
    #[test]
    fn a_lock_that_stays_held_is_refused_after_the_timeout() {
        install();
        let directory = directory("timeout");
        let held = Registry::lock(&directory, Access::Write).expect("lock");
        let refused = Registry::lock(&directory, Access::Read);
        assert_eq!(refused.err(), Some(PortError::Backend(BACKEND_LOCK_TIMEOUT)));
        let line = format!("held the registry lock of {}", directory.display());
        assert!(logged(log::Level::Error, &line), "no line holds '{line}'");
        drop(held);
        let first = Registry::lock(&directory, Access::Read).expect("shared");
        let second = Registry::lock(&directory, Access::Read).expect("a second shared lock");
        drop((first, second));
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A node directory that cannot be listed is a backend failure; a file in it that is
    /// no node's is left out.
    #[test]
    fn a_node_directory_that_cannot_be_listed_fails_and_a_foreign_file_is_skipped() {
        install();
        let directory = directory("listing");
        std::fs::write(directory.join("nodes").join("README"), "not a node").expect("write");
        std::fs::write(directory.join("nodes").join("x.node"), "not an id").expect("write");
        assert!(nodes(&directory).expect("nodes").is_empty());
        std::fs::remove_dir_all(directory.join("nodes")).expect("remove nodes");
        std::fs::write(directory.join("nodes"), "a file").expect("a file in place of nodes");
        assert_eq!(nodes(&directory).err(), Some(PortError::Backend(0)));
        assert!(logged(log::Level::Error, "cannot list the nodes: Not a directory"));
        assert_eq!(probe(&directory, 7), Liveness::Alive, "no answer is not a dead node");
        assert_eq!(nodes(&directory.join("none")), Ok(Vec::new()));
        std::fs::remove_dir_all(directory).expect("remove");
    }
}
