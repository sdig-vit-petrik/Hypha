//! Per-binding work limits and overflow behavior.

#![expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "a test asserts on known values and fails loudly"
)]

mod common;
use common::RunIteration;
use hypha_cycle::{
    BindingOptions, CaptureMode, CycleHistory, CycleRuntime, CycleTime, QueueOverflowPolicy,
};
use std::sync::{Arc, Mutex};

fn queued(policy: QueueOverflowPolicy) -> BindingOptions {
    BindingOptions {
        mode: CaptureMode::Queued,
        silence_nanos: 0,
        max_samples_per_iteration: 2,
        overflow_policy: policy,
    }
}

fn history(values: &[u8]) -> Arc<Mutex<CycleHistory>> {
    let mut history = CycleHistory::new(16).expect("valid history");
    for value in values {
        let _ = history.push(&[*value], 1, 1);
    }
    Arc::new(Mutex::new(history))
}

#[test]
fn drop_oldest_keeps_newest_assigned_work_and_counts_only_policy_drops() {
    let mut runtime = CycleRuntime::new();
    let _ = runtime.add_binding(history(&[1, 2, 3, 4]), queued(QueueOverflowPolicy::DropOldest));
    runtime
        .run_iteration(
            CycleTime { capture_steady_nanos: 2, ..CycleTime::default() },
            || 2,
            None,
            |captures, _| {
                let payloads: Vec<u8> =
                    captures[0].samples.iter().map(|sample| sample.payload.to_vec()[0]).collect();
                assert_eq!(payloads, [3, 4]);
                assert_eq!(captures[0].work_limit_drops, 2);
                assert_eq!(captures[0].lost_since_capture, 0);
                assert_eq!(captures[0].backlog_samples, 0);
                Ok(Vec::new())
            },
            |_, _| Ok(()),
        )
        .expect("iteration succeeds");
}

#[test]
fn two_bindings_of_one_history_keep_independent_cursors() {
    let shared = history(&[1, 2]);
    let mut runtime = CycleRuntime::new();
    let one = |policy| BindingOptions { max_samples_per_iteration: 1, ..queued(policy) };
    let _ = runtime.add_binding(Arc::clone(&shared), one(QueueOverflowPolicy::DropOldest));
    let _ = runtime.add_binding(shared, one(QueueOverflowPolicy::Carry));
    runtime
        .run_iteration(
            CycleTime { capture_steady_nanos: 2, ..CycleTime::default() },
            || 2,
            None,
            |captures, _| {
                let left: Vec<u8> =
                    captures[0].samples.iter().map(|sample| sample.payload.to_vec()[0]).collect();
                let right: Vec<u8> =
                    captures[1].samples.iter().map(|sample| sample.payload.to_vec()[0]).collect();
                // The first drops its oldest excess, the second carries it.
                assert_eq!(left, [2]);
                assert_eq!(right, [1]);
                assert_eq!(captures[0].work_limit_drops, 1);
                Ok(Vec::new())
            },
            |_, _| Ok(()),
        )
        .expect("iteration succeeds");
    runtime
        .run_iteration(
            CycleTime { capture_steady_nanos: 2, ..CycleTime::default() },
            || 3,
            None,
            |captures, _| {
                assert_eq!(captures[0].samples.len(), 0);
                assert_eq!(captures[1].samples[0].payload.to_vec()[0], 2);
                Ok(Vec::new())
            },
            |_, _| Ok(()),
        )
        .expect("iteration succeeds");
}
