//! A publisher's pool is sparse: a pool larger than the free `/dev/shm`
//! is created with a warning, it costs only the slots it uses, and a slot that finds no room
//! fails its loan (`ResourceLimit`) instead of raising SIGBUS.
#![cfg(test)]

mod support;
use support::sealed_send;
use support::test_log::{install, logged};

use std::os::unix::fs::MetadataExt as _;
use std::path::PathBuf;

use hypha_core::port::{PUBLISHER_LOANED_SAMPLES, PayloadCapacity, PortError, TopicSpec};
use hypha_shm::{Transport, qos};
use hypha_testkit::unique_name;
use hypha_wire::frame::MAX_PAYLOAD_LEN;

#[test]
fn a_pool_larger_than_the_free_shared_memory_costs_only_the_slots_it_uses() {
    install();

    let free = shm_free_bytes();
    // The first port of a publisher with no subscriber yet holds one default queue, held to
    // 64 MiB of samples: a payload whose pool is a tenth larger than the free space.
    let mut samples = qos::pool_samples_for([qos::DEFAULT_QUEUE], PUBLISHER_LOANED_SAMPLES);
    let mut payload = 0_u64;
    for _ in 0..8 {
        payload = free.saturating_mul(11) / 10 / u64::try_from(samples).expect("samples fit u64");
        let size = usize::try_from(payload).unwrap_or(usize::MAX);
        samples = qos::pool_size([qos::DEFAULT_QUEUE], PUBLISHER_LOANED_SAMPLES, size).samples;
    }
    let Some(payload) = usize::try_from(payload).ok().filter(|size| *size <= MAX_PAYLOAD_LEN)
    else {
        // A frame cannot say a payload this large: a full pool fits this file system.
        return;
    };
    let pool = qos::pool_size([qos::DEFAULT_QUEUE], PUBLISHER_LOANED_SAMPLES, payload);
    assert!(pool.bytes > free, "{pool:?} exceeds {free} free bytes");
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
    assert!(logged(log::Level::Warn, &format!("topic '{big}': a full publisher pool needs")));
    assert!(logged(log::Level::Warn, "bytes free"));
}

#[test]
fn a_slot_larger_than_the_free_shared_memory_fails_its_loan() {
    let free = shm_free_bytes();
    let payload = free.saturating_add(64 << 20);
    let Some(payload) = usize::try_from(payload).ok().filter(|size| *size < MAX_PAYLOAD_LEN) else {
        // A frame cannot say a payload this large: a slot of any frame fits this /dev/shm.
        return;
    };
    install();
    let transport = Transport::with_name(&unique_name("shm_cap_slot")).expect("transport");
    let topic = format!("/{}", unique_name("shm_cap_slot"));
    let publisher = transport
        .publish(
            &TopicSpec::new(&topic)
                .with_type("hypha_test/Data")
                .with_payload_capacity(PayloadCapacity::Bounded(payload)),
        )
        .expect("the pool is created");
    assert!(
        matches!(publisher.loan_unwritten(payload), Err(PortError::ResourceLimit)),
        "a slot /dev/shm has no room for is refused"
    );
    let line = format!("topic '{topic}': cannot reserve slot 0 of");
    assert!(logged(log::Level::Error, &line), "no line holds '{line}'");
}

/// The one segment file of this process's domain whose size exceeds `free`: the big pool.
fn segment_larger_than(free: u64) -> PathBuf {
    let root = hypha_shm::domain::directory().expect("domain directory");
    std::fs::read_dir(root.join("streams"))
        .expect("streams")
        .flatten()
        .flat_map(|stream| std::fs::read_dir(stream.path()).into_iter().flatten().flatten())
        .map(|entry| entry.path())
        .find(|path| std::fs::metadata(path).is_ok_and(|meta| meta.len() > free))
        .expect("the big pool's segment")
}

/// Free bytes of the file system that holds the domain.
fn shm_free_bytes() -> u64 {
    let root = hypha_shm::domain::directory().expect("domain directory");
    hypha_sys::filesystem_space(root).expect("the free space of the domain's file system").free
}
