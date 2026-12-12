//! A bounded topic reserves in `/dev/shm` what `qos::port_bytes` states for its subscribers,
//! and no more: each chunk is reserved whole when it is made, the base chunk at the
//! publisher's creation and a subscriber's queue at its admission. What a full `/dev/shm`
//! does is the `t3` tests of the crate (`fault_tests::chunks`, and the ignored `t3_tmpfs`
//! on a real tmpfs): a publisher whose base chunk finds no room is refused (`ResourceLimit`),
//! a subscriber whose queue finds none waits, and no write raises SIGBUS.
#![cfg(test)]

mod support;
use support::sealed_send;

use std::os::unix::fs::MetadataExt as _;

use hypha_core::port::stream::Stream;
use hypha_core::port::{PayloadCapacity, TopicSpec};
use hypha_shm::{Transport, qos, stream_service_name};
use hypha_testkit::unique_name;

/// The bytes the files of the stream of `spec` reserve, but its control segment.
fn reserved(spec: &TopicSpec) -> u64 {
    let stream = Stream::of(spec).expect("a stream");
    let name = stream_service_name(&stream.topic, stream.schema_hash);
    let key = hypha_msgdef::md5::md5_hex(name.as_bytes());
    let root = hypha_shm::domain::directory().expect("domain directory");
    std::fs::read_dir(root.join("streams").join(key))
        .expect("the stream's directory")
        .flatten()
        .filter(|entry| entry.file_name() != "ctl")
        .map(|entry| entry.metadata().expect("metadata").blocks().saturating_mul(512))
        .sum()
}

/// A bounded publisher of 50 kB messages reserves its base chunk alone; with three
/// subscribers of queues 2, 4 and 8 admitted it reserves their chunks and regions too, as
/// `qos::port_bytes` states, however many samples it sends.
#[test]
fn a_bounded_topic_reserves_what_port_bytes_states_and_no_more() {
    let transport = Transport::with_name(&unique_name("shm_cap")).expect("transport");
    let topic = format!("/{}", unique_name("shm_cap"));
    let spec = TopicSpec::new(&topic)
        .with_type("hypha_test/Data")
        .with_payload_capacity(PayloadCapacity::Bounded(50_000));
    let publisher = transport.publish(&spec).expect("a publisher");
    let page = usize::try_from(hypha_sys::shm::page_size()).expect("a page");
    assert_eq!(reserved(&spec), qos::port_bytes(&[], 2, 50_000, page).shm, "the base chunk");
    let subscribers: Vec<_> = [2, 4, 8]
        .iter()
        .map(|depth| transport.subscribe(&spec.clone().keeping(*depth)).expect("a subscriber"))
        .collect();
    for _ in 0..64 {
        let loan = publisher.loan_unwritten(1).expect("a loan");
        loan.send_frame(sealed_send::metadata(), 0).expect("a send");
    }
    assert_eq!(reserved(&spec), qos::port_bytes(&[2, 4, 8], 2, 50_000, page).shm);
    drop(subscribers);
}
