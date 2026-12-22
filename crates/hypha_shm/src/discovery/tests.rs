use std::path::{Path, PathBuf};

use hypha_core::port::PortError;
use hypha_core::port::stream::Stream;

use super::{
    BACKEND_RECLAIM_FAILED, list_nodes_in, list_service_ports_in, live_publishers_in,
    reclaim_dead_nodes, reclaim_node, remove_node_file,
};
use crate::control::{Control, stream_directory};
use crate::layout::PortState;
use crate::registry::{Access, Liveness, NodeFile, NodeRecord, Registry, node_path};
use crate::test_log::{install, logged};

fn domain_directory(label: &str) -> PathBuf {
    let directory =
        std::env::temp_dir().join(format!("hypha_shm_discovery_{label}_{}", std::process::id()));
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
    Control::open_or_create(registry, stream, true, "t").expect("control")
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
    assert_eq!((listed[0].name.as_str(), listed[0].pid, listed[0].is_alive), ("camera", pid, true));
    assert_eq!(
        (listed[1].name.as_str(), listed[1].executable.as_str(), listed[1].pid, listed[1].is_alive),
        ("ghost", "exe", 4242, false)
    );
    drop(node);
    std::fs::remove_dir_all(directory).expect("remove");
}

/// The counts leave out the caller's own node and the freed ports; the names are sorted.
#[test]
fn the_service_counts_exclude_the_own_node_and_freed_publishers() {
    let directory = domain_directory("services");
    let registry = Registry::lock(&directory, Access::Write).expect("lock");
    let own = NodeFile::register(&registry, "own").expect("node");
    let other = NodeFile::register(&registry, "zeta").expect("node");
    let third = NodeFile::register(&registry, "alpha").expect("node");
    let stream = stream();
    let control = open(&registry, &stream);
    control.add_publisher(&registry, own.id(), 10).expect("publisher");
    control.add_publisher(&registry, other.id(), 11).expect("publisher");
    let freed = control.add_publisher(&registry, third.id(), 12).expect("publisher");
    control.set_publisher_state(&registry, freed, PortState::Free);
    for node in [own.id(), other.id(), third.id(), third.id()] {
        control.add_subscriber(&registry, node, 20, 1, "/odom").expect("subscriber");
    }
    // Every active publisher admitted subscriber slots 1 and 2; only one admitted slots 0
    // (this node's own subscriber) and 3.
    control.set_admitted(0, 0b1111);
    control.set_admitted(1, 0b0110);
    control.set_admitted(2, 0);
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
    assert_eq!(service.waiting_subscribers, 1, "slot 3 waits; a freed entry admits none");
    let all = list_service_ports_in(&directory, None).expect("list");
    assert_eq!((all[0].publishers, all[0].subscribers), (2, 4));
    assert_eq!(all[0].waiting_subscribers, 2, "this node's own waiting subscriber counts too");
    std::fs::remove_dir_all(directory).expect("remove");
}

#[test]
fn a_node_the_registry_lost_is_named_empty() {
    let directory = domain_directory("lost");
    let registry = Registry::lock(&directory, Access::Write).expect("lock");
    open(&registry, &stream()).add_publisher(&registry, 55, 1).expect("publisher");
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
    let gone = control.add_publisher(&registry, alive.id(), 10).expect("publisher");
    control.add_publisher(&registry, alive.id(), 11).expect("publisher");
    control.set_publisher_state(&registry, gone, PortState::Free);
    control.add_publisher(&registry, 90, 12).expect("publisher");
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
    control.add_publisher(&registry, alive.id(), 10).expect("publisher");
    control.place_publisher(&registry, 90, 11).expect("publisher");
    control.place_subscriber(&registry, 91, 21, 1, "/odom").expect("subscriber");
    let solo = Stream { topic: "/solo".to_owned(), schema_hash: 1 };
    open(&registry, &solo).place_publisher(&registry, 90, 12).expect("publisher");
    let shared_dir = stream_directory(&directory, &shared.service_name());
    let solo_dir = stream_directory(&directory, &solo.service_name());
    for (path, port) in [(&shared_dir, 11), (&solo_dir, 12)] {
        std::fs::write(crate::chunk::slot_chunk_path(path, port, 1), b"x").expect("segment");
    }
    let record = crate::schema::record_path_in(&directory, &solo.topic, solo.schema_hash);
    std::fs::create_dir_all(record.parent().expect("parent")).expect("create");
    std::fs::write(&record, b"").expect("record");

    // A segment no entry names: its publisher was killed between the naming of the file
    // and the writing of its entry, or between the freeing of the entry and the removal.
    let unlisted = crate::chunk::slot_chunk_path(&shared_dir, 77, 1);
    std::fs::write(&unlisted, b"x").expect("segment");
    let listed = crate::chunk::slot_chunk_path(&shared_dir, 10, 1);
    std::fs::write(&listed, b"x").expect("segment");

    reclaim_dead_nodes(&registry, "camera").expect("reclaim");

    assert!(!unlisted.exists(), "a segment no entry names is removed");
    assert!(listed.exists(), "the segment of a live port stays");
    assert!(logged(log::Level::Info, "node 'camera' reclaimed the dead node 'camera' of pid 4242"));
    assert!(!node_path(&directory, 90).exists() && !node_path(&directory, 91).exists());
    assert!(node_path(&directory, 92).exists(), "another dead node stays");
    assert!(node_path(&directory, alive.id()).exists());
    let control = Control::open(&shared_dir).expect("open").expect("stream stays");
    assert_eq!(control.publishers().map(|entry| entry.port).collect::<Vec<_>>(), [10]);
    assert_eq!(control.subscribers().count(), 0);
    assert!(!crate::chunk::slot_chunk_path(&shared_dir, 11, 1).exists());
    assert!(!solo_dir.exists(), "a stream with no port is removed");
    assert!(!record.exists(), "and its record");
    std::fs::remove_dir_all(directory).expect("remove");
}

/// Adding an entry frees the entries of any dead node first, whatever its name, with the
/// segment of a dead publisher; a live node's entries stay (#678).
#[test]
fn an_added_entry_frees_the_ports_of_any_dead_node() {
    let directory = domain_directory("sweep");
    let registry = Registry::lock(&directory, Access::Write).expect("lock");
    let alive = NodeFile::register(&registry, "camera").expect("node");
    dead_node(&directory, 90, "other");
    let shared = stream();
    let control = open(&registry, &shared);
    control.place_publisher(&registry, alive.id(), 10).expect("publisher");
    control.place_publisher(&registry, 90, 11).expect("publisher");
    control.place_subscriber(&registry, 90, 21, 1, "/odom").expect("subscriber");
    let shared_dir = stream_directory(&directory, &shared.service_name());
    std::fs::write(crate::chunk::slot_chunk_path(&shared_dir, 11, 1), b"x").expect("segment");
    // A file the dead publisher was making when it was killed, named by its port.
    let temporary = shared_dir.join("t11-3.new");
    std::fs::write(&temporary, b"x").expect("a temporary");
    let alive_port = shared_dir.join("t10-3.new");
    std::fs::write(&alive_port, b"x").expect("a live port's temporary");

    control.add_subscriber(&registry, alive.id(), 22, 1, "/odom").expect("subscriber");
    assert!(!temporary.exists(), "the dead publisher's temporary goes with its port");
    assert!(alive_port.exists(), "a live port's temporary stays");

    assert_eq!(control.publishers().map(|entry| entry.port).collect::<Vec<_>>(), [10]);
    assert_eq!(control.subscribers().map(|entry| entry.port).collect::<Vec<_>>(), [22]);
    assert!(!crate::chunk::slot_chunk_path(&shared_dir, 11, 1).exists());
    assert!(node_path(&directory, 90).exists(), "the node stays listed as dead");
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
    assert!(logged(log::Level::Error, "cannot reclaim the dead node '_hyphacli_echo' of pid 4242"));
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
    assert_eq!(services.iter().map(|service| service.name.as_str()).collect::<Vec<_>>(), ["/odom"]);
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
    assert_eq!(services.iter().map(|service| service.name.as_str()).collect::<Vec<_>>(), ["/scan"]);
    let line = format!("the stream {} is left out of the listing", damaged.directory().display());
    assert!(logged(log::Level::Warn, &line), "no line holds '{line}'");
    std::fs::remove_dir_all(directory).expect("remove");
}

/// A damaged segment that names another stream is removed with its dead node's ports, and
/// the schema record of the stream it names, which is live, stays (#743).
#[test]
fn a_reclaim_of_a_stream_that_names_another_leaves_the_other_record() {
    use std::os::unix::fs::FileExt;

    install();
    let directory = domain_directory("misnamed");
    let registry = Registry::lock(&directory, Access::Write).expect("lock");
    let alive = NodeFile::register(&registry, "lidar").expect("node");
    dead_node(&directory, 90, "camera");
    let damaged = open(&registry, &stream());
    damaged.add_publisher(&registry, 90, 11).expect("publisher");
    let other = Stream { topic: "/scan".to_owned(), schema_hash: 7 };
    open(&registry, &other).add_publisher(&registry, alive.id(), 12).expect("publisher");
    let record = crate::schema::record_path_in(&directory, &other.topic, other.schema_hash);
    std::fs::create_dir_all(record.parent().expect("parent")).expect("create");
    std::fs::write(&record, b"").expect("record");
    let ctl = damaged.directory().join("ctl");
    let bytes = std::fs::read(&ctl).expect("read");
    let at = bytes.windows(4).position(|window| window == b"odom").expect("the name");
    let file = std::fs::OpenOptions::new().write(true).open(&ctl).expect("open");
    file.write_all_at(b"scan", u64::try_from(at).expect("offset")).expect("damage the name");
    let damaged_dir = damaged.directory().to_path_buf();
    drop(damaged);

    reclaim_dead_nodes(&registry, "camera").expect("reclaim");

    assert!(!damaged_dir.exists(), "the stream of the dead node is removed");
    assert!(record.exists(), "the record of the stream it named stays");
    let line = format!("the stream {} named another stream", damaged_dir.display());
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
    control.place_publisher(&registry, 90, 11).expect("publisher");
    control.add_publisher(&registry, 91, 12).expect("publisher");
    reclaim_dead_nodes(&registry, "camera").expect("reclaim");
    assert!(!node_path(&directory, 90).exists());
    assert_eq!(control.publishers().map(|entry| entry.port).collect::<Vec<_>>(), [12]);
    let empty = directory.join("streams/empty");
    assert!(!empty.exists(), "a stream whose creator died before its control segment");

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
    control.place_publisher(&registry, 90, 11).expect("publisher");
    let shared_dir = stream_directory(&directory, &shared.service_name());
    let segment = crate::chunk::slot_chunk_path(&shared_dir, 11, 1);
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

/// A domain whose node directory cannot be listed fails the reclaim, and the unplaced node
/// files it could not look for are named in a warning.
#[test]
fn a_node_directory_that_cannot_be_listed_fails_the_reclaim_and_is_named() {
    install();
    let directory = domain_directory("unlisted");
    let registry = Registry::lock(&directory, Access::Write).expect("lock");
    std::fs::remove_dir_all(directory.join("nodes")).expect("remove nodes");
    std::fs::write(directory.join("nodes"), b"a file").expect("a file in place of nodes");
    assert!(reclaim_dead_nodes(&registry, "camera").is_err());
    assert!(logged(log::Level::Warn, "cannot remove unplaced node files"));
    drop(registry);
    std::fs::remove_dir_all(directory).expect("remove");
}

/// Reclaiming a dead node also removes what its crash leaves beside the tables: the
/// temporaries of a stream, the temporary of a schema record it was writing, unplaced
/// `.node.new` files, and bell slots owned by dead nodes. Live bells and other nodes'
/// temporaries stay.
#[test]
fn a_reclaimed_node_leaves_no_temporary_bell_or_mark() {
    use crate::wake::{Doorbell, Waker, Woken, open_bell_table};
    let directory = domain_directory("leftovers");
    let registry = Registry::lock(&directory, Access::Write).expect("lock");
    let table = open_bell_table(&directory).expect("bell table");
    let live = NodeFile::register(&registry, "live").expect("node");
    std::fs::write(node_path(&directory, 90), "camera\n4242\nexe\n").expect("write");
    let stream_directory = stream_directory(&directory, "odom@0000000000000007");
    let schemas_dir = directory.join("schemas");
    for path in [&stream_directory, &schemas_dir] {
        std::fs::create_dir_all(path).expect("create");
    }
    let planted = |path: PathBuf| {
        std::fs::write(&path, b"x").expect("write");
        path
    };
    let gone = [
        planted(stream_directory.join("ctl.new")),
        planted(schemas_dir.join(".deadbeef_0000000000000007.tmp.90.3")),
        planted(directory.join("nodes/95.node.new")),
    ];
    let other_node = planted(schemas_dir.join(".deadbeef_0000000000000007.tmp.9.1"));
    let record = planted(schemas_dir.join("deadbeef_0000000000000007"));
    let live_bell = Doorbell::bind(&registry, &table, live.id()).expect("a live bell");
    let live_handle = live_bell.handle();
    let dead_bell = Doorbell::bind(&registry, &table, 90).expect("a dead node's bell");
    let dead_handle = dead_bell.handle();
    let kept = [record, other_node];

    // Node 90 is the dead run of "camera".
    let node_90 = NodeRecord {
        id: 90,
        name: "camera".into(),
        pid: 4242,
        executable: String::new(),
        liveness: Liveness::Dead,
    };
    reclaim_node(&registry, &node_90).expect("reclaim");
    let waker = Waker::new(std::sync::Arc::clone(&table));
    assert_eq!(waker.wake(dead_handle), Woken::Gone, "dead node's bell slot is reclaimed");
    assert_eq!(waker.wake(live_handle), Woken::Sent, "live node's bell slot stays");
    for path in &gone {
        assert!(!path.exists(), "{} is left", path.display());
    }
    for path in &kept {
        assert!(path.exists(), "{} is gone", path.display());
    }

    drop((dead_bell, live_bell, live));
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
    open(&registry, &solo).add_publisher(&registry, 90, 11).expect("publisher");
    let record = crate::schema::record_path_in(&directory, &solo.topic, solo.schema_hash);
    std::fs::create_dir_all(&record).expect("a directory in place of the record");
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
    std::fs::create_dir_all(&record).expect("a directory in place of the record");
    assert_eq!(live_publishers_in(&directory, "/odom", 7), Ok(None));
    assert!(logged(log::Level::Warn, "the record of a gone stream of topic '/odom' stays"));
    std::fs::remove_dir_all(directory).expect("remove");
}

/// A stray regular file inside `streams/` is skipped during reclaim rather than failing
/// startup with ENOTDIR (#774).
#[test]
fn a_stray_file_in_streams_does_not_block_reclaim() {
    let directory = domain_directory("stray_streams");
    dead_node(&directory, 90, "camera");
    std::fs::write(directory.join("streams/stray_file"), b"junk").expect("stray file");
    let registry = Registry::lock(&directory, Access::Write).expect("lock");
    reclaim_dead_nodes(&registry, "camera").expect("reclaim skips non-directory entries");
    assert!(!node_path(&directory, 90).exists());
    drop(registry);
    std::fs::remove_dir_all(directory).expect("remove");
}

/// A node whose file is gone (removed by hand, or by a cleaner of `/tmp`) may be alive: an
/// added entry reclaims the entries of a dead node, never of a gone one.
#[test]
fn an_added_entry_leaves_the_ports_of_a_node_whose_file_is_gone() {
    let directory = domain_directory("gone");
    let registry = Registry::lock(&directory, Access::Write).expect("lock");
    let alive = NodeFile::register(&registry, "camera").expect("node");
    let control = open(&registry, &stream());
    control.place_subscriber(&registry, 91, 21, 1, "/odom").expect("a gone node's entry");
    control.add_subscriber(&registry, alive.id(), 22, 1, "/odom").expect("subscriber");
    let ports: Vec<u64> = control.subscribers().map(|entry| entry.port).collect();
    assert_eq!(ports, [21, 22], "the gone node's entry stays");
    drop(registry);
    std::fs::remove_dir_all(directory).expect("remove");
}

/// A node killed while it made the domain's bell table, before the file had its size, starts
/// again: the reclaim of its dead run takes the empty file for a table without a bell.
#[test]
fn a_dead_run_is_reclaimed_beside_a_bell_table_that_was_never_sized() {
    let directory = domain_directory("unsized_bells");
    let registry = Registry::lock(&directory, Access::Write).expect("lock");
    dead_node(&directory, 90, "camera");
    crate::fault_tests::write_private(&directory.join("bells"), &[]);
    assert_eq!(reclaim_dead_nodes(&registry, "camera"), Ok(()));
    assert!(!node_path(&directory, 90).exists(), "the dead run is gone");
    drop(registry);
    std::fs::remove_dir_all(directory).expect("remove");
}
