//! An idle cycle wakes its `WaitSet` on its own schedule, not by polling: the turns of a run
//! (`waitset_turns`) are counted against the steps. The schedules themselves are tested in
//! `hypha_cycle` (`timer_schedule`, `trigger_schedule`).

use hypha_node::cycle::HyphaCycleInputMode;
use hypha_node::safe::{self, CallbackAction, HyphaPublisher, HyphaWaitSet};

use crate::common::step::stopper;
use crate::common::{
    Bus, Cycle, HANG_LIMIT, MS, clock_publisher, cycle, cycle_answering, publish_clock, run,
    run_pulled, run_until, send, set_clock, trigger_tables,
};

use HyphaCycleInputMode::{Latest, Queued};

/// A 50 Hz cycle on `bus` with one idle input that no one publishes; `answer` answers each
/// step. A bound source's handle may go: the cycle holds a share of it.
fn idle_50_hz(
    bus: &Bus,
    set: &HyphaWaitSet,
    answer: impl FnMut(u64) -> CallbackAction + Send + 'static,
) -> Cycle {
    let input = bus.topic(4).2;
    let cycle = cycle_answering(set, 20 * MS, answer);
    cycle.bind(set, Some(input), Latest, 1).expect("an input");
    safe::cycle_commit(set, cycle.id).expect("a commit");
    cycle
}

/// The steps after which a counted test stops its run: the run ends on a count, not on a
/// span of host time (#64).
const STEPS: u64 = 10;

/// A step answer that stops the run of `set` at step `last`.
fn stop_at(set: &HyphaWaitSet, last: u64) -> impl FnMut(u64) -> CallbackAction + Send + 'static {
    let stop = stopper(set);
    move |step| if step >= last { stop() } else { CallbackAction::Continue }
}

/// Run `set` until a step stops it; only a hang reaches the limit.
fn until_stopped(set: &HyphaWaitSet) {
    let report = run_pulled(set, Some(HANG_LIMIT));
    assert_eq!(report.reason, safe::HYPHA_RUN_REASON_STOPPED, "only a hang ends it otherwise");
}

#[test]
fn an_idle_50_hz_cycle_wakes_its_waitset_once_per_step() {
    let bus = Bus::new("wakeups");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let cycle = idle_50_hz(&bus, set, stop_at(set, STEPS));
    let before = bus.sweeps();
    until_stopped(set);
    let turns = bus.sweeps().saturating_sub(before);
    assert_eq!(cycle.steps(), STEPS);
    assert!(turns <= 2 * STEPS + 2, "{turns} turns for {STEPS} steps: the cycle polls");
}

#[test]
fn an_idle_50_hz_cycle_on_simulated_time_wakes_per_clock_event_not_per_millisecond() {
    const EVENTS: u64 = 50;
    let bus = Bus::on_clock_topic("wakeups_sim", true);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let cycle = idle_50_hz(&bus, set, stop_at(set, EVENTS));
    let clock = clock_publisher(&bus);
    let before = bus.sweeps();
    let report = std::thread::scope(|scope| {
        // The first value takes the phase; each later one passes one deadline. Each is
        // sent once the node's clock shows the one before, so each finds the WaitSet waiting.
        scope.spawn(|| {
            for event in 0..=EVENTS {
                let nanos = 1_000_000_000 + event * 20 * MS;
                publish_clock(&clock, nanos);
                let seen = || u64::try_from(safe::clock_now_nanos()).is_ok_and(|now| now >= nanos);
                let ok = hypha_testkit::wait_until(std::time::Duration::from_secs(60), seen);
                assert!(ok, "the clock event {event} never reached the node");
            }
        });
        run(set, 60_000 * MS)
    });
    let turns = bus.sweeps().saturating_sub(before);
    assert_eq!(report.reason, safe::HYPHA_RUN_REASON_STOPPED, "the clock second did not pass");
    assert_eq!(cycle.steps(), EVENTS, "one step per period of the clock second");
    // About two turns per clock event, its wake and its step; a 50 ms poll adds 20 a second.
    assert!(turns <= 3 * (EVENTS + 1), "{turns} turns for {} clock events", EVENTS + 1);
}

/// One trigger per limit on `cycle`, each on a topic of its own, and its publisher; then
/// the commit.
fn triggers(
    bus: &Bus,
    set: &HyphaWaitSet,
    cycle: &Cycle,
    limits_ms: &[u64],
) -> Vec<HyphaPublisher> {
    let publishers = limits_ms
        .iter()
        .map(|ms| {
            let (_, publisher, subscriber) = bus.topic(8);
            let index = cycle.bind(set, Some(subscriber), Queued, 1).expect("an input");
            bus.trigger(set, cycle, index, &format!("trigger_{ms}"));
            publisher
        })
        .collect();
    safe::cycle_commit(set, cycle.id).expect("a commit");
    publishers
}

#[test]
fn an_idle_trigger_wakes_its_waitset_for_its_silence_limit_alone() {
    let bus = Bus::with_parameters("trigger_idle", &trigger_tables(&[50]));
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let cycle = cycle_answering(set, 0, stop_at(set, STEPS));
    let _publishers = triggers(&bus, set, &cycle, &[50]);
    let before = bus.sweeps();
    until_stopped(set);
    let turns = bus.sweeps().saturating_sub(before);
    assert_eq!(cycle.steps(), STEPS, "one fallback a silence limit");
    assert!(turns <= 3 * STEPS + 2, "{turns} turns for {STEPS} fallbacks");
}

#[test]
fn each_trigger_wakes_the_waitset() {
    for port in 0..2_u32 {
        let bus = Bus::with_parameters("trigger_wake", &trigger_tables(&[10_000, 20_000]));
        let lease = bus.lease();
        let set = lease.waitset().expect("the WaitSet");
        let stop = stopper(set);
        let cycle = cycle_answering(set, 0, move |_| stop());
        let publishers = triggers(&bus, set, &cycle, &[10_000, 20_000]);
        let publisher = publishers.get(port as usize).expect("a trigger");
        let before = bus.sweeps();
        // The sample goes out once the run waits; only its port's listener can end the run
        // before the first fallback, due in 10 s.
        let report = std::thread::scope(|scope| {
            scope.spawn(|| {
                let waits = || bus.sweeps() > before;
                assert!(hypha_testkit::wait_until(std::time::Duration::from_secs(60), waits));
                send(publisher, &[1]);
            });
            run(set, 5_000 * MS)
        });
        assert_eq!(report.reason, safe::HYPHA_RUN_REASON_STOPPED, "port {port}: no step ran");
        assert_eq!(cycle.steps(), 1, "port {port}");
        let held =
            [0, 1].map(|index| cycle.binding(index).capture.unwrap_or_default().sample_count);
        let expected = if port == 0 { [1, 0] } else { [0, 1] };
        assert_eq!(held, expected, "port {port} fired");
    }
}

#[test]
fn a_cycle_does_not_step_at_simulated_time_zero_until_the_clock_moves() {
    // The timer runs on framework time, so a clock frozen at zero never makes a step due.
    let bus = Bus::simulated("sim_zero", 0);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let cycle = cycle(set, 10 * MS);
    safe::cycle_commit(set, cycle.id).expect("a commit");
    run(set, 150 * MS);
    assert_eq!(cycle.steps(), 0, "no step may run at simulated time zero");
    set_clock(1_000_000_000);
    assert!(run_until(set, || cycle.steps() > 0), "the step runs once the clock moves");
}

#[test]
fn a_rewind_of_simulated_time_ends_the_run() {
    let bus = Bus::simulated("sim_rewind", 1_000_000_000);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let cycle = cycle(set, 50 * MS);
    safe::cycle_commit(set, cycle.id).expect("a commit");
    set_clock(1_100_000_000);
    assert_eq!(run(set, 150 * MS).status, 0, "time moved forward");
    set_clock(500_000_000);
    let report = run(set, 150 * MS);
    assert_eq!(report.reason, safe::HYPHA_RUN_REASON_RUNTIME_FAILED);
    assert_eq!(report.status, hypha_node::status::Error::ClockRewound as i32);
}
