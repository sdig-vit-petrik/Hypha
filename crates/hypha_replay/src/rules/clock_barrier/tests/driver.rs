//! The schedule of a clock driver.

use super::*;
use hypha_core::parameters::parse_switch;

const MS: Duration = Duration::from_millis(1);

fn options(expected: &[&str]) -> DriverOptions {
    DriverOptions {
        start_nanos: 0,
        period_nanos: 10,
        timeout: Duration::from_secs(1),
        real_time_factor: None,
        expected: names(expected),
        lockstep: true,
    }
}

fn driver(expected: &[&str], now: Instant) -> DriverSchedule {
    DriverSchedule::new(options(expected), now).unwrap()
}

/// A sample of `value` with a send time of its own.
fn announce(value: i64) -> DriverAction {
    DriverAction::Announce { value, repeats: None }
}

#[test]
fn new_refuses_a_non_positive_period_timeout_or_factor() {
    let now = Instant::now();
    let bad = [
        DriverOptions { period_nanos: 0, ..options(&["a"]) },
        DriverOptions { timeout: Duration::ZERO, ..options(&["a"]) },
        DriverOptions { real_time_factor: Some(0.0), ..options(&["a"]) },
        DriverOptions { real_time_factor: Some(-1.0), ..options(&["a"]) },
        DriverOptions { real_time_factor: Some(f64::NAN), ..options(&["a"]) },
        DriverOptions { expected: names(&[""]), ..options(&["a"]) },
        options(&[]),
    ];
    for options in bad {
        assert!(DriverSchedule::new(options, now).is_err());
    }
}

#[test]
fn the_start_value_goes_out_with_no_step_and_the_first_step_is_one_period_later() {
    let now = Instant::now();
    let mut schedule = driver(&["a"], now);
    assert_eq!(schedule.next(now), announce(0));
    schedule.sent(0, 5, now);
    assert_eq!(schedule.next(now), DriverAction::Wait);
    schedule.observe("a", 0, 5, now);
    assert_eq!(schedule.next(now), DriverAction::Step { deadline: 10 });
}

#[test]
fn no_step_runs_while_an_expected_participant_never_reports() {
    let t0 = Instant::now();
    let mut schedule = driver(&["a"], t0);
    assert_eq!(schedule.next(t0), announce(0));
    schedule.sent(0, 1, t0);
    let mut now = t0;
    while now < t0 + NAMED_START_TIMEOUT {
        let action = schedule.next(now);
        assert!(
            matches!(action, DriverAction::Wait | DriverAction::Announce { value: 0, .. }),
            "{action:?} at {:?}",
            now - t0
        );
        if action != DriverAction::Wait {
            schedule.sent(0, 2, now);
        }
        now += 100 * MS;
    }
    assert_eq!(
        schedule.next(now),
        DriverAction::Fail { silent: names(&["a"]), last_clock_nanos: None }
    );
}

#[test]
fn the_driver_waits_for_every_required_participant() {
    let now = Instant::now();
    let mut schedule = driver(&["a", "b"], now);
    assert_eq!(schedule.next(now), announce(0));
    schedule.sent(0, 5, now);
    schedule.observe("a", 0, 5, now);
    assert_eq!(schedule.next(now), DriverAction::Wait);
    schedule.observe("b", 0, 6, now);
    assert_eq!(schedule.next(now), DriverAction::Step { deadline: 10 });
}

#[test]
fn a_report_below_the_value_makes_the_driver_send_it_again() {
    let now = Instant::now();
    let mut schedule = driver(&["a"], now);
    schedule.sent(0, 1, now);
    schedule.observe("a", 0, 1, now);
    assert_eq!(schedule.next(now), DriverAction::Step { deadline: 10 });
    schedule.sent(10, 5, now);
    // It answered the sample, and still holds steps below the value: a new round.
    schedule.observe("a", 0, 6, now);
    assert_eq!(schedule.next(now), announce(10));
    schedule.sent(10, 8, now);
    assert_eq!(schedule.next(now), DriverAction::Wait, "its answer to the new round is awaited");
    schedule.observe("a", 10, 9, now);
    assert_eq!(schedule.next(now), DriverAction::Step { deadline: 20 });
}

#[test]
fn a_participant_that_sent_in_the_round_makes_the_driver_send_the_value_again() {
    let now = Instant::now();
    let mut schedule = driver(&["a"], now);
    schedule.sent(0, 1, now);
    schedule.observe_activity("a", 0, 1, activity(NO_NEXT_EVENT, 1), now);
    assert_eq!(schedule.next(now), announce(0));
    schedule.sent(0, 2, now);
    schedule.observe_activity("a", 0, 2, activity(NO_NEXT_EVENT, 0), now);
    assert_eq!(schedule.next(now), DriverAction::Step { deadline: 10 }, "a quiet round settles");
}

#[test]
fn the_driver_announces_the_events_of_its_participants_before_its_own_step() {
    let now = Instant::now();
    let mut schedule = driver(&["a"], now);
    schedule.sent(0, 1, now);
    // The driver's period is 10; the participant has a deadline at 4, then at 8.
    schedule.observe_activity("a", 0, 1, activity(4, 0), now);
    assert_eq!(schedule.next(now), announce(4));
    schedule.sent(4, 2, now);
    schedule.observe_activity("a", 4, 2, activity(8, 0), now);
    assert_eq!(schedule.next(now), announce(8));
    schedule.sent(8, 3, now);
    schedule.observe_activity("a", 8, 3, activity(12, 0), now);
    assert_eq!(schedule.next(now), DriverAction::Step { deadline: 10 }, "then its own step");
    schedule.sent(10, 4, now);
    schedule.observe_activity("a", 10, 4, activity(12, 0), now);
    assert_eq!(schedule.next(now), announce(12));
}

#[test]
fn a_value_that_never_settles_fails_the_driver_and_names_the_participants() {
    let now = Instant::now();
    let mut schedule = driver(&["a"], now);
    schedule.sent(0, 1, now);
    let mut floor = 1;
    let mut last = DriverAction::Wait;
    for _ in 0..=MAX_FRUITLESS_ROUNDS + 1 {
        // It sends in every round, and its clock never rises: a loop with no delay.
        schedule.observe_activity("a", 0, floor, activity(NO_NEXT_EVENT, 1), now);
        last = schedule.next(now);
        if last != (announce(0)) {
            break;
        }
        floor += 1;
        schedule.sent(0, floor, now);
    }
    assert_eq!(last, DriverAction::Unsettled { busy: names(&["a"]) });
}

#[test]
fn an_ack_before_the_floor_does_not_count() {
    let now = Instant::now();
    let mut schedule = driver(&["a"], now);
    schedule.sent(0, 5, now);
    schedule.observe("a", 0, 4, now);
    assert_eq!(schedule.next(now), DriverAction::Wait);
}

#[test]
fn a_late_participant_becomes_required_from_its_first_report() {
    let now = Instant::now();
    let mut schedule = driver(&["a"], now);
    assert_eq!(schedule.next(now), announce(0));
    schedule.sent(0, 1, now);
    schedule.observe("a", 0, 1, now);
    for deadline in [10, 20] {
        assert_eq!(schedule.next(now), DriverAction::Step { deadline });
        schedule.sent(deadline, 1, now);
        schedule.observe("a", u64::try_from(deadline).unwrap(), 1, now);
    }
    // It joins below the value: the driver sends the value again until it is there.
    schedule.observe("c", 10, 1, now);
    assert_eq!(schedule.next(now), announce(20));
    schedule.sent(20, 2, now);
    schedule.observe("a", 20, 2, now);
    schedule.observe("c", 20, 2, now);
    assert_eq!(schedule.next(now), DriverAction::Step { deadline: 30 });
}

#[test]
fn an_unacknowledged_value_is_resent_every_interval() {
    let t0 = Instant::now();
    let mut schedule = driver(&["a"], t0);
    schedule.sent(0, 5, t0);
    assert_eq!(schedule.next(t0 + 199 * MS), DriverAction::Wait);
    assert_eq!(schedule.next(t0 + 200 * MS), announce(0));
    schedule.sent(0, 9, t0 + 200 * MS);
    assert_eq!(schedule.next(t0 + 399 * MS), DriverAction::Wait);
    // A resend keeps the first floor: an answer to the first sample still counts.
    schedule.observe("a", 0, 5, t0 + 399 * MS);
    assert_eq!(schedule.next(t0 + 399 * MS), DriverAction::Step { deadline: 10 });
}

#[test]
fn a_resend_in_a_round_repeats_the_send_time_of_the_newest_sample() {
    let t0 = Instant::now();
    let mut schedule = driver(&["a"], t0);
    schedule.sent(0, 1, t0);
    schedule.observe("a", 0, 1, t0);
    assert_eq!(schedule.next(t0), DriverAction::Step { deadline: 10 });
    schedule.sent(10, 5, t0);
    let repeat = |sent| DriverAction::Announce { value: 10, repeats: Some(sent) };
    assert_eq!(schedule.next(t0 + 200 * MS), repeat(5));
    schedule.sent(10, 5, t0 + 200 * MS);
    schedule.observe_activity("a", 10, 5, activity(NO_NEXT_EVENT, 1), t0 + 300 * MS);
    assert_eq!(
        schedule.next(t0 + 300 * MS),
        announce(10),
        "a new round has a send time of its own"
    );
    schedule.sent(10, 9, t0 + 300 * MS);
    assert_eq!(schedule.next(t0 + 500 * MS), repeat(9));
}

#[test]
fn a_participant_is_silent_only_from_the_start_of_the_round() {
    let t0 = Instant::now();
    let mut schedule = driver(&["fast", "slow"], t0);
    schedule.sent(0, 1, t0);
    schedule.observe("fast", 0, 1, t0);
    schedule.observe_activity("slow", 0, 1, activity(NO_NEXT_EVENT, 1), t0 + 999 * MS);
    assert_eq!(schedule.next(t0 + 999 * MS), announce(0));
    schedule.sent(0, 2, t0 + 999 * MS);
    assert_eq!(schedule.next(t0 + 1_000 * MS), DriverAction::Wait, "it was asked 1 ms ago");
}

#[test]
fn a_silent_participant_fails_the_driver_naming_it() {
    let t0 = Instant::now();
    let mut schedule = driver(&["a"], t0);
    schedule.sent(0, 1, t0);
    schedule.observe("a", 0, 1, t0);
    assert_eq!(schedule.next(t0), DriverAction::Step { deadline: 10 });
    schedule.sent(10, 2, t0);
    assert!(!matches!(schedule.next(t0 + 999 * MS), DriverAction::Fail { .. }));
    assert_eq!(
        schedule.next(t0 + 1_000 * MS),
        DriverAction::Fail { silent: names(&["a"]), last_clock_nanos: Some(0) }
    );
}

#[test]
fn an_expected_participant_that_never_reports_fails_after_thirty_seconds() {
    let t0 = Instant::now();
    let mut schedule = driver(&["a"], t0);
    schedule.sent(0, 1, t0);
    let waited = t0 + Duration::from_secs(29);
    schedule.sent(0, 2, waited);
    assert_eq!(schedule.next(waited), DriverAction::Wait);
    assert_eq!(
        schedule.next(t0 + NAMED_START_TIMEOUT),
        DriverAction::Fail { silent: names(&["a"]), last_clock_nanos: None }
    );
}

#[test]
fn a_real_time_factor_paces_the_steps() {
    let t0 = Instant::now();
    let options =
        DriverOptions { period_nanos: 10_000_000, real_time_factor: Some(1.0), ..options(&["a"]) };
    let mut schedule = DriverSchedule::new(options, t0).unwrap();
    assert_eq!(schedule.next(t0), announce(0));
    schedule.sent(0, 1, t0);
    schedule.observe("a", 0, 1, t0);
    assert_eq!(schedule.next(t0 + 9 * MS), DriverAction::Wait);
    assert_eq!(schedule.next(t0 + 10 * MS), DriverAction::Step { deadline: 10_000_000 });
}

#[test]
fn the_pace_counts_from_the_acknowledged_start_not_the_start_wait() {
    let t0 = Instant::now();
    let options =
        DriverOptions { period_nanos: 10_000_000, real_time_factor: Some(1.0), ..options(&["a"]) };
    let mut schedule = DriverSchedule::new(options, t0).unwrap();
    schedule.sent(0, 1, t0);
    let acked = t0 + Duration::from_secs(5);
    schedule.observe("a", 0, 1, acked);
    // The start wait is not charged to the pace: the next step is one period away.
    assert_eq!(schedule.next(acked), DriverAction::Wait);
    assert_eq!(schedule.next(acked + 10 * MS), DriverAction::Step { deadline: 10_000_000 });
}

/// The last value `/clock` carries: `u32::MAX` seconds and 999 999 999 nanoseconds.
const LAST_CLOCK_NANOS: i64 = 4_294_967_295_999_999_999;

#[test]
fn new_refuses_a_start_outside_the_clock_range_naming_it() {
    let refused = |start_nanos| {
        let options = DriverOptions { start_nanos, ..options(&["a"]) };
        DriverSchedule::new(options, Instant::now()).err()
    };
    assert!(refused(-1).is_some());
    let reason = refused(LAST_CLOCK_NANOS + 1).expect("2^32 s is refused");
    assert!(reason.contains("4294967296 s"), "{reason}");
    assert_eq!(refused(LAST_CLOCK_NANOS), None);
    assert_eq!(check_clock_value(0), Ok(()));
}

#[test]
fn a_deadline_past_the_clock_range_fails_the_driver() {
    let now = Instant::now();
    let start = LAST_CLOCK_NANOS;
    let options =
        DriverOptions { start_nanos: start, period_nanos: 1_000_000_000, ..options(&["a"]) };
    let mut schedule = DriverSchedule::new(options, now).unwrap();
    schedule.sent(start, 1, now);
    schedule.observe("a", u64::try_from(start).unwrap(), 1, now);
    assert_eq!(schedule.next(now), DriverAction::Exhausted);
}

#[test]
fn the_clock_payload_is_seconds_then_nanoseconds_little_endian() {
    assert_eq!(clock_payload(0), Some([0; 8]));
    assert_eq!(clock_payload(1_500_000_000), Some([1, 0, 0, 0, 0x00, 0x65, 0xCD, 0x1D]));
    let last = i64::from(u32::MAX) * 1_000_000_000 + 999_999_999;
    assert_eq!(clock_payload(last), Some([0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xC9, 0x9A, 0x3B]));
    assert_eq!(clock_payload(last + 1), None, "the seconds no longer fit a u32");
    assert_eq!(clock_payload(-1), None, "a negative clock is not representable");
}

#[test]
fn a_switch_reads_one_true_zero_or_false_in_any_case_and_refuses_the_rest() {
    for on in ["1", "true", "TRUE", "True"] {
        assert_eq!(parse_switch(OPEN_LOOP_VARIABLE, on), Ok(true), "{on}");
    }
    for off in ["0", "false", "FALSE", "False"] {
        assert_eq!(parse_switch(OPEN_LOOP_VARIABLE, off), Ok(false), "{off}");
    }
    for refused in ["", "yes", "no", "2", "follow", " true"] {
        let refusal = parse_switch(OPEN_LOOP_VARIABLE, refused);
        assert!(refusal.is_err_and(|text| text.contains(OPEN_LOOP_VARIABLE)), "'{refused}'");
    }
}

fn activity(next_nanos: u64, sent: u32) -> crate::rules::replay_progress::Activity {
    crate::rules::replay_progress::Activity { next_nanos, sent }
}

#[test]
fn a_round_waits_for_every_answer_then_goes_again_until_nobody_sent() {
    let now = Instant::now();
    let required = names(&["a", "b"]);
    let mut participants = Participants::new(now);
    participants.observe_activity("a", 100, 10, activity(NO_NEXT_EVENT, 0), now);
    let waiting = round_state(&participants, &required, 10, 100);
    assert_eq!(waiting, Round::Waiting(names(&["b"])), "b has not answered");
    // b answers, but a sent a sample in this round: the value goes out again.
    participants.observe_activity("b", 100, 10, activity(NO_NEXT_EVENT, 0), now);
    participants.observe_activity("a", 100, 10, activity(NO_NEXT_EVENT, 2), now);
    assert_eq!(round_state(&participants, &required, 10, 100), Round::Again(names(&["a"])));
    participants.begin_round();
    assert_eq!(round_state(&participants, &required, 20, 100), Round::Waiting(required.clone()));
    participants.observe_activity("a", 100, 20, activity(NO_NEXT_EVENT, 0), now);
    participants.observe_activity("b", 100, 20, activity(NO_NEXT_EVENT, 0), now);
    assert_eq!(round_state(&participants, &required, 20, 100), Round::Settled);
}

#[test]
fn a_participant_below_the_value_keeps_the_round_going() {
    let now = Instant::now();
    let required = names(&["a", "b"]);
    let mut participants = Participants::new(now);
    participants.observe_activity("a", 100, 10, activity(NO_NEXT_EVENT, 0), now);
    participants.observe_activity("b", 99, 10, activity(100, 0), now);
    assert_eq!(round_state(&participants, &required, 10, 100), Round::Again(names(&["b"])));
}

#[test]
fn the_samples_of_several_reports_of_one_round_add_up() {
    let now = Instant::now();
    let required = names(&["a"]);
    let mut participants = Participants::new(now);
    // A report that sent a sample, then one for the same sample that sent none.
    participants.observe_activity("a", 99, 10, activity(100, 1), now);
    participants.observe_activity("a", 100, 10, activity(NO_NEXT_EVENT, 0), now);
    assert_eq!(round_state(&participants, &required, 10, 100), Round::Again(required.clone()));
}

#[test]
fn the_next_value_is_the_earliest_event_and_at_most_the_end() {
    let now = Instant::now();
    let required = names(&["a", "b"]);
    let mut participants = Participants::new(now);
    assert_eq!(next_value(&participants, &required, 100, 200), 200, "nobody reported");
    participants.observe_activity("a", 100, 10, activity(150, 0), now);
    participants.observe_activity("b", 100, 10, activity(NO_NEXT_EVENT, 0), now);
    assert_eq!(next_value(&participants, &required, 100, 200), 150);
    assert_eq!(next_value(&participants, &required, 100, 120), 120, "not past the end");
    participants.observe_activity("b", 100, 10, activity(100, 0), now);
    assert_eq!(next_value(&participants, &required, 100, 200), 150, "an event at the value ran");
    assert_eq!(next_value(&participants, &required, 180, 170), 180, "never back");
}

#[test]
fn an_open_loop_driver_steps_at_its_rate_and_waits_for_no_one() {
    let t0 = Instant::now();
    let options = DriverOptions {
        lockstep: false,
        expected: Vec::new(),
        period_nanos: 10_000_000,
        ..options(&[])
    };
    let mut schedule = DriverSchedule::new(options, t0).unwrap();
    assert_eq!(schedule.next(t0), announce(0));
    schedule.sent(0, 1, t0);
    // No participant ever reports; the rate is 1.0 with no factor set.
    assert_eq!(schedule.next(t0 + MS * 9), DriverAction::Wait);
    for step in 1..=3_i64 {
        let at = t0 + MS * 10 * u32::try_from(step).unwrap();
        assert_eq!(schedule.next(at), DriverAction::Step { deadline: step * 10_000_000 });
        schedule.sent(step * 10_000_000, 1, at);
    }
    // Silence never fails it, however long.
    assert_eq!(
        schedule.next(t0 + Duration::from_secs(3600)),
        DriverAction::Step { deadline: 40_000_000 }
    );
}

#[test]
fn an_open_loop_driver_follows_its_real_time_factor() {
    let t0 = Instant::now();
    let options = DriverOptions {
        lockstep: false,
        real_time_factor: Some(2.0),
        period_nanos: 10_000_000,
        ..options(&[])
    };
    let mut schedule = DriverSchedule::new(options, t0).unwrap();
    schedule.sent(0, 1, t0);
    assert_eq!(schedule.next(t0 + MS * 4), DriverAction::Wait);
    assert_eq!(schedule.next(t0 + MS * 5), DriverAction::Step { deadline: 10_000_000 });
}

#[test]
fn a_lockstep_driver_still_refuses_an_empty_participant_list() {
    assert!(DriverSchedule::new(options(&[]), Instant::now()).is_err());
}
