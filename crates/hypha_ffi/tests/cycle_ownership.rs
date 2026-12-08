#![cfg(test)]
#![expect(
    clippy::multiple_unsafe_ops_per_block,
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires; a block may make several such calls on the same handles"
)]
//! A `WaitSet` owns its cycles and releases each context once; `hypha_cycle_destroy`
//! releases one earlier, and a refused create leaves the context with the caller.

mod common;
use crate::common::cycle::{commit, empty_step, spare_registrations, try_create};
use crate::common::replay::create_waitset;
use crate::common::{attach, create_node, unique};

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};

use hypha_ffi::waitset::{
    HYPHA_ACTION_STOP, HYPHA_RUN_REASON_STOPPED, HyphaCallbackResult, hypha_waitset_attach,
};
use hypha_ffi::*;

extern "C" fn count_release(context: *mut c_void) {
    // SAFETY: each context of this release is an `AtomicU32` the test keeps alive.
    let counter = unsafe { &*context.cast::<AtomicU32>() };
    counter.fetch_add(1, Ordering::SeqCst);
}

/// A 10 ms cycle `name` of `waitset` whose context `releases` counts its release.
///
/// # Safety
/// `waitset` is live, and `releases` outlives the cycle.
unsafe fn counted(
    waitset: *mut HyphaWaitSet,
    name: &str,
    releases: &AtomicU32,
) -> (HyphaStatus, *mut HyphaCycle) {
    let context = ptr::from_ref(releases).cast_mut().cast::<c_void>();
    // SAFETY: as the caller promises.
    unsafe { try_create(waitset, name, 10_000_000, Some(empty_step), context, Some(count_release)) }
}

#[test]
fn the_node_destroys_the_cycles_of_its_waitset_and_releases_each_context_once() {
    let node = create_node(&unique("cycle_owner"));
    let releases = AtomicU32::new(0);
    let refused = AtomicU32::new(0);
    // SAFETY: `node` is live until destroyed below; the counters outlive it.
    unsafe {
        let waitset = create_waitset(node);
        let (status, committed) = counted(waitset, "committed", &releases);
        assert_eq!(status, HyphaStatus::Ok);
        commit(committed);
        let (status, uncommitted) = counted(waitset, "uncommitted", &releases);
        assert_eq!(status, HyphaStatus::Ok);
        assert!(!uncommitted.is_null());
        for name in ["committed", ""] {
            let (status, cycle) = counted(waitset, name, &refused);
            assert_eq!(status, HyphaStatus::InvalidArgument, "'{name}'");
            assert!(cycle.is_null(), "a refused create writes no handle");
        }
        assert_eq!(releases.load(Ordering::SeqCst), 0, "a live cycle keeps its context");
        hypha_node_destroy(node);
    }
    assert_eq!(releases.load(Ordering::SeqCst), 2, "the WaitSet releases each context once");
    assert_eq!(refused.load(Ordering::SeqCst), 0, "nothing ever releases a refused context");
}

#[test]
fn an_early_destroy_releases_one_cycle_its_registration_and_its_name() {
    let node = create_node(&unique("cycle_early"));
    let releases = AtomicU32::new(0);
    // SAFETY: `node` is live until destroyed below; `releases` outlives it.
    unsafe {
        let waitset = create_waitset(node);
        let spare = spare_registrations(waitset);
        let (status, cycle) = counted(waitset, "early", &releases);
        assert_eq!(status, HyphaStatus::Ok);
        commit(cycle);
        assert_eq!(spare_registrations(waitset) + 1, spare, "the timer is registered");
        assert_eq!(hypha_cycle_destroy(cycle), HyphaStatus::Ok);
        assert_eq!(releases.load(Ordering::SeqCst), 1);
        assert_eq!(spare_registrations(waitset), spare, "the timer is gone");
        let (status, again) = counted(waitset, "early", &releases);
        assert_eq!((status, again.is_null()), (HyphaStatus::Ok, false), "the name is free");
        hypha_node_destroy(node);
    }
    assert_eq!(releases.load(Ordering::SeqCst), 2, "the destroyed cycle is not released again");
}

static REENTRANT_RELEASES: AtomicU32 = AtomicU32::new(0);

extern "C" fn release_reuses_the_name(context: *mut c_void) {
    // The name is free and the `WaitSet` is not borrowed: a new cycle of the same name is
    // accepted from inside the release.
    // SAFETY: the context is the live `WaitSet` of the test.
    let (status, again) = unsafe {
        try_create(context.cast(), "reentrant", 10_000_000, Some(empty_step), ptr::null_mut(), None)
    };
    assert_eq!(status, HyphaStatus::Ok);
    assert!(!again.is_null());
    REENTRANT_RELEASES.fetch_add(1, Ordering::SeqCst);
}

#[test]
fn a_cycle_release_callback_sees_the_waitset_unlocked_and_the_cycle_gone() {
    let node = create_node(&unique("cycle_reentrant_release"));
    // SAFETY: `node` is live until destroyed below; the release reads the live `WaitSet`.
    unsafe {
        let waitset = create_waitset(node);
        let release = Some(release_reuses_the_name as extern "C" fn(*mut c_void));
        let (status, cycle) =
            try_create(waitset, "reentrant", 10_000_000, Some(empty_step), waitset.cast(), release);
        assert_eq!(status, HyphaStatus::Ok);
        assert_eq!(hypha_cycle_destroy(cycle), HyphaStatus::Ok);
        assert_eq!(REENTRANT_RELEASES.load(Ordering::SeqCst), 1);
        hypha_node_destroy(node);
    }
}

/// What a timer callback tries inside the run, and what it got.
struct CreateInsideRun {
    waitset: *mut HyphaWaitSet,
    releases: AtomicU32,
    status: AtomicI32,
    handle_written: AtomicBool,
}

/// Inside the run: create a counted cycle, record the status, and stop the run.
extern "C" fn create_inside_the_run(_missed: u64, context: *mut c_void) -> HyphaCallbackResult {
    // SAFETY: the context is the test's `CreateInsideRun`, alive until the node goes.
    let state = unsafe { &*context.cast::<CreateInsideRun>() };
    // SAFETY: the `WaitSet` is live; the counter outlives the node.
    let (status, cycle) = unsafe { counted(state.waitset, "inside_run", &state.releases) };
    state.status.store(status as i32, Ordering::SeqCst);
    state.handle_written.store(!cycle.is_null(), Ordering::SeqCst);
    HyphaCallbackResult { action: HYPHA_ACTION_STOP, status: 0 }
}

#[test]
fn a_cycle_create_refused_inside_a_run_leaves_the_context_to_the_caller() {
    let node = create_node(&unique("cycle_refused_running"));
    // SAFETY: `node` is live until destroyed below; `state` outlives it.
    unsafe {
        let waitset = create_waitset(node);
        let state = CreateInsideRun {
            waitset,
            releases: AtomicU32::new(0),
            status: AtomicI32::new(i32::MIN),
            handle_written: AtomicBool::new(true),
        };
        let context = ptr::from_ref(&state).cast_mut().cast::<c_void>();
        let record = attach::timer(1_000_000, Some(create_inside_the_run), context, None);
        let mut id = 0;
        assert_eq!(hypha_waitset_attach(waitset, &raw const record, &raw mut id), HyphaStatus::Ok);
        let report = common::cycle::run(waitset, 60_000_000_000);
        assert_eq!(report.reason, HYPHA_RUN_REASON_STOPPED, "the callback ran");
        assert_eq!(state.status.load(Ordering::SeqCst), HyphaStatus::InvalidState as i32);
        assert!(!state.handle_written.load(Ordering::SeqCst), "a refused create writes no handle");
        assert_eq!(state.releases.load(Ordering::SeqCst), 0, "a refused create must not release");
        // The caller still owns the context: the same create is accepted after the run, and
        // the context is released once, with the `WaitSet`.
        let (status, cycle) = counted(waitset, "inside_run", &state.releases);
        assert_eq!((status, cycle.is_null()), (HyphaStatus::Ok, false));
        hypha_node_destroy(node);
        assert_eq!(state.releases.load(Ordering::SeqCst), 1);
    }
}
