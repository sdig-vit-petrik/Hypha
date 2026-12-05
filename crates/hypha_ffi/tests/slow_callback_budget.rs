#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires"
)]
//! The budget a callback is judged against: the node's `[log] slow_callback_ms`, else the
//! period of a timer, else 10 ms for a subscription (#128). The count in the run report and
//! the node's `node.slow_callbacks` are the observables; the lines and the budget rule, the
//! 10 ms of a subscription included, are tested where they are built (`hypha_core`). A callback here only ever sleeps past a
//! budget: a sleep never ends early, so no assertion depends on the speed of the host (#64).
//! The sleeps keep these cases here rather than in `hypha_node/tests/runtime/`.
#![expect(
    clippy::expect_used,
    reason = "a failed test setup should stop the test with its message"
)]

mod common;
use crate::common::{attach, create_node_with_file, unique};

use std::os::raw::c_void;
use std::path::Path;
use std::ptr;
use std::time::Duration;

use hypha_ffi::waitset::*;
use hypha_ffi::*;

const MILLISECOND: u64 = 1_000_000;

/// A node whose parameter file holds `parameters`; the file is read at creation.
fn node_with(label: &str, parameters: &str) -> *mut HyphaNode {
    let path = std::env::temp_dir().join(unique("slow_callback.toml"));
    std::fs::write(&path, parameters).expect("write parameter fixture");
    let node = create_node_with_file(&unique(label), Some(Path::new(&path)));
    std::fs::remove_file(&path).expect("remove parameter fixture");
    node
}

fn waitset_of(node: *mut HyphaNode) -> *mut HyphaWaitSet {
    // SAFETY: the caller passes a live node.
    unsafe { common::replay::create_waitset(node) }
}

/// Sleeps as many milliseconds as its context holds.
extern "C" fn sleep_context_ms(_missed: u64, context: *mut c_void) -> HyphaCallbackResult {
    std::thread::sleep(Duration::from_millis(context.addr() as u64));
    HyphaCallbackResult { action: HYPHA_ACTION_CONTINUE, status: 0 }
}

/// A timer of `period_ms` whose callback takes `takes_ms`, run for `run_ms`; the number of
/// slow callbacks the run reports.
fn slow_timer_callbacks(parameters: &str, period_ms: u64, takes_ms: usize, run_ms: u64) -> u64 {
    let node = node_with("timer", parameters);
    let waitset = waitset_of(node);
    let record = attach::timer(
        period_ms.saturating_mul(MILLISECOND),
        Some(sleep_context_ms),
        ptr::without_provenance_mut(takes_ms),
        None,
    );
    let mut attachment = 0;
    assert_eq!(
        unsafe { hypha_waitset_attach(waitset, &raw const record, &raw mut attachment) },
        HyphaStatus::Ok
    );
    let slow = run(waitset, run_ms);
    let counted = common::node_metric(node, "node.slow_callbacks");
    assert_eq!(counted, Some(slow), "the node counts what its runs report");
    unsafe { hypha_node_destroy(node) };
    slow
}

fn run(waitset: *mut HyphaWaitSet, run_ms: u64) -> u64 {
    let mut report =
        HyphaWaitSetRunReport { reason: 0, status: 0, attachment: 0, slow_callbacks: 0 };
    let status =
        unsafe { hypha_waitset_run(waitset, run_ms.saturating_mul(MILLISECOND), &raw mut report) };
    assert_eq!(status, HyphaStatus::Ok);
    report.slow_callbacks
}

#[test]
fn a_timer_callback_that_outlasts_its_period_is_slow() {
    assert!(slow_timer_callbacks("", 20, 45, 200) > 0);
}

#[test]
fn a_node_budget_of_50_ms_replaces_the_period_of_a_200_ms_timer() {
    // 120 ms is inside the period, so only the node's budget makes it slow.
    assert!(slow_timer_callbacks("[log]\nslow_callback_ms = 50\n", 200, 120, 350) > 0);
}
