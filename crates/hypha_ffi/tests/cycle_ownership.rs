#![cfg(test)]
#![expect(
    clippy::multiple_unsafe_ops_per_block,
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires; a block may make several such calls on the same handles"
)]
//! The caller owns a cycle handle: a refused create writes none, `hypha_cycle_destroy` frees
//! the cycle with its registration and name, and a refused destroy leaves the handle with the
//! caller.

mod common;
use crate::common::cycle::{commit, spare_registrations, try_create};
use crate::common::pull::{attach_timer, next};
use crate::common::replay::create_waitset;
use crate::common::{create_node, unique};

use hypha_ffi::waitset::{HYPHA_RUN_REASON_STOPPED, HYPHA_WORK_END, HYPHA_WORK_TIMER};
use hypha_ffi::*;

#[test]
fn a_refused_create_writes_no_handle_and_a_live_cycle_keeps_its_name() {
    let node = create_node(&unique("cycle_owner"));
    // SAFETY: `node` is live until destroyed below.
    unsafe {
        let waitset = create_waitset(node);
        let (status, committed) = try_create(waitset, "committed", 10_000_000);
        assert_eq!(status, HyphaStatus::Ok);
        commit(committed);
        for name in ["committed", ""] {
            let (status, cycle) = try_create(waitset, name, 10_000_000);
            assert_eq!(status, HyphaStatus::InvalidArgument, "'{name}'");
            assert!(cycle.is_null(), "a refused create writes no handle");
        }
        assert_eq!(hypha_cycle_destroy(committed), HyphaStatus::Ok);
        hypha_node_destroy(node);
    }
}

#[test]
fn an_early_destroy_frees_one_cycle_its_registration_and_its_name() {
    let node = create_node(&unique("cycle_early"));
    // SAFETY: `node` is live until destroyed below.
    unsafe {
        let waitset = create_waitset(node);
        let spare = spare_registrations(waitset);
        let (status, cycle) = try_create(waitset, "early", 10_000_000);
        assert_eq!(status, HyphaStatus::Ok);
        commit(cycle);
        assert_eq!(spare_registrations(waitset) + 1, spare, "the timer is registered");
        assert_eq!(hypha_cycle_destroy(cycle), HyphaStatus::Ok);
        assert_eq!(spare_registrations(waitset), spare, "the timer is gone");
        let (status, again) = try_create(waitset, "early", 10_000_000);
        assert_eq!((status, again.is_null()), (HyphaStatus::Ok, false), "the name is free");
        assert_eq!(hypha_cycle_destroy(again), HyphaStatus::Ok);
        hypha_node_destroy(node);
    }
}

#[test]
fn a_cycle_create_refused_inside_a_run_writes_no_handle_and_a_destroy_there_keeps_it() {
    let node = create_node(&unique("cycle_refused_running"));
    // SAFETY: `node` is live until destroyed below.
    unsafe {
        let waitset = create_waitset(node);
        let (status, kept) = try_create(waitset, "kept", 10_000_000);
        assert_eq!(status, HyphaStatus::Ok);
        assert_eq!(attach_timer(waitset, 1_000_000).0, HyphaStatus::Ok);
        // Inside the run, between a timer item and its `done`, the create is refused.
        let (status, work) = next(waitset, 60_000_000_000);
        assert_eq!((status, work.kind), (HyphaStatus::Ok, HYPHA_WORK_TIMER));
        let (status, cycle) = try_create(waitset, "inside_run", 10_000_000);
        assert_eq!(status, HyphaStatus::InvalidState);
        assert!(cycle.is_null(), "a refused create writes no handle");
        assert_eq!(hypha_cycle_destroy(kept), HyphaStatus::InvalidState, "the run keeps it");
        assert_eq!(hypha_waitset_done(waitset, work.token, 0), HyphaStatus::Ok);
        assert_eq!(hypha_waitset_request_stop(waitset), HyphaStatus::Ok);
        let (_, end) = next(waitset, 0);
        assert_eq!((end.kind, end.report.reason), (HYPHA_WORK_END, HYPHA_RUN_REASON_STOPPED));
        // The refusals changed nothing: the same calls are accepted after the run.
        let (status, cycle) = try_create(waitset, "inside_run", 10_000_000);
        assert_eq!((status, cycle.is_null()), (HyphaStatus::Ok, false));
        assert_eq!(hypha_cycle_destroy(cycle), HyphaStatus::Ok);
        assert_eq!(hypha_cycle_destroy(kept), HyphaStatus::Ok);
        hypha_node_destroy(node);
    }
}
