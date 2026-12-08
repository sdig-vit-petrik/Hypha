//! Discovery and introspection for nodes and streams, and the reclaim of dead nodes.
//!
//! A listing reads the node files and the control segment of each stream under the
//! shared registry lock (`docs/design/shm-transport.md` §5.3). A reclaim runs under the
//! exclusive one, when a node starts.

use std::collections::BTreeMap;
use std::path::Path;

use hypha_core::port::stream::Stream;
use hypha_core::port::{PortError, QosPolicy};

use crate::control::{BACKEND_CORRUPTED, Control, stream_directory};
use crate::layout::PortState;
use crate::registry::{
    self, Access, Liveness, NodeRecord, Registry, entries_of, remove_file_if_present,
};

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
    let mut paths: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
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
    let _registry = Registry::lock(directory, Access::Read)?;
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
    warn_of_another_build(foreign);
    Ok(services)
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
/// the stream's control segment under the shared registry lock and one probe per node of a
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
    let found = {
        let _registry = Registry::lock(directory, Access::Read)?;
        Control::open(&stream_directory(directory, &stream.service_name()))?.map(|control| {
            control
                .publishers()
                .filter(|entry| entry.state == PortState::Active)
                .filter(|entry| registry::probe(directory, entry.node) == Liveness::Alive)
                .count()
        })
    };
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
    remove_node_file(directory, dead.id)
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
        let path = entry.path();
        // A name that is no directory is no stream: `Control::open` below says so.
        for temporary in entries_of(&path).unwrap_or_default() {
            let name = temporary.file_name().to_string_lossy().into_owned();
            if name == "ctl.new" || pid.is_some() && crate::segment::temporary_pid(&name) == pid {
                remove_file_if_present(&temporary.path())?;
            }
        }
        let control = match Control::open(&path) {
            Ok(Some(control)) => control,
            Ok(None) => continue,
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
            match std::fs::remove_file(&segment) {
                Ok(()) => {}
                Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => {}
                Err(cause) => return Err(format!("cannot remove {}: {cause}", segment.display())),
            }
        }
        if !control.has_ports() {
            remove_stream(registry, &control, &path)?;
        }
    }
    Ok(())
}

/// Remove the directory of a stream that has no port left, and its schema record.
fn remove_stream(registry: &Registry, control: &Control, path: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => {}
        // COVERAGE: the caller holds the registry write lock and has just opened this
        // stream's control segment, so the directory exists, and a user that created it can
        // remove it; only a process that ignores the lock, or a read-only remount, makes
        // either arm run. The reclaim then fails with the message of the error.
        Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => {}
        Err(cause) => return Err(format!("cannot remove {}: {cause}", path.display())),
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
#[expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "a failed setup is a test failure"
)]
mod tests {
    use std::path::{Path, PathBuf};

    use hypha_core::port::qos::SubscriberSlots;
    use hypha_core::port::stream::Stream;
    use hypha_core::port::{PortError, QosRequest};

    use super::{
        BACKEND_RECLAIM_FAILED, list_nodes_in, list_service_ports_in, live_publishers_in,
        reclaim_dead_nodes, reclaim_node, remove_node_file,
    };
    use crate::control::{Control, stream_directory};
    use crate::layout::PortState;
    use crate::registry::{Access, Liveness, NodeFile, NodeRecord, Registry, node_path};
    use crate::test_log::{install, logged};

    fn domain_directory(label: &str) -> PathBuf {
        let directory = std::env::temp_dir()
            .join(format!("hypha_shm_discovery_{label}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        for sub in ["nodes", "streams", "schemas"] {
            std::fs::create_dir_all(directory.join(sub)).expect("create");
        }
        directory
    }

    /// A node file nobody locks: a dead node.
    fn dead_node(directory: &Path, id: u64, name: &str) {
        std::fs::write(node_path(directory, id), format!("{name}\n4242\nexe\n")).expect("write");
    }

    fn stream() -> Stream {
        Stream { topic: "/odom".to_owned(), schema_hash: 7 }
    }

    fn open(registry: &Registry, stream: &Stream) -> Control {
        Control::open_or_create(registry, stream, &QosRequest::Undeclared, true, "t")
            .expect("control")
    }

    #[test]
    fn the_nodes_are_listed_alive_or_dead_with_their_details() {
        let directory = domain_directory("nodes");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        let node = NodeFile::register(&registry, "camera").expect("node");
        drop(registry);
        dead_node(&directory, 90, "ghost");
        let listed = list_nodes_in(&directory).expect("list");
        let pid = i32::try_from(std::process::id()).expect("pid");
        assert_eq!(listed.len(), 2);
        assert_eq!(
            (listed[0].name.as_str(), listed[0].pid, listed[0].is_alive),
            ("camera", pid, true)
        );
        assert_eq!(
            (
                listed[1].name.as_str(),
                listed[1].executable.as_str(),
                listed[1].pid,
                listed[1].is_alive
            ),
            ("ghost", "exe", 4242, false)
        );
        drop(node);
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// The counts leave out the caller's own node and the retired ports; the names are sorted.
    #[test]
    fn the_service_counts_exclude_the_own_node_and_retired_publishers() {
        let directory = domain_directory("services");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        let own = NodeFile::register(&registry, "own").expect("node");
        let other = NodeFile::register(&registry, "zeta").expect("node");
        let third = NodeFile::register(&registry, "alpha").expect("node");
        let stream = stream();
        let control = open(&registry, &stream);
        control.add_publisher(&registry, own.id(), 10, false).expect("publisher");
        control.add_publisher(&registry, other.id(), 11, false).expect("publisher");
        let retired = control.add_publisher(&registry, third.id(), 12, false).expect("publisher");
        control.set_publisher_state(&registry, retired, PortState::Retired);
        let slots = SubscriberSlots::Unsplit;
        for node in [own.id(), other.id(), third.id(), third.id()] {
            control.add_subscriber(&registry, node, 20, 1, slots, "/odom").expect("subscriber");
        }
        drop(registry);
        let services = list_service_ports_in(&directory, Some(own.id())).expect("list");
        assert_eq!(services.len(), 1);
        let service = &services[0];
        assert_eq!((service.name.as_str(), service.schema_hash), ("/odom", 7));
        assert_eq!(
            (service.publishers, service.publisher_nodes.as_slice()),
            (1, &["zeta".to_owned()][..])
        );
        assert_eq!(service.subscribers, 3);
        assert_eq!(service.subscriber_nodes, ["alpha", "alpha", "zeta"]);
        assert_eq!(service.policy.as_ref(), Some(control.policy()));
        let all = list_service_ports_in(&directory, None).expect("list");
        assert_eq!((all[0].publishers, all[0].subscribers), (2, 4));
        std::fs::remove_dir_all(directory).expect("remove");
    }

    #[test]
    fn a_node_the_registry_lost_is_named_empty() {
        let directory = domain_directory("lost");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        open(&registry, &stream()).add_publisher(&registry, 55, 1, false).expect("publisher");
        drop(registry);
        let services = list_service_ports_in(&directory, None).expect("list");
        assert_eq!(services[0].publisher_nodes, [String::new()]);
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A publisher is live while its node is alive and its port active.
    #[test]
    fn live_publishers_count_active_ports_of_alive_nodes() {
        let directory = domain_directory("live");
        assert_eq!(live_publishers_in(&directory, "/odom", 7), Ok(None));
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        let alive = NodeFile::register(&registry, "alive").expect("node");
        dead_node(&directory, 90, "ghost");
        let control = open(&registry, &stream());
        let old = control.add_publisher(&registry, alive.id(), 10, false).expect("publisher");
        control.add_publisher(&registry, alive.id(), 11, true).expect("replacement");
        control.set_publisher_state(&registry, old, PortState::Retired);
        control.add_publisher(&registry, 90, 12, false).expect("publisher");
        drop(registry);
        assert_eq!(live_publishers_in(&directory, "/odom", 7), Ok(Some(1)));
        assert_eq!(live_publishers_in(&directory, "/odom", 8), Ok(None));
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A reclaim removes the dead run's ports, segments, empty streams and node file, and
    /// leaves other dead nodes and live ones alone.
    #[test]
    fn a_reclaim_removes_the_own_dead_run_and_dead_tools_only() {
        install();
        let directory = domain_directory("reclaim");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        let alive = NodeFile::register(&registry, "camera").expect("node");
        dead_node(&directory, 90, "camera");
        dead_node(&directory, 91, "_hyphacli_echo");
        dead_node(&directory, 92, "other");
        let shared = stream();
        let control = open(&registry, &shared);
        control.add_publisher(&registry, alive.id(), 10, false).expect("publisher");
        control.add_publisher(&registry, 90, 11, false).expect("publisher");
        control
            .add_subscriber(&registry, 91, 21, 1, SubscriberSlots::Unsplit, "/odom")
            .expect("subscriber");
        let solo = Stream { topic: "/solo".to_owned(), schema_hash: 1 };
        open(&registry, &solo).add_publisher(&registry, 90, 12, false).expect("publisher");
        let shared_dir = stream_directory(&directory, &shared.service_name());
        let solo_dir = stream_directory(&directory, &solo.service_name());
        for (path, port) in [(&shared_dir, 11), (&solo_dir, 12)] {
            std::fs::write(crate::segment::segment_path(path, port), b"x").expect("segment");
        }
        let record = crate::schema::record_path_in(&directory, &solo.topic, solo.schema_hash);
        std::fs::create_dir_all(record.parent().expect("parent")).expect("create");
        std::fs::write(&record, b"").expect("record");

        reclaim_dead_nodes(&registry, "camera").expect("reclaim");

        assert!(logged(
            log::Level::Info,
            "node 'camera' reclaimed the dead node 'camera' of pid 4242"
        ));
        assert!(!node_path(&directory, 90).exists() && !node_path(&directory, 91).exists());
        assert!(node_path(&directory, 92).exists(), "another dead node stays");
        assert!(node_path(&directory, alive.id()).exists());
        let control = Control::open(&shared_dir).expect("open").expect("stream stays");
        assert_eq!(control.publishers().map(|entry| entry.port).collect::<Vec<_>>(), [10]);
        assert_eq!(control.subscribers().count(), 0);
        assert!(!crate::segment::segment_path(&shared_dir, 11).exists());
        assert!(!solo_dir.exists(), "a stream with no port is removed");
        assert!(!record.exists(), "and its record");
        std::fs::remove_dir_all(directory).expect("remove");
    }

    #[test]
    fn a_reclaim_that_cannot_read_a_stream_fails_the_own_run_and_skips_a_tool() {
        install();
        let directory = domain_directory("refuse");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        let broken = directory.join("streams").join("k");
        std::fs::create_dir_all(&broken).expect("create");
        std::fs::write(broken.join("ctl"), b"not a control segment").expect("write");
        dead_node(&directory, 91, "_hyphacli_echo");
        reclaim_dead_nodes(&registry, "camera").expect("a tool is skipped");
        assert!(node_path(&directory, 91).exists());
        assert!(logged(
            log::Level::Error,
            "cannot reclaim the dead node '_hyphacli_echo' of pid 4242"
        ));
        dead_node(&directory, 90, "camera");
        assert_eq!(
            reclaim_dead_nodes(&registry, "camera"),
            Err(PortError::Backend(BACKEND_RECLAIM_FAILED))
        );
        assert!(logged(log::Level::Error, "cannot reclaim its own dead run, of pid 4242"));
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A listing skips a stream directory with no control segment, one whose segment is not
    /// of this build (with a line) and a stream of another build (with one line a process).
    #[test]
    fn a_listing_leaves_out_the_streams_it_cannot_read() {
        install();
        let directory = domain_directory("listing");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        open(&registry, &stream());
        let foreign = Stream { topic: String::new(), schema_hash: 7 };
        open(&registry, &foreign);
        drop(registry);
        std::fs::create_dir_all(directory.join("streams/empty")).expect("create");
        let broken = directory.join("streams/broken");
        std::fs::create_dir_all(&broken).expect("create");
        std::fs::write(broken.join("ctl"), b"not a control segment").expect("write");

        let services = list_service_ports_in(&directory, None).expect("list");
        assert_eq!(
            services.iter().map(|service| service.name.as_str()).collect::<Vec<_>>(),
            ["/odom"]
        );
        let line = format!("the stream {} is left out of the listing", broken.display());
        assert!(logged(log::Level::Warn, &line), "no line holds '{line}'");
        assert!(logged(log::Level::Warn, "1 streams of another hypha build are in this domain"));

        std::fs::remove_dir_all(directory.join("streams")).expect("remove");
        assert_eq!(list_service_ports_in(&directory, None), Ok(Vec::new()), "no streams yet");
        std::fs::write(directory.join("streams"), b"a file").expect("a file in place of streams");
        assert_eq!(list_service_ports_in(&directory, None), Err(PortError::Backend(0)));
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A control segment whose name is not the one its directory is keyed by is damaged: a
    /// listing leaves it out, so a name with a NUL byte never reaches a caller that cannot
    /// report it (a listing there ends with `InvalidFrame`, for the whole domain).
    #[test]
    fn a_listing_leaves_out_a_stream_whose_name_its_directory_does_not_match() {
        use std::os::unix::fs::FileExt;

        install();
        let directory = domain_directory("renamed");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        let damaged = open(&registry, &stream());
        open(&registry, &Stream { topic: "/scan".to_owned(), schema_hash: 8 });
        drop(registry);
        let ctl = damaged.directory().join("ctl");
        let bytes = std::fs::read(&ctl).expect("read");
        let at = bytes.windows(4).position(|window| window == b"odom").expect("the name");
        let file = std::fs::OpenOptions::new().write(true).open(&ctl).expect("open");
        file.write_all_at(b"od\0m", u64::try_from(at).expect("offset")).expect("damage the name");

        let services = list_service_ports_in(&directory, None).expect("list");
        assert_eq!(
            services.iter().map(|service| service.name.as_str()).collect::<Vec<_>>(),
            ["/scan"]
        );
        let line =
            format!("the stream {} is left out of the listing", damaged.directory().display());
        assert!(logged(log::Level::Warn, &line), "no line holds '{line}'");
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A reclaim finds what it removes already gone: no streams directory, a stream with no
    /// segment, a port whose segment file is not there.
    #[test]
    fn a_reclaim_counts_what_is_already_gone_as_removed() {
        let directory = domain_directory("gone");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        dead_node(&directory, 90, "camera");
        std::fs::create_dir_all(directory.join("streams/empty")).expect("create");
        let control = open(&registry, &stream());
        control.add_publisher(&registry, 90, 11, false).expect("publisher");
        control.add_publisher(&registry, 91, 12, false).expect("publisher");
        reclaim_dead_nodes(&registry, "camera").expect("reclaim");
        assert!(!node_path(&directory, 90).exists());
        assert_eq!(control.publishers().map(|entry| entry.port).collect::<Vec<_>>(), [12]);

        std::fs::remove_dir_all(directory.join("streams")).expect("remove");
        dead_node(&directory, 92, "camera");
        reclaim_dead_nodes(&registry, "camera").expect("no streams directory");
        assert!(!node_path(&directory, 92).exists());
        assert_eq!(remove_node_file(&directory, 99), Ok(()), "a node file already gone");
        drop(registry);
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// What a reclaim cannot remove fails the node's own run, and is only logged for a tool.
    #[test]
    fn a_reclaim_that_cannot_remove_something_fails_the_own_run_and_skips_a_tool() {
        install();
        let directory = domain_directory("stuck");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        let shared = stream();
        let control = open(&registry, &shared);
        control.add_publisher(&registry, 90, 11, false).expect("publisher");
        let shared_dir = stream_directory(&directory, &shared.service_name());
        let segment = crate::segment::segment_path(&shared_dir, 11);
        std::fs::create_dir_all(&segment).expect("a directory in place of the segment");
        dead_node(&directory, 90, "camera");
        assert_eq!(
            reclaim_dead_nodes(&registry, "camera"),
            Err(PortError::Backend(BACKEND_RECLAIM_FAILED))
        );
        assert!(logged(log::Level::Error, &format!("cannot remove {}", segment.display())));
        assert!(node_path(&directory, 90).exists(), "the node stays listed");

        std::fs::remove_dir_all(directory.join("streams")).expect("remove");
        std::fs::write(directory.join("streams"), b"a file").expect("a file in place of streams");
        assert_eq!(
            reclaim_dead_nodes(&registry, "camera"),
            Err(PortError::Backend(BACKEND_RECLAIM_FAILED))
        );
        assert!(logged(log::Level::Error, "cannot list the streams"));
        std::fs::remove_file(node_path(&directory, 90)).expect("remove");
        dead_node(&directory, 91, "_hyphacli_echo");
        reclaim_dead_nodes(&registry, "camera").expect("a tool is skipped");
        assert!(node_path(&directory, 91).exists());
        assert!(remove_node_file(&directory, 91).is_ok());
        std::fs::create_dir_all(node_path(&directory, 93)).expect("a directory in place of a file");
        assert!(remove_node_file(&directory, 93).is_err());
        drop(registry);
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// Reclaiming a dead node also removes what its crash leaves beside the tables: the
    /// temporaries of a stream, the temporary of a schema record of its pid, the bells no
    /// process holds and the graph marks of `WaitSet`s with no bell. A live bell, a live
    /// node's temporary and the files of other pids stay.
    #[test]
    fn a_reclaimed_node_leaves_no_temporary_bell_or_mark() {
        use crate::wake::{Doorbell, bell_path};
        let directory = domain_directory("leftovers");
        for sub in ["waitsets", "graph.d"] {
            std::fs::create_dir_all(directory.join(sub)).expect("create");
        }
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        let own_pid = std::process::id();
        let live = NodeFile::register(&registry, "live").expect("node");
        std::fs::write(node_path(&directory, 90), "camera\n4242\nexe\n").expect("write");
        std::fs::write(node_path(&directory, 91), format!("camera\n{own_pid}\nexe\n"))
            .expect("write");
        let stream_directory = stream_directory(&directory, "odom@0000000000000007");
        let topic_directory = directory.join("schemas/746f70696320");
        for path in [&stream_directory, &topic_directory] {
            std::fs::create_dir_all(path).expect("create");
        }
        let planted = |path: PathBuf| {
            std::fs::write(&path, b"x").expect("write");
            path
        };
        let gone = [
            planted(stream_directory.join("ctl.new")),
            planted(stream_directory.join("p4242-0.new")),
            planted(topic_directory.join(".0000000000000007.tmp.4242.3")),
            planted(bell_path(&directory, 70)),
            planted(directory.join("graph.d/70")),
        ];
        let shared_pid =
            planted(topic_directory.join(format!(".0000000000000007.tmp.{own_pid}.1")));
        let other_pid = planted(topic_directory.join(".0000000000000007.tmp.777.1"));
        // A segment another node reserves before it takes the registry lock.
        let reserving = planted(stream_directory.join("p777-0.new"));
        let reserving_own = planted(stream_directory.join(format!("p{own_pid}-0.new")));
        let record = planted(topic_directory.join("0000000000000007"));
        let foreign_mark = planted(directory.join("graph.d/README"));
        let bell = Doorbell::bind(&directory, 71).expect("a live bell");
        let mark = planted(directory.join("graph.d/71"));
        let kept = [bell_path(&directory, 71), mark, reserving, reserving_own.clone(), record];

        // Node 90 is the dead run of "camera": its pid 4242 is nobody's.
        let node_90 = NodeRecord {
            id: 90,
            name: "camera".into(),
            pid: 4242,
            executable: String::new(),
            liveness: Liveness::Dead,
        };
        reclaim_node(&registry, &node_90).expect("reclaim");
        for path in &gone {
            assert!(!path.exists(), "{} is left", path.display());
        }
        for path in kept.iter().chain([&shared_pid, &other_pid, &foreign_mark]) {
            assert!(path.exists(), "{} is gone", path.display());
        }

        // Node 91 has the pid of a live node: the temporaries of that pid stay.
        let node_91 = NodeRecord {
            id: 91,
            name: "camera".into(),
            pid: i32::try_from(own_pid).expect("pid"),
            executable: String::new(),
            liveness: Liveness::Dead,
        };
        reclaim_node(&registry, &node_91).expect("reclaim");
        assert!(shared_pid.exists(), "the temporary of a pid a live node has stays");
        assert!(reserving_own.exists(), "the segment a live node of that pid reserves stays");
        drop((bell, live));
        drop(registry);
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A stream that goes with its last port leaves its schema record when that cannot be
    /// removed, with a line; the reclaim still succeeds.
    #[test]
    fn a_schema_record_that_cannot_be_removed_stays_with_a_line() {
        install();
        let directory = domain_directory("record");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        dead_node(&directory, 90, "camera");
        let solo = stream();
        open(&registry, &solo).add_publisher(&registry, 90, 11, false).expect("publisher");
        let record = crate::schema::record_path_in(&directory, &solo.topic, solo.schema_hash);
        let topic_directory = record.parent().expect("parent");
        std::fs::write(topic_directory, b"a file in place of the topic's directory")
            .expect("write");
        reclaim_dead_nodes(&registry, "camera").expect("reclaim");
        assert!(logged(log::Level::Warn, "the record of the stream 'odom@0000000000000007' stays"));
        assert!(!node_path(&directory, 90).exists());
        drop(registry);
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// The record of a stream that is gone is removed with its probe; one that cannot be is
    /// left with a line.
    #[test]
    fn a_probe_that_cannot_remove_an_orphan_record_says_so() {
        install();
        let directory = domain_directory("orphan");
        let orphan = stream();
        let record = crate::schema::record_path_in(&directory, &orphan.topic, orphan.schema_hash);
        let topic_directory = record.parent().expect("parent");
        std::fs::write(topic_directory, b"a file in place of the topic's directory")
            .expect("write");
        assert_eq!(live_publishers_in(&directory, "/odom", 7), Ok(None));
        assert!(logged(log::Level::Warn, "the record of a gone stream of topic '/odom' stays"));
        std::fs::remove_dir_all(directory).expect("remove");
    }
}
