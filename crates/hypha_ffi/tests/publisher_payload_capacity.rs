#![cfg(test)]
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires"
)]
//! `HyphaQos::max_payload_dynamic` bounds a publisher of a variable-size type; zero is growable.

mod common;
use crate::common::replay::open_publisher_with;
use crate::common::{create_unique_node, unique};

use std::ptr;

use hypha_ffi::*;

const ONE_MIB: usize = 1 << 20;

fn publish(node: *mut HyphaNode, max_payload_dynamic: u64) -> *mut HyphaPublisher {
    let topic = format!("/{}", unique("payload_capacity"));
    let qos = HyphaQos { max_payload_dynamic, ..HyphaQos::default() };
    let md5 = "d9d213e8c146065ec958333c617eb1a6";
    // SAFETY: the caller passes a live node.
    unsafe { open_publisher_with(node, &topic, "test/Bytes", md5, "", qos) }
}

/// The status of a loan of `size` bytes. A granted loan is dropped again.
fn loan_status(publisher: *mut HyphaPublisher, size: usize) -> HyphaStatus {
    let mut loan = ptr::null_mut();
    let mut payload_bytes = ptr::null_mut();
    let status = unsafe {
        hypha_publisher_loan_frame(publisher, size, &raw mut loan, &raw mut payload_bytes)
    };
    if status == HyphaStatus::Ok {
        unsafe { hypha_loan_drop(loan) };
    }
    status
}

#[test]
fn a_bound_limits_the_loan() {
    let node = create_unique_node("payload_bound");
    let limit = 3 * ONE_MIB;
    let publisher = publish(node, u64::try_from(limit).unwrap_or(u64::MAX));
    assert_eq!(loan_status(publisher, limit), HyphaStatus::Ok);
    assert_eq!(loan_status(publisher, limit + 1), HyphaStatus::TooLarge);
    unsafe { hypha_publisher_destroy(publisher) };
    unsafe { hypha_node_destroy(node) };
}

#[test]
fn a_growable_publisher_has_no_limit() {
    let node = create_unique_node("payload_growable");
    let publisher = publish(node, 0);
    // Far above the first port's slots. The pool is reserved at its full size, so the
    // size must leave room for every slot of the default policy in /dev/shm.
    assert_eq!(loan_status(publisher, 2 * ONE_MIB), HyphaStatus::Ok);
    unsafe { hypha_publisher_destroy(publisher) };
    unsafe { hypha_node_destroy(node) };
}
