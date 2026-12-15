//! Ordered output emission validation for one cycle iteration.
#![cfg(test)]

mod common;
use common::{RunIteration, TestError};
use hypha_cycle::{CycleError, CycleRuntime, CycleTime, StagedMessage};

fn runtime(output_count: usize, per_output_limit: u32, payload_limit: usize) -> CycleRuntime {
    let mut runtime = CycleRuntime::new();
    for _ in 0..output_count {
        let added = runtime.add_output(payload_limit, per_output_limit);
        assert!(added.is_ok(), "output binding failed: {added:?}");
    }
    runtime
}

/// The `(output, payload length)` pairs a step stages.
type Staged = Vec<(u32, usize)>;

fn time() -> CycleTime {
    CycleTime { scheduled_nanos: 1, capture_steady_nanos: 1, ..CycleTime::default() }
}

#[test]
fn sparse_repeated_emissions_keep_callback_order() {
    let mut runtime = runtime(3, 2, 8);
    let mut sent = Vec::new();
    let result = runtime.run_iteration(
        time(),
        || 1,
        Some(0),
        |_, _| Ok(vec![(1, vec![11]), (0, vec![21]), (1, vec![12])]),
        |index, payload| {
            sent.push((index, payload.to_vec()));
            Ok(())
        },
    );

    assert_eq!(result, Ok(()));
    assert_eq!(sent, [(1, vec![11]), (0, vec![21]), (1, vec![12])]);
    assert_eq!(runtime.health().output_attempts, 3);
}

#[test]
fn empty_emission_list_is_a_valid_step() {
    let mut runtime = runtime(2, 1, 8);
    let mut send_count = 0;
    let result = runtime.run_iteration(
        time(),
        || 1,
        Some(0),
        |_, _| Ok(Vec::new()),
        |_, _| {
            send_count += 1;
            Ok(())
        },
    );

    assert_eq!(result, Ok(()));
    assert_eq!(send_count, 0);
    assert_eq!(runtime.health().output_attempts, 0);
}

#[test]
fn invalid_later_output_refuses_all_emissions() {
    let mut runtime = runtime(1, 2, 8);
    let mut send_count = 0;
    let result = runtime.run_iteration(
        time(),
        || 1,
        Some(0),
        |_, _| Ok(vec![(0, vec![1]), (1, vec![2])]),
        |_, _| {
            send_count += 1;
            Ok(())
        },
    );

    assert_eq!(result, Err(TestError::Cycle(CycleError::InvalidArgument)));
    assert_eq!(send_count, 0);
    assert_eq!(runtime.health().output_attempts, 0);
}

#[test]
fn oversized_later_payload_refuses_all_emissions() {
    let mut runtime = runtime(2, 2, 1);
    let mut send_count = 0;
    let result = runtime.run_iteration(
        time(),
        || 1,
        Some(0),
        |_, _| Ok(vec![(0, vec![1]), (1, vec![2, 3])]),
        |_, _| {
            send_count += 1;
            Ok(())
        },
    );

    assert_eq!(result, Err(TestError::Cycle(CycleError::TooLarge)));
    assert_eq!(send_count, 0);
    assert_eq!(runtime.health().output_attempts, 0);
}

#[test]
fn later_per_output_overflow_refuses_all_emissions() {
    let mut runtime = runtime(2, 1, 8);
    let mut send_count = 0;
    let result = runtime.run_iteration(
        time(),
        || 1,
        Some(0),
        |_, _| Ok(vec![(0, vec![1]), (1, vec![2]), (0, vec![3])]),
        |_, _| {
            send_count += 1;
            Ok(())
        },
    );

    assert_eq!(result, Err(TestError::Cycle(CycleError::ResourceLimit)));
    assert_eq!(send_count, 0);
    assert_eq!(runtime.health().output_attempts, 0);
}

#[test]
fn output_send_failure_keeps_prior_successes_in_call_order() {
    let mut runtime = runtime(2, 2, 8);
    let mut sent = Vec::new();
    let result = runtime.run_iteration(
        time(),
        || 1,
        Some(0),
        |_, _| Ok(vec![(1, vec![11]), (0, vec![21]), (1, vec![12])]),
        |index, payload| {
            sent.push((index, payload.to_vec()));
            if index == 0 { Err(TestError::Code(6)) } else { Ok(()) }
        },
    );

    assert_eq!(result, Err(TestError::Code(6)));
    assert_eq!(sent, [(1, vec![11]), (0, vec![21])]);
    assert_eq!(runtime.health().output_attempts, 2);
}

#[test]
fn an_output_that_allows_no_message_per_iteration_is_refused() {
    let mut runtime = CycleRuntime::new();
    assert_eq!(runtime.add_output(8, 0), Err(CycleError::InvalidArgument));
    assert_eq!(runtime.add_output(8, 1), Ok(0), "the refusal added no output");
}

/// A step that stages messages without asking the budget is checked once it returns:
/// nothing is sent, the staged values are dropped, and the failure is counted.
#[test]
fn a_step_that_stages_without_the_budget_is_refused_before_any_send() {
    let rows: [(&str, Staged, CycleError); 3] = [
        ("an unknown output", vec![(0, 1), (7, 1)], CycleError::InvalidArgument),
        ("a second message past the count", vec![(0, 1), (0, 1)], CycleError::ResourceLimit),
        ("a payload past the limit", vec![(0, 9)], CycleError::TooLarge),
    ];
    for (name, staged, status) in rows {
        let mut runtime = runtime(1, 1, 8);
        let mut emissions = Vec::new();
        let mut sent = 0;
        let result: Result<(), CycleError> = runtime.run_iteration_with_emissions(
            time(),
            || 1,
            Some(0),
            &mut emissions,
            |_, _, out, _| {
                for (output, len) in staged {
                    out.push(StagedMessage { output, len, value: vec![0; len] });
                }
                Ok(())
            },
            |_, _: Vec<u8>| {
                sent += 1;
                Ok(())
            },
        );
        assert_eq!(result, Err(status), "{name}");
        assert_eq!(sent, 0, "{name}");
        assert!(emissions.is_empty(), "{name}: the staged values are dropped");
        assert_eq!(runtime.health().callback_failures, 1, "{name}");
        assert_eq!(runtime.health().output_attempts, 0, "{name}");
    }
}

/// The two halves of an iteration, with the step run between them in two accesses, do what
/// the one call does: the second access keeps the counts of the first, so the count is per
/// step, and the end sends the staged messages in order.
#[test]
fn an_iteration_begun_and_ended_apart_counts_its_messages_once() {
    let mut runtime = runtime(1, 2, 8);
    let mut emissions: Vec<StagedMessage<Vec<u8>>> = Vec::new();
    let open = runtime.begin_iteration(time(), || 5, Some(7), &mut emissions);
    assert!(open.is_ok(), "the capture failed: {open:?}");
    let Ok(open) = open else { return };
    assert_eq!((open.time().callback_start_nanos, open.time().message_stamp_nanos), (5, Some(7)));

    let admitted: Vec<_> = (0..3u8)
        .map(|n| {
            let (_, mut budget) = runtime.open_parts(&open);
            let admitted = budget.admit(0, 1);
            if admitted.is_ok() {
                emissions.push(StagedMessage { output: 0, len: 1, value: vec![n] });
            }
            admitted
        })
        .collect();
    assert_eq!(admitted, [Ok(()), Ok(()), Err(CycleError::ResourceLimit)]);

    let mut sent = Vec::new();
    let result: Result<(), TestError> =
        runtime.end_iteration(open, Ok(()), &mut emissions, |index, payload| {
            sent.push((index, payload));
            Ok(())
        });
    assert_eq!(result, Ok(()));
    assert_eq!(sent, [(0, vec![0]), (0, vec![1])]);
    assert_eq!(runtime.health().iterations, 1);
    assert_eq!(runtime.health().output_attempts, 2);

    // The next iteration starts from zero counts again.
    let open = runtime.begin_iteration(time(), || 6, Some(7), &mut emissions);
    assert!(open.is_ok(), "the capture failed: {open:?}");
    let Ok(open) = open else { return };
    assert_eq!(runtime.open_parts(&open).1.admit(0, 1), Ok(()));
    assert_eq!(
        runtime.end_iteration(
            open,
            Err(TestError::Code(6)),
            &mut emissions,
            |_, _: Vec<u8>| Ok(())
        ),
        Err(TestError::Code(6))
    );
    assert_eq!(runtime.health().callback_failures, 1);
}

/// A capture that fails opens nothing and counts as a failed iteration, as in the one call.
#[test]
fn a_begin_that_fails_opens_no_iteration() {
    let mut runtime = runtime(1, 1, 8);
    let mut emissions: Vec<StagedMessage<Vec<u8>>> = Vec::new();
    let failing = CycleTime { capture_steady_nanos: -1, ..time() };
    let open = runtime.begin_iteration(failing, || 1, Some(0), &mut emissions);
    assert!(matches!(open, Err(CycleError::InvalidArgument)), "{open:?}");
    assert_eq!(runtime.health().callback_failures, 1);

    let mut stepped = false;
    let result: Result<(), CycleError> = runtime.run_iteration_with_emissions(
        failing,
        || 1,
        Some(0),
        &mut emissions,
        |_, _, _, _| {
            stepped = true;
            Ok(())
        },
        |_, _: Vec<u8>| Ok(()),
    );
    assert_eq!((result, stepped), (Err(CycleError::InvalidArgument), false));
    assert_eq!(runtime.health().callback_failures, 2);
}

#[test]
fn each_cycle_error_says_what_was_refused() {
    let cases = [
        (CycleError::InvalidArgument, "an index or value the cycle does not hold"),
        (CycleError::ResourceLimit, "more messages than the output allows in one step"),
        (CycleError::TooLarge, "a message larger than the output carries"),
    ];
    for (error, expected) in cases {
        assert_eq!(error.to_string(), expected);
    }
}
