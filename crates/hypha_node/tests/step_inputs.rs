//! The input rules of a headless step cycle (`HyphaStepCycle`, what
//! `hypha::testing::StepHarness` drives), decided once here on ports with no table and no
//! time limit: what a step reads after a delivery, a direct state setter or a replaced
//! batch, and what a step that cannot run reports. The C++ harness keeps its wiring cases.
#![cfg(test)]

#[path = "common/harness.rs"]
mod harness;

use harness::StepOnce;
use hypha_node::safe::{
    Error, HyphaStepCycle, StepInputSpec, clock_disable_sim_time, clock_enable_sim_time,
    clock_now_nanos, image_binding, image_sample, step_cycle_create,
};
use hypha_node::{
    HyphaCycleBindingOptions, HyphaCycleInputMode, InputCapture, InputState, InputVerdict,
};

const MS: i64 = 1_000_000;

/// A cycle with one enabled input of `mode` that reads no table.
fn cycle(mode: HyphaCycleInputMode) -> HyphaStepCycle {
    let mut cycle = step_cycle_create(None, false);
    let spec = StepInputSpec {
        options: HyphaCycleBindingOptions { mode, max_samples_per_iteration: 4, optional: false },
        port_name: "",
        from_param: false,
        optional_topic: false,
        unsupervised: false,
    };
    assert_eq!(cycle.bind_input(spec).expect("input"), (0, true));
    cycle
}

/// What one step at `now` saw of input 0: its view and the payloads of its samples.
fn step(cycle: &mut HyphaStepCycle, now: i64) -> (InputState, Vec<Vec<u8>>) {
    let mut seen = None;
    cycle
        .step(now, |image, _emission, _at_deadline| {
            let view = image_binding(image, 0).expect("view");
            let samples = (0..view.capture.unwrap_or_default().sample_count)
                .map(|at| {
                    image_sample(image, 0, at).expect("sample").payload.with_bytes(<[u8]>::to_vec)
                })
                .collect();
            seen = Some((view, samples));
            true
        })
        .expect("step");
    seen.expect("the step ran")
}

fn capture(view: &InputState) -> InputCapture {
    view.capture.unwrap_or_default()
}

fn verdict(view: &InputState) -> InputVerdict {
    capture(view).verdict
}

#[test]
fn an_input_never_arrived_until_a_delivery_and_is_then_usable() {
    let mut cycle = cycle(HyphaCycleInputMode::Latest);
    assert_eq!(verdict(&step(&mut cycle, MS).0), InputVerdict::NeverArrived);

    assert_eq!(cycle.deliver_input(0, &[b"a"], MS).expect("deliver"), 0);
    let (view, _) = step(&mut cycle, 2 * MS);
    assert_eq!(verdict(&view), InputVerdict::Usable);
    let held = capture(&view);
    assert_eq!((held.received_total, held.held_sequence.is_some(), held.ok), (1, true, true));
}

#[test]
fn a_queued_delivery_replaces_the_batch_no_step_has_read() {
    let mut cycle = cycle(HyphaCycleInputMode::Queued);
    cycle.deliver_input(0, &[b"old-1", b"old-2"], MS).expect("first");
    cycle.deliver_input(0, &[b"new"], MS).expect("second");
    assert_eq!(step(&mut cycle, 2 * MS).1, vec![b"new".to_vec()]);
    // The same for a state set twice: the delivery after it is read.
    cycle.set_input_usable(0, &[b"old"]).expect("first");
    cycle.set_input_usable(0, &[b"set"]).expect("second");
    let (view, read) = step(&mut cycle, 2 * MS);
    assert_eq!((read, view.loss.total()), (vec![b"set".to_vec()], 0));
    cycle.set_input_usable(0, &[b"next"]).expect("third");
    assert_eq!(step(&mut cycle, 2 * MS).1, vec![b"next".to_vec()]);
    // A batch a step has read is not read again.
    assert!(step(&mut cycle, 3 * MS).1.is_empty());
}

#[test]
fn a_forced_stale_keeps_the_held_value_until_the_next_delivery() {
    let mut cycle = cycle(HyphaCycleInputMode::Latest);
    cycle.deliver_input(0, &[b"a"], MS).expect("deliver");
    step(&mut cycle, 2 * MS);

    let set = cycle.set_input_stale(0).expect("stale");
    assert_eq!((verdict(&set), capture(&set).held_sequence.is_some()), (InputVerdict::Stale, true));
    let (view, _) = step(&mut cycle, 3 * MS);
    assert_eq!(
        (verdict(&view), capture(&view).held_sequence.is_some(), capture(&view).ok),
        (InputVerdict::Stale, true, false)
    );

    cycle.deliver_input(0, &[b"b"], 3 * MS).expect("deliver");
    assert_eq!(verdict(&step(&mut cycle, 4 * MS).0), InputVerdict::Usable);
}

#[test]
fn a_reset_to_never_arrived_zeroes_the_counters() {
    let mut cycle = cycle(HyphaCycleInputMode::Latest);
    cycle.set_input_usable(0, &[b"a"]).expect("usable");
    assert_eq!(capture(&step(&mut cycle, MS).0).received_total, 1);

    let set = cycle.set_input_never_arrived(0).expect("reset");
    assert_eq!(verdict(&set), InputVerdict::NeverArrived);
    let (view, _) = step(&mut cycle, 2 * MS);
    assert_eq!(verdict(&view), InputVerdict::NeverArrived);
    assert_eq!((capture(&view).received_total, capture(&view).held_sequence), (0, None));
}

#[test]
fn a_forced_stagnant_fault_stands_until_it_is_cleared() {
    let mut cycle = cycle(HyphaCycleInputMode::Latest);
    cycle.set_input_usable(0, &[b"a"]).expect("usable");
    cycle.set_input_stagnant(0, true).expect("stagnant");
    let (view, _) = step(&mut cycle, MS);
    assert_eq!((capture(&view).stagnant, capture(&view).ok), (true, false));

    cycle.set_input_stagnant(0, false).expect("clear");
    let (view, _) = step(&mut cycle, 2 * MS);
    assert_eq!((capture(&view).stagnant, capture(&view).ok), (false, true));
}

#[test]
fn an_unknown_input_is_refused_by_every_control() {
    let mut cycle = cycle(HyphaCycleInputMode::Latest);
    assert_eq!(cycle.deliver_input(1, &[b"a"], MS), Err(Error::InvalidArgument));
    assert_eq!(cycle.set_input_usable(1, &[b"a"]).err(), Some(Error::InvalidArgument));
    assert_eq!(cycle.set_input_stale(1).err(), Some(Error::InvalidArgument));
    assert_eq!(cycle.set_input_never_arrived(1).err(), Some(Error::InvalidArgument));
    assert_eq!(cycle.set_input_stagnant(1, true).err(), Some(Error::InvalidArgument));
    assert_eq!(cycle.input_silence_nanos(1), Err(Error::InvalidArgument));
}

#[test]
fn a_step_that_cannot_run_is_an_error_and_not_a_silent_success() {
    let mut cycle = cycle(HyphaCycleInputMode::Latest);
    let mut ran = false;
    // A time before the epoch is no capture time: the step body does not run.
    let result = cycle.step(-MS, |_image, _emission, _at_deadline| {
        ran = true;
        true
    });
    assert!(!ran);
    assert_eq!(result, Err(Error::InvalidArgument));
}

#[test]
fn a_delivery_sent_before_the_epoch_is_taken_as_sent_at_zero() {
    let mut cycle = cycle(HyphaCycleInputMode::Latest);
    assert_eq!(cycle.deliver_input(0, &[b"a"], -MS), Ok(0));
    assert_eq!(verdict(&step(&mut cycle, MS).0), InputVerdict::Usable);
}

#[test]
fn a_disabled_input_refuses_every_delivery_and_state_control_but_a_reset() {
    // An optional port that reads its topic from a table, with no configuration loaded, is
    // disabled: bound, but wired to nothing.
    let mut cycle = step_cycle_create(None, false);
    let spec = StepInputSpec {
        options: HyphaCycleBindingOptions {
            mode: HyphaCycleInputMode::Latest,
            max_samples_per_iteration: 4,
            optional: false,
        },
        port_name: "speed",
        from_param: true,
        optional_topic: true,
        unsupervised: false,
    };
    assert_eq!(cycle.bind_input(spec).expect("input"), (0, false));
    assert_eq!(cycle.deliver_input(0, &[b"a"], MS), Err(Error::InvalidState));
    let disabled = Some(Error::InvalidState);
    assert_eq!(cycle.set_input_usable(0, &[b"a"]).err(), disabled);
    assert_eq!(cycle.set_input_stale(0).err(), disabled);
    assert_eq!(cycle.set_input_stagnant(0, true).err(), disabled);
    let reset = cycle.set_input_never_arrived(0).expect("a reset is allowed");
    assert_eq!(verdict(&reset), InputVerdict::NeverArrived);
}

#[test]
fn a_sample_stamped_after_the_step_waits_until_the_step_reaches_it() {
    let mut cycle = cycle(HyphaCycleInputMode::Queued);
    cycle.deliver_input(0, &[b"soon", b"later"], 5 * MS).expect("deliver");
    assert!(step(&mut cycle, 2 * MS).1.is_empty(), "stamped after the step: not there yet");
    // A step at the stamp takes both; none is read twice.
    assert_eq!(step(&mut cycle, 5 * MS).1, vec![b"soon".to_vec(), b"later".to_vec()]);
    assert!(step(&mut cycle, 6 * MS).1.is_empty());
}

#[test]
fn a_step_reads_its_own_time_and_not_the_simulated_time_of_the_process() {
    clock_enable_sim_time(77 * MS).expect("simulated time");
    let mut cycle = cycle(HyphaCycleInputMode::Latest);
    let mut inside = None;
    cycle
        .step(3 * MS, |_image, _emission, _at_deadline| {
            inside = Some(clock_now_nanos());
            true
        })
        .expect("step");
    assert_eq!(inside, Some(3 * MS));
    assert_eq!(clock_now_nanos(), 77 * MS, "the process's time is back after the step");
    clock_disable_sim_time();
}
