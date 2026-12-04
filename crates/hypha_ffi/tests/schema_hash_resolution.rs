#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires"
)]
//! The schema counters of a node: what it owns and what it refused.
#![expect(clippy::expect_used, reason = "a failing test stops with its message")]

mod common;
use crate::common::{create_node, node_metric, schema_counts, unique};

use std::ptr;

use hypha_ffi::*;

const DATA_TYPE: &str = "std_msgs/String";
const MD5: &str = "992ce8a1687cec8c8bd883ec73ca41d1";
const DEFINITION: &str = "string data\n";

unsafe fn advertise(node: *mut HyphaNode, topic: &str) -> *mut HyphaPublisher {
    // SAFETY: the caller passes a live node.
    unsafe { crate::common::replay::open_publisher(node, topic, DATA_TYPE, MD5, DEFINITION) }
}

#[test]
fn health_counts_what_this_node_owns_and_refused() {
    let node = create_node(&unique("health"));
    let topic = format!("/{}", unique("topic"));
    let publisher = unsafe { advertise(node, &topic) };

    let health = schema_counts(node);

    // A lookup nobody can answer is counted as unavailable, not as an error.
    let missing = format!("/{}", unique("absent"));
    // SAFETY: the node is live until the end of the test.
    let looked_up = hypha_node::safe::schema_lookup(
        unsafe { node.as_ref() }.expect("the node was created"),
        &missing,
        DATA_TYPE,
        MD5,
    );
    assert_eq!(looked_up.map_err(HyphaStatus::from), Err(HyphaStatus::NotAvailable));

    let after = schema_counts(node);
    assert!(
        after.unavailable_lookups > health.unavailable_lookups,
        "the unanswered lookup was counted"
    );

    assert_eq!(node_metric(ptr::null(), "schema.invalid_records"), None, "no node, no schema");

    unsafe { hypha_publisher_destroy(publisher) };
    unsafe { hypha_node_destroy(node) };
}
