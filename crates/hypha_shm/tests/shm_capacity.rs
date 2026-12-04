//! A publisher's pool is sparse, as iceoryx2's are: a pool larger than the free `/dev/shm`
//! is created with a warning, it costs only the slots it uses, and a slot that finds no room
//! fails its loan (`ResourceLimit`) instead of raising SIGBUS.
#![cfg(target_os = "linux")]
#![expect(clippy::expect_used, reason = "a failing test stops with its message")]

mod support;
use support::sealed_send;

use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use hypha_core::port::{PUBLISHER_LOANED_SAMPLES, PayloadCapacity, PortError, TopicSpec};
use hypha_shm::{Transport, qos};
use hypha_testkit::unique_name;
use hypha_wire::frame::MAX_PAYLOAD_LEN;

#[test]
fn a_pool_larger_than_the_free_shared_memory_costs_only_the_slots_it_uses() {
    let dir = std::env::temp_dir().join(unique_name("hypha_shm_capacity"));
    std::fs::create_dir_all(&dir).expect("log dir");
    let table: toml::Table =
        "console = false\n[sink.main]\npath = \"shm.log\"\n".parse().expect("log table");
    hypha_log::commit(hypha_log::prepare(&table, &dir.join("node.toml")).expect("prepare"))
        .expect("commit");

    let free = shm_free_bytes();
    // The pool of the topic's policy (undeclared: `default`), sized to twice the free space.
    let policy = qos::default_policy();
    let subscribers = qos::subscriber_capacity("/shm_cap", &policy);
    let samples = qos::pool_samples(&policy, subscribers, PUBLISHER_LOANED_SAMPLES);
    let payload = usize::try_from(free * 2 / u64::try_from(samples).expect("samples fit u64"))
        .expect("payload fits usize");
    let transport = Transport::with_name(&unique_name("shm_cap")).expect("transport");
    let big = format!("/{}", unique_name("shm_cap_big"));
    let publisher = transport
        .publish(
            &TopicSpec::new(&big)
                .with_type("hypha_test/Data")
                .with_payload_capacity(PayloadCapacity::Bounded(payload)),
        )
        .expect("an oversized pool is created");
    for _ in 0..8 {
        let loan = publisher.loan_unwritten(1).expect("loan");
        loan.send_frame(sealed_send::metadata(), 0).expect("send");
    }

    let segment = segment_larger_than(free);
    let resident = std::fs::metadata(&segment).expect("segment").blocks() * 512;
    // With no subscriber each send frees its slot again: slot 0 is the only one used.
    let one_slot = u64::try_from(payload).expect("payload fits u64");
    assert!(
        resident < one_slot * 2,
        "{} holds {resident} bytes for one used slot of {one_slot}",
        segment.display()
    );
    let text = std::fs::read_to_string(dir.join("shm.log")).expect("log file");
    assert!(
        text.contains(&format!("topic '{big}': a full publisher pool needs"))
            && text.contains("bytes free"),
        "log file holds: {text}"
    );
    std::fs::remove_dir_all(&dir).expect("remove log dir");
}

#[test]
fn a_slot_larger_than_the_free_shared_memory_fails_its_loan() {
    let free = shm_free_bytes();
    let payload = free.saturating_add(64 << 20);
    let Some(payload) = usize::try_from(payload).ok().filter(|size| *size < MAX_PAYLOAD_LEN) else {
        // A frame cannot say a payload this large: a slot of any frame fits this /dev/shm.
        return;
    };
    let transport = Transport::with_name(&unique_name("shm_cap_slot")).expect("transport");
    let publisher = transport
        .publish(
            &TopicSpec::new(&format!("/{}", unique_name("shm_cap_slot")))
                .with_type("hypha_test/Data")
                .with_payload_capacity(PayloadCapacity::Bounded(payload)),
        )
        .expect("the pool is created");
    assert!(
        matches!(publisher.loan_unwritten(payload), Err(PortError::ResourceLimit)),
        "a slot /dev/shm has no room for is refused"
    );
}

/// The one segment file of this process's domain whose size exceeds `free`: the big pool.
fn segment_larger_than(free: u64) -> PathBuf {
    let domain = hypha_shm::domain::domain().expect("domain");
    let root = if domain.is_empty() {
        PathBuf::from("/dev/shm/hypha")
    } else {
        Path::new("/dev/shm").join(format!("hypha-{domain}"))
    };
    std::fs::read_dir(root.join("streams"))
        .expect("streams")
        .flatten()
        .flat_map(|stream| std::fs::read_dir(stream.path()).into_iter().flatten().flatten())
        .map(|entry| entry.path())
        .find(|path| std::fs::metadata(path).is_ok_and(|meta| meta.len() > free))
        .expect("the big pool's segment")
}

/// Free bytes of `/dev/shm`, read the way `df` does.
fn shm_free_bytes() -> u64 {
    let output = std::process::Command::new("df")
        .args(["--output=avail", "-B1", "/dev/shm"])
        .output()
        .expect("df");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .nth(1)
        .and_then(|line| line.trim().parse().ok())
        .expect("df prints the free bytes")
}
