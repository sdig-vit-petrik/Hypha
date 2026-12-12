#![cfg(test)]
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires"
)]
//! A host timer starts its periods at the run, not at the attach: the time before the first
//! run is not missed. It needs host time to pass before the run, so it stays here; the
//! per-call delta on simulated time is `hypha_node/tests/runtime/waitset_runs.rs`.

mod common;

use std::ptr;
use std::sync::Mutex;
use std::time::Duration;

use hypha_ffi::*;

use crate::common::pull::{attach_timer, run_with};
use crate::common::unique;

const PERIOD_NANOS: u64 = 10_000_000;

/// Attach a host timer to a fresh node's `WaitSet`, wait `before_run`, run 200 ms, and
/// return the `missed` of each call. The call given by `stall_at` blocks for 55 ms.
fn missed_per_call(stall_at: usize, before_run: Duration) -> Vec<u64> {
    let node = common::create_node(&unique("missed_delta"));
    let mut waitset = ptr::null_mut();
    assert_eq!(unsafe { hypha_node_default_waitset(node, &raw mut waitset) }, HyphaStatus::Ok);
    assert_eq!(unsafe { attach_timer(waitset, PERIOD_NANOS) }.0, HyphaStatus::Ok);
    std::thread::sleep(before_run);
    let missed = Mutex::new(Vec::new());
    unsafe {
        run_with(waitset, 200_000_000, |work| {
            let mut seen = missed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            seen.push(work.missed_periods);
            if seen.len() == stall_at {
                std::thread::sleep(Duration::from_millis(55));
            }
            HyphaStatus::Ok
        })
    };
    unsafe { hypha_node_destroy(node) };
    missed.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Run one turn: a run always takes its first turn, which serves the due timers.
#[test]
fn a_host_timer_does_not_count_the_time_before_its_first_run_as_missed() {
    // 60 ms before the run, six periods: the first call misses none of them. Later calls
    // are left out: a loaded host may make them late.
    let missed = missed_per_call(usize::MAX, Duration::from_millis(60));
    assert_eq!(missed.first().copied(), Some(0), "{missed:?}");
}
