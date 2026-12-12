//! The chunked port across processes (`docs/architecture/shm-transport.md` §6.6): a subscriber in a
//! child process keeps every frame while the publisher grows and shrinks around it, keeps a
//! held sample readable, drops a released chunk's mapping, and is reclaimed by the tick once
//! killed. The child is this test binary again, running [`chunk_child`]; it reads commands
//! from its stdin and answers on its stdout. A real full tmpfs is in the ignored `tmpfs`
//! tests.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use hypha_testkit::unique_name;

use super::chunks::Seen;
use super::kill::{Peer, read_line, say};
use super::{clocked, send, spec, whole_frame};
use crate::{Sample, Transport};

const SECOND: u64 = 1_000_000_000;

/// The child: a subscriber of the topic its first line names, then one command a line.
///
/// - `drain <sequence>`: receive until frame `<sequence>` arrived, each a whole frame later
///   than the one before; say `drained <received> <loss>`, the subscriber's own count of
///   missing sequences.
/// - `hold`: take one sample and keep it; say `held <sequence>`.
/// - `drop`: let the held samples go.
/// - `maps <port>`: receive once, then say the serials of the chunks of `<port>` it maps.
/// - `verify`: say whether each held sample is still a whole frame.
#[test]
#[ignore = "the child of the chunk tests: it reads its commands from stdin"]
fn chunk_child() {
    let Some(script) = read_line() else { return };
    let words: Vec<&str> = script.split_whitespace().collect();
    let &[node, topic, depth] = words.as_slice() else {
        assert!(words.is_empty(), "the child knows no script '{script}'");
        return;
    };
    let transport = Transport::with_name(node).expect("a transport");
    let subscriber =
        transport.subscribe(&spec(topic, depth.parse().expect("a depth"))).expect("a subscriber");
    say("subscribed");
    let mut seen = Seen::default();
    let mut held: Vec<Sample> = Vec::new();
    while let Some(line) = read_line() {
        let command: Vec<&str> = line.split_whitespace().collect();
        match command.as_slice() {
            ["drain", last] => {
                let last: u64 = last.parse().expect("a sequence");
                // A frame that never comes fails the test with the counts, not a hang.
                let mut empty = 0_u64;
                while seen.last < last && empty < 50_000_000 {
                    if let Some(sample) = subscriber.try_receive().expect("a receive") {
                        let header = sample.header();
                        hypha_wire::frame::verify(sample.topic_code(), &header, sample.payload())
                            .expect("a whole frame");
                        seen.take(header.metadata.sequence);
                    } else {
                        empty += 1;
                        std::thread::yield_now();
                    }
                }
                say(&format!("drained {} {}", seen.received, seen.loss));
            }
            ["hold"] => {
                let sample = subscriber.try_receive().expect("a receive").expect("a sample");
                let sequence = whole_frame(&sample).1;
                seen.take(sequence);
                held.push(sample);
                say(&format!("held {sequence}"));
            }
            ["drop"] => {
                held.clear();
                say("dropped");
            }
            ["maps", port] => {
                drop(subscriber.try_receive().expect("a receive"));
                let serials = subscriber.mapped_chunks(port.parse().expect("a port"));
                let text: Vec<String> = serials.iter().map(u64::to_string).collect();
                say(&format!("maps {}", text.join(",")));
            }
            ["verify"] => {
                let whole = held.iter().all(|sample| {
                    hypha_wire::frame::verify(
                        sample.topic_code(),
                        &sample.header(),
                        sample.payload(),
                    )
                    .is_ok()
                });
                say(&format!("verified {whole}"));
            }
            _ => return,
        }
    }
}

/// The child reader of `topic`, admitted by the publisher before this returns.
fn child_reader(topic: &str, depth: usize, publisher: &crate::Publisher) -> Peer {
    let mut child = Peer::start_test(
        "fault_tests::chunks_process::chunk_child",
        &format!("{} {topic} {depth}", unique_name("chunk_child")),
    );
    child.wait_for("subscribed");
    publisher.housekeep();
    assert!(publisher.waiting_slots().is_empty(), "the child is admitted");
    child
}

/// T1: a child subscriber keeps up while 63 subscribers of this process join and leave in
/// bursts, each burst a growth of the publisher's port: it receives every frame, in order,
/// and its own count of missing sequences stays 0. A port that moved its readers, pushed
/// before a chunk was placed, or dropped a reader's mapping would show here.
#[test]
fn t1_a_child_reader_misses_nothing_while_63_readers_join_and_leave_in_bursts() {
    let name = unique_name("chunks_t1");
    let transport = Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 8)).expect("a publisher");
    let mut child = child_reader(&topic, 256, &publisher);
    let mut joined: Vec<crate::Subscriber> = Vec::new();
    let mut sequence = 0_u64;
    for round in 0..16 {
        let burst = if round % 4 == 3 { 0 } else { 21 };
        if burst == 0 {
            joined.clear();
        }
        while joined.len() < 63 && joined.len() < (round % 4 + 1) * burst {
            joined.push(transport.subscribe(&spec(&topic, 8)).expect("a subscriber"));
        }
        for _ in 0..200 {
            sequence += 1;
            send(&publisher, 1, sequence).expect("a send");
        }
        for subscriber in &joined {
            drop(super::drain(subscriber));
        }
        child.tell(&format!("drain {sequence}"));
        let answer = child.said("drained");
        assert_eq!(answer, format!("{sequence} 0"), "round {round}: received and missed");
    }
    assert!(publisher.chunks().len() > 60, "the port grew by chunks");
    child.kill();
}

/// T2: a chunk is released only once no subscriber holds a slot of it and it was unowned
/// for 10 s of steady time; then its file goes, and the child drops its mapping at its next
/// receive. A sample the child holds stays a whole frame after the publisher is gone.
#[test]
fn t2_a_chunk_goes_after_its_last_hold_and_10_s_and_the_child_drops_its_mapping() {
    let clock = Arc::new(AtomicU64::new(SECOND));
    let name = unique_name("chunks_t2");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let leaver = transport.subscribe(&spec(&topic, 4)).expect("a subscriber in slot 0");
    let mut child = child_reader(&topic, 4, &publisher);
    let port = publisher.port_id();
    // The base chunk's three slots hold 1 to 3; 4 takes the lowest free slot of the next
    // chunk by index, the leaver's.
    for sequence in 1..=4 {
        send(&publisher, 1, sequence).expect("a send");
    }
    let leaver_chunk = publisher.chunks()[1];
    assert_eq!(leaver_chunk.owners, 0b1, "the second chunk is the leaver's");
    for _ in 1..=3 {
        child.tell("hold");
        child.said("held");
        child.tell("drop");
        child.said("dropped");
    }
    child.tell("hold");
    assert_eq!(child.said("held"), "4", "the child holds frame 4, in the leaver's chunk");
    drop(super::drain(&leaver));
    drop(leaver);
    let directory = publisher.shared().control.directory().to_path_buf();
    let file = crate::chunk::slot_chunk_path(&directory, port, leaver_chunk.serial);

    publisher.housekeep();
    clock.fetch_add(10 * SECOND, Ordering::AcqRel);
    publisher.housekeep();
    assert!(file.exists(), "a slot the child holds keeps the chunk");
    child.tell("drop");
    child.said("dropped");
    clock.fetch_add(1, Ordering::AcqRel);
    publisher.housekeep();
    assert!(!file.exists(), "released once free and unowned 10 s");
    child.tell(&format!("maps {port}"));
    let maps = child.said("maps");
    assert!(!maps.split(',').any(|serial| serial == leaver_chunk.serial.to_string()), "{maps}");

    send(&publisher, 1, 5).expect("a send");
    child.tell("hold");
    assert_eq!(child.said("held"), "5");
    drop(publisher);
    child.tell("verify");
    assert_eq!(child.said("verified"), "true", "a held sample outlives its publisher");
    child.kill();
}

/// T5: four threads send on one publisher while two threads join and leave; a child reads.
/// Each round's frames reach the child strictly increasing and with no gap: delivery and
/// sequencing share the port's lock, and a join never resets an admitted ring.
#[test]
fn t5_four_sender_threads_with_joins_and_leaves_keep_a_child_reader_gap_free() {
    let name = unique_name("chunks_t5");
    let transport = Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let publisher =
        transport.publish(&spec(&topic, 8).with_loaned_samples(4)).expect("a publisher");
    let mut child = child_reader(&topic, 256, &publisher);
    let sequence = AtomicU64::new(0);
    for round in 1..=10_u64 {
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..60 {
                        let loan = publisher.loan(8).expect("a loan");
                        let metadata = hypha_wire::frame::FrameMetadata {
                            schema_hash: super::SCHEMA_HASH,
                            publisher_id: 1,
                            sequence: 0,
                            transport_sent_nanos: super::steady_nanos().expect("a stamp"),
                            framework_sent_nanos: 0,
                        };
                        loan.send_frame_sequenced(metadata, 0, || {
                            sequence.fetch_add(1, Ordering::AcqRel).saturating_add(1)
                        })
                        .expect("a send");
                    }
                });
            }
            for _ in 0..2 {
                scope.spawn(|| {
                    for _ in 0..6 {
                        let joined = transport.subscribe(&spec(&topic, 2)).expect("a join");
                        transport.replay_latched();
                        drop(joined);
                    }
                });
            }
        });
        let last = round * 240;
        child.tell(&format!("drain {last}"));
        assert_eq!(child.said("drained"), format!("{last} 0"), "round {round}");
    }
    child.kill();
}

/// `SHM-K7`: a child reader killed with SIGKILL is reclaimed by the publisher's tick, with
/// no other join to probe the table: at the first probe 5 s of steady time after the last,
/// its entry is freed, its region goes and its chunk is unowned; 10 s later the chunk goes.
#[test]
fn k7_a_killed_reader_s_unit_is_reclaimed_by_the_tick_with_no_other_join() {
    let clock = Arc::new(AtomicU64::new(SECOND));
    let name = unique_name("chunks_k7");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let child = child_reader(&topic, 4, &publisher);
    send(&publisher, 1, 1).expect("a send");
    let unit = publisher.chunks()[1];
    assert_eq!((unit.owners, publisher.admitted()), (0b1, 0b1), "the child's unit");
    child.kill();
    clock.fetch_add(4 * SECOND, Ordering::AcqRel);
    publisher.housekeep();
    assert_eq!(publisher.admitted(), 0b1, "no probe within 5 s of the last");
    clock.fetch_add(SECOND, Ordering::AcqRel);
    publisher.housekeep();
    assert_eq!(publisher.admitted(), 0, "the probe found it dead");
    assert!(publisher.regions().is_empty(), "its region went");
    assert_eq!(publisher.chunks()[1].owners, 0, "its chunk is unowned");
    clock.fetch_add(10 * SECOND, Ordering::AcqRel);
    publisher.housekeep();
    assert_eq!(publisher.chunks().len(), 1, "and goes 10 s later");
}

/// Run the ignored test `child` of this module in a mount namespace of its own, on a tmpfs of
/// 4 MiB at `/dev/shm`. Needs `unshare` and the right to make a user and mount namespace
/// (`kernel.unprivileged_userns_clone`, or root).
fn on_tmpfs(child: &str) {
    let binary = std::env::current_exe().expect("the test binary");
    let status = std::process::Command::new("unshare")
        .args(["--user", "--map-root-user", "--mount", "sh", "-c"])
        .arg(format!(
            "mount -t tmpfs -o size=4m tmpfs /dev/shm && exec \"$0\" \
             fault_tests::chunks_process::{child} --exact --ignored --nocapture"
        ))
        .arg(binary)
        .env("HYPHA_DOMAIN", "t_chunks_tmpfs")
        .status()
        .expect("unshare runs: install util-linux, and allow unprivileged user namespaces (sysctl kernel.unprivileged_userns_clone=1)");
    assert!(status.success(), "{child} on a 4 MiB tmpfs: {status}");
}

/// True inside the namespace of [`on_tmpfs`]: run alone, a child finds no small tmpfs.
fn small_tmpfs() -> bool {
    let space = hypha_sys::filesystem_space(std::path::Path::new("/dev/shm")).expect("statvfs");
    space.total <= 8 << 20
}

/// T3 on a real full `/dev/shm`: a tmpfs of 4 MiB with a file that fills it. Every send to
/// the admitted subscriber succeeds and it misses no sequence; the new subscriber waits with
/// one waiting publisher and one warning a minute; once the file goes and the next try is
/// due, it is admitted.
#[test]
#[ignore = "needs a tmpfs mount (qualification)"]
fn t3_tmpfs_a_full_dev_shm_stops_a_join_never_a_send() {
    on_tmpfs("t3_tmpfs_child");
}

/// §6.5 Release on a real tmpfs of 4 MiB: the unit chunk of a subscriber that left, cached
/// for its 10 s, does not keep a join out. The join's chunk does not fit beside it; the
/// refusal releases it under pressure and the join is admitted at once.
#[test]
#[ignore = "needs a tmpfs mount (qualification)"]
fn tmpfs_a_cached_free_unit_yields_to_a_join() {
    on_tmpfs("tmpfs_cached_child");
}

/// The child of [`tmpfs_a_cached_free_unit_yields_to_a_join`].
#[test]
#[ignore = "the child of a tmpfs test: it runs on a tmpfs of 4 MiB"]
fn tmpfs_cached_child() {
    if !small_tmpfs() {
        return;
    }
    let clock = Arc::new(AtomicU64::new(SECOND));
    let transport = clocked("tmpfs_cached", &clock);
    let topic = "/tmpfs_cached";
    // Slots of 9056 bytes: a queue of 256 takes 2.3 MB, so two such queues do not fit.
    let bounded =
        spec(topic, 256).with_payload_capacity(hypha_core::port::PayloadCapacity::Bounded(9000));
    let publisher = transport.publish(&bounded).expect("a publisher");
    let leaver = transport.subscribe(&spec(topic, 256)).expect("a subscriber");
    send(&publisher, 1, 1).expect("a send admits it");
    drop(leaver);
    publisher.housekeep();
    let cached = publisher.chunks()[1];
    assert_eq!(cached.owners, 0, "its chunk is cached, unowned");
    let joiner = transport.subscribe(&spec(topic, 255)).expect("a subscriber of another depth");
    send(&publisher, 1, 2).expect("a send whose loan admits it");
    assert_eq!(joiner.waiting_publishers(), 0, "admitted at once, no steady time passed");
    assert!(publisher.chunks().iter().all(|chunk| chunk.serial != cached.serial), "released");
    assert_eq!(whole_frame(&joiner.try_receive().expect("a receive").expect("a frame")).1, 2);
}

/// The child of [`t3_tmpfs_a_full_dev_shm_stops_a_join_never_a_send`], inside its mount
/// namespace. Run alone it finds no small tmpfs and does nothing.
#[test]
#[ignore = "the child of the tmpfs test: it runs on a tmpfs of 4 MiB"]
fn t3_tmpfs_child() {
    crate::test_log::install();
    if !small_tmpfs() {
        return;
    }
    let clock = Arc::new(AtomicU64::new(SECOND));
    let transport = clocked("tmpfs_node", &clock);
    let topic = "/tmpfs";
    let admitted = transport.subscribe(&spec(topic, 8)).expect("a subscriber");
    let publisher = transport.publish(&spec(topic, 8)).expect("a publisher");
    send(&publisher, 1, 1).expect("the send that admits it");
    let mut seen = Seen::default();
    seen.drain(&admitted);
    let filler = std::path::Path::new("/dev/shm/filler");
    let mut created = 0_u64;
    {
        use std::io::Write as _;
        let mut file = std::fs::File::create(filler).expect("a filler");
        let block = vec![0xA5_u8; 64 << 10];
        while file.write_all(&block).is_ok() {
            created += 1;
        }
    }
    assert!(created > 0, "the filler took the rest");
    let late = transport.subscribe(&spec(topic, 8)).expect("a subscriber on a full /dev/shm");
    let made = crate::chunk::CREATED.load(Ordering::Relaxed);
    for sequence in 2..=2001 {
        send(&publisher, 1, sequence).expect("every send succeeds");
        seen.drain(&admitted);
        if sequence % 10 == 0 {
            clock.fetch_add(SECOND, Ordering::AcqRel);
        }
    }
    assert_eq!((seen.received, seen.loss), (2001, 0), "the admitted subscriber missed nothing");
    assert_eq!(late.waiting_publishers(), 1, "the new subscriber waits");
    // 200 s of steady time: tries at 0, 1, 3, 7, 15, 31, 63, 95, 127, 159, 191 s, each
    // stopped at its region, whose reservation /dev/shm refused.
    let tries = crate::chunk::CREATED.load(Ordering::Relaxed) - made;
    assert_eq!(tries, 11, "the tries go by steady time, not by the loans");
    let warning = "topic '/tmpfs': the publisher cannot admit subscriber slot 1";
    assert_eq!(crate::test_log::logged_count(log::Level::Warn, warning), 4, "one a minute");
    std::fs::remove_file(filler).expect("the filler goes");
    clock.fetch_add(32 * SECOND, Ordering::AcqRel);
    send(&publisher, 1, 2002).expect("a send whose loan admits it");
    assert_eq!(late.waiting_publishers(), 0, "admitted at the next due try");
    assert_eq!(whole_frame(&late.try_receive().expect("a receive").expect("a frame")).1, 2002);
}

/// The memory control group of this process that a test may make a child group in: the
/// directory of its version 1 `memory` group, or of its version 2 group.
fn own_memory_group() -> Option<(std::path::PathBuf, &'static str)> {
    let groups = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let root = std::path::Path::new("/sys/fs/cgroup");
    let path = |wanted: &dyn Fn(&str) -> bool| {
        groups.lines().find_map(|line| {
            let mut fields = line.splitn(3, ':');
            let (_, controllers, path) = (fields.next()?, fields.next()?, fields.next()?);
            wanted(controllers).then(|| path.trim_start_matches('/').to_owned())
        })
    };
    match path(&|controllers| controllers.split(',').any(|c| c == "memory")) {
        Some(path) if root.join("memory").is_dir() => {
            Some((root.join("memory").join(path), "memory.limit_in_bytes"))
        }
        _ => Some((root.join(path(&str::is_empty)?), "memory.max")),
    }
}

/// §6.5 Failure on a real memory limit: a publisher in a control group of 64 MiB, whose tmpfs
/// pages count against it, refuses a join whose unit would pass the limit, as `NoSpace`
/// naming it, instead of reserving it and being killed by the kernel; its admitted
/// subscriber keeps every frame. Needs the right to make a memory control group (root).
#[test]
#[ignore = "needs a memory control group it may make (qualification)"]
fn cgroup_a_unit_past_the_memory_limit_is_refused_not_killed() {
    let (parent, limit_file) = own_memory_group().expect("a memory control group");
    let group = parent.join(format!("hypha_t_cgroup_{}", std::process::id()));
    std::fs::create_dir(&group).expect("a child group (root)");
    std::fs::write(group.join(limit_file), format!("{}", 64_u64 << 20)).expect("its limit");
    let status = std::process::Command::new("sh")
        .args([
            "-c",
            "echo $$ > \"$0/cgroup.procs\" && exec \"$1\" \
            fault_tests::chunks_process::cgroup_child --exact --ignored --nocapture",
        ])
        .arg(&group)
        .arg(std::env::current_exe().expect("the test binary"))
        .env("HYPHA_DOMAIN", "t_chunks_cgroup")
        .status()
        .expect("sh runs");
    std::fs::remove_dir(&group).expect("the child group goes");
    assert!(status.success(), "the child in a 64 MiB group: {status}");
}

/// The child of [`cgroup_a_unit_past_the_memory_limit_is_refused_not_killed`], in its
/// control group. Run alone it finds no limit of 64 MiB and does nothing.
#[test]
#[ignore = "the child of the cgroup test: it runs in a group of 64 MiB"]
fn cgroup_child() {
    crate::test_log::install();
    if hypha_sys::memory_limit().is_none_or(|limit| limit.limit > 64 << 20) {
        return;
    }
    let clock = Arc::new(AtomicU64::new(SECOND));
    let transport = clocked("cgroup_node", &clock);
    let topic = "/cgroup";
    let bounded =
        spec(topic, 2).with_payload_capacity(hypha_core::port::PayloadCapacity::Bounded(1 << 20));
    let publisher = transport.publish(&bounded).expect("a publisher");
    let admitted = transport.subscribe(&spec(topic, 2)).expect("a subscriber");
    send(&publisher, 1, 1).expect("the send that admits it");
    let mut seen = Seen::default();
    seen.drain(&admitted);
    // A queue of 256 slots of 1 MiB is held to 63: a unit of 65 MiB.
    let late = transport.subscribe(&spec(topic, 256)).expect("a subscriber past the limit");
    for sequence in 2..=100 {
        send(&publisher, 1, sequence).expect("every send succeeds");
        seen.drain(&admitted);
    }
    assert_eq!((seen.received, seen.loss), (100, 0), "the admitted subscriber missed nothing");
    assert_eq!(late.waiting_publishers(), 1, "the late one waits, refused");
    let shared = publisher.shared();
    assert_eq!(shared.control.status(shared.entry), Some(crate::layout::GrowthStatus::NoSpace));
    assert!(crate::test_log::logged(
        log::Level::Warn,
        "can never fit the memory limit of 67108864"
    ));
}

/// The child publisher of the `SHM-K7` test of a dead publisher: it publishes the topic its
/// first line names, sends frames 1 to 4 when told `send`, and says `sent`.
#[test]
#[ignore = "the child of the chunk tests: it reads its commands from stdin"]
fn publisher_child() {
    let Some(script) = read_line() else { return };
    let words: Vec<&str> = script.split_whitespace().collect();
    let &[node, topic] = words.as_slice() else { return };
    let transport = Transport::with_name(node).expect("a transport");
    let publisher = transport.publish(&spec(topic, 4)).expect("a publisher");
    say(&format!("published {}", publisher.port_id()));
    while let Some(line) = read_line() {
        if line.trim() != "send" {
            return;
        }
        for sequence in 1..=4 {
            send(&publisher, 1, sequence).expect("a send");
        }
        say("sent");
    }
}

/// `SHM-K7` on the subscriber side: a publisher killed with SIGKILL is reclaimed by its
/// subscriber's housekeeping, from the tick or from a receive, at the first probe 5 s of
/// steady time after the last, with no join: its entry, its files and its temporaries go,
/// and the subscriber lets go of its mappings once it read the port out.
#[test]
fn k7_a_killed_publisher_s_port_is_reclaimed_by_its_subscriber() {
    type Tend = fn(&Transport, &crate::Subscriber);
    let rows: [(&str, Tend); 2] = [
        ("the tick", |transport, _| transport.replay_latched()),
        ("a receive", |_, subscriber| {
            assert!(subscriber.try_receive().expect("a receive").is_none());
        }),
    ];
    for (label, tend) in rows {
        let clock = Arc::new(AtomicU64::new(SECOND));
        let name = unique_name("chunks_k7_pub");
        let transport = clocked(&name, &clock);
        let topic = format!("/{name}");
        let subscriber = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
        let mut child = Peer::start_test(
            "fault_tests::chunks_process::publisher_child",
            &format!("{} {topic}", unique_name("pub_child")),
        );
        let port: u64 = child.said("published").parse().expect("a port");
        child.tell("send");
        child.said("sent");
        child.kill();
        let directory =
            subscriber.with_entry(|table, _| table.directory().to_path_buf()).expect("a stream");
        super::write_private(&directory.join(format!("t{port}-9.new")), b"x");
        assert_eq!(super::drain(&subscriber), [1, 2, 3, 4], "{label}: read out");
        assert!(subscriber.maps_port(port), "{label}: mapped until the probe");
        clock.fetch_add(5 * SECOND, Ordering::AcqRel);
        tend(&transport, &subscriber);
        tend(&transport, &subscriber);
        assert!(!subscriber.maps_port(port), "{label}: its mappings went");
        let left: Vec<_> = std::fs::read_dir(&directory)
            .expect("the stream")
            .flatten()
            .filter(|file| {
                crate::chunk::port_of_name(&file.file_name().to_string_lossy()) == Some(port)
            })
            .collect();
        assert!(left.is_empty(), "{label}: its files went: {left:?}");
    }
}
