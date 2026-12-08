//! The resources of every domain on this host, for `hypha clean`: the domain each one
//! belongs to, the liveness of a domain's nodes, and the removal of one.
//!
//! A domain is one directory under `/dev/shm` (Linux) or `/tmp` (macOS): `hypha` for the
//! domain without a name, `hypha-<domain>` for another (`domain.rs`). The directory is the
//! domain's only resource, so removing it removes everything the domain holds: the registry,
//! the stream and publisher segments, the bells and the schema records. The kernel tells
//! whether a node lives: its process holds a lock on the node's file, which the kernel
//! releases when the process ends (`registry.rs`).

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::domain::{SHARED_MEMORY_ROOT, directory_of, domain_of_directory, is_domain_name};
use crate::registry::{self, Liveness};

/// One resource of a domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resource {
    /// A file or directory: the whole directory of a domain.
    Path(PathBuf),
    /// A shared-memory object, by its name. No listing of this transport returns it: a
    /// domain keeps its segments in its directory. It stays for the callers that match on
    /// both kinds; removing one removes the file of that name under the shared-memory root.
    SharedMemory(String),
}

impl std::fmt::Display for Resource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Path(path) => write!(formatter, "{}", path.display()),
            Self::SharedMemory(name) => write!(formatter, "shared memory {name}"),
        }
    }
}

/// What the domain's registry knows of one node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeLiveness {
    /// Its process lives. The name and the process id when the node's file tells them.
    Alive {
        /// The node's name, empty when its details cannot be read.
        name: String,
        /// The process id, `None` when it cannot be read.
        pid: Option<i32>,
    },
    /// Its process ended without removing the node.
    Dead,
    /// This user may not read whether it lives: the domain's directory cannot be read.
    Inaccessible,
    /// Its files are inconsistent, so whether it lives is unknown. This transport reports
    /// no such node: a file that does not parse is left out of the registry's listing.
    Undefined,
}

/// The domain whose resource is named `name`: `Some("")` for the domain without a name,
/// `None` for a name of no domain.
#[must_use]
pub fn domain_of_name(name: &str) -> Option<&str> {
    domain_of_directory(name)
}

/// Every resource of every domain on this host, each with its domain.
///
/// # Errors
/// The message of a directory that cannot be read.
pub fn host_resources() -> Result<Vec<(String, Resource)>, String> {
    resources_in(Path::new(SHARED_MEMORY_ROOT))
}

/// [`host_resources`] under `root`.
fn resources_in(root: &Path) -> Result<Vec<(String, Resource)>, String> {
    let cannot_read = |cause: std::io::Error| format!("cannot read {}: {cause}", root.display());
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(cause) if cause.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(cause) => return Err(cannot_read(cause)),
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry.map_err(cannot_read)?;
        if let Some(domain) = entry.file_name().to_str().and_then(domain_of_name) {
            found.push((domain.to_owned(), Resource::Path(entry.path())));
        }
    }
    found.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(found)
}

/// The bytes the files of `domain` (empty for the domain without a name) hold: their
/// allocated blocks, so a file that is sparse counts the pages written. A domain without a
/// directory holds 0 bytes; `None` is never returned.
///
/// # Errors
/// The message of a domain name that is not one, or of a file that cannot be read.
pub fn domain_shared_memory(domain: &str) -> Result<Option<u64>, String> {
    shared_memory_in(Path::new(SHARED_MEMORY_ROOT), domain)
}

/// [`domain_shared_memory`] under `root`.
fn shared_memory_in(root: &Path, domain: &str) -> Result<Option<u64>, String> {
    check_domain(domain)?;
    let directory = directory_of(root, domain);
    if !directory.is_dir() {
        return Ok(Some(0));
    }
    let mut total: u64 = 0;
    let mut pending = vec![directory];
    while let Some(directory) = pending.pop() {
        let cannot_read = // COVERAGE: runs only when a listing fails (marks below)
            |cause: std::io::Error| format!("cannot read {}: {cause}", directory.display());
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            // COVERAGE: the stream directory was listed a moment ago and is read again. It
            // vanishes only if a node removes its stream between the two reads, and it is
            // unreadable only to a user without the right, which root (the test user) always
            // has. A vanished directory is skipped; any other error is the caller's message.
            // Removed since the listing: it holds nothing any more.
            Err(cause) if cause.kind() == ErrorKind::NotFound => continue,
            Err(cause) => return Err(cannot_read(cause)),
        };
        for entry in entries {
            let entry = entry.map_err(cannot_read)?;
            match entry.metadata() {
                Ok(metadata) if metadata.is_dir() => pending.push(entry.path()),
                Ok(metadata) => total = total.saturating_add(allocated_bytes(&metadata)),
                // COVERAGE: the entry was just listed; its status is unreadable only when a
                // node removes it in between or on an I/O error of the file system. The
                // caller then skips it, or gets the message of the error.
                Err(cause) if cause.kind() == ErrorKind::NotFound => {}
                Err(cause) => {
                    return Err(format!("cannot read {}: {cause}", entry.path().display()));
                }
            }
        }
    }
    Ok(Some(total))
}

/// The bytes the blocks of a file hold: `st_blocks` counts 512-byte units.
fn allocated_bytes(metadata: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt as _;
    metadata.blocks().saturating_mul(512)
}

/// Refuse a name that is not a domain's (the empty name is the domain without one).
fn check_domain(domain: &str) -> Result<(), String> {
    if domain.is_empty() || is_domain_name(domain) {
        Ok(())
    } else {
        Err(format!("'{domain}' is not a domain name"))
    }
}

/// The nodes of `domain` (empty for the domain without a name) and whether each lives.
///
/// # Errors
/// The message of a domain name that is not one.
pub fn domain_nodes(domain: &str) -> Result<Vec<NodeLiveness>, String> {
    nodes_in(Path::new(SHARED_MEMORY_ROOT), domain)
}

/// [`domain_nodes`] under `root`. A domain whose node directory cannot be read is one
/// [`NodeLiveness::Inaccessible`] node.
fn nodes_in(root: &Path, domain: &str) -> Result<Vec<NodeLiveness>, String> {
    check_domain(domain)?;
    let Ok(records) = registry::nodes(&directory_of(root, domain)) else {
        return Ok(vec![NodeLiveness::Inaccessible]);
    };
    Ok(records
        .into_iter()
        .filter_map(|record| match record.liveness {
            Liveness::Alive => {
                Some(NodeLiveness::Alive { name: record.name, pid: Some(record.pid) })
            }
            Liveness::Dead => Some(NodeLiveness::Dead),
            // COVERAGE: `registry::nodes` leaves a node whose file is gone out of its
            // records, so no record of this liveness reaches here; the arm only completes
            // the match.
            Liveness::Gone => None,
        })
        .collect())
}

/// Removes `resource`: a domain directory with all it holds, or a file of that name. A
/// resource another process removed first counts as removed.
///
/// # Errors
/// The message of a removal the operating system refuses.
pub fn remove_resource(resource: &Resource) -> Result<(), String> {
    let refused = |cause: &dyn std::fmt::Display| format!("cannot remove {resource}: {cause}");
    let (path, name) = match resource {
        Resource::Path(path) => (path.clone(), path.file_name().and_then(|name| name.to_str())),
        Resource::SharedMemory(name) => {
            (Path::new(SHARED_MEMORY_ROOT).join(name), Some(name.as_str()))
        }
    };
    // Only a domain directory goes: `..`, `.` and a name with `/` are none.
    if name.is_none_or(|name| domain_of_name(name).is_none()) {
        return Err(refused(&"it is not the name of a domain directory"));
    }
    let removed = match std::fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_dir() => std::fs::remove_dir_all(&path),
        Ok(_) => std::fs::remove_file(&path),
        Err(cause) => Err(cause),
    };
    match removed {
        Err(cause) if cause.kind() != ErrorKind::NotFound => Err(refused(&cause)),
        _ => Ok(()),
    }
}

#[cfg(test)]
#[expect(clippy::expect_used, reason = "a failed setup is a test failure")]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{
        NodeLiveness, Resource, domain_of_name, nodes_in, remove_resource, resources_in,
        shared_memory_in,
    };
    use crate::domain::SHARED_MEMORY_ROOT;
    use crate::registry::{Access, NodeFile, Registry, node_path};

    fn root(label: &str) -> PathBuf {
        let root = std::env::temp_dir()
            .join(format!("hypha_shm_host_resources_{label}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create");
        root
    }

    fn domain(root: &Path, name: &str) -> PathBuf {
        let directory = crate::domain::directory_of(root, name);
        std::fs::create_dir_all(directory.join("nodes")).expect("create");
        directory
    }

    /// How a cleaning line names what it removes (#193).
    #[test]
    fn a_resource_is_named_by_its_path_or_its_shared_memory_name() {
        let path = Resource::Path(PathBuf::from("/dev/shm/hypha-x"));
        assert_eq!(path.to_string(), "/dev/shm/hypha-x");
        assert_eq!(Resource::SharedMemory("hypha-a".into()).to_string(), "shared memory hypha-a");
    }

    #[test]
    fn a_name_belongs_to_the_domain_its_directory_names() {
        assert_eq!(domain_of_name("hypha-t_12_3"), Some("t_12_3"));
        assert_eq!(domain_of_name("hypha"), Some(""));
        for name in ["hyphax", "hypha-", "hypha-Bad", "iox2_x", "hypha_t", "nodes"] {
            assert_eq!(domain_of_name(name), None, "{name}");
        }
    }

    #[test]
    fn the_listing_names_each_domain_directory_and_nothing_else() {
        let root = root("list");
        domain(&root, "");
        domain(&root, "robot");
        std::fs::create_dir_all(root.join("other")).expect("create");
        std::fs::write(root.join("hyphax"), b"x").expect("write");
        let found = resources_in(&root).expect("list");
        assert_eq!(
            found,
            vec![
                (String::new(), Resource::Path(root.join("hypha"))),
                ("robot".to_owned(), Resource::Path(root.join("hypha-robot"))),
            ]
        );
        assert_eq!(resources_in(&root.join("missing")), Ok(Vec::new()));
        std::fs::remove_dir_all(root).expect("remove");
    }

    #[test]
    fn a_domain_holds_the_bytes_of_all_its_files_and_none_without_a_directory() {
        let root = root("bytes");
        let directory = domain(&root, "robot");
        std::fs::create_dir_all(directory.join("streams/k")).expect("create");
        std::fs::write(directory.join("streams/k/p1"), vec![1_u8; 10_000]).expect("write");
        std::fs::write(directory.join("registry.lock"), b"x").expect("write");
        let held = shared_memory_in(&root, "robot").expect("bytes").expect("some");
        assert!(held >= 10_000, "{held}");
        assert_eq!(shared_memory_in(&root, "other"), Ok(Some(0)));
        assert!(shared_memory_in(&root, "Bad").is_err());
        std::fs::remove_dir_all(root).expect("remove");
    }

    /// A node of this process is alive, an unlocked node file is dead, and a domain whose
    /// nodes cannot be listed is inaccessible.
    #[test]
    fn the_nodes_of_a_domain_are_alive_or_dead() {
        let root = root("nodes");
        let directory = domain(&root, "robot");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        let node = NodeFile::register(&registry, "camera").expect("node");
        drop(registry);
        std::fs::write(node_path(&directory, 99), "ghost\n42\nexe\n").expect("write");
        let pid = i32::try_from(std::process::id()).expect("pid");
        assert_eq!(
            nodes_in(&root, "robot"),
            Ok(vec![
                NodeLiveness::Alive { name: "camera".to_owned(), pid: Some(pid) },
                NodeLiveness::Dead
            ])
        );
        assert_eq!(nodes_in(&root, "none"), Ok(Vec::new()));
        assert!(nodes_in(&root, "Bad").is_err());
        drop(node);
        std::fs::remove_dir_all(root).expect("remove");
    }

    #[test]
    fn removing_a_domain_removes_its_directory_and_a_second_removal_is_no_error() {
        let root = root("remove");
        let directory = domain(&root, "robot");
        std::fs::create_dir_all(directory.join("streams/k")).expect("create");
        std::fs::write(directory.join("streams/k/ctl"), b"x").expect("write");
        let resource = Resource::Path(directory.clone());
        remove_resource(&resource).expect("remove");
        assert!(!directory.exists());
        remove_resource(&resource).expect("already gone");
        assert!(remove_resource(&Resource::SharedMemory("a/b".into())).is_err());
        std::fs::remove_dir_all(root).expect("remove");
    }

    /// A root that cannot be listed, and a domain whose nodes cannot be, are reported, not
    /// taken for an empty host.
    #[test]
    fn what_cannot_be_listed_is_reported() {
        let root = root("unlistable");
        let file = root.join("file");
        std::fs::write(&file, b"x").expect("write");
        let refused = resources_in(&file).expect_err("a file is no root");
        assert_eq!(
            refused,
            format!("cannot read {}: Not a directory (os error 20)", file.display())
        );

        let directory = domain(&root, "robot");
        std::fs::remove_dir_all(directory.join("nodes")).expect("remove");
        std::fs::write(directory.join("nodes"), b"a file in place of nodes").expect("write");
        assert_eq!(nodes_in(&root, "robot"), Ok(vec![NodeLiveness::Inaccessible]));
        std::fs::remove_dir_all(root).expect("remove");
    }

    /// A shared-memory object is removed by its name, from the shared-memory root; one
    /// already gone counts as removed.
    #[test]
    fn a_shared_memory_object_is_removed_by_name() {
        let name = format!("hypha-t_hr_object_{}", std::process::id());
        let path = Path::new(SHARED_MEMORY_ROOT).join(&name);
        std::fs::write(&path, b"x").expect("an object in the root");
        remove_resource(&Resource::SharedMemory(name.clone())).expect("remove");
        assert!(!path.exists());
        remove_resource(&Resource::SharedMemory(name)).expect("already gone");
    }

    /// Only a direct child of the root with a domain directory's name is removed: `..` would
    /// reach the parent of the root, `.` the root itself.
    #[test]
    fn only_a_domain_directory_of_the_root_is_removed() {
        let root = root("refuse");
        let outside = root.join("outside");
        std::fs::create_dir_all(&outside).expect("create");
        for name in ["..", ".", "", "a/b", "hypha/..", "hyphax", "nodes", "hypha-Bad"] {
            let refused = remove_resource(&Resource::SharedMemory(name.into()));
            let message = refused.expect_err(name);
            assert!(message.contains("not the name of a domain directory"), "{name}: {message}");
        }
        for path in [root.join(".."), root.join("."), PathBuf::from("/"), outside.clone()] {
            let refused = remove_resource(&Resource::Path(path.clone()));
            assert!(refused.is_err(), "{}", path.display());
        }
        assert!(outside.is_dir(), "a refused removal leaves the directory");
        std::fs::remove_dir_all(root).expect("remove");
    }
}
