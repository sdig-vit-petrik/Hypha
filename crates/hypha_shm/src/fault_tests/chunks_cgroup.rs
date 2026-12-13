//! The chunked port in a real memory control group (`docs/architecture/shm-transport.md`
//! §6.5 Failure): a reservation is checked against the limit's headroom, which counts the
//! working set and not the reclaimable page cache, under the domain's reservation lock. Each
//! test makes a child group under this process's own and runs this binary again in it; it
//! needs the right to make one (root), and is ignored (qualification).

use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use super::chunks::Seen;
use super::kill::{read_line, say};
use super::{clocked, send, spec};

const SECOND: u64 = 1_000_000_000;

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

/// A child group of `limit` bytes under this process's own memory group, named by `label`.
fn child_group(label: &str, limit: u64) -> std::path::PathBuf {
    let (parent, limit_file) = own_memory_group().expect("a memory control group");
    let group = parent.join(format!("hypha_t_{label}_{}", std::process::id()));
    std::fs::create_dir(&group).expect("a child group (root)");
    std::fs::write(group.join(limit_file), format!("{limit}")).expect("its limit");
    group
}

/// This binary's ignored test `child` of this module, run in `group` and domain `domain`, its
/// standard input and output piped.
fn spawn_in(group: &std::path::Path, child: &str, domain: &str) -> Child {
    Command::new("sh")
        .arg("-c")
        .arg(format!(
            "echo $$ > \"$0/cgroup.procs\" && exec \"$1\" fault_tests::chunks_cgroup::{child} \
             --exact --ignored --nocapture"
        ))
        .arg(group)
        .arg(std::env::current_exe().expect("the test binary"))
        .env("HYPHA_DOMAIN", domain)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("sh runs")
}

/// §6.5 Failure on a real memory limit: a publisher in a control group of 64 MiB, whose tmpfs
/// pages count against it, refuses a join whose unit would pass the limit, as `NoSpace`
/// naming it, instead of reserving it and being killed by the kernel; its admitted
/// subscriber keeps every frame.
#[test]
#[ignore = "needs a memory control group it may make (qualification)"]
fn cgroup_a_unit_past_the_memory_limit_is_refused_not_killed() {
    let group = child_group("cgroup", 64 << 20);
    let status = spawn_in(&group, "cgroup_child", "t_chunks_cgroup").wait().expect("a status");
    std::fs::remove_dir(&group).expect("the child group goes");
    assert!(status.success(), "the child in a 64 MiB group: {status}");
}

/// §6.5 Failure: the page cache of a group that writes to disk is reclaimable and is not
/// counted against a reservation. In a group of 256 MiB that holds about that much page
/// cache, a publisher starts and admits a subscriber.
#[test]
#[ignore = "needs a memory control group it may make (qualification)"]
fn cgroup_the_page_cache_does_not_count_against_a_reservation() {
    let group = child_group("cache", 256 << 20);
    let status = spawn_in(&group, "cache_child", "t_chunks_cache").wait().expect("a status");
    std::fs::remove_dir(&group).expect("the child group goes");
    assert!(status.success(), "the child in a 256 MiB group full of cache: {status}");
}

/// The child of [`cgroup_the_page_cache_does_not_count_against_a_reservation`].
#[test]
#[ignore = "the child of a cgroup test: it runs in a group of 256 MiB"]
fn cache_child() {
    if hypha_sys::memory_limit().is_none_or(|limit| limit.limit > 256 << 20) {
        return;
    }
    let path = std::env::temp_dir().join(format!("hypha_t_cache_{}", std::process::id()));
    {
        let mut file = std::fs::File::create(&path).expect("a file on disk");
        let block = vec![0x5A_u8; 1 << 20];
        for _ in 0..300 {
            file.write_all(&block).expect("a block");
        }
        file.sync_all().expect("written");
    }
    let clock = Arc::new(AtomicU64::new(SECOND));
    let transport = clocked("cache_node", &clock);
    let topic = "/cache";
    let bounded =
        spec(topic, 8).with_payload_capacity(hypha_core::port::PayloadCapacity::Bounded(1 << 20));
    let publisher = transport.publish(&bounded).expect("a publisher starts beside the cache");
    let subscriber = transport.subscribe(&spec(topic, 8)).expect("a subscriber");
    send(&publisher, 1, 1).expect("a send admits it");
    std::fs::remove_file(&path).expect("the file goes");
    assert_eq!(subscriber.waiting_publishers(), 0, "admitted");
    assert_eq!(super::drain(&subscriber), [1]);
}

/// §6.5 Failure: reservations of several processes of one group are serialized by the
/// domain's reservation lock, so they never pass the limit together. Three processes in a
/// group of 160 MiB each admit a queue of 65 MiB at once, each held between its room check
/// and its reservation until all came that far: with the lock one reserves and the others are
/// refused (busy, or for room), and every process lives. Without it all three pass the check
/// and the group's OOM killer ends one.
#[test]
#[ignore = "needs a memory control group it may make (qualification)"]
fn cgroup_concurrent_reservations_never_pass_the_limit_together() {
    let group = child_group("race", 160 << 20);
    let mut children: Vec<Child> =
        (0..3).map(|_| spawn_in(&group, "race_child", "t_chunks_race")).collect();
    let mut outputs: Vec<BufReader<std::process::ChildStdout>> = children
        .iter_mut()
        .map(|child| BufReader::new(child.stdout.take().expect("its output")))
        .collect();
    let next = |output: &mut BufReader<std::process::ChildStdout>| {
        let mut line = String::new();
        loop {
            line.clear();
            if output.read_line(&mut line).expect("a line") == 0 {
                return None;
            }
            for word in ["ready", "checked", "admitted "] {
                if let Some((_, rest)) = line.trim().split_once(word) {
                    return Some((word, rest.to_owned()));
                }
            }
        }
    };
    for output in &mut outputs {
        assert_eq!(next(output).map(|said| said.0), Some("ready"));
    }
    for child in &mut children {
        writeln!(child.stdin.as_mut().expect("its input"), "go").expect("go");
    }
    // Each says it passed its check (and waits), or that its loan ended.
    let first: Vec<Option<(&str, String)>> = outputs.iter_mut().map(&next).collect();
    for (child, said) in children.iter_mut().zip(&first) {
        if said.as_ref().is_some_and(|said| said.0 == "checked") {
            writeln!(child.stdin.as_mut().expect("its input"), "reserve").expect("reserve");
        }
    }
    let mut admitted = 0;
    for (output, said) in outputs.iter_mut().zip(first) {
        let said =
            if said.as_ref().is_some_and(|said| said.0 == "checked") { next(output) } else { said };
        if let Some(("admitted ", count)) = said.as_ref().map(|(word, count)| (*word, count)) {
            admitted += count.parse::<usize>().expect("a count");
        }
    }
    for child in &mut children {
        let _ = writeln!(child.stdin.as_mut().expect("its input"), "end");
    }
    let statuses: Vec<_> =
        children.iter_mut().map(|child| child.wait().expect("a status")).collect();
    std::fs::remove_dir(&group).expect("the child group goes");
    assert!(statuses.iter().all(std::process::ExitStatus::success), "{statuses:?}");
    assert_eq!(admitted, 1, "one queue of 65 MiB fits under 160 MiB less its margin");
}

/// The child of [`cgroup_concurrent_reservations_never_pass_the_limit_together`]: a publisher
/// and a subscriber of a 65 MiB queue. Told `go`, its loan admits it, holding the chunk's
/// reservation after its room check until told `reserve`; it says how many it admitted and
/// keeps them until told `end`.
#[test]
#[ignore = "the child of a cgroup test: it runs in a group of 160 MiB"]
fn race_child() {
    if hypha_sys::memory_limit().is_none_or(|limit| limit.limit > 160 << 20) {
        return;
    }
    let clock = Arc::new(AtomicU64::new(SECOND));
    let transport = clocked(&format!("race_{}", std::process::id()), &clock);
    let topic = format!("/race_{}", std::process::id());
    let bounded =
        spec(&topic, 2).with_payload_capacity(hypha_core::port::PayloadCapacity::Bounded(1 << 20));
    let publisher = transport.publish(&bounded).expect("a publisher");
    let subscriber = transport.subscribe(&spec(&topic, 63)).expect("a subscriber");
    crate::chunk::AFTER_CHECK.with_borrow_mut(|hook| {
        *hook = Some((
            32 << 20,
            Box::new(|| {
                say("checked");
                assert_eq!(read_line().as_deref().map(str::trim), Some("reserve"));
            }),
        ));
    });
    say("ready");
    assert_eq!(read_line().as_deref().map(str::trim), Some("go"));
    send(&publisher, 1, 1).expect("a send admits it if it fits");
    say(&format!("admitted {}", usize::from(subscriber.waiting_publishers() == 0)));
    assert_eq!(read_line().as_deref().map(str::trim), Some("end"));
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
