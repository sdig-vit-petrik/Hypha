//! The per-registration state of one run: ready flags and the bounded turn.

use core::time::Duration;

use hypha_core::port::PortError;
use hypha_core::port::dispatch::{
    AttachmentId, EventOutcome, RunReport, StopReason, TurnState, TurnWalk, next_wait_slice,
    time_until,
};
use hypha_time::Time;

/// Records each call and drains every attachment at its first event, or none when `busy`.
#[derive(Default)]
struct Recorder {
    busy: bool,
    events: Vec<AttachmentId>,
}

impl Recorder {
    fn on_event(&mut self, attachment: AttachmentId) -> EventOutcome {
        self.events.push(attachment);
        if self.busy { EventOutcome::MoreWork } else { EventOutcome::Drained }
    }
}

/// One bounded turn over `ids`, each event answered by `on_event`. `Some` ends the run.
fn bounded_turn(
    state: &mut TurnState,
    ids: &[AttachmentId],
    mut on_event: impl FnMut(AttachmentId) -> EventOutcome,
) -> Option<RunReport> {
    let mut walk = TurnWalk::default();
    while let Some(attachment) = state.next_event(&mut walk, ids) {
        let report = state.event_answered(&mut walk, on_event(attachment));
        if report.is_some() {
            return report;
        }
    }
    None
}

const IDS: [AttachmentId; 2] = [10, 20];

#[test]
fn every_registration_starts_ready_except_an_idle_one_and_a_reset_state_starts_again() {
    let mut state = TurnState::new(2);
    state.start_idle(0);
    state.start_idle(7);
    assert_eq!(state.ready, [false, true]);
    assert!(state.has_pending_work());
    let mut recorder = Recorder::default();
    assert_eq!(bounded_turn(&mut state, &IDS, |id| recorder.on_event(id)), None);
    assert_eq!(recorder.events, [20]);
    assert!(!state.has_pending_work());

    state.reset(3);
    assert_eq!(state.ready, [true; 3]);
    state.reset(0);
    assert_eq!(bounded_turn(&mut state, &[], |id| recorder.on_event(id)), None);
    assert!(!state.has_pending_work());
}

#[test]
fn a_registration_with_more_work_is_called_once_per_turn() {
    let mut state = TurnState::new(2);
    let mut recorder = Recorder { busy: true, ..Recorder::default() };
    for _ in 0..2 {
        assert_eq!(bounded_turn(&mut state, &IDS, |id| recorder.on_event(id)), None);
        assert_eq!(std::mem::take(&mut recorder.events), IDS);
    }
}

#[test]
fn a_drained_registration_is_called_once_more_when_it_is_made_ready() {
    let mut state = TurnState::new(2);
    let mut recorder = Recorder::default();
    assert_eq!(bounded_turn(&mut state, &IDS, |id| recorder.on_event(id)), None);
    assert_eq!(recorder.events, IDS);
    assert!(!state.has_pending_work());

    state.make_ready(1);
    state.make_ready(1);
    state.make_ready(7);
    assert_eq!(state.ready, [false, true]);
    assert_eq!(bounded_turn(&mut state, &IDS, |id| recorder.on_event(id)), None);
    assert_eq!(recorder.events, [10, 20, 20]);
    assert!(!state.has_pending_work());
}

#[test]
fn a_realigned_state_keeps_the_survivors_drops_the_detached_and_starts_the_new_ready() {
    let mut state = TurnState::new(3);
    let mut recorder = Recorder::default();
    assert_eq!(bounded_turn(&mut state, &[10, 20, 30], |id| recorder.on_event(id)), None);
    state.make_ready(2);
    // 20 left, 40 joined: 10 stays drained, 30 stays ready, 40 is ready.
    state.realign(&[10, 20, 30], &[10, 30, 40], &mut TurnWalk::default());
    assert_eq!(state.ready, [false, true, true]);
    assert_eq!(bounded_turn(&mut state, &[10, 30, 40], |id| recorder.on_event(id)), None);
    assert_eq!(recorder.events, [10, 20, 30, 30, 40]);
}

#[test]
fn a_realigned_turn_goes_on_where_it_was_and_loses_the_walk_of_a_detached_registration() {
    let mut state = TurnState::new(3);
    let mut walk = TurnWalk::default();
    let ids = [10, 20, 30];
    // The turn handed out 10's event and was answered; 20's event is out next.
    for _ in 0..2 {
        let event = state.next_event(&mut walk, &ids).expect("an event");
        assert_eq!(state.event_answered(&mut walk, EventOutcome::MoreWork), None, "{event}");
    }
    // 10 is detached between the items: the turn goes on with 30, after 20.
    state.realign(&ids, &[20, 30], &mut walk);
    assert_eq!(state.next_event(&mut walk, &[20, 30]), Some(30));
    // A walk that named a detached registration answers nothing.
    state.realign(&[20, 30], &[20], &mut walk);
    assert_eq!(state.event_answered(&mut walk, EventOutcome::Stop), None);
}

/// An attach moves the positions of a turn that began in the middle of the list: the walk
/// comes to a registration again, and it gets no second event.
#[test]
fn an_attach_during_a_turn_calls_no_registration_twice() {
    fn turn(state: &mut TurnState, walk: &mut TurnWalk, ids: &[u64]) -> Option<u64> {
        let event = state.next_event(walk, ids)?;
        assert_eq!(state.event_answered(walk, EventOutcome::MoreWork), None);
        Some(event)
    }
    let mut state = TurnState::new(3);
    state.start_idle(1);
    state.start_idle(2);
    assert_eq!(turn(&mut state, &mut TurnWalk::default(), &[10, 20, 30]), Some(10));
    state.make_ready(1);
    state.make_ready(2);

    let mut walk = TurnWalk::default();
    assert_eq!(turn(&mut state, &mut walk, &[10, 20, 30]), Some(20));
    state.realign(&[10, 20, 30], &[10, 20, 30, 40], &mut walk);
    let rest = std::iter::from_fn(|| turn(&mut state, &mut walk, &[10, 20, 30, 40]));
    assert_eq!(rest.collect::<Vec<_>>(), [30, 40, 10]);
}

#[test]
fn a_failing_event_ends_the_turn_with_the_registration_named() {
    let mut state = TurnState::new(1);
    let failing = |_| EventOutcome::Fail(PortError::Timeout);
    let report = bounded_turn(&mut state, &[5], failing).expect("the turn ends");
    assert_eq!(report, RunReport::runtime_failed(PortError::Timeout, Some(5)));
    assert_eq!(report.reason, StopReason::RuntimeFailed);
}

#[test]
fn a_wait_lasts_until_the_deadline_to_the_nanosecond_and_never_below_zero() {
    let now = Time::from_nanos(5_000_000_000);
    let cases = [
        (1_300_000, Duration::from_nanos(1_300_000)),
        (1, Duration::from_nanos(1)),
        (0, Duration::ZERO),
        (-1_300_000, Duration::ZERO),
    ];
    for (ahead, wait) in cases {
        let deadline = Time::from_nanos(now.nanos() + ahead);
        assert_eq!(time_until(deadline, now), wait, "a deadline {ahead} ns ahead");
    }
}

#[test]
fn a_wait_has_no_limit_unless_work_or_a_deadline_bounds_it() {
    let now = Time::from_nanos(5_000_000_000);
    let soon = Time::from_nanos(now.nanos() + 40);
    // (deadline, work waiting, first turn) -> wait; `None` is a deadline that has passed.
    let cases = [
        ((None, false, false), Some(None), "nothing due: no limit"),
        ((None, true, false), Some(Some(Duration::ZERO)), "work waits"),
        (
            (Some(soon), false, false),
            Some(Some(Duration::from_nanos(40))),
            "the deadline bounds it",
        ),
        ((Some(soon), true, false), Some(Some(Duration::ZERO)), "work waits before the deadline"),
        ((Some(now), false, false), None, "the run is over"),
        ((Some(now), false, true), Some(Some(Duration::ZERO)), "the first turn still happens"),
    ];
    for ((deadline, work, first), wait, what) in cases {
        assert_eq!(next_wait_slice(deadline, now, work, first), wait, "{what}");
    }
}
