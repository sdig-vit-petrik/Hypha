//! The per-registration state of one run: ready flags, due ticks and the bounded turn.

use core::time::Duration;

use hypha_core::port::PortError;
use hypha_core::port::dispatch::{
    AttachmentId, Dispatcher, EventOutcome, Pace, Progression, RunReport, StopReason, TurnCall,
    TurnState, TurnWalk, next_wait_slice, time_until,
};
use hypha_time::Time;

/// Records each call and drains every attachment at its first event, or none when `busy`.
#[derive(Default)]
struct Recorder {
    busy: bool,
    events: Vec<AttachmentId>,
    intervals: Vec<(AttachmentId, u64)>,
}

impl Dispatcher for Recorder {
    fn on_event(&mut self, attachment: AttachmentId) -> EventOutcome {
        self.events.push(attachment);
        if self.busy { EventOutcome::MoreWork } else { EventOutcome::Drained }
    }

    fn on_interval(&mut self, attachment: AttachmentId, missed: u64) -> Progression {
        self.intervals.push((attachment, missed));
        Progression::Continue
    }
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
    assert_eq!(state.dispatch_turn(&IDS, 8, &mut recorder), None);
    assert_eq!(recorder.events, [20]);
    assert!(!state.has_pending_work());

    state.add_ticks(0, 2);
    state.reset(3);
    assert_eq!((state.ready.clone(), state.due.clone()), (vec![true; 3], vec![0; 3]));
    state.reset(0);
    assert_eq!(state.dispatch_turn(&[], 4, &mut recorder), None);
    assert!(!state.has_pending_work());
}

#[test]
fn a_turn_ends_at_its_budget_and_the_next_one_goes_on_with_the_next_registration() {
    let mut state = TurnState::new(2);
    let mut recorder = Recorder { busy: true, ..Recorder::default() };
    for events in [[10, 20, 10], [20, 10, 20]] {
        assert_eq!(state.dispatch_turn(&IDS, 3, &mut recorder), None);
        assert_eq!(std::mem::take(&mut recorder.events), events);
    }
}

/// A walk names the registration of an interval only until its event is handed out.
#[test]
fn a_walk_names_the_registration_whose_interval_is_out() {
    let (mut state, mut walk) = (TurnState::new(1), TurnWalk::default());
    state.add_ticks(0, 3);
    assert_eq!(walk.interval(), None);
    let interval = TurnCall::Interval { attachment: 5, missed: 2 };
    assert_eq!(state.next_call(&mut walk, &[5], 8), Some(interval));
    assert_eq!(walk.interval(), Some(5));
    assert_eq!(state.next_call(&mut walk, &[5], 8), Some(TurnCall::Event(5)));
    assert_eq!(walk.interval(), None);
}

#[test]
fn a_manual_pace_reads_no_clock() {
    assert!(Pace::Host.instant().is_some() && Pace::Host.steady().is_some());
    assert_eq!((Pace::Manual.instant(), Pace::Manual.steady()), (None, None));
}

#[test]
fn ticks_make_a_drained_registration_ready_and_zero_ticks_change_nothing() {
    let mut state = TurnState::new(2);
    let mut recorder = Recorder::default();
    assert_eq!(state.dispatch_turn(&IDS, 8, &mut recorder), None);
    assert_eq!(recorder.events, IDS);
    assert!(!state.has_pending_work());

    state.add_ticks(1, 0);
    assert!(!state.has_pending_work());
    assert_eq!(state.due, [0, 0]);

    state.add_ticks(1, 3);
    state.add_ticks(1, u64::MAX);
    state.add_ticks(7, 1);
    assert_eq!((state.ready.clone(), state.due.clone()), (vec![false, true], vec![0, u64::MAX]));
}

#[test]
fn due_ticks_are_reported_once_as_the_periods_skipped_before_the_event() {
    let mut state = TurnState::new(2);
    let mut recorder = Recorder::default();
    assert_eq!(state.dispatch_turn(&IDS, 8, &mut recorder), None);
    state.add_ticks(0, 3);
    assert_eq!(state.dispatch_turn(&IDS, 8, &mut recorder), None);
    assert_eq!(recorder.intervals, [(10, 2)]);
    assert_eq!(recorder.events, [10, 20, 10]);
    assert_eq!(state.due, [0, 0]);
}

#[test]
fn a_realigned_state_keeps_the_survivors_drops_the_detached_and_starts_the_new_ready() {
    let mut state = TurnState::new(3);
    let mut recorder = Recorder::default();
    assert_eq!(state.dispatch_turn(&[10, 20, 30], 8, &mut recorder), None);
    state.add_ticks(2, 4);
    // 20 left, 40 joined: 10 stays drained, 30 keeps its ticks, 40 is ready.
    state.realign(&[10, 20, 30], &[10, 30, 40], &mut TurnWalk::default());
    assert_eq!((state.ready.clone(), state.due.clone()), (vec![false, true, true], vec![0, 4, 0]));
    assert_eq!(state.dispatch_turn(&[10, 30, 40], 8, &mut recorder), None);
    assert_eq!(recorder.intervals, [(30, 3)]);
    assert_eq!(recorder.events, [10, 20, 30, 30, 40]);
}

#[test]
fn a_realigned_turn_goes_on_where_it_was_and_loses_the_walk_of_a_detached_registration() {
    let mut state = TurnState::new(3);
    let mut walk = TurnWalk::default();
    let ids = [10, 20, 30];
    // The turn handed out 10's event and was answered; 20's event is out next.
    for _ in 0..2 {
        let call = state.next_call(&mut walk, &ids, 8).expect("a call");
        assert_eq!(state.event_answered(&mut walk, EventOutcome::MoreWork), None, "{call:?}");
    }
    // 10 is detached between the items: the turn goes on with 30, after 20.
    state.realign(&ids, &[20, 30], &mut walk);
    let next = state.next_call(&mut walk, &[20, 30], 8).expect("a call");
    assert_eq!(next, TurnCall::Event(30));
    // A walk that named a detached registration answers nothing.
    state.realign(&[20, 30], &[20], &mut walk);
    assert_eq!(state.event_answered(&mut walk, EventOutcome::Stop), None);
}

#[test]
fn a_failing_interval_ends_the_turn_with_the_registration_named() {
    struct Failing;
    impl Dispatcher for Failing {
        fn on_event(&mut self, _attachment: AttachmentId) -> EventOutcome {
            EventOutcome::Drained
        }
        fn on_interval(&mut self, _attachment: AttachmentId, _missed: u64) -> Progression {
            Progression::Fail(PortError::Timeout)
        }
    }
    let mut state = TurnState::new(1);
    state.add_ticks(0, 1);
    let report = state.dispatch_turn(&[5], 8, &mut Failing).expect("the turn ends");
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
    use core::time::Duration as Wait;
    let soon = std::time::Instant::now() + Wait::from_secs(3600);
    // (deadline, work waiting, first turn) -> wait; `None` is a deadline that has passed.
    assert_eq!(next_wait_slice(None, false, false), Some(None), "nothing due: no limit");
    assert_eq!(next_wait_slice(None, true, false), Some(Some(Wait::ZERO)), "work waits");
    let bounded = next_wait_slice(Some(soon), false, false).expect("a run before its deadline");
    assert!(bounded.is_some_and(|wait| wait <= Wait::from_secs(3600)), "the deadline bounds it");
    assert_eq!(next_wait_slice(Some(soon), true, false), Some(Some(Wait::ZERO)));
    let passed = std::time::Instant::now();
    assert_eq!(next_wait_slice(Some(passed), false, false), None, "the run is over");
    assert_eq!(
        next_wait_slice(Some(passed), false, true),
        Some(Some(Wait::ZERO)),
        "the first turn still happens"
    );
}

/// FSR-13: a run may end after one turn, so a turn calls every ready registration once, also
/// when there are more of them than its budget.
#[test]
fn a_turn_reaches_every_ready_registration_whatever_its_budget() {
    let ids = [10, 20, 30];
    let mut state = TurnState::new(ids.len());
    let mut recorder = Recorder::default();
    assert_eq!(state.dispatch_turn(&ids, 2, &mut recorder), None);
    assert_eq!(recorder.events, ids);
}
