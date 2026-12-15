//! The bell of a triggered cycle: a ring runs one step with no sample, stamped by the clock of
//! the turn that took it.

use super::*;

fn bell(time: i64) -> TriggerEvent {
    TriggerEvent::Bell { time }
}

/// A schedule of one port with `silence` and a bell with `bell_silence`, evaluated once at 0.
fn with_one_port(silence: i64, bell_silence: i64) -> TriggerSchedule {
    let mut s = TriggerSchedule::with_bell(&[silence], bell_silence).unwrap();
    assert_eq!(run(&mut s, &[], sim(0)), vec![]);
    s
}

/// A schedule of a bell and no port, evaluated once at 0.
fn bell_only(bell_silence: i64) -> TriggerSchedule {
    let mut s = TriggerSchedule::with_bell(&[], bell_silence).unwrap();
    assert_eq!(run_ports(&mut s, &[], sim(0)), vec![]);
    s
}

#[test]
fn with_bell_takes_no_port_and_refuses_a_negative_limit_or_too_many_ports() {
    assert!(TriggerSchedule::with_bell(&[], 0).is_some());
    assert!(TriggerSchedule::with_bell(&[S], -1).is_none());
    assert!(TriggerSchedule::with_bell(&[-1], 0).is_none());
    assert!(TriggerSchedule::with_bell(&[S; TriggerPorts::CAPACITY], 0).is_some());
    assert!(TriggerSchedule::with_bell(&[S; TriggerPorts::CAPACITY + 1], 0).is_none());
}

#[test]
fn a_ring_of_a_schedule_with_no_bell_is_refused() {
    assert_eq!(one(S).ring(sim(0)), Err(ScheduleError::Ports));
}

/// The clock of a turn at a reading.
type ClockAt = fn(i64) -> TriggerClock;

#[test]
fn a_ring_steps_once_at_the_reading_of_the_turn_that_took_it() {
    // (clock of the ring, clock of the admission, the step)
    let clocks: [(ClockAt, ClockAt); 3] =
        [(sim, sim), (host, host), (|now| host_at(5_000, now), |now| host_at(9_000, now))];
    for (ringing, admitting) in clocks {
        let mut s = bell_only(0);
        s.ring(ringing(10)).unwrap();
        assert_eq!(s.next_wake(), Some(10), "a ring that no step took is the next wake");
        assert_eq!(run_ports(&mut s, &[], admitting(50)), vec![bell(10)]);
        assert_eq!(run_ports(&mut s, &[], admitting(60)), vec![], "the ring is spent");
        assert_eq!(s.next_wake(), None);
    }
}

#[test]
fn rings_before_a_step_merge_into_one_step_at_the_first_reading() {
    let mut s = bell_only(0);
    s.ring(sim(10)).unwrap();
    s.ring(sim(20)).unwrap();
    s.ring(sim(30)).unwrap();
    assert_eq!(run_ports(&mut s, &[], sim(30)), vec![bell(10)]);
    s.ring(sim(40)).unwrap();
    assert_eq!(
        run_ports(&mut s, &[], sim(40)),
        vec![bell(40)],
        "a later ring is a step of its own"
    );
}

#[test]
fn a_ring_runs_after_the_samples_stamped_at_or_before_it_and_before_later_ones() {
    // (ring, stamps of the one port, steps)
    let table = [
        (20, vec![10, 20], vec![trigger(10, 0), trigger(20, 0), bell(20)]),
        (20, vec![10, 30], vec![trigger(10, 0), bell(20), trigger(30, 0)]),
        (20, vec![30], vec![bell(20), trigger(30, 0)]),
        (20, vec![], vec![bell(20)]),
    ];
    for (ring, stamps, expected) in table {
        let mut s = with_one_port(0, 0);
        s.ring(sim(ring)).unwrap();
        assert_eq!(run(&mut s, &stamps, sim(40)), expected, "ring {ring}, samples {stamps:?}");
    }
}

#[test]
fn a_ring_steps_with_no_port_due_and_a_sample_ring_pair_makes_two_steps() {
    let mut s = with_one_port(S, 0);
    s.ring(host(30)).unwrap();
    assert_eq!(run(&mut s, &[30], host(30)), vec![trigger(30, 0), bell(30)]);
}

#[test]
fn a_step_time_never_goes_back() {
    let mut s = with_one_port(0, 0);
    assert_eq!(run(&mut s, &[20], sim(20)), vec![trigger(20, 0)]);
    s.ring(sim(10)).unwrap();
    assert_eq!(s.next_wake(), Some(20), "never reported behind the last step");
    assert_eq!(run(&mut s, &[], sim(20)), vec![bell(20)]);
}

#[test]
fn a_ring_waits_for_a_deadline_asked_for_earlier_and_wins_a_tie() {
    // (deadline, steps)
    let table = [(40, vec![deadline(40), bell(50)]), (50, vec![bell(50), deadline(50)])];
    for (at, expected) in table {
        let mut s = bell_only(0);
        s.set_deadline(Some(at));
        s.ring(sim(50)).unwrap();
        assert_eq!(run_ports(&mut s, &[], sim(50)), expected, "deadline {at}");
    }
}

fn deadline(time: i64) -> TriggerEvent {
    TriggerEvent::Deadline { time }
}

#[test]
fn the_silence_of_the_bell_alone_runs_the_fallback_with_no_port_due() {
    let mut s = bell_only(S);
    assert_eq!(s.shortest(), Some(S));
    assert_eq!(run_ports(&mut s, &[], sim(S - 1)), vec![]);
    assert_eq!(run_ports(&mut s, &[], sim(S)), vec![fallback(S, &[])]);
    assert_eq!(run_ports(&mut s, &[], host(S + S)), vec![fallback(2 * S, &[])]);
}

#[test]
fn a_ring_counts_as_an_event_and_moves_the_fallback() {
    let mut s = bell_only(S);
    s.ring(sim(60)).unwrap();
    assert_eq!(run_ports(&mut s, &[], sim(60)), vec![bell(60)]);
    assert_eq!(s.next_wake(), Some(60 + S));
    assert_eq!(run_ports(&mut s, &[], sim(159)), vec![]);
    assert_eq!(run_ports(&mut s, &[], sim(160)), vec![fallback(160, &[])]);
}

#[test]
fn a_bell_with_no_limit_adds_no_fallback_and_a_shorter_one_shortens_the_ports() {
    let mut untimed = bell_only(0);
    assert_eq!(untimed.shortest(), None);
    assert_eq!(run_ports(&mut untimed, &[], sim(10 * S)), vec![]);
    // The bell falls silent after S, the port after 2 * S: the port is due at the second.
    let mut s = with_one_port(2 * S, S);
    assert_eq!(s.shortest(), Some(S));
    assert_eq!(run(&mut s, &[], sim(2 * S)), vec![fallback(S, &[]), fallback(2 * S, &[0])]);
}

#[test]
fn open_loop_stamps_a_ring_by_its_own_clock_too() {
    let mut s = bell_only(0);
    let open = |now: i64| TriggerClock::OpenLoop { now: Time::from_nanos(now) };
    s.ring(open(70)).unwrap();
    assert_eq!(run_ports(&mut s, &[], open(90)), vec![bell(70)]);
}

#[test]
fn the_frontier_names_the_ring_among_the_pending_triggers() {
    let mut s = with_one_port(0, 0);
    s.ring(sim(30)).unwrap();
    assert_eq!(s.frontier(&[vec![50]]), Some(30));
    assert_eq!(s.frontier(&[vec![20]]), Some(20));
}
