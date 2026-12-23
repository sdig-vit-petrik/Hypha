//! The messages of one step: sent in the order staged, or none of them.
#![cfg(test)]

mod common;
use common::TestError;
use hypha_cycle::{CycleError, CycleRuntime, CycleTime, StagedMessage};

fn runtime(output_count: usize, per_output_limit: u32, payload_limit: usize) -> CycleRuntime {
    let mut runtime = CycleRuntime::new();
    for _ in 0..output_count {
        let added = runtime.add_output(payload_limit, per_output_limit);
        assert!(added.is_ok(), "output binding failed: {added:?}");
    }
    runtime
}

fn time() -> CycleTime {
    CycleTime { scheduled_nanos: 1, capture_steady_nanos: 1, ..CycleTime::default() }
}

/// One iteration whose step stages a message for each `(output, payload length)`, asking the
/// budget first when `asks`; the send on output `broken` fails with code 6. Returns the result
/// and the place in `staged` of each message handed to the transport.
fn iterate(
    runtime: &mut CycleRuntime,
    staged: &[(u32, usize)],
    asks: bool,
    broken: Option<u32>,
) -> (Result<(), TestError>, Vec<usize>) {
    let mut emissions = Vec::new();
    let mut sent = Vec::new();
    let result = runtime.run_iteration_with_emissions(
        time(),
        || 1,
        Some(0),
        &mut emissions,
        |_, _, out, budget| {
            for (value, &(output, len)) in staged.iter().enumerate() {
                if asks {
                    budget.admit(output, len)?;
                }
                out.push(StagedMessage { output, len, value });
            }
            Ok(())
        },
        |output, value| {
            sent.push(value);
            if broken == Some(output) { Err(TestError::Code(6)) } else { Ok(()) }
        },
    );
    assert!(emissions.is_empty(), "{staged:?} left staged messages behind");
    (result, sent)
}

/// The limits hold whether the step asks the budget for each message or not: one that does
/// not is checked when it returns.
#[test]
fn a_step_sends_all_its_messages_in_order_or_none() {
    let refused = |error| (Err(TestError::Cycle(error)), vec![]);
    let cases = [
        (vec![], (Ok(()), vec![])),
        (vec![(1, 1), (0, 8), (1, 0)], (Ok(()), vec![0, 1, 2])),
        (vec![(0, 1), (2, 1)], refused(CycleError::InvalidArgument)),
        (vec![(0, 1), (1, 9)], refused(CycleError::TooLarge)),
        (vec![(0, 1), (1, 1), (0, 1), (0, 1)], refused(CycleError::ResourceLimit)),
    ];
    for (staged, expected) in cases {
        for asks in [true, false] {
            let mut runtime = runtime(2, 2, 8);
            assert_eq!(iterate(&mut runtime, &staged, asks, None), expected, "{staged:?} {asks}");
            let health = runtime.health();
            let counted = if expected.0.is_ok() { (1, 0) } else { (0, 1) };
            assert_eq!((health.iterations, health.callback_failures), counted, "{staged:?}");
            assert_eq!(usize::try_from(health.output_successes), Ok(expected.1.len()));
            assert_eq!(health.output_attempts, health.output_successes);
        }
    }
}

#[test]
fn a_step_longer_than_its_period_is_an_overrun() {
    let mut runtime = CycleRuntime::new();
    // (duration, period, overruns so far); a cycle without a period has none.
    let steps = [(10, 10, 0), (11, 10, 1), (50, 0, 1), (12, 10, 2)];
    for (count, (duration, period, overruns)) in (1..).zip(steps) {
        runtime.record_step(duration, period);
        let health = runtime.health();
        let seen = (health.steps, health.last_step_nanos, health.overruns);
        assert_eq!(seen, (count, duration, overruns));
    }
    assert_eq!(runtime.health().max_step_nanos, 50);
}

#[test]
fn a_failed_send_ends_the_iteration_after_the_messages_before_it() {
    let mut runtime = runtime(2, 2, 8);
    let staged = [(1, 1), (0, 1), (1, 1)];
    let (result, sent) = iterate(&mut runtime, &staged, true, Some(0));
    assert_eq!((result, sent), (Err(TestError::Code(6)), vec![0, 1]));
    let health = runtime.health();
    let sends = (health.output_attempts, health.output_successes, health.output_failures);
    assert_eq!(sends, (2, 1, 1));
    assert_eq!((health.iterations, health.callback_failures), (1, 0), "the step itself ran");
}

#[test]
fn a_message_that_the_step_gives_back_leaves_room_for_another() {
    let mut runtime = runtime(1, 1, 8);
    let mut emissions: Vec<StagedMessage<()>> = Vec::new();
    let result = runtime.run_iteration_with_emissions(
        time(),
        || 1,
        Some(0),
        &mut emissions,
        |_, _, _, budget| {
            budget.admit(0, 1)?;
            assert_eq!(budget.admit(0, 1), Err(CycleError::ResourceLimit));
            budget.refund(0);
            budget.refund(7);
            budget.admit(0, 1).map_err(TestError::from)
        },
        |_, ()| Ok(()),
    );
    assert_eq!(result, Ok(()));
}

#[test]
fn an_output_that_allows_no_message_per_iteration_is_refused() {
    let mut runtime = CycleRuntime::new();
    assert_eq!(runtime.add_output(8, 0), Err(CycleError::InvalidArgument));
    assert_eq!(runtime.add_output(8, 1), Ok(0), "the refusal added no output");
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
