//! The control plane's lock, ids and nodes (`docs/design/shm-transport.md` §5.1).
//!
//! Every change of a domain's tables and files is made under an exclusive `flock` of
//! `registry.lock`; a listing reads under a shared one. The lock is never held on the
//! data path. A process waits for it at most [`LOCK_TIMEOUT`]: a frozen holder makes the
//! change fail, never hang.
//!
//! A node holds an exclusive `flock` on its file `nodes/<id>.node` for its life; the kernel
//! drops it when the process ends in any way (SHM-C1). A probe that can take a shared
//! lock of the file has found a dead node.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write as _;
use std::os::unix::fs::{FileExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use hypha_core::port::PortError;

/// The longest wait for the registry lock.
pub(crate) const LOCK_TIMEOUT: Duration = Duration::from_secs(2);

/// The pause between two tries of the registry lock.
const LOCK_POLL: Duration = Duration::from_millis(1);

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
    directory: PathBuf,
}

#[cfg(test)]
impl Drop for Registry {
    fn drop(&mut self) {
        step();
        count::unlocked();
    }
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
        let path = directory.join("registry.lock");
        let file = open_private(&path, true)
            .map_err(|cause| failed("cannot open the registry lock", cause))?;
        let started = Instant::now();
        loop {
            let attempt = match access {
                Access::Read => file.try_lock_shared(),
                Access::Write => file.try_lock(),
            };
            match attempt {
                Ok(()) => {
                    #[cfg(test)]
                    count::locked(access);
                    step();
                    return Ok(Self { file, directory: directory.to_path_buf() });
                }
                Err(TryLockError::WouldBlock) if started.elapsed() >= LOCK_TIMEOUT => {
                    log::error!(target: "hypha/transport",
                        "hypha_shm: another process held the registry lock of {} for {} ms; it may be \
                         frozen. Stop it, or run `hypha clean` with the domain stopped",
                        directory.display(), LOCK_TIMEOUT.as_millis());
                    return Err(PortError::Backend(BACKEND_LOCK_TIMEOUT));
                }
                Err(TryLockError::WouldBlock) => std::thread::sleep(LOCK_POLL),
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
        let mut bytes = [0_u8; 8];
        let read = self
            .file
            .read_at(&mut bytes, 0)
            .map_err(|cause| failed("cannot read the id counter", cause))?;
        let last = if read == bytes.len() { u64::from_le_bytes(bytes) } else { 0 };
        let next = last.checked_add(1).ok_or_else(|| failed("the id counter", "is exhausted"))?;
        self.file
            .write_all_at(&next.to_le_bytes(), 0)
            .map_err(|cause| failed("cannot write the id counter", cause))?;
        Ok(next)
    }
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
#[expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "a failed setup is a test failure"
)]
mod tests {
    use hypha_core::port::PortError;

    use super::{Access, BACKEND_LOCK_TIMEOUT, Liveness, NodeFile, Registry, nodes, probe};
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
        assert_eq!(nodes(&directory.join("none")), Ok(Vec::new()));
        std::fs::remove_dir_all(directory).expect("remove");
    }
}
