//! The probe of the streams of a topic: the listing names its streams, and one open per
//! stream reads its live publishers. Nothing is kept open, so a version that left leaves no
//! descriptor and no stream.
#![cfg(test)]
#![expect(clippy::print_stdout, reason = "the probe reports its progress to stdout")]

mod support;
use support::stream_directory;

use std::time::Instant;

use hypha_core::port::{PortError, TopicSpec};
use hypha_shm::Transport;
use hypha_testkit::unique_name;

const V1_MD5: &str = "d9d213e8c146065ec958333c617eb1a6";

fn md5_of(k: u32) -> String {
    format!("{k:08x}{}", "0".repeat(24))
}

fn v1(topic: &str) -> TopicSpec {
    TopicSpec::new(topic)
        .with_type("rv/Kind")
        .with_md5(V1_MD5)
        .with_definition("uint32 value")
        .keeping(4)
}

/// Version `k`, an endpoint without a definition.
fn vk(topic: &str, k: u32) -> TopicSpec {
    TopicSpec::new(topic).with_type("rv/Kind").with_md5(&md5_of(k)).keeping(4)
}

/// What a refresh of `topic` finds: the schema hashes with a live publisher, other than
/// version 1's.
fn others(transport: &Transport, topic: &str) -> Vec<u64> {
    let own = hypha_wire::schema_hash_from_md5(V1_MD5).expect("hash");
    transport
        .list_service_ports()
        .expect("the listing")
        .into_iter()
        .filter(|stream| stream.name == topic && stream.schema_hash != own)
        .filter(|stream| {
            let live = transport.live_publishers(topic, stream.schema_hash).expect("probe");
            live.is_some_and(|live| live > 0)
        })
        .map(|stream| stream.schema_hash)
        .collect()
}

/// True while the stream of `md5` on `topic` has files.
fn has_files(topic: &str, md5: &str) -> bool {
    stream_directory(topic, hypha_wire::schema_hash_from_md5(md5).expect("hash")).exists()
}

fn open_fds() -> usize {
    std::fs::read_dir("/dev/fd").map_or(0, Iterator::count)
}

#[test]
fn a_subscribed_only_version_is_not_reported_as_published() {
    let transport = Transport::with_name(&unique_name("probe_subonly")).expect("transport");
    let topic = format!("/{}", unique_name("probe_subonly"));
    let _reader = transport.subscribe(&v1(&topic)).expect("v1 reader");
    let _v2_reader = transport.subscribe(&vk(&topic, 2)).expect("v2 reader");
    assert_eq!(others(&transport, &topic), Vec::<u64>::new());
}

#[test]
fn a_version_without_a_definition_is_listed_by_its_hash() {
    let transport = Transport::with_name(&unique_name("probe_bare")).expect("transport");
    let topic = format!("/{}", unique_name("probe_bare"));
    let _reader = transport.subscribe(&v1(&topic)).expect("v1 reader");
    let _v2 = transport.publish(&vk(&topic, 2)).expect("v2 without a definition");
    let hash = hypha_wire::schema_hash_from_md5(&md5_of(2)).expect("hash");
    assert_eq!(others(&transport, &topic), [hash]);
}

#[test]
fn a_version_that_left_leaves_nothing_on_disk() {
    let transport = Transport::with_name(&unique_name("probe_leak")).expect("transport");
    let other = Transport::with_name(&unique_name("probe_leak_pub")).expect("transport");
    let topic = format!("/{}", unique_name("probe_leak"));
    let reader = transport.subscribe(&v1(&topic)).expect("v1 reader");
    let v2 = other.publish(&vk(&topic, 2)).expect("v2 publisher");
    assert_eq!(others(&transport, &topic).len(), 1);
    drop(v2);
    assert_eq!(others(&transport, &topic), Vec::<u64>::new());
    assert!(!has_files(&topic, &md5_of(2)) && has_files(&topic, V1_MD5), "version 1 is left");
    drop(reader);
    assert!(!has_files(&topic, V1_MD5), "the files of a topic nobody uses go");
}

#[test]
fn versions_that_come_and_go_leave_no_descriptor_and_no_file() {
    let transport = Transport::with_name(&unique_name("probe_churn")).expect("transport");
    let other = Transport::with_name(&unique_name("probe_churn_pub")).expect("transport");
    let topic = format!("/{}", unique_name("probe_churn"));
    let _reader = transport.subscribe(&v1(&topic)).expect("v1 reader");
    let _ = others(&transport, &topic);
    let fds_before = open_fds();
    for k in 1..=100 {
        let publisher = other.publish(&vk(&topic, 100 + k)).expect("vk");
        assert_eq!(others(&transport, &topic).len(), 1);
        drop(publisher);
        assert_eq!(others(&transport, &topic), Vec::<u64>::new());
        assert!(!has_files(&topic, &md5_of(100 + k)), "version {k} left files");
    }
    let fds_after = open_fds();
    // A few for the publishing session's first ports, none for each of the 100 versions.
    assert!(fds_after < fds_before.saturating_add(10), "{fds_before} -> {fds_after}");
}

#[test]
fn a_version_that_left_is_published_again() {
    let transport = Transport::with_name(&unique_name("probe_policy")).expect("transport");
    let other = Transport::with_name(&unique_name("probe_policy_pub")).expect("transport");
    let topic = format!("/{}", unique_name("probe_policy"));
    let _reader = transport.subscribe(&v1(&topic)).expect("v1 reader");
    let first = other.publish(&vk(&topic, 3)).expect("v3");
    assert_eq!(others(&transport, &topic).len(), 1);
    drop(first);
    let again = other.publish(&vk(&topic, 3));
    assert!(again.is_ok(), "{:?}", again.err());
}

#[test]
#[ignore = "the peer of a_killed_publisher_of_another_version_is_not_reported"]
fn probe_peer_publishes_and_hangs() {
    let Ok(topic) = std::env::var("PROBE_TOPIC") else { return };
    let transport = Transport::with_name(&unique_name("probe_peer")).expect("transport");
    let _publisher = transport.publish(&vk(&topic, 7)).expect("vk");
    println!("ready");
    std::thread::sleep(std::time::Duration::from_secs(60));
}

#[test]
fn a_killed_publisher_of_another_version_is_not_reported() {
    use std::io::{BufRead, BufReader};
    let transport = Transport::with_name(&unique_name("probe_crash")).expect("transport");
    let topic = format!("/{}", unique_name("probe_crash"));
    let _reader = transport.subscribe(&v1(&topic)).expect("v1 reader");
    let mut child = std::process::Command::new(std::env::current_exe().expect("binary"))
        .args(["--ignored", "--exact", "probe_peer_publishes_and_hangs", "--nocapture"])
        .env("PROBE_TOPIC", &topic)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("peer");
    let mut lines = BufReader::new(child.stdout.take().expect("stdout")).lines();
    assert!(lines.any(|line| line.is_ok_and(|line| line.contains("ready"))));
    assert_eq!(others(&transport, &topic).len(), 1);
    child.kill().expect("kill");
    child.wait().expect("wait");
    // The listing still counts the port the killed process left, as the clock driver
    // reads it; the probe, which the driver asks next, says it is no publisher.
    let listed: Vec<(u64, usize)> = transport
        .list_service_ports()
        .expect("listing")
        .into_iter()
        .filter(|service| service.name == topic)
        .map(|service| (service.schema_hash, service.publishers))
        .collect();
    assert!(others(&transport, &topic).is_empty(), "a dead node's port is no publisher");
    for (schema_hash, ports) in listed {
        let live = transport.live_publishers(&topic, schema_hash).expect("probe");
        assert!(ports == 0 || live == Some(0), "{ports} ports, {live:?} live");
    }
}

/// What one refresh of a watched topic costs with `n` other streams, each with a live
/// publisher: one listing, and per stream one open and the node states of that one service.
#[test]
fn the_cost_of_a_refresh_with_n_other_streams() {
    for n in [0_u32, 1, 4, 32] {
        let transport = Transport::with_name(&unique_name("probe_cost")).expect("transport");
        let other = Transport::with_name(&unique_name("probe_cost_pub")).expect("transport");
        let topic = format!("/{}", unique_name("probe_cost"));
        let _reader = transport.subscribe(&v1(&topic)).expect("v1 reader");
        let _publishers: Vec<_> =
            (0..n).map(|k| other.publish(&vk(&topic, 1000 + k)).expect("vk")).collect();
        let rounds = 20_u32;
        let start = Instant::now();
        for _ in 0..rounds {
            assert_eq!(others(&transport, &topic).len(), n as usize);
        }
        println!("refresh with {n} other streams: {:?}", start.elapsed() / rounds);
    }
}

/// Version `k`, a reader of one sample.
fn tight(topic: &str, k: u32) -> TopicSpec {
    vk(topic, k).keeping(1)
}

/// A stream whose subscribers fill its slots: one publisher and the 64 readers a topic
/// admits, a typed reader and plain ones, from nodes of their own.
struct FullStream {
    topic: String,
    _nodes: Vec<Transport>,
    _endpoints: Vec<Box<dyn std::any::Any>>,
}

fn full_stream(label: &str) -> FullStream {
    let topic = format!("/{}", unique_name(label));
    let mut nodes = Vec::new();
    let mut endpoints: Vec<Box<dyn std::any::Any>> = Vec::new();
    let publisher_node = Transport::with_name(&unique_name("probe_full_pub")).expect("node");
    endpoints.push(Box::new(publisher_node.publish(&tight(&topic, 2)).expect("v2")));
    nodes.push(publisher_node);
    let reader_node = Transport::with_name(&unique_name("probe_full_sub")).expect("node");
    endpoints.push(Box::new(reader_node.subscribe(&tight(&topic, 2)).expect("reader")));
    nodes.push(reader_node);
    let node = Transport::with_name(&unique_name("probe_full_obs")).expect("node");
    for _ in 1..hypha_shm::qos::MAX_SUBSCRIBERS {
        let plain = TopicSpec::new(&topic).with_type("rv/Kind").with_md5(&md5_of(2)).keeping(1);
        endpoints.push(Box::new(node.subscribe(&plain).expect("a plain reader")));
    }
    nodes.push(node);
    FullStream { topic, _nodes: nodes, _endpoints: endpoints }
}

/// A probe's open takes a node slot of the stream, and the service keeps slots beyond its
/// endpoints for it: on a stream whose endpoints fill theirs the probe succeeds.
#[test]
fn a_probe_of_a_stream_whose_endpoint_slots_are_taken_succeeds() {
    let full = full_stream("probe_full");
    let watcher = Transport::with_name(&unique_name("probe_full_watch")).expect("node");
    let hash = hypha_wire::schema_hash_from_md5(&md5_of(2)).expect("hash");
    assert_eq!(watcher.live_publishers(&full.topic, hash).expect("probe"), Some(1));
}

/// The slots kept for probes admit no subscriber: the 65th reader is refused, typed or not.
#[test]
fn the_slots_kept_for_probes_admit_no_extra_subscriber() {
    let full = full_stream("probe_extra");
    let reader = Transport::with_name(&unique_name("probe_extra_sub")).expect("node");
    let refused = reader.subscribe(&tight(&full.topic, 2)).err();
    assert_eq!(refused, Some(PortError::ResourceLimit), "a 65th reader");
    let plain = TopicSpec::new(&full.topic).with_type("rv/Kind").with_md5(&md5_of(2)).keeping(1);
    let refused = reader.subscribe(&plain).err();
    assert_eq!(refused, Some(PortError::ResourceLimit), "a 65th plain reader");
}

/// An endpoint is never refused because a probe holds a node slot: the tight loop of the review, which refused 54 of 2,571
/// creations while the stream had no spare slot.
#[test]
fn a_probe_never_costs_an_endpoint_its_node_slot() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let topic = format!("/{}", unique_name("probe_slot"));
    let publisher_node = Transport::with_name(&unique_name("probe_slot_pub")).expect("node");
    let _publisher = publisher_node.publish(&tight(&topic, 2)).expect("v2 publisher");
    // Subscriber slots: 63 readers and the reader below fill all 64.
    let node = Transport::with_name(&unique_name("probe_slot_obs")).expect("node");
    let _holders: Vec<_> = (1..hypha_shm::qos::MAX_SUBSCRIBERS)
        .map(|_| {
            let plain = TopicSpec::new(&topic).with_type("rv/Kind").with_md5(&md5_of(2)).keeping(1);
            node.subscribe(&plain).expect("a reader")
        })
        .collect();
    let hash = hypha_wire::schema_hash_from_md5(&md5_of(2)).expect("hash");
    let stop = Arc::new(AtomicBool::new(false));
    let probing = {
        let stop = Arc::clone(&stop);
        let topic = topic.clone();
        std::thread::spawn(move || {
            let probes: Vec<_> = (0..2)
                .map(|_| Transport::with_name(&unique_name("probe_slot_probe")).expect("node"))
                .collect();
            while !stop.load(Ordering::Relaxed) {
                for probe in &probes {
                    probe.live_publishers(&topic, hash).expect("a probe is never refused");
                }
            }
        })
    };
    let reader_node = Transport::with_name(&unique_name("probe_slot_sub")).expect("node");
    let mut created = 0_u32;
    let deadline =
        Instant::now().checked_add(std::time::Duration::from_secs(30)).expect("deadline");
    while created < 3000 && Instant::now() < deadline {
        let reader = reader_node
            .subscribe(&tight(&topic, 2))
            .unwrap_or_else(|error| panic!("creation {created} refused: {error:?}"));
        drop(reader);
        created = created.saturating_add(1);
    }
    stop.store(true, Ordering::Relaxed);
    probing.join().expect("prober");
    // How many creations a loaded machine manages is not the test's: none was refused.
    assert!(created >= 200, "only {created} creations in 30 s");
}

#[test]
#[ignore = "the peer of a_killed_publishers_files_go_once_its_stream_is_reclaimed"]
fn probe_peer_publishes_under_a_name() {
    let (Ok(topic), Ok(name)) = (std::env::var("PROBE_TOPIC"), std::env::var("PROBE_NAME")) else {
        return;
    };
    let transport = Transport::with_name(&name).expect("transport");
    let _publisher = std::env::var("PROBE_PUBLISH")
        .is_ok()
        .then(|| transport.publish(&vk(&topic, 7)).expect("v7"));
    println!("ready");
    std::thread::sleep(std::time::Duration::from_secs(60));
}

/// A peer process named `name`, publishing version 7 on `topic` when `publish`.
fn named_peer(topic: &str, name: &str, publish: bool) -> std::process::Child {
    use std::io::{BufRead, BufReader};
    let mut command = std::process::Command::new(std::env::current_exe().expect("binary"));
    command
        .args(["--ignored", "--exact", "probe_peer_publishes_under_a_name", "--nocapture"])
        .env("PROBE_TOPIC", topic)
        .env("PROBE_NAME", name)
        .stdout(std::process::Stdio::piped());
    if publish {
        command.env("PROBE_PUBLISH", "1");
    }
    let mut child = command.spawn().expect("peer");
    let mut lines = BufReader::new(child.stdout.take().expect("stdout")).lines();
    assert!(lines.any(|line| line.is_ok_and(|line| line.contains("ready"))));
    child
}

/// A publisher killed with SIGKILL leaves its stream, whose files go once the node start of
/// its name reclaims its ports.
#[test]
fn a_killed_publishers_files_go_once_its_stream_is_reclaimed() {
    let topic = format!("/{}", unique_name("probe_reclaim"));
    let name = unique_name("probe_reclaim_peer");
    let hash = hypha_wire::schema_hash_from_md5(&md5_of(7)).expect("hash");
    let mut child = named_peer(&topic, &name, true);
    child.kill().expect("kill");
    child.wait().expect("wait");
    assert!(has_files(&topic, &md5_of(7)), "the killed endpoint could not remove its stream");
    // The node starts again under its name, without the publisher: it reclaims the dead run.
    let mut again = named_peer(&topic, &name, false);
    let watcher = Transport::with_name(&unique_name("probe_reclaim_watch")).expect("node");
    let live = watcher.live_publishers(&topic, hash).expect("probe");
    let left = has_files(&topic, &md5_of(7));
    again.kill().expect("kill");
    again.wait().expect("wait");
    assert_eq!((live, left), (None, false), "the reclaimed stream is gone with its files");
}
