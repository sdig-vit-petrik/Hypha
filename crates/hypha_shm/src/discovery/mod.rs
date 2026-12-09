//! Discovery and introspection for nodes and streams, and the reclaim of dead nodes.
//!
//! A listing reads the node files and the control segment of each stream without the
//! registry lock, again when the registry's epoch says a change overlapped it
//! (`docs/architecture/shm-transport.md` §5.3). A reclaim runs under the exclusive lock, when
//! a node starts.

use std::collections::BTreeMap;
use std::path::Path;

use hypha_core::port::stream::Stream;
use hypha_core::port::{PortError, QosPolicy};

use crate::control::{BACKEND_CORRUPTED, Control, stream_directory};
use crate::layout::PortState;
use crate::registry::{self, Liveness, NodeRecord, Registry, entries_of, remove_file_if_present};

/// Backend code of a node whose own dead run cannot be reclaimed, so it does not start.
pub(crate) const BACKEND_RECLAIM_FAILED: u32 = 41;

/// Discovered node metadata from the domain's registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredNode {
    /// Node registration name.
    pub name: String,
    /// Executable name if known.
    pub executable: String,
    /// Process ID.
    pub pid: i32,
    /// Active / alive status.
    pub is_alive: bool,
}

/// Endpoint counts for one stream: one topic and one schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredService {
    /// The public topic name.
    pub name: String,
    /// The schema hash of the stream's frames; 0 for the stream of no schema.
    pub schema_hash: u64,
    /// Number of active publisher ports, a dead node's included until it is reclaimed.
    pub publishers: usize,
    /// Number of active subscriber ports.
    pub subscribers: usize,
    /// The names of the nodes that hold the counted publishers, one per port, sorted; empty
    /// for a node the registry no longer names.
    pub publisher_nodes: Vec<String>,
    /// The names of the nodes that hold the counted subscribers, one per port, sorted.
    pub subscriber_nodes: Vec<String>,
    /// The policy the stream was created with; `None` when its stamp cannot be read.
    pub policy: Option<QosPolicy>,
}

/// Lists all nodes registered in the domain, alive or dead.
///
/// # Errors
///
/// Returns [`PortError::Backend`] when the domain's node directory cannot be read.
pub fn list_nodes() -> Result<Vec<DiscoveredNode>, PortError> {
    list_nodes_in(crate::domain::directory()?)
}

/// [`list_nodes`] in the domain in `directory`.
fn list_nodes_in(directory: &Path) -> Result<Vec<DiscoveredNode>, PortError> {
    Ok(registry::nodes(directory)?
        .into_iter()
        .filter_map(|record| {
            let is_alive = match record.liveness {
                Liveness::Alive => true,
                Liveness::Dead => false,
                // COVERAGE: `registry::nodes` leaves a node whose file is gone out of its
                // records, so no record of this liveness reaches the listing; the arm only
                // completes the match.
                Liveness::Gone => return None,
            };
            Some(DiscoveredNode {
                name: record.name,
                executable: record.executable,
                pid: record.pid,
                is_alive,
            })
        })
        .collect())
}

/// The control segment of every stream of the domain in `directory`, in the order of its
/// directory names. A stream directory with no control segment is left out.
fn controls_in(directory: &Path) -> Result<Vec<Control>, PortError> {
    let entries = match std::fs::read_dir(directory.join("streams")) {
        Ok(entries) => entries,
        Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(cause) => return Err(registry::failed("cannot list the streams", cause)),
    };
    let mut paths: Vec<_> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect();
    paths.sort();
    let mut controls = Vec::with_capacity(paths.len());
    for path in paths {
        // One stale or foreign stream must not hide the others: it is logged and skipped.
        match Control::open(&path) {
            // The directory is keyed by the stream's name: a segment that names another
            // stream was damaged, and its name is not to be trusted (it may hold a NUL byte).
            Ok(Some(control)) if stream_directory(directory, control.name()) == path => {
                controls.push(control);
            }
            Ok(Some(_)) => log::warn!(target: "hypha/transport",
                "hypha_shm: the stream {} is left out of the listing: its control segment names another stream",
                path.display()),
            Ok(None) => {}
            Err(_) => log::warn!(target: "hypha/transport",
                "hypha_shm: the stream {} is left out of the listing: its control segment cannot be read",
                path.display()),
        }
    }
    Ok(controls)
}

/// Lists the streams of the domain and their active endpoint counts: a topic of two
/// schemas is two entries. The ports of node `own_node` are not counted.
///
/// # Errors
/// Returns a backend error when the registry or a control segment cannot be read.
pub(crate) fn list_service_ports(
    own_node: Option<u64>,
) -> Result<Vec<DiscoveredService>, PortError> {
    list_service_ports_in(crate::domain::directory()?, own_node)
}

/// [`list_service_ports`] in the domain in `directory`.
fn list_service_ports_in(
    directory: &Path,
    own_node: Option<u64>,
) -> Result<Vec<DiscoveredService>, PortError> {
    let (services, foreign) =
        registry::read_unlocked(directory, || read_service_ports(directory, own_node))?;
    warn_of_another_build(foreign);
    Ok(services)
}

/// The services of the domain in `directory`, and how many streams of another build it
/// holds: one read, which [`registry::read_unlocked`] repeats when the domain changed.
fn read_service_ports(
    directory: &Path,
    own_node: Option<u64>,
) -> Result<(Vec<DiscoveredService>, usize), PortError> {
    let names: BTreeMap<u64, String> =
        registry::nodes(directory)?.into_iter().map(|record| (record.id, record.name)).collect();
    let name_of = |node: u64| names.get(&node).cloned().unwrap_or_default();
    let others = |node: u64| own_node != Some(node);
    let mut services = Vec::new();
    let mut foreign = 0_usize;
    for control in controls_in(directory)? {
        let Some(stream) = Stream::of_service(control.name()) else {
            foreign = foreign.saturating_add(1);
            continue;
        };
        let mut publisher_nodes: Vec<String> = control
            .publishers()
            .filter(|entry| entry.state == PortState::Active && others(entry.node))
            .map(|entry| name_of(entry.node))
            .collect();
        let mut subscriber_nodes: Vec<String> = control
            .subscribers()
            .filter(|entry| others(entry.node))
            .map(|entry| name_of(entry.node))
            .collect();
        publisher_nodes.sort_unstable();
        subscriber_nodes.sort_unstable();
        services.push(DiscoveredService {
            name: stream.topic,
            schema_hash: stream.schema_hash,
            publishers: publisher_nodes.len(),
            subscribers: subscriber_nodes.len(),
            publisher_nodes,
            subscriber_nodes,
            policy: Some(control.policy().clone()),
        });
    }
    Ok((services, foreign))
}

/// Warns once per process that `foreign` streams of another hypha build are in the domain.
fn warn_of_another_build(foreign: usize) {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if foreign == 0 || WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    log::warn!(target: "hypha/transport",
        "hypha: {foreign} streams of another hypha build are in this domain: they are not visible \
         to this build; run one hypha build per domain");
}

/// The publishers of the stream of `schema_hash` on `topic` whose node is alive: a read of
/// the stream's control segment without the registry lock and one probe per node of a
/// publisher port. Nothing stays open. Only active ports count: a retired one is the
/// same publisher, replaced by a larger port. `Ok(None)` when the stream does not exist.
/// The record of a stream that does not exist is removed: its endpoints died and a node
/// start reclaimed their ports.
///
/// # Errors
/// [`PortError`] when the registry or the control segment cannot be read.
pub(crate) fn live_publishers(topic: &str, schema_hash: u64) -> Result<Option<usize>, PortError> {
    live_publishers_in(crate::domain::directory()?, topic, schema_hash)
}

/// [`live_publishers`] in the domain in `directory`.
fn live_publishers_in(
    directory: &Path,
    topic: &str,
    schema_hash: u64,
) -> Result<Option<usize>, PortError> {
    let stream = Stream { topic: topic.to_owned(), schema_hash };
    let found = registry::read_unlocked(directory, || {
        Ok(Control::open(&stream_directory(directory, &stream.service_name()))?.map(|control| {
            control
                .publishers()
                .filter(|entry| entry.state == PortState::Active)
                .filter(|entry| registry::probe(directory, entry.node) == Liveness::Alive)
                .count()
        }))
    })?;
    if found.is_none()
        && let Err(cause) = crate::schema::remove_orphan_record_in(directory, &stream)
    {
        log::warn!(target: "hypha/schema",
            "hypha: the record of a gone stream of topic '{topic}' stays: {cause}");
    }
    Ok(found)
}

/// Reclaim the dead runs of the node `own_name` and the dead `_hyphacli_*` tools of the
/// domain of the `registry`, which the caller has locked for writing: remove their
/// entries from the stream tables, the segments of their publishers, the streams they
/// leave without a port, and their node files. Other dead nodes stay listed as dead until
/// `hypha clean`.
///
/// # Errors
/// [`PortError::Backend`] with [`BACKEND_RECLAIM_FAILED`] when the node's own dead run
/// cannot be reclaimed, or with the code of the registry when the nodes cannot be listed.
pub(crate) fn reclaim_dead_nodes(registry: &Registry, own_name: &str) -> Result<(), PortError> {
    if let Err(cause) = remove_unplaced_node_files(registry.directory()) {
        log::warn!(target: "hypha/transport",
            "hypha_shm: cannot remove unplaced node files: {cause}");
    }
    for dead in registry::nodes(registry.directory())? {
        let own_run = dead.name == own_name;
        if dead.liveness != Liveness::Dead
            || !(own_run || hypha_core::port::is_cli_node_name(&dead.name))
        {
            continue;
        }
        match reclaim_node(registry, &dead) {
            Ok(()) => {
                log::info!(target: "hypha/transport",
                    "hypha: node '{own_name}' reclaimed the dead node '{}' of pid {}",
                    dead.name, dead.pid);
            }
            Err(cause) if own_run => {
                log::error!(target: "hypha/transport",
                    "hypha: node '{own_name}' cannot reclaim its own dead run, of pid {}: {cause}; the run \
                     still holds the name's ports, so the node does not start. Run `hypha clean` with the \
                     domain stopped", dead.pid);
                return Err(PortError::Backend(BACKEND_RECLAIM_FAILED));
            }
            Err(cause) => {
                log::error!(target: "hypha/transport",
                    "hypha: node '{own_name}' cannot reclaim the dead node '{}' of pid {}: {cause}; it stays \
                     listed as dead and holds its ports until `hypha clean` removes the stopped domain",
                    dead.name, dead.pid);
            }
        }
    }
    Ok(())
}

/// Remove the ports of the dead node `dead` from every stream, what its crash left beside
/// them, and its node file.
fn reclaim_node(registry: &Registry, dead: &NodeRecord) -> Result<(), String> {
    let directory = registry.directory();
    // A pid a live node has now was reused: the temporaries named by it may be that node's.
    let nodes = crate::registry::nodes(directory)
        .map_err(|cause| format!("cannot list nodes: {cause:?}"))?;
    let reused = nodes.iter().any(|node| node.liveness == Liveness::Alive && node.pid == dead.pid);
    let pid = (!reused).then_some(dead.pid);
    reclaim_ports(registry, dead, pid)?;
    crate::wake::remove_dead_bells(directory)?;
    if let Some(pid) = pid {
        crate::schema::remove_temporaries_of(directory, pid)?;
    }
    remove_unplaced_node_files(directory)?;
    remove_node_file(directory, dead.id)
}

/// Remove unplaced `nodes/<id>.node.new` files left by a crash inside `NodeFile::register`
/// (#772). The caller holds the registry write lock, so no live registration is in flight.
fn remove_unplaced_node_files(directory: &Path) -> Result<(), String> {
    for entry in entries_of(&directory.join("nodes"))? {
        if entry.file_name().to_str().is_some_and(|name| name.ends_with(".node.new")) {
            remove_file_if_present(&entry.path())?;
        }
    }
    Ok(())
}

/// Remove the ports of the dead node `dead` from every stream, and the temporaries of the
/// streams: `ctl.new`, which exists only inside a call that holds the registry write lock (the
/// caller holds it now), and the segments the dead `pid` was reserving before it took it.
fn reclaim_ports(registry: &Registry, dead: &NodeRecord, pid: Option<i32>) -> Result<(), String> {
    let directory = registry.directory();
    let streams = match std::fs::read_dir(directory.join("streams")) {
        Ok(entries) => entries,
        Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(cause) => return Err(format!("cannot list the streams: {cause}")),
    };
    for entry in streams.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let path = entry.path();
        for temporary in entries_of(&path).unwrap_or_default() {
            let name = temporary.file_name().to_string_lossy().into_owned();
            if name == "ctl.new" || pid.is_some() && crate::segment::temporary_pid(&name) == pid {
                remove_file_if_present(&temporary.path())?;
            }
        }
        let control = match Control::open(&path) {
            Ok(Some(control)) => control,
            Ok(None) => {
                // No control segment: the stream's creator died before it wrote one. A
                // stream is created under the registry write lock, which the caller holds,
                // so no live node is creating this one. A directory that still holds a
                // file is left as it is.
                crate::registry::step();
                let _ = std::fs::remove_dir(&path);
                continue;
            }
            Err(PortError::Backend(code)) => {
                return Err(format!(
                    "the control segment of {} cannot be read (backend code {code}{})",
                    path.display(),
                    if code == BACKEND_CORRUPTED { ": not of this build" } else { "" }
                ));
            }
            // COVERAGE: `Control::open` returns only `PortError::Backend`, which the arm
            // above takes; this arm only completes the match on the error type.
            Err(cause) => return Err(format!("{cause:?}")),
        };
        for port in control.remove_node(registry, dead.id) {
            let segment = crate::segment::segment_path(&path, port);
            crate::registry::step();
            match std::fs::remove_file(&segment) {
                Ok(()) => {}
                Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => {}
                Err(cause) => return Err(format!("cannot remove {}: {cause}", segment.display())),
            }
        }
        remove_unlisted_segments(&path, &control)?;
        if !control.has_ports() {
            // The directory is keyed by the stream's name. A segment that names another
            // stream was damaged: the record of the stream it names is not its own.
            let names_itself = stream_directory(directory, control.name()) == path;
            remove_stream(registry, &control, &path, names_itself)?;
        }
    }
    Ok(())
}

/// Remove the publisher segments of the stream in `path` that its table does not list.
///
/// A segment is named and its table entry written under the registry write lock, and so
/// are the freeing of the entry and the removal of the file. A process killed between the
/// two steps leaves a segment no entry names, which a reclaim by entries never finds. The
/// caller holds the lock, so no live publisher is between its two steps now.
fn remove_unlisted_segments(path: &Path, control: &Control) -> Result<(), String> {
    let listed: Vec<u64> = control.publishers().map(|entry| entry.port).collect();
    for entry in entries_of(path).unwrap_or_default() {
        let name = entry.file_name();
        let port = name.to_str().and_then(crate::segment::port_of_name);
        if port.is_some_and(|port| !listed.contains(&port)) {
            remove_file_if_present(&entry.path())?;
        }
    }
    Ok(())
}

/// Remove the directory of a stream that has no port left, and its schema record when the
/// segment `names_itself`: a damaged segment that names another stream leaves that
/// stream's record alone.
fn remove_stream(
    registry: &Registry,
    control: &Control,
    path: &Path,
    names_itself: bool,
) -> Result<(), String> {
    crate::registry::step();
    match std::fs::remove_dir_all(path) {
        Ok(()) => {}
        // COVERAGE: the caller holds the registry write lock and has just opened this
        // stream's control segment, so the directory exists, and a user that created it can
        // remove it; only a process that ignores the lock, or a read-only remount, makes
        // either arm run. The reclaim then fails with the message of the error.
        Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => {}
        Err(cause) => return Err(format!("cannot remove {}: {cause}", path.display())),
    }
    if !names_itself {
        log::warn!(target: "hypha/transport",
            "hypha_shm: the stream {} named another stream, '{}', whose schema record stays",
            path.display(), control.name());
        return Ok(());
    }
    if let Some(stream) = Stream::of_service(control.name())
        && let Err(cause) = crate::schema::remove_record_locked(registry, &stream)
    {
        log::warn!(target: "hypha/schema",
            "hypha: the record of the stream '{}' stays: {cause}", control.name());
    }
    Ok(())
}

/// Remove the file of node `id`; a file already gone counts as removed.
fn remove_node_file(directory: &Path, id: u64) -> Result<(), String> {
    remove_file_if_present(&registry::node_path(directory, id))
}

#[cfg(test)]
mod tests;
