//! A step's own wake-up instant (#465): independent of the silence limits, no port due.

use super::*;

fn deadline(time: i64) -> TriggerEvent {
    TriggerEvent::Deadline { time }
}

/// A schedule of one port with `silence`, evaluated once at clock 0 and asked for `at`.
fn asked(silence: i64, at: i64) -> TriggerSchedule {
    let mut s = one(silence);
    assert_eq!(run(&mut s, &[], sim(0)), vec![]);
    s.set_deadline(Some(at));
    s
}

#[test]
fn sim_the_step_comes_at_the_instant_once_and_with_no_limit_set() {
    let mut s = asked(0, 50);
    assert_eq!(s.next_wake(), Some(50), "an untimed schedule still has a wake-up");
    assert_eq!(run(&mut s, &[], sim(49)), vec![]);
    assert_eq!(run(&mut s, &[], sim(50)), vec![deadline(50)]);
    assert_eq!(run(&mut s, &[], sim(900)), vec![], "the request is spent");
    assert_eq!(s.next_wake(), None);
}

#[test]
fn a_deadline_is_independent_of_the_fallback_and_moves_its_anchor() {
    let mut s = asked(S, 60);
    assert_eq!(run(&mut s, &[], sim(S)), vec![deadline(60)], "no fallback at the limit");
    assert_eq!(s.next_wake(), Some(60 + S), "the step counts as an event");
}

#[test]
fn a_fallback_due_before_the_deadline_runs_first() {
    let mut s = asked(S, 250);
    assert_eq!(
        run(&mut s, &[], sim(250)),
        vec![fallback(100, &[0]), fallback(200, &[0]), deadline(250)]
    );
}

#[test]
fn a_sample_before_the_deadline_steps_and_leaves_it() {
    let mut s = asked(0, 50);
    assert_eq!(run(&mut s, &[30], sim(40)), vec![trigger(30, 0)]);
    assert_eq!(s.next_wake(), Some(50));
    assert_eq!(run(&mut s, &[], sim(50)), vec![deadline(50)]);
}

#[test]
fn a_sample_at_the_deadline_steps_first() {
    let mut s = asked(0, 50);
    assert_eq!(run(&mut s, &[50], sim(50)), vec![trigger(50, 0), deadline(50)]);
}

#[test]
fn a_new_request_replaces_the_old_and_none_clears_it() {
    let mut s = asked(0, 50);
    s.set_deadline(Some(80));
    assert_eq!(run(&mut s, &[], sim(79)), vec![]);
    assert_eq!(run(&mut s, &[], sim(80)), vec![deadline(80)]);
    s.set_deadline(Some(90));
    s.set_deadline(None);
    assert_eq!(s.next_wake(), None);
    assert_eq!(run(&mut s, &[], sim(1_000)), vec![]);
}

#[test]
fn a_deadline_not_after_the_last_event_runs_at_that_events_time() {
    let mut s = one(0);
    assert_eq!(run(&mut s, &[387], sim(400)), vec![trigger(387, 0)]);
    s.set_deadline(Some(300));
    assert_eq!(s.next_wake(), Some(387), "never reported behind the last step");
    assert_eq!(run(&mut s, &[], sim(400)), vec![deadline(387)]);
}

#[test]
fn sim_the_deadline_bounds_the_frontier_and_runs_once_the_clock_reaches_it() {
    let mut s = asked(0, 50);
    assert_eq!(s.frontier(&[vec![]]), Some(50), "the node reports the instant as its next event");
    assert_eq!(s.frontier(&[vec![40]]), Some(40), "an earlier trigger comes first");
    assert_eq!(run(&mut s, &[], sim(49)), vec![]);
    assert_eq!(run(&mut s, &[], sim(60)), vec![deadline(50)]);
    assert_eq!(s.frontier(&[vec![]]), None, "the request is spent");
}

#[test]
fn host_the_deadline_runs_when_the_monotonic_clock_reaches_it() {
    let mut s = one(0);
    assert_eq!(run(&mut s, &[], host(10)), vec![]);
    s.set_deadline(Some(500));
    assert_eq!(run(&mut s, &[], host(499)), vec![]);
    assert_eq!(run(&mut s, &[], host(700)), vec![deadline(500)]);
    assert_eq!(run(&mut s, &[], host(900)), vec![]);
}

/// A late turn runs the fallbacks it missed as one, but none past the instant the cycle asked
/// for: the step at the instant keeps its time.
#[test]
fn host_the_fallbacks_of_a_late_turn_do_not_pass_the_deadline() {
    let mut s = one(S);
    assert_eq!(run(&mut s, &[], host(0)), vec![]);
    s.set_deadline(Some(250));
    let expected = vec![fallback(200, &[0]), deadline(250), fallback(350, &[0])];
    assert_eq!(run(&mut s, &[], host(350)), expected);
}
