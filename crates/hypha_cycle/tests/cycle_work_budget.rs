//! The sample budget of a queued binding: what it drops or carries, counted apart from what
//! the history lost.
#![cfg(test)]

mod common;
use common::captures;
use hypha_cycle::{
    BindingCapture, BindingOptions, CaptureMode, CycleHistory, CycleRuntime, CycleTime,
    PinnedBytes, PinnedPayload, QueueOverflowPolicy, SampleOrigin,
};
use std::sync::{Arc, Mutex};

fn queued(
    max_samples_per_iteration: usize,
    overflow_policy: QueueOverflowPolicy,
) -> BindingOptions {
    BindingOptions {
        mode: CaptureMode::Queued,
        silence_nanos: 0,
        max_samples_per_iteration,
        overflow_policy,
    }
}

fn step(runtime: &mut CycleRuntime) -> Vec<BindingCapture> {
    captures(runtime, CycleTime { capture_steady_nanos: 2, ..CycleTime::default() })
}

fn payloads(capture: &BindingCapture) -> Vec<u8> {
    capture.samples.iter().flat_map(|sample| sample.payload.to_vec()).collect()
}

#[test]
fn dropping_the_oldest_keeps_the_newest_and_counts_apart_from_an_eviction() {
    // The sequences wrap between the first and the third sample.
    let history = CycleHistory::with_initial_sequence(4, u64::MAX - 1).expect("history");
    let history = Arc::new(Mutex::new(history));
    let push = |value: u8| history.lock().expect("history lock").push(&[value], 1, 1);
    let mut runtime = CycleRuntime::new();
    let options = queued(2, QueueOverflowPolicy::DropOldest);
    runtime.add_binding(Arc::clone(&history), options).expect("binding");

    // The history of four evicts 1; the budget of two drops 2 and 3.
    for value in 1..=5 {
        push(value);
    }
    let seen = &step(&mut runtime)[0];
    assert_eq!(payloads(seen), [4, 5]);
    assert_eq!((seen.lost_since_capture, seen.counters.overrun_total), (1, 1));
    assert_eq!((seen.work_limit_drops, seen.counters.work_limit_drops_total), (2, 2));

    push(6);
    let seen = &step(&mut runtime)[0];
    assert_eq!(payloads(seen), [6]);
    assert_eq!((seen.lost_since_capture, seen.counters.overrun_total), (0, 1));
    assert_eq!((seen.work_limit_drops, seen.counters.work_limit_drops_total), (0, 2));
}

#[test]
fn two_bindings_of_one_history_drop_or_carry_on_their_own() {
    let mut history = CycleHistory::new(16).expect("history");
    history.push(&[1], 1, 1);
    history.push(&[2], 1, 1);
    let history = Arc::new(Mutex::new(history));
    let mut runtime = CycleRuntime::new();
    for policy in [QueueOverflowPolicy::DropOldest, QueueOverflowPolicy::Carry] {
        runtime.add_binding(Arc::clone(&history), queued(1, policy)).expect("binding");
    }
    let seen = step(&mut runtime);
    assert_eq!([payloads(&seen[0]), payloads(&seen[1])], [[2], [1]]);
    assert_eq!([seen[0].work_limit_drops, seen[1].work_limit_drops], [1, 0]);
    let seen = step(&mut runtime);
    assert_eq!([payloads(&seen[0]), payloads(&seen[1])], [vec![], vec![2]]);
}

/// The bytes of a sample in its transport slot.
struct Slot;

impl PinnedBytes for Slot {
    fn bytes(&self) -> &[u8] {
        &[]
    }
}

/// A slot goes back once every queued binding took its sample ([`hypha_cycle::PinLedger`]).
#[test]
fn a_dropped_sample_counts_as_taken_so_its_slot_goes_back() {
    let mut history = CycleHistory::new(4).expect("history");
    let mut binding = BindingCapture::new(&history, CaptureMode::Queued, 1).expect("binding");
    let pins = [(); 3].map(|()| PinnedPayload::new(Box::new(Slot)));
    for pin in &pins {
        history.push_pinned(Arc::clone(pin), 1, 1, SampleOrigin::default());
    }
    binding.capture(&history, queued(1, QueueOverflowPolicy::DropOldest), 2);
    assert_eq!((binding.work_limit_drops, binding.samples.len()), (2, 1));
    assert_eq!(pins.map(|pin| pin.taken()), [1, 1, 1]);
}
