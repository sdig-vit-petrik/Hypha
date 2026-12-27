//! What a step of a headless step cycle (`HyphaStepCycle`, what
//! `hypha::testing::StepHarness` drives) stages and asks for: lent and reserved messages, the
//! first emission error, which latches, the wake-up of a triggered step, a sample the step
//! rejects, and the port tables a bind reads. The budget of a step is tested in `hypha_cycle`;
//! the live cycle's emissions in `tests/runtime/cycle_steps.rs`.
#![cfg(test)]

#[path = "common/harness.rs"]
mod harness;

use harness::StepOnce;
use hypha_node::safe::{
    self, Error, HyphaConfig, HyphaStepCycle, StepInputSpec, StepOutputSpec, config_create,
    emission_commit, emission_lend, emission_reserve, emission_send, emission_set_deadline,
    image_binding, image_held, image_reject_sample, step_cycle_create,
};
use hypha_node::{HyphaCycleBindingOptions, HyphaCycleInputMode};

const MS: i64 = 1_000_000;

/// A cycle of `triggered` kind with one output of `per_step` messages that reads no table.
fn with_output(triggered: bool, per_step: u32) -> HyphaStepCycle {
    let mut cycle = step_cycle_create(None, triggered);
    let output = StepOutputSpec {
        max_messages_per_step: per_step,
        port_name: "",
        from_param: false,
        optional_topic: false,
    };
    assert_eq!(cycle.bind_output(output).expect("output"), (0, true));
    cycle
}

/// The input spec of a `Latest` input on port `port_name` that reads no topic key.
fn latest_input(port_name: &str) -> StepInputSpec<'_> {
    StepInputSpec {
        options: HyphaCycleBindingOptions {
            mode: HyphaCycleInputMode::Latest,
            max_samples_per_iteration: 4,
            optional: false,
        },
        port_name,
        from_param: false,
        optional_topic: false,
        unsupervised: false,
    }
}

/// A configuration loaded from the parameter file text `parameters`.
fn config(parameters: &str) -> HyphaConfig {
    let path = std::env::temp_dir().join(format!("{}.toml", hypha_testkit::unique_name("emit")));
    std::fs::write(&path, parameters).expect("the parameter file");
    let loaded = config_create(path.to_str());
    std::fs::remove_file(&path).expect("the parameter file goes");
    loaded.expect("a configuration")
}

#[test]
fn the_first_emission_error_latches_and_refuses_every_later_lend_send_and_commit() {
    let mut cycle = with_output(false, 4);
    let mut answers = Vec::new();
    let result = cycle.step(MS, |_image, emission, _at_deadline| {
        let (token, _bytes) = emission_lend(emission, 0, 4).expect("a loan");
        // A second reservation before the commit latches `InvalidState`.
        let first = emission_reserve(emission, 0, 1).map(drop);
        let second = emission_reserve(emission, 0, 1).map(drop);
        answers.extend([
            first,
            second,
            emission_lend(emission, 0, 4).map(|_| ()),
            emission_send(emission, token, 4),
            emission_commit(emission),
        ]);
        true
    });
    let latched = Err(Error::InvalidState);
    assert_eq!(answers, [Ok(()), latched, latched, latched, latched]);
    assert_eq!(result, latched, "the step reports the latched error");
}

#[test]
fn a_failed_step_sends_nothing_and_the_next_step_sends_again() {
    let mut cycle = with_output(false, 2);
    let stage = |cycle: &mut HyphaStepCycle, now: i64, succeeds: bool| {
        cycle.step(now, |_image, emission, _at_deadline| {
            let (token, bytes) = emission_lend(emission, 0, 1).expect("a loan");
            bytes.fill(7);
            emission_send(emission, token, 1).expect("sent");
            succeeds
        })
    };
    assert_eq!(stage(&mut cycle, MS, false), Err(Error::ApplicationFailed));
    assert!(cycle.sent_outputs(0).expect("output").is_empty());
    stage(&mut cycle, 2 * MS, true).expect("the next step");
    assert_eq!(cycle.sent_outputs(0).expect("output"), [vec![7_u8]]);
    assert_eq!(cycle.sent_outputs(1), Err(Error::InvalidArgument), "the cycle has one output");
}

#[test]
fn a_send_longer_than_its_loan_is_refused_and_gives_the_loan_and_its_count_back() {
    // One message a step: a lend after the refused send fits only if the count came back.
    let mut cycle = with_output(false, 1);
    let mut answers = Vec::new();
    cycle
        .step(MS, |_image, emission, _at_deadline| {
            let (token, _bytes) = emission_lend(emission, 0, 4).expect("a loan");
            answers.push(emission_send(emission, token, 5));
            // The loan went with the refusal: its token holds nothing.
            answers.push(emission_send(emission, token, 4));
            let (again, _bytes) = emission_lend(emission, 0, 4).expect("the count came back");
            answers.push(emission_send(emission, again, 3));
            true
        })
        .expect("the step");
    let refused = Err(Error::InvalidArgument);
    assert_eq!(answers, [refused, refused, Ok(())]);
    assert_eq!(cycle.sent_outputs(0).expect("output"), [vec![0_u8; 3]]);
}

#[test]
fn a_message_the_allocator_cannot_hold_is_refused_with_resource_limit() {
    let mut cycle = with_output(false, 1);
    // A lend that cannot allocate is no lost message: it gives its count back and latches
    // nothing, so the next lend fits.
    let mut lend = None;
    cycle
        .step(MS, |_image, emission, _at_deadline| {
            let refused = emission_lend(emission, 0, usize::MAX).map(|_| ());
            let (token, _bytes) = emission_lend(emission, 0, 2).expect("the count came back");
            lend = Some((refused, emission_send(emission, token, 2)));
            true
        })
        .expect("a lend that failed latches nothing");
    assert_eq!(lend, Some((Err(Error::ResourceLimit), Ok(()))));

    // A reserve that cannot allocate latches, and the step reports it.
    let mut reserve = None;
    let result = cycle.step(2 * MS, |_image, emission, _at_deadline| {
        let first = emission_reserve(emission, 0, usize::MAX).map(drop);
        reserve = Some((first, emission_commit(emission)));
        true
    });
    let limit = Err(Error::ResourceLimit);
    assert_eq!(reserve, Some((limit, limit)));
    assert_eq!(result, limit);
}

#[test]
fn a_triggered_step_asks_for_a_wakeup_and_withdraws_it() {
    let mut cycle = step_cycle_create(None, true);
    cycle
        .step(MS, |_image, emission, _at_deadline| {
            emission_set_deadline(emission, Some(5 * MS)).expect("a triggered step may ask");
            true
        })
        .expect("a step");
    assert_eq!(cycle.deadline(), Some(5 * MS));
    cycle
        .step(2 * MS, |_image, emission, at_deadline| {
            assert!(!at_deadline, "the deadline is not due");
            emission_set_deadline(emission, None).expect("a triggered step may withdraw");
            true
        })
        .expect("a step");
    assert_eq!(cycle.deadline(), None, "the ask is dropped");

    // A wake-up that is due runs its step at the deadline, once.
    cycle
        .step(3 * MS, |_image, emission, _at_deadline| {
            emission_set_deadline(emission, Some(5 * MS)).expect("a triggered step may ask");
            true
        })
        .expect("a step");
    cycle
        .step(6 * MS, |_image, _emission, at_deadline| {
            assert!(at_deadline, "the deadline is due");
            true
        })
        .expect("the step at the deadline");
    assert_eq!(cycle.deadline(), None, "the step at it clears it");

    // A rate cycle has no wake-up to ask for.
    let mut rate = step_cycle_create(None, false);
    let mut asked = None;
    rate.step(MS, |_image, emission, _at_deadline| {
        asked = Some(emission_set_deadline(emission, Some(5 * MS)));
        true
    })
    .expect("a step");
    assert_eq!(asked, Some(Err(Error::InvalidState)));
    assert_eq!(rate.deadline(), None);
}

#[test]
fn a_sample_a_step_rejects_stays_rejected_in_the_steps_after_it() {
    let mut cycle = step_cycle_create(None, false);
    assert_eq!(cycle.bind_input(latest_input("")).expect("input"), (0, true));
    cycle.deliver_input(0, &[b"a"], MS).expect("a");
    cycle.step(2 * MS, |_image, _emission, _at_deadline| true).expect("a step takes a");
    cycle.deliver_input(0, &[b"b"], 2 * MS).expect("b");

    let mut rejected = None;
    cycle
        .step(3 * MS, |image, _emission, _at_deadline| {
            let newest = image_held(image, 0).expect("a held sample").sequence;
            // A sequence the step does not hold is not there to reject.
            let unknown = image_reject_sample(image, 0, newest + 100).map(|_| ());
            let view = image_reject_sample(image, 0, newest).expect("the newest is held");
            rejected = Some((newest, unknown, view.capture.unwrap_or_default().held_sequence));
            true
        })
        .expect("the step that rejects");
    let (newest, unknown, in_step) = rejected.expect("the step ran");
    assert_eq!((newest, unknown), (1, Err(Error::NotAvailable)));
    assert_eq!(in_step, Some(0), "the step holds the sample before the rejected one");

    // The runtime applied the rejection when the step ended: before any next capture, its
    // view of the input holds the older sample too.
    let between = cycle.set_input_stale(0).expect("the view between steps");
    assert_eq!(between.capture.unwrap_or_default().held_sequence, Some(0));

    // No delivery since: the next step still holds the older sample, not the rejected one.
    let mut next = None;
    cycle
        .step(4 * MS, |image, _emission, _at_deadline| {
            let view = image_binding(image, 0).expect("view");
            next = Some(view.capture.unwrap_or_default().held_sequence);
            true
        })
        .expect("the next step");
    assert_eq!(next, Some(Some(0)));
}

#[test]
fn a_port_table_that_cannot_be_read_fails_the_bind_or_the_silence_lookup() {
    // An output whose `topic` is no text.
    let table = config("[ports.outputs.out]\ntopic = 5\n");
    let mut cycle = step_cycle_create(Some(&table), false);
    let output = StepOutputSpec {
        max_messages_per_step: 1,
        port_name: "out",
        from_param: true,
        optional_topic: true,
    };
    assert_eq!(cycle.bind_output(output).err(), Some(Error::InvalidSchema));

    // An input whose `silence_ms` is no number.
    let table = config("[ports.inputs.speed]\nsilence_ms = \"fast\"\n");
    let mut cycle = step_cycle_create(Some(&table), false);
    assert_eq!(cycle.bind_input(latest_input("speed")).expect("input"), (0, true));
    assert_eq!(cycle.input_silence_nanos(0), Err(Error::InvalidArgument));
    let reason = safe::last_error();
    assert!(
        reason.contains("ports.inputs.speed.silence_ms") && reason.contains("another type"),
        "{reason}"
    );
}
