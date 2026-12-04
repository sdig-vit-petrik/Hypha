//! A `WaitSet` wakes for its timers and its notifications alone: nothing polls.
#![cfg(target_os = "linux")]
#![expect(
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    reason = "a failed setup stops the test with its message; the turn counts are small"
)]

use core::time::Duration;

use hypha_core::port::{QosPolicy, QosRequest, TopicSpec, dispatch::AttachmentId};
use hypha_shm::Transport;
use hypha_shm::waitset::{Dispatcher, EventOutcome, Progression, Trigger};
use hypha_testkit::unique_name;
use hypha_time::{Time, steady_now};

const BUDGET: u32 = 64;

/// The period of the timer these tests hold: a 5 Hz cycle.
const TIMER_PERIOD: hypha_time::Duration = hypha_time::Duration::from_nanos(200_000_000);

/// How long each run lasts.
const RUN_LENGTH: Duration = Duration::from_millis(1000);

/// Holds one timer of `TIMER_PERIOD` and counts the turns of the run loop.
struct TimerDispatcher {
    next_due: Time,
    turns: u32,
    timer_runs: u32,
}

impl TimerDispatcher {
    fn new() -> Self {
        Self { next_due: steady_now() + TIMER_PERIOD, turns: 0, timer_runs: 0 }
    }
}

impl Dispatcher for TimerDispatcher {
    fn on_event(&mut self, _attachment: AttachmentId) -> EventOutcome {
        EventOutcome::Drained
    }

    fn on_interval(&mut self, _attachment: AttachmentId, _missed: u64) -> Progression {
        Progression::Continue
    }

    fn on_timers(&mut self) -> Progression {
        let due = steady_now() >= self.next_due;
        if due {
            self.timer_runs += 1;
            self.next_due += TIMER_PERIOD;
        }
        Progression::Continue
    }

    fn on_tick(&mut self) -> Progression {
        self.turns += 1;
        Progression::Continue
    }

    fn next_deadline(&mut self, _now: Time) -> Option<Time> {
        Some(self.next_due)
    }
}

/// The run woke for its timer, and at most once more per timer run.
fn assert_wakes_follow_the_timer(dispatcher: &TimerDispatcher, what: &str) {
    assert!(dispatcher.timer_runs >= 1, "the timer never ran");
    assert!(
        dispatcher.turns <= 2 * dispatcher.timer_runs + 2,
        "{} turns for {} timer runs: {what}",
        dispatcher.turns,
        dispatcher.timer_runs
    );
}

#[test]
fn a_waitset_with_only_a_timer_wakes_at_the_timer_rate() {
    let transport = Transport::with_name(&unique_name("cadence_timer")).expect("transport");
    let mut waitset = transport.waitset(&unique_name("cadence_timer_ctl")).expect("waitset");
    waitset.attach(Vec::new(), Trigger::Timed).expect("attach the timer");

    let mut dispatcher = TimerDispatcher::new();
    let _report = waitset.run_for(BUDGET, RUN_LENGTH, &mut dispatcher);

    // The wakes per timer run are the claim, not how many runs a loaded host managed: a
    // 50 ms poll would add about 15 turns to the 5 runs of an idle host.
    assert_wakes_follow_the_timer(&dispatcher, "the loop woke between timer deadlines");
}

#[test]
fn an_idle_subscription_adds_no_wake() {
    let transport = Transport::with_name(&unique_name("cadence_event")).expect("transport");
    let spec = TopicSpec::new(&format!("/{}", unique_name("cadence_event_topic")))
        .with_type("hypha_test/Data")
        .with_qos(QosRequest::Declared(QosPolicy::new("cadence", 8, 16, 8)));
    let subscriber = transport.subscribe(&spec).expect("subscribe");
    let mut waitset = transport.waitset(&unique_name("cadence_event_ctl")).expect("waitset");
    let listener = subscriber.open_listeners().expect("open a listener");
    waitset.attach(listener, Trigger::Event).expect("attach the subscription");
    waitset.attach(Vec::new(), Trigger::Timed).expect("attach the timer");

    let mut dispatcher = TimerDispatcher::new();
    let _report = waitset.run_for(BUDGET, RUN_LENGTH, &mut dispatcher);

    // Nothing is published, so the run wakes for the timer alone, as without the listener.
    assert_wakes_follow_the_timer(&dispatcher, "an idle subscription woke the run");
}
