//! The input rules of a headless step cycle (`HyphaStepCycle`, what
//! `hypha::testing::StepHarness` drives), decided once here on ports with no table and no
//! time limit: what a step reads after a delivery, a direct state setter or a replaced
//! batch, and what a step that cannot run reports. The C++ harness keeps its wiring cases.
#![cfg(test)]

#[path = "common/harness.rs"]
mod harness;

use harness::StepOnce;
use hypha_node::safe::{
    Error, HyphaStepCycle, StepInputSpec, image_binding, image_sample, step_cycle_create,
};
use hypha_node::{
    HYPHA_CYCLE_VERDICT_NEVER_ARRIVED, HYPHA_CYCLE_VERDICT_STALE, HYPHA_CYCLE_VERDICT_USABLE,
    HyphaCycleBindingOptions, HyphaCycleBindingView, HyphaCycleInputMode,
};

const MS: i64 = 1_000_000;
const FAULT_STAGNANT: u32 = 2;

/// A cycle with one enabled input of `mode` that reads no table.
fn cycle(mode: HyphaCycleInputMode) -> HyphaStepCycle {
    let mut cycle = step_cycle_create(None, false);
    let spec = StepInputSpec {
        options: HyphaCycleBindingOptions {
            mode: mode as u32,
            max_samples_per_iteration: 4,
            optional: 0,
        },
        port_name: "",
        from_param: false,
        optional_topic: false,
        unsupervised: false,
    };
    assert_eq!(cycle.bind_input(spec).expect("input"), (0, true));
    cycle
}

/// What one step at `now` saw of input 0: its view and the payloads of its samples.
fn step(cycle: &mut HyphaStepCycle, now: i64) -> (HyphaCycleBindingView, Vec<Vec<u8>>) {
    let mut seen = None;
    cycle
        .step(now, |image, _emission, _at_deadline| {
            let view = image_binding(image, 0).expect("view");
            let samples = (0..view.health.capture.sample_count)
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

fn verdict(view: &HyphaCycleBindingView) -> u32 {
    view.health.capture.verdict
}

#[test]
fn an_input_never_arrived_until_a_delivery_and_is_then_usable() {
    let mut cycle = cycle(HyphaCycleInputMode::Latest);
    assert_eq!(verdict(&step(&mut cycle, MS).0), HYPHA_CYCLE_VERDICT_NEVER_ARRIVED);

    assert_eq!(cycle.deliver_input(0, &[b"a"], MS).expect("deliver"), 0);
    let (view, _) = step(&mut cycle, 2 * MS);
    assert_eq!(verdict(&view), HYPHA_CYCLE_VERDICT_USABLE);
    assert_eq!((view.held.received_total, view.held.has_held, view.ok), (1, 1, 1));
}

#[test]
fn a_queued_delivery_replaces_the_batch_no_step_has_read() {
    let mut cycle = cycle(HyphaCycleInputMode::Queued);
    cycle.deliver_input(0, &[b"old-1", b"old-2"], MS).expect("first");
    cycle.deliver_input(0, &[b"new"], MS).expect("second");
    assert_eq!(step(&mut cycle, 2 * MS).1, vec![b"new".to_vec()]);
    // A batch a step has read is not read again.
    assert!(step(&mut cycle, 3 * MS).1.is_empty());
}

#[test]
fn a_forced_stale_keeps_the_held_value_until_the_next_delivery() {
    let mut cycle = cycle(HyphaCycleInputMode::Latest);
    cycle.deliver_input(0, &[b"a"], MS).expect("deliver");
    step(&mut cycle, 2 * MS);

    let set = cycle.set_input_stale(0).expect("stale");
    assert_eq!((verdict(&set), set.held.has_held), (HYPHA_CYCLE_VERDICT_STALE, 1));
    let (view, _) = step(&mut cycle, 3 * MS);
    assert_eq!((verdict(&view), view.held.has_held, view.ok), (HYPHA_CYCLE_VERDICT_STALE, 1, 0));

    cycle.deliver_input(0, &[b"b"], 3 * MS).expect("deliver");
    assert_eq!(verdict(&step(&mut cycle, 4 * MS).0), HYPHA_CYCLE_VERDICT_USABLE);
}

#[test]
fn a_reset_to_never_arrived_zeroes_the_counters() {
    let mut cycle = cycle(HyphaCycleInputMode::Latest);
    cycle.set_input_usable(0, &[b"a"]).expect("usable");
    assert_eq!(step(&mut cycle, MS).0.held.received_total, 1);

    let set = cycle.set_input_never_arrived(0).expect("reset");
    assert_eq!(verdict(&set), HYPHA_CYCLE_VERDICT_NEVER_ARRIVED);
    let (view, _) = step(&mut cycle, 2 * MS);
    assert_eq!(verdict(&view), HYPHA_CYCLE_VERDICT_NEVER_ARRIVED);
    assert_eq!((view.held.received_total, view.held.has_held), (0, 0));
}

#[test]
fn a_forced_stagnant_fault_stands_until_it_is_cleared() {
    let mut cycle = cycle(HyphaCycleInputMode::Latest);
    cycle.set_input_usable(0, &[b"a"]).expect("usable");
    cycle.set_input_stagnant(0, true).expect("stagnant");
    let (view, _) = step(&mut cycle, MS);
    assert_eq!((view.supervision.faults & FAULT_STAGNANT, view.ok), (FAULT_STAGNANT, 0));

    cycle.set_input_stagnant(0, false).expect("clear");
    let (view, _) = step(&mut cycle, 2 * MS);
    assert_eq!((view.supervision.faults & FAULT_STAGNANT, view.ok), (0, 1));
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
    assert_eq!(verdict(&step(&mut cycle, MS).0), HYPHA_CYCLE_VERDICT_USABLE);
}

#[test]
fn a_disabled_input_refuses_every_delivery_and_state_control_but_a_reset() {
    // An optional port that reads its topic from a table, with no configuration loaded, is
    // disabled: bound, but wired to nothing.
    let mut cycle = step_cycle_create(None, false);
    let spec = StepInputSpec {
        options: HyphaCycleBindingOptions {
            mode: HyphaCycleInputMode::Latest as u32,
            max_samples_per_iteration: 4,
            optional: 0,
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
    assert_eq!(verdict(&reset), HYPHA_CYCLE_VERDICT_NEVER_ARRIVED);
}
