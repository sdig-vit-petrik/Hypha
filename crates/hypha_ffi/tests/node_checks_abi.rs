#![cfg(test)]
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires"
)]
//! What an application says of its node at the C boundary: the state (#964) and the declared
//! checks (#819). Both reach `hypha_node_state`, a refusal records its reason and changes
//! nothing, and a level the caller may not set is refused. The rules live in
//! `hypha_node::node_state`, `hypha_node::node_checks` and `hypha_cycle::check_freshness`.

mod common;
use crate::common::{create_node, last_error, unique};

use std::ptr;

use hypha_ffi::*;
use hypha_node::safe::msgs::hypha_msgs::{NodeCheck, NodeState};

/// The state of `node`, decoded.
fn state(node: *const HyphaNode) -> NodeState {
    use hypha_core::message::DecodeOwned;
    let mut length = 0_usize;
    let status = unsafe { hypha_node_state(node, ptr::null_mut(), 0, &raw mut length) };
    assert_eq!(status, HyphaStatus::TooLarge, "the size query");
    let mut bytes = vec![0_u8; length];
    let status = unsafe { hypha_node_state(node, bytes.as_mut_ptr(), length, &raw mut length) };
    assert_eq!(status, HyphaStatus::Ok);
    NodeState::decode_from(&bytes).expect("a NodeState")
}

fn declaration(name: &[u8], freshness: u8, silence_nanos: i64) -> HyphaCheckDeclaration {
    let description = b"receiver holds a fix";
    HyphaCheckDeclaration {
        size: u32::try_from(size_of::<HyphaCheckDeclaration>()).unwrap_or(0),
        name: name.as_ptr().cast(),
        name_len: name.len(),
        description: description.as_ptr().cast(),
        description_len: description.len(),
        freshness,
        cycle: ptr::null(),
        cycle_len: 0,
        silence_nanos,
    }
}

fn declare(
    node: *const HyphaNode,
    declaration: &HyphaCheckDeclaration,
) -> Result<u32, HyphaStatus> {
    let mut id = u32::MAX;
    match unsafe { hypha_node_check_declare(node, declaration, &raw mut id) } {
        HyphaStatus::Ok => Ok(id),
        status => Err(status),
    }
}

#[test]
fn a_declared_check_is_not_set_until_its_owner_sets_it() {
    let node = create_node(&unique("node_checks_declare"));
    let id = declare(node, &declaration(b"gnss/fix", 2, 0)).expect("declared");
    let check = |state: &NodeState| state.checks.first().cloned().expect("one check");
    let before = state(node);
    assert_eq!(check(&before).level, NodeCheck::NOT_SET);
    assert_eq!(check(&before).description, "receiver holds a fix");
    assert_eq!(check(&before).freshness, NodeCheck::HOLDS);

    let levels = [(0, NodeCheck::OK), (1, NodeCheck::WARN), (2, NodeCheck::ERROR)];
    for (level, reported) in levels {
        let message = b"no fix";
        let set = unsafe { hypha_node_check_set(node, id, level, message.as_ptr().cast(), 6) };
        assert_eq!(set, HyphaStatus::Ok);
        let after = state(node);
        assert_eq!((check(&after).level, check(&after).message.as_str()), (reported, "no fix"));
        assert_eq!(after.state, before.state, "no check changes the state");
    }

    assert_eq!(unsafe { hypha_node_check_release(node, id) }, HyphaStatus::Ok);
    let released = check(&state(node));
    assert_eq!((released.level, released.message.as_str()), (NodeCheck::STALE, "owner destroyed"));
    unsafe { hypha_node_destroy(node) };
}

#[test]
fn a_node_without_a_cycle_sets_its_state_and_a_refusal_leaves_it() {
    let node = create_node(&unique("node_set_state"));
    let set = |level: u8, reason: &[u8]| unsafe {
        hypha_node_set_state(node, level, reason.as_ptr().cast(), reason.len())
    };
    let stated = || {
        let state = state(node);
        (state.state, state.reason)
    };
    let levels = [(0, NodeState::READY), (1, NodeState::WAITING), (2, NodeState::DEGRADED)];
    for (level, reported) in levels {
        assert_eq!(set(level, b"no link"), HyphaStatus::Ok);
        assert_eq!(stated(), (reported, "no link".to_owned()));
    }
    assert_eq!(set(3, b""), HyphaStatus::InvalidArgument, "a level above DEGRADED");
    assert_eq!(set(0, b"\xff"), HyphaStatus::InvalidArgument, "not UTF-8");
    assert_eq!(stated(), (NodeState::DEGRADED, "no link".to_owned()), "nothing changed");
    assert_eq!(unsafe { hypha_node_set_state(node, 0, ptr::null(), 0) }, HyphaStatus::Ok);
    assert_eq!(stated(), (NodeState::READY, String::new()), "null is no reason");
    unsafe { hypha_node_destroy(node) };
}

#[test]
fn a_refused_declaration_or_level_records_its_reason() {
    let node = create_node(&unique("node_checks_refused"));
    let id = declare(node, &declaration(b"gnss/serial_port", 1, 1_000)).expect("declared");
    let twice = declare(node, &declaration(b"gnss/serial_port", 2, 0));
    assert_eq!(twice, Err(HyphaStatus::InvalidArgument));
    assert_eq!(last_error(), "check 'gnss/serial_port' is declared twice");

    let upper = declare(node, &declaration(b"GNSS", 2, 0));
    assert_eq!(upper, Err(HyphaStatus::InvalidArgument));
    assert!(last_error().contains("a-z, 0-9"), "{}", last_error());

    let stale = unsafe { hypha_node_check_set(node, id, 3, ptr::null(), 0) };
    assert_eq!(stale, HyphaStatus::InvalidArgument, "STALE is the framework's verdict");
    assert_eq!(state(node).checks.len(), 1, "a refusal declares nothing");
    unsafe { hypha_node_destroy(node) };
}
