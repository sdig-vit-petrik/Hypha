//! The rules of one dispatch pass: the callback budget and its line (#128), the batch turn,
//! and when a transport failure is reported.

use std::time::Duration;

use hypha_core::dispatch::BatchStep::{Accepted, Exhausted, Refused};
use hypha_core::dispatch::{
    BatchStep, BatchTurn, CallbackBudget, callback_budget, is_slow_callback, slow_callback_line,
    transport_failure_starts,
};

const MS: u64 = 1_000_000;

#[test]
fn the_budget_is_the_configured_one_else_the_period_else_ten_milliseconds() {
    let cases = [
        (None, None, 10 * MS, true, "a subscription"),
        (None, Some(100 * MS), 100 * MS, true, "a timer or a cycle"),
        (None, Some(0), 10 * MS, true, "a period of zero is none"),
        (Some(50), None, 50 * MS, true, "a configured subscription"),
        (Some(50), Some(MS), 50 * MS, true, "a configured timer"),
        (Some(0), None, 10 * MS, false, "zero only silences the line"),
        (Some(0), Some(100 * MS), 100 * MS, false, "also that of a timer"),
    ];
    for (configured_ms, period, nanos, warns, case) in cases {
        let budget = callback_budget(configured_ms, period);
        assert_eq!(budget, CallbackBudget { nanos, warns }, "{case}");
    }
}

#[test]
fn a_callback_is_slow_past_its_budget_and_a_budget_of_zero_judges_nothing() {
    assert!(!is_slow_callback(Duration::from_nanos(10), 10));
    assert!(is_slow_callback(Duration::from_nanos(11), 10));
    assert!(!is_slow_callback(Duration::from_millis(50), 0));
}

#[test]
fn the_line_names_what_was_slow_how_slow_and_the_budget() {
    assert_eq!(
        slow_callback_line("topic '/sensing/lidar/points'", 46_000_000, 10 * MS, 9),
        "hypha: callback of topic '/sensing/lidar/points' took 46 ms, budget 10 ms, \
         9 warnings suppressed"
    );
    assert_eq!(
        slow_callback_line("timer 2.5 ms", 2_600_000, 2_500_000, 0),
        "hypha: callback of timer 2.5 ms took 2.6 ms, budget 2.5 ms, 0 warnings suppressed",
        "the fraction that makes the callback slow is kept"
    );
}

#[test]
fn a_turn_goes_on_until_its_batch_is_full_or_nothing_is_left() {
    // Whether the turn goes on after each step, and whether it ends full.
    let run = |batch_size, steps: &[BatchStep]| {
        let mut turn = BatchTurn::new(batch_size);
        let goes_on: Vec<bool> = steps.iter().map(|step| turn.record(*step)).collect();
        (goes_on, turn.is_full())
    };
    assert_eq!(run(4, &[]), (vec![], false));
    assert_eq!(run(2, &[Accepted, Accepted]), (vec![true, false], true));
    assert_eq!(run(2, &[Refused, Accepted]), (vec![true, false], true), "a refused one counts");
    assert_eq!(run(4, &[Accepted, Exhausted]), (vec![true, false], false));
}

#[test]
fn a_transport_failure_is_reported_when_it_starts_and_not_while_it_lasts() {
    for (failed_before, fails_now, reported) in
        [(false, true, true), (true, true, false), (true, false, false), (false, false, false)]
    {
        assert_eq!(transport_failure_starts(failed_before, fails_now), reported);
    }
}
