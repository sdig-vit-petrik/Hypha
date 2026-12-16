#![cfg(test)]
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires"
)]
//! The budget a callback is judged against: the node's `[log] slow_callback_ms`, else the
//! period of a timer, else 10 ms for a subscription (#128). The count in the run report is the observable; the lines and the budget rule, the
//! 10 ms of a subscription included, are tested where they are built (`hypha_core`). A callback here only ever sleeps past a
//! budget: a sleep never ends early, so no assertion depends on the speed of the host (#64).
//! The sleeps keep these cases here rather than in `hypha_node/tests/runtime/`.

mod common;
use crate::common::pull::{attach_timer, run_with};
use crate::common::{create_node_with_file, unique};

use std::path::Path;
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

/// A timer of `period_ms` whose callback takes `takes_ms`, run for `run_ms`; the number of
/// slow callbacks the run reports.
fn slow_timer_callbacks(parameters: &str, period_ms: u64, takes_ms: u64, run_ms: u64) -> u64 {
    let node = node_with("timer", parameters);
    let waitset = waitset_of(node);
    assert_eq!(
        unsafe { attach_timer(waitset, period_ms.saturating_mul(MILLISECOND)) }.0,
        HyphaStatus::Ok
    );
    let report = unsafe {
        run_with(waitset, run_ms.saturating_mul(MILLISECOND), |_| {
            std::thread::sleep(Duration::from_millis(takes_ms));
            HyphaStatus::Ok
        })
    };
    unsafe { crate::common::destroy_node(node) };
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
