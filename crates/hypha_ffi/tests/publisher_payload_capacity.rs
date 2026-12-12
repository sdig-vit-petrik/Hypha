#![cfg(test)]
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires"
)]
//! `HyphaPublisherOptions::max_payload` bounds a publisher of a variable-size type; zero is
//! growable. The options structs of both endpoints are checked by their `size` and values.

mod common;
use crate::common::replay::open_publisher_with;
use crate::common::{create_unique_node, unique};

use std::ptr::{self, null, null_mut};

use hypha_ffi::*;

const ONE_MIB: usize = 1 << 20;

fn publish(node: *mut HyphaNode, max_payload: u64) -> *mut HyphaPublisher {
    let topic = format!("/{}", unique("payload_capacity"));
    let md5 = "d9d213e8c146065ec958333c617eb1a6";
    // SAFETY: the caller passes a live node.
    unsafe { open_publisher_with(node, &topic, "test/Bytes", md5, "", max_payload) }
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
    // Far above the first port's slot size: the port grows to hold it.
    assert_eq!(loan_status(publisher, 2 * ONE_MIB), HyphaStatus::Ok);
    unsafe { hypha_publisher_destroy(publisher) };
    unsafe { hypha_node_destroy(node) };
}

const INVALID: HyphaStatus = HyphaStatus::InvalidArgument;

#[test]
fn an_options_struct_of_another_size_or_an_unknown_value_opens_no_endpoint() {
    let node = create_unique_node("endpoint_options");
    let live = Live { node };
    // An options struct of another size, or a latch that is no flag, is refused and opens
    // no publisher.
    let size = HyphaPublisherOptions::default().size;
    let refused = [
        HyphaPublisherOptions { size: size.wrapping_sub(1), ..Default::default() },
        HyphaPublisherOptions { size: size.wrapping_add(1), ..Default::default() },
        HyphaPublisherOptions { size: 0, ..Default::default() },
        HyphaPublisherOptions { latch: 2, ..Default::default() },
    ];
    let topic = format!("/{}", unique("preamble_publish"));
    for options in refused {
        let mut out = null_mut();
        let status = unsafe {
            hypha_publish(
                live.node,
                topic.as_ptr().cast(),
                topic.len(),
                c"std_msgs/Counter".as_ptr(),
                16,
                c"d9d213e8c146065ec958333c617eb1a6".as_ptr(),
                32,
                null(),
                0,
                &raw const options,
                &raw mut out,
            )
        };
        assert_eq!((status, out.is_null()), (INVALID, true), "{options:?}");
    }
    // An options struct of another size, or a queue deeper than 256, is refused and opens
    // no subscriber; 256 is the deepest queue admitted.
    let size = HyphaSubscriberOptions::default().size;
    let rows = [
        (HyphaSubscriberOptions { size: size.wrapping_sub(1), ..Default::default() }, INVALID),
        (HyphaSubscriberOptions { size: 0, ..Default::default() }, INVALID),
        (HyphaSubscriberOptions { depth: 257, ..Default::default() }, INVALID),
        (HyphaSubscriberOptions { depth: 256, ..Default::default() }, HyphaStatus::Ok),
    ];
    let topic = format!("/{}", unique("preamble_subscribe"));
    for (options, expected) in rows {
        let mut out = null_mut();
        let status = unsafe {
            hypha_subscribe_typed(
                live.node,
                topic.as_ptr().cast(),
                topic.len(),
                null(),
                0,
                c"d9d213e8c146065ec958333c617eb1a6".as_ptr(),
                32,
                null(),
                0,
                &raw const options,
                &raw mut out,
            )
        };
        assert_eq!((status, out.is_null()), (expected, expected != HyphaStatus::Ok), "{options:?}");
        if options.depth == 257 {
            let reason = common::last_error();
            assert!(reason.contains("a queue of 257 samples is refused"), "{reason}");
        }
        unsafe { hypha_subscriber_destroy(out) };
    }
    unsafe { hypha_node_destroy(node) };
}

/// Loans above 64 are a resource limit; a payload bound above what a frame carries, or a
/// first slot above the bound, is refused; each names its reason. 64 loans are admitted.
#[test]
fn a_publisher_s_loans_and_payload_limits_are_checked_with_their_reason() {
    let node = create_unique_node("publisher_limits");
    // Loans above 64 are a resource limit; a payload bound above what a frame carries, or a
    // first slot above the bound, is refused; each names its reason. 64 loans are admitted.
    let max_frame = u64::from(u32::MAX);
    let rows = [
        (HyphaPublisherOptions { loaned_samples: 64, ..Default::default() }, HyphaStatus::Ok, ""),
        (
            HyphaPublisherOptions { loaned_samples: 65, ..Default::default() },
            HyphaStatus::ResourceLimit,
            "65 loans are refused; a publisher holds 1 to 64 loans",
        ),
        (
            HyphaPublisherOptions { loaned_samples: u32::MAX, ..Default::default() },
            HyphaStatus::ResourceLimit,
            "4294967295 loans are refused",
        ),
        (
            HyphaPublisherOptions { max_payload: u64::MAX, ..Default::default() },
            INVALID,
            "a payload bound of 18446744073709551615 bytes is refused; a frame carries at most",
        ),
        (
            HyphaPublisherOptions { max_payload: 100, initial_payload: 101, ..Default::default() },
            INVALID,
            "a first slot of 101 bytes is refused; it is above the payload bound of 100 bytes",
        ),
        (
            HyphaPublisherOptions { initial_payload: max_frame + 1, ..Default::default() },
            INVALID,
            "a first slot of 4294967296 bytes is refused",
        ),
    ];
    for (options, expected, reason) in rows {
        let topic = format!("/{}", unique("publish_limits"));
        let mut out = null_mut();
        let status = unsafe {
            hypha_publish(
                node,
                topic.as_ptr().cast(),
                topic.len(),
                c"test/Bytes".as_ptr(),
                10,
                c"d9d213e8c146065ec958333c617eb1a6".as_ptr(),
                32,
                c"".as_ptr(),
                0,
                &raw const options,
                &raw mut out,
            )
        };
        let last = common::last_error();
        assert_eq!(
            (status, out.is_null()),
            (expected, expected != HyphaStatus::Ok),
            "{options:?}: {last}"
        );
        assert!(last.contains(reason), "{options:?}: {last}");
        unsafe { hypha_publisher_destroy(out) };
    }
    // The largest bound a frame carries is accepted as a bound. Its base chunk holds
    // gigabytes, so the host's /dev/shm or memory limit may refuse the reservation as a
    // resource limit; the bound itself is never the reason.
    let topic = format!("/{}", unique("publish_limits"));
    let options = HyphaPublisherOptions { max_payload: max_frame, ..Default::default() };
    let mut out = null_mut();
    let status = unsafe {
        hypha_publish(
            node,
            topic.as_ptr().cast(),
            topic.len(),
            c"test/Bytes".as_ptr(),
            10,
            c"d9d213e8c146065ec958333c617eb1a6".as_ptr(),
            32,
            c"".as_ptr(),
            0,
            &raw const options,
            &raw mut out,
        )
    };
    let last = common::last_error();
    assert!(
        matches!(status, HyphaStatus::Ok | HyphaStatus::ResourceLimit),
        "the largest bound is accepted: {status:?}: {last}"
    );
    assert!(!last.contains("payload bound"), "the bound is not the reason: {last}");
    unsafe { hypha_publisher_destroy(out) };
    unsafe { hypha_node_destroy(node) };
}

/// The node the rows of the options test open their endpoints on.
struct Live {
    node: *mut HyphaNode,
}
