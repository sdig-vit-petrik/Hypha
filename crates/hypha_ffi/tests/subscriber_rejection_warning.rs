#![expect(
    clippy::multiple_unsafe_ops_per_block,
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires; a block may make several such calls on the same handles"
)]
//! A refused frame is logged once per subscriber per second. Each test needs its own
//! process (nextest): the logging configuration is process-wide.
#![expect(clippy::expect_used, reason = "a failing test stops with its message")]

mod common;
use crate::common::replay::{open_publisher, open_subscriber};
use crate::common::{create_node_with_file, unique};

use std::ptr;

use hypha_ffi::*;

const MARKER: &str = "refused a frame: CRC mismatch";

/// Publish one frame and change its payload after the CRC was sealed, as
/// another process with write access to the segment could.
fn publish_corrupted(publisher: *mut HyphaPublisher) {
    let mut loan = ptr::null_mut();
    let mut bytes = ptr::null_mut();
    assert_eq!(
        unsafe { hypha_publisher_loan_frame(publisher, 4, &raw mut loan, &raw mut bytes) },
        HyphaStatus::Ok
    );
    let length = 4;
    unsafe { std::slice::from_raw_parts_mut(bytes, length).fill(1) };
    assert_eq!(unsafe { hypha_loan_send(loan, -1) }, HyphaStatus::Ok);
    unsafe { bytes.write(2) };
}

fn receive_refused(subscriber: *mut HyphaSubscriber) {
    let received = unsafe { crate::common::receive::receive(subscriber) };
    assert!(matches!(received, Err(HyphaStatus::CorruptPayload)), "the corrupted frame is refused");
}

#[test]
fn a_burst_of_refused_frames_is_logged_once_per_second() {
    let dir = std::env::temp_dir().join(unique("rejection_warning"));
    std::fs::create_dir_all(&dir).expect("fixture directory");
    let parameters = dir.join("params.toml");
    let table =
        "[log]\nconsole = false\n[log.sink.main]\npath = \"refused.log\"\nlevel = \"info\"\n";
    std::fs::write(&parameters, table).expect("parameter fixture");
    let node = create_node_with_file(&unique("rejection_warning"), Some(&parameters));

    let topic = format!("/hypha_ffi/refused/{}", unique("topic"));
    let md5 = "d9d213e8c146065ec958333c617eb1a6";
    // SAFETY: `node` is live.
    let publisher = unsafe { open_publisher(node, &topic, "std_msgs/Bytes", md5, "") };
    // SAFETY: as above.
    let subscriber = unsafe { open_subscriber(node, &topic, md5, 4) };

    let lines = || -> Vec<String> {
        let text = std::fs::read_to_string(dir.join("refused.log")).unwrap_or_default();
        text.lines().filter(|line| line.contains(MARKER)).map(str::to_owned).collect()
    };
    for _ in 0..100 {
        publish_corrupted(publisher);
        receive_refused(subscriber);
    }
    assert_eq!(lines().len(), 1, "{:?}", lines());

    std::thread::sleep(std::time::Duration::from_millis(1100));
    publish_corrupted(publisher);
    receive_refused(subscriber);
    let lines = lines();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines.iter().all(|line| line.contains(&format!("topic '{topic}'"))), "{lines:?}");
    assert!(lines.last().is_some_and(|line| line.contains("; 99 more refused")), "{lines:?}");

    unsafe {
        hypha_subscriber_destroy(subscriber);
        hypha_publisher_destroy(publisher);
        hypha_node_destroy(node);
    }
}
