#![cfg(test)]
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires"
)]
//! `hypha_node_set_checks` at the C boundary: the status of each refusal, the reason it
//! records, and that the accepted set reaches `hypha_node_state`. The rules of a check live
//! in `hypha_node::node_checks`.

mod common;
use crate::common::{create_node, last_error, unique};

use std::ptr;

use hypha_ffi::*;

const OWNER: u64 = 7;

/// The encoded length of the state of `node`, read by the size query.
fn state_len(node: *const HyphaNode) -> usize {
    let mut length = 0_usize;
    let status = unsafe { hypha_node_state(node, ptr::null_mut(), 0, &raw mut length) };
    assert_eq!(status, HyphaStatus::TooLarge, "the size query");
    length
}

fn check(name: &[u8], level: u8, message: &[u8]) -> HyphaNodeCheck {
    HyphaNodeCheck {
        name: name.as_ptr().cast(),
        name_len: name.len(),
        level,
        message: if message.is_empty() { ptr::null() } else { message.as_ptr().cast() },
        message_len: message.len(),
    }
}

fn set(node: *const HyphaNode, owner: u64, checks: &[HyphaNodeCheck]) -> HyphaStatus {
    unsafe { hypha_node_set_checks(node, owner, checks.as_ptr(), checks.len()) }
}

#[test]
fn an_accepted_set_reaches_the_state_and_an_empty_one_removes_it() {
    let node = create_node(&unique("node_checks_set"));
    let bare = state_len(node);

    let device = check(b"Device", 0, b"connected");
    let silent = check(b"Fix", 3, b"");
    assert_eq!(set(node, OWNER, &[device, silent]), HyphaStatus::Ok);
    let with_checks = state_len(node);
    assert!(with_checks > bare, "two checks add their bytes to the state");

    assert_eq!(set(node, OWNER, &[device]), HyphaStatus::Ok, "a report replaces the owner's set");
    let one_check = state_len(node);
    assert!(bare < one_check && one_check < with_checks);

    assert_eq!(set(node, OWNER, &[]), HyphaStatus::Ok);
    assert_eq!(state_len(node), bare, "count 0 removes the set of the owner");
    unsafe { hypha_node_destroy(node) };
}

#[test]
fn a_refused_check_changes_nothing_and_records_its_reason() {
    let node = create_node(&unique("node_checks_refused"));
    let device = check(b"Device", 1, b"slow");
    assert_eq!(set(node, OWNER, &[device]), HyphaStatus::Ok);
    let before = state_len(node);

    let past_stale = check(b"Device", 4, b"");
    assert_eq!(set(node, OWNER, &[device, past_stale]), HyphaStatus::InvalidArgument);
    assert_eq!(last_error(), "check 'Device': level 4 is none of OK, WARN, ERROR, STALE");

    let no_name = check(b"", 0, b"");
    assert_eq!(set(node, OWNER, &[device, no_name]), HyphaStatus::InvalidArgument);
    assert!(
        last_error().contains("a check has a name of 1 to 128 bytes, not 0"),
        "{}",
        last_error()
    );

    let long_name = [b'n'; 129];
    assert_eq!(set(node, OWNER, &[check(&long_name, 0, b"")]), HyphaStatus::InvalidArgument);
    assert_eq!(state_len(node), before, "a refused call keeps the earlier set");
    unsafe { hypha_node_destroy(node) };
}

#[test]
fn more_than_sixty_four_checks_in_all_are_too_large_across_owners() {
    let node = create_node(&unique("node_checks_limit"));
    let one = check(b"c", 0, b"");
    assert_eq!(set(node, OWNER, &[one; 64]), HyphaStatus::Ok);
    let before = state_len(node);
    assert_eq!(set(node, OWNER + 1, &[one]), HyphaStatus::TooLarge);
    assert_eq!(last_error(), "a node reports at most 64 checks");
    assert_eq!(state_len(node), before);
    assert_eq!(set(node, OWNER, &[one; 63]), HyphaStatus::Ok, "the owner's own set is replaced");
    assert_eq!(set(node, OWNER + 1, &[one]), HyphaStatus::Ok);
    unsafe { hypha_node_destroy(node) };
}
