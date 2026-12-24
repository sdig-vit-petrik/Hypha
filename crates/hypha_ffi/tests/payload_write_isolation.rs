#![cfg(test)]
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "the shared helpers of `common` call the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires"
)]
//! A subscriber that writes into a received message ends, and no other subscriber of the stream
//! sees a change (FM-97, SHM-D2, FSR-27). A subscriber maps each slot chunk `PROT_READ`, so the
//! write faults: the kernel ends the process with SIGSEGV, or SIGBUS on macOS.
//!
//! The writer is this test binary again, in another process. The write needs `unsafe`, which only
//! the C boundary crate may use. The test needs writable shared-memory paths (`/dev/shm` on
//! Linux, `/tmp` on macOS), outside a sandbox.

mod common;

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::process::ExitStatusExt as _;
use std::process::{Command, Stdio};

use common::replay::{open_publisher, open_subscriber, receive_payload, send_payload};
use common::{create_node, unique};
use hypha_node::safe::{sample_payload, subscriber_receive};

const MD5: &str = "d9d213e8c146065ec958333c617eb1a6";
const TYPE: &str = "std_msgs/Data";
const TEST: &str = "a_write_into_a_received_message_ends_that_subscriber_and_no_other";
const TOPIC_VARIABLE: &str = "HYPHA_PAYLOAD_WRITER_TOPIC";
/// What the writer says, each on a line of its own, after the test's own `running 1 test` lines.
const SAYS: &str = "payload-writer: ";

fn say(word: &str) {
    let mut out = std::io::stdout();
    writeln!(out, "{SAYS}{word}").expect("stdout");
    out.flush().expect("stdout");
}

/// The writer: a subscriber that takes one frame and writes a byte into its payload. A write
/// that returns is a failure of the protection, and the writer says so.
fn writer(topic: &str) {
    let node = create_node(&unique("payload_writer"));
    // SAFETY: the node is live and the strings are valid.
    let subscriber = unsafe { open_subscriber(node, topic, MD5, 8) };
    say("subscribed");
    // SAFETY: `subscriber` is the live handle `open_subscriber` returned.
    let endpoint = unsafe { subscriber.as_ref() }.expect("a subscriber");
    // The frame is sent after the line above and reaches this subscriber, which the publisher
    // admits at that send; the bound only stops a frame that never comes.
    let received = (0..50_000_000)
        .find_map(|_| {
            std::thread::yield_now();
            subscriber_receive(endpoint).expect("a receive")
        })
        .expect("the frame arrives");
    let payload = sample_payload(&received).expect("the payload");
    say("holding");
    let place = payload.as_ptr().cast_mut();
    // SAFETY: none to give: this write is the fault under test. It hits a page mapped read-only.
    unsafe { place.write(0xFF) };
    say("survived the write");
}

#[test]
#[cfg_attr(miri, ignore = "spawns a second process, which Miri cannot")]
fn a_write_into_a_received_message_ends_that_subscriber_and_no_other() {
    if let Ok(topic) = std::env::var(TOPIC_VARIABLE) {
        writer(&topic);
        return;
    }
    let node = create_node(&unique("payload_reader"));
    let topic = format!("/{}", unique("payload_write"));
    let pattern = |n: u64| n.to_le_bytes().to_vec();
    // SAFETY: the node is live and the strings are valid.
    let publisher = unsafe { open_publisher(node, &topic, TYPE, MD5, "") };
    // SAFETY: as above.
    let reader = unsafe { open_subscriber(node, &topic, MD5, 8) };

    let mut child = Command::new(std::env::current_exe().expect("the test binary"))
        .args([TEST, "--exact", "--nocapture"])
        .env(TOPIC_VARIABLE, &topic)
        .stdout(Stdio::piped())
        .spawn()
        .expect("the writer starts");
    let mut lines = BufReader::new(child.stdout.take().expect("the writer's stdout"));
    let mut wait_for = |word: &str| {
        let mut line = String::new();
        loop {
            line.clear();
            assert!(lines.read_line(&mut line).expect("a line") > 0, "the writer ended early");
            if line.trim_end().ends_with(&format!("{SAYS}{word}")) {
                return;
            }
        }
    };
    wait_for("subscribed");
    // SAFETY: the publisher is live.
    unsafe { send_payload(publisher, &pattern(1)) };
    wait_for("holding");
    let status = child.wait().expect("the writer is reaped");
    assert!(
        matches!(status.signal(), Some(libc::SIGSEGV | libc::SIGBUS)),
        "the writer ended with {status}, not with a fault"
    );

    // The frame the writer wrote into is still whole for the other reader, and the publisher
    // goes on: three more frames, none refused.
    for n in 2..=4 {
        // SAFETY: the publisher is live.
        unsafe { send_payload(publisher, &pattern(n)) };
    }
    // SAFETY: the reader is live.
    let received: Vec<Vec<u8>> =
        std::iter::from_fn(|| unsafe { receive_payload(reader) }).collect();
    assert_eq!(received, [pattern(1), pattern(2), pattern(3), pattern(4)]);
    // SAFETY: each handle is live and used no more; the node goes last.
    unsafe { hypha_ffi::hypha_publisher_destroy(publisher) };
    // SAFETY: as above.
    unsafe { hypha_ffi::hypha_subscriber_destroy(reader) };
    // SAFETY: as above.
    unsafe { hypha_ffi::hypha_node_destroy(node) };
}
