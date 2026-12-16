#![cfg(test)]
#![expect(
    clippy::multiple_unsafe_ops_per_block,
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires; a block may make several such calls on the same handles"
)]
//! A new node publishes its first message at once: node creation, the publisher and the
//! first send each succeed on the first call, with no discovery handshake to wait for
//! (NFR-11). The time it takes is a speed of the host and is not asserted (#64).

mod common;
use crate::common::replay::{open_publisher, send_payload};
use crate::common::{create_node, unique};

use hypha_ffi::*;

#[test]
fn a_new_node_publishes_its_first_message_on_the_first_call() {
    let node = create_node(&unique("startup_latency"));
    assert!(!node.is_null());
    let topic = format!("/hypha_ffi/startup_latency/{}", unique("topic"));
    let md5 = "d9d213e8c146065ec958333c617eb1a6";
    // SAFETY: `node` is live. Each call asserts `Ok` on its first try.
    let publisher = unsafe { open_publisher(node, &topic, "test/Bytes", md5, "") };
    // SAFETY: the publisher is live.
    unsafe { send_payload(publisher, b"payload") };
    // SAFETY: both handles are live and destroyed once.
    unsafe {
        hypha_publisher_destroy(publisher);
        crate::common::destroy_node(node);
    }
}
