#![cfg(test)]
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires"
)]
//! Schema calls from a dispatcher callback: one that waits for a round trip is refused
//! with `InvalidState`; a lookup of a definition the node holds is not.

mod common;
use crate::common::create_node;
use crate::common::pull::{attach_timer, run_with};
use crate::common::unique;

use std::ptr;
use std::sync::Mutex;

use hypha_ffi::*;

const DATA_TYPE: &str = "std_msgs/String";
const MD5: &str = "992ce8a1687cec8c8bd883ec73ca41d1";
const MISSING_MD5: &str = "11111111111111111111111111111111";
const DEFINITION: &str = "string data\n";
const MILLISECOND: u64 = 1_000_000;

/// What the timer callback saw. Each field is one call made inside the run.
#[derive(Debug, Clone, Copy)]
struct Observed {
    /// The lookup of a definition the node holds.
    held: HyphaStatus,
    held_len: usize,
    /// The lookup of a definition nobody serves.
    unheld: HyphaStatus,
}

unsafe fn advertise(node: *mut HyphaNode, topic: &str) -> *mut HyphaPublisher {
    // SAFETY: the caller passes a live node.
    unsafe { crate::common::replay::open_publisher(node, topic, DATA_TYPE, MD5, DEFINITION) }
}

/// The node's schema lookup, the safe function the Rust SDK calls.
fn lookup(node: *mut HyphaNode, topic: &str, md5: &str) -> (HyphaStatus, usize) {
    // SAFETY: the node is live for the probe's run.
    let node = unsafe { node.as_ref() }.expect("the node was created");
    match hypha_node::safe::schema_lookup(node, topic, DATA_TYPE, md5) {
        Ok(definition) => (HyphaStatus::Ok, definition.len()),
        Err(error) => (HyphaStatus::from(error), 0),
    }
}

/// What the callback of a timer item saw: the lookups of a held and of an unheld definition.
fn observe(node: *mut HyphaNode, topic: &str) -> Observed {
    let (held, held_len) = lookup(node, topic, MD5);
    let (unheld, _) = lookup(node, topic, MISSING_MD5);
    Observed { held, held_len, unheld }
}

fn observe_inside_a_run(node: *mut HyphaNode, topic: &str) -> Observed {
    let observed = Mutex::new(None);
    let mut waitset = ptr::null_mut();
    let created = unsafe { hypha_node_default_waitset(node, &raw mut waitset) };
    assert_eq!(created, HyphaStatus::Ok);
    assert_eq!(unsafe { attach_timer(waitset, MILLISECOND) }.0, HyphaStatus::Ok);
    unsafe {
        run_with(waitset, 50 * MILLISECOND, |_| {
            *observed.lock().expect("the probe slot") = Some(observe(node, topic));
            HyphaStatus::Ok
        })
    };
    let observed = observed.lock().expect("the probe slot").take();
    observed.expect("the timer item was served inside the run")
}

#[test]
fn a_run_reads_a_definition_the_node_already_holds() {
    let node = create_node(&unique("held_schema"));
    let topic = format!("/{}", unique("topic"));
    let publisher = unsafe { advertise(node, &topic) };
    let (status, length) = lookup(node, &topic, MD5);
    assert_eq!(status, HyphaStatus::Ok, "the definition resolves before the run");
    assert_eq!(length, DEFINITION.len());

    let observed = observe_inside_a_run(node, &topic);

    assert_eq!(observed.held, HyphaStatus::Ok, "a held definition needs no round trip");
    assert_eq!(observed.held_len, DEFINITION.len());
    unsafe { hypha_publisher_destroy(publisher) };
    unsafe { hypha_node_destroy(node) };
}

#[test]
fn a_run_refuses_a_definition_that_needs_a_round_trip() {
    let node = create_node(&unique("unheld_schema"));
    let topic = format!("/{}", unique("topic"));
    let publisher = unsafe { advertise(node, &topic) };

    let observed = observe_inside_a_run(node, &topic);

    assert_eq!(
        observed.unheld,
        HyphaStatus::InvalidState,
        "an unheld definition would wait for a round trip, so the callback is refused"
    );
    unsafe { hypha_publisher_destroy(publisher) };
    unsafe { hypha_node_destroy(node) };
}
