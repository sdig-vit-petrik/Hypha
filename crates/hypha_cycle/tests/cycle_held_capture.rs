//! Held sample, received and delivered counts, and message stamp validity.
#![cfg(test)]

mod common;
use common::{RunIteration, captures};
use hypha_cycle::{
    BindingCapture, BindingOptions, CaptureMode, CycleError, CycleHistory, CycleRuntime, CycleTime,
    InputVerdict, QueueOverflowPolicy,
};

fn latest(silence_nanos: u64) -> BindingOptions {
    BindingOptions {
        mode: CaptureMode::Latest,
        silence_nanos,
        max_samples_per_iteration: 1,
        overflow_policy: QueueOverflowPolicy::Carry,
    }
}

fn queued(max_samples_per_iteration: usize, silence_nanos: u64) -> BindingOptions {
    BindingOptions {
        mode: CaptureMode::Queued,
        silence_nanos,
        max_samples_per_iteration,
        overflow_policy: QueueOverflowPolicy::Carry,
    }
}

fn schedule(instant: i64) -> CycleTime {
    CycleTime { scheduled_nanos: instant, capture_steady_nanos: instant, ..CycleTime::default() }
}

#[test]
fn a_latest_binding_keeps_its_held_sample_when_the_next_capture_is_stale() {
    let mut history = CycleHistory::new(4).expect("valid limits");
    let _ = history.push(&[1], 100, 100);
    let mut binding = BindingCapture::new(&history, CaptureMode::Latest, 1).expect("binding");
    binding.capture(&history, latest(10), 105);
    assert_eq!(binding.held().map(|sample| sample.payload.to_vec()), Some(vec![1]));

    let _ = history.push(&[2], 0, 0);
    binding.capture(&history, latest(10), 200);

    assert_eq!(binding.verdict, InputVerdict::Stale);
    let held = binding.held().expect("held sample survives a stale capture");
    assert_eq!(held.sequence, 0);
    assert_eq!(held.payload.to_vec(), &[1]);
}

#[test]
fn a_stale_sample_never_becomes_the_held_sample() {
    let mut history = CycleHistory::new(4).expect("valid limits");
    let _ = history.push(&[9], 0, 0);
    let mut latest_binding =
        BindingCapture::new(&history, CaptureMode::Latest, 1).expect("binding");
    let mut queued_binding =
        BindingCapture::new(&history, CaptureMode::Queued, 4).expect("binding");

    latest_binding.capture(&history, latest(10), 100);
    queued_binding.capture(&history, queued(4, 10), 100);

    assert_eq!(latest_binding.verdict, InputVerdict::Stale);
    assert_eq!(queued_binding.verdict, InputVerdict::Stale);
    assert!(latest_binding.held().is_none());
    assert!(queued_binding.held().is_none());
}

#[test]
fn the_held_sample_survives_eviction_from_a_history_of_depth_one() {
    let mut history = CycleHistory::new(1).expect("valid limits");
    let _ = history.push(&[1], 100, 100);
    let mut binding = BindingCapture::new(&history, CaptureMode::Latest, 1).expect("binding");
    binding.capture(&history, latest(10), 105);
    assert_eq!(binding.held().map(|sample| sample.sequence), Some(0));

    // A newer stale sample evicts the held sample from the depth-one history.
    let _ = history.push(&[2], 0, 0);
    assert!(history.samples().iter().all(|sample| sample.sequence != 0));
    binding.capture(&history, latest(10), 200);

    let held = binding.held().expect("held sample outlives its eviction");
    assert_eq!(held.payload.to_vec(), &[1]);
}

#[test]
fn a_queued_binding_holds_the_newest_sample_of_a_multi_sample_capture() {
    let mut history = CycleHistory::new(8).expect("valid limits");
    let mut binding = BindingCapture::new(&history, CaptureMode::Queued, 8).expect("binding");
    let _ = history.push(&[1], 1, 1);
    let _ = history.push(&[2], 2, 2);
    let _ = history.push(&[3], 3, 3);

    binding.capture(&history, queued(8, 0), 10);

    assert_eq!(binding.samples.len(), 3);
    let held = binding.held().expect("queued capture holds a sample");
    assert_eq!(held.sequence, 2);
    assert_eq!(held.payload.to_vec(), &[3]);
}

#[test]
fn a_disabled_binding_never_arrives_and_checks_its_options() {
    let mut runtime = CycleRuntime::new();
    assert_eq!(runtime.add_disabled_binding(queued(0, 0)), Err(CycleError::InvalidArgument));
    for options in [latest(0), queued(2, 0)] {
        runtime.add_disabled_binding(options).expect("binding");
    }
    for instant in [10, 20] {
        for seen in captures(&mut runtime, schedule(instant)) {
            assert_eq!(seen.verdict, InputVerdict::NeverArrived);
            assert!(seen.samples.is_empty() && seen.held().is_none());
            assert_eq!((seen.received_total(), seen.counters.overrun_total), (0, 0));
        }
    }
}

#[test]
fn received_total_is_the_accepted_count_at_the_capture_high_water_mark() {
    let mut history = CycleHistory::new(8).expect("valid limits");
    let _ = history.push(&[1], 1, 1);
    let _ = history.push(&[2], 2, 2);
    let _ = history.push(&[3], 3, 3);
    let mut binding = BindingCapture::new(&history, CaptureMode::Latest, 1).expect("binding");
    binding.capture(&history, latest(0), 10);
    assert_eq!(binding.received_total(), 3);

    let _ = history.push(&[4], 4, 4);
    let _ = history.push(&[5], 5, 5);
    assert_eq!(binding.received_total(), 3, "an append after the capture does not change it");

    binding.capture(&history, latest(0), 10);
    assert_eq!(binding.received_total(), 5);
}

#[test]
fn a_queued_capture_counts_the_overwritten_and_the_stale_samples() {
    // History depth two overwrites B and C before the binding reads them. E is stale.
    let mut history = CycleHistory::new(2).expect("valid limits");
    let mut binding = BindingCapture::new(&history, CaptureMode::Queued, 8).expect("binding");

    let _ = history.push(&[1], 100, 100);
    binding.capture(&history, queued(8, 10), 105);
    assert_eq!(binding.samples.len(), 1);

    let _ = history.push(&[2], 100, 100);
    let _ = history.push(&[3], 100, 100);
    let _ = history.push(&[4], 100, 100);
    let _ = history.push(&[5], 0, 0);
    binding.capture(&history, queued(8, 10), 105);

    assert_eq!(binding.lost_since_capture, 2);
    assert_eq!(binding.samples.len(), 1);
    assert_eq!(binding.received_total(), 5);
}

/// A cycle that reads no stamp must not stop at one that ROS time cannot hold.
#[test]
fn a_step_runs_with_any_message_stamp_and_is_told_whether_it_is_valid() {
    let last = i64::from(u32::MAX) * 1_000_000_000 + 999_999_999;
    let cases = [
        (Some(1_500_000_000), true),
        (Some(0), true),
        (Some(last), true),
        (Some(last + 1), false),
        (Some(-1), false),
        (None, false),
    ];
    for (stamp, valid) in cases {
        let mut seen = None;
        let step = |_: &[BindingCapture], time: CycleTime| {
            seen = Some((time.message_stamp_nanos, time.message_stamp_valid));
            Ok(Vec::new())
        };
        let mut runtime = CycleRuntime::new();
        let result = runtime.run_iteration(schedule(10), || 10, stamp, step, |_, _| Ok(()));
        assert_eq!((result, seen), (Ok(()), Some((stamp, valid))));
    }
}

/// A reader may reject a sample before the binding captured anything: there is no
/// judgement to repeat, so the binding is as it was.
#[test]
fn a_rejection_before_the_first_capture_leaves_the_binding_unjudged() {
    let mut history = CycleHistory::new(4).expect("valid limits");
    let sequence = history.push(&[1], 100, 100);
    let mut binding = BindingCapture::new(&history, CaptureMode::Latest, 1).expect("binding");
    assert!(history.reject(sequence));
    binding.reject(&history, sequence);
    assert_eq!(binding.verdict, InputVerdict::NeverArrived);
    assert_eq!((binding.received_total(), binding.stale()), (0, false));
    assert!(binding.samples.is_empty() && binding.held().is_none());
}
