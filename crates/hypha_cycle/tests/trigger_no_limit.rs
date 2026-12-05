//! A trigger port without a silence limit is never marked stale by a fallback step.

#![expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "a test asserts on known values and fails loudly"
)]

mod common;
use common::RunIteration;
use hypha_cycle::{
    BindingCapture, BindingOptions, CaptureMode, CycleHistory, CycleRuntime, CycleTime,
    InputVerdict, QueueOverflowPolicy, SupervisionLimits, TriggerPorts, TriggerStep,
};
use std::sync::{Arc, Mutex};

/// A queued trigger binding over one sample stamped 10, with `silence_nanos` as its limit.
fn runtime(silence_nanos: u64) -> CycleRuntime {
    let history = Arc::new(Mutex::new(CycleHistory::new(4).expect("valid history")));
    history.lock().expect("history").push(&[1], 10, 10);
    let mut runtime = CycleRuntime::new();
    let options = BindingOptions {
        mode: CaptureMode::Queued,
        silence_nanos,
        max_samples_per_iteration: 1,
        overflow_policy: QueueOverflowPolicy::DropOldest,
    };
    let index = runtime.add_binding(history, options).expect("binding");
    runtime.set_trigger(index as usize).expect("trigger");
    runtime
}

/// One replay step at `cut` with `trigger`; what the binding saw.
fn step(runtime: &mut CycleRuntime, cut: u64, trigger: TriggerStep) -> BindingCapture {
    let time = CycleTime {
        scheduled_nanos: i64::try_from(cut).expect("small"),
        replay_cut_nanos: Some(cut),
        trigger_step: Some(trigger),
        ..CycleTime::default()
    };
    let mut seen = None;
    runtime
        .run_iteration(
            time,
            || time.scheduled_nanos,
            None,
            |captures, _| {
                seen = Some(captures[0].clone());
                Ok(Vec::new())
            },
            |_, _| Ok(()),
        )
        .expect("iteration succeeds");
    seen.expect("the step ran")
}

fn due() -> TriggerStep {
    TriggerStep::Fallback { due: TriggerPorts::of([0]).expect("fits") }
}

#[test]
fn a_fallback_step_leaves_a_trigger_without_a_limit_usable() {
    let mut runtime = runtime(0);
    let _ = step(&mut runtime, 10, TriggerStep::Sample { port: 0 });
    let seen = step(&mut runtime, 1_000_000, due());
    assert!(!seen.stale());
    assert_eq!(seen.verdict, InputVerdict::Usable);
}

#[test]
fn a_fallback_step_makes_a_trigger_with_a_limit_stale() {
    let mut runtime = runtime(100);
    runtime
        .set_supervision(0, SupervisionLimits { silence_nanos: 100, stagnation_nanos: 0 })
        .expect("supervision");
    let _ = step(&mut runtime, 10, TriggerStep::Sample { port: 0 });
    let seen = step(&mut runtime, 50, due());
    assert!(seen.stale(), "the schedule found the port silent, whatever the capture clock reads");
    assert_eq!(seen.verdict, InputVerdict::Stale);
}
