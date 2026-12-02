//! An idle cycle wakes its `WaitSet` on its own schedule, not by polling: the turns of a run
//! (`node.sweeps`) are counted against the steps. The schedules themselves are tested in
//! `hypha_runtime` (`timer_schedule`, `trigger_schedule`).

use std::fmt::Write as _;

use hypha_node::cycle::HyphaCycleInputMode;
use hypha_node::safe::{
    self, CallbackAction, Declaration, HyphaPublisher, HyphaWaitSet, PayloadCapacity,
    PublisherSettings,
};

use crate::common::{
    Bus, Cycle, MS, cycle, cycle_answering, run, run_until, send, set_clock, source,
};

use HyphaCycleInputMode::{Latest, Queued};

/// A 50 Hz cycle on `bus` with one idle input that no one publishes; `answer` answers each
/// step. A bound source's handle may go: the cycle holds a share of it.
fn idle_50_hz(
    bus: &Bus,
    set: &HyphaWaitSet,
    answer: impl FnMut(u64) -> CallbackAction + Send + 'static,
) -> Cycle {
    let input = source(set, Some(bus.topic(4).2));
    let cycle = cycle_answering(set, 20 * MS, answer);
    cycle.bind(set, &input, Latest, 1).expect("an input");
    safe::cycle_commit(set, cycle.id).expect("a commit");
    cycle
}

#[test]
fn an_idle_50_hz_cycle_wakes_its_waitset_once_per_step() {
    let bus = Bus::new("wakeups");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let cycle = idle_50_hz(&bus, set, |_| CallbackAction::Continue);
    let before = bus.sweeps();
    assert_eq!(run(set, 1_000 * MS).reason, safe::HYPHA_RUN_REASON_DEADLINE);
    let turns = bus.sweeps().saturating_sub(before);
    // A loaded host runs fewer steps; the wakes per step are the claim, not the count.
    let steps = cycle.steps();
    assert!(steps >= 1, "a 50 Hz cycle ran no step in one second");
    assert!(turns <= 2 * steps + 2, "{turns} turns for {steps} steps: the cycle polls");
}

/// A publisher of `/clock`, which declares no policy.
fn clock_publisher(bus: &Bus) -> HyphaPublisher {
    let declaration = Declaration::undeclared(PayloadCapacity::Growable);
    let settings = PublisherSettings { latch: false, loaned_samples: 0, declaration };
    let md5 = "a9c97c1d230cfc112e270351a944ee47";
    safe::publish_with_qos(&bus.node, "/clock", "rosgraph_msgs/Clock", md5, "", settings)
        .expect("a clock publisher")
}

/// Publish `/clock` at `nanos`, as the ROS `secs` and `nsecs` pair.
fn publish_clock(clock: &HyphaPublisher, nanos: u64) {
    let secs = u32::try_from(nanos / 1_000_000_000).expect("secs");
    let nsecs = u32::try_from(nanos % 1_000_000_000).expect("nsecs");
    let mut payload = secs.to_le_bytes().to_vec();
    payload.extend_from_slice(&nsecs.to_le_bytes());
    send(clock, &payload);
}

#[test]
fn an_idle_50_hz_cycle_on_simulated_time_wakes_per_clock_event_not_per_millisecond() {
    const EVENTS: u64 = 50;
    let bus = Bus::on_clock_topic("wakeups_sim", true);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let last = |step| if step >= EVENTS { CallbackAction::Stop } else { CallbackAction::Continue };
    let cycle = idle_50_hz(&bus, set, last);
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

/// A parameter table with one input port `trigger_<ms>` per silence limit.
fn trigger_tables(limits_ms: &[u64]) -> String {
    let mut text = String::new();
    for ms in limits_ms {
        writeln!(text, "[ports.inputs.trigger_{ms}]\nsilence_ms = {ms}").expect("a String");
    }
    text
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
            let input = source(set, Some(subscriber));
            let index = cycle.bind(set, &input, Queued, 1).expect("an input");
            let port = format!("trigger_{ms}");
            bus.supervise(set, cycle, index, &port, (true, false)).expect("a silence limit");
            safe::cycle_set_trigger(set, cycle.id, index).expect("a trigger");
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
    let cycle = cycle(set, 0);
    let _publishers = triggers(&bus, set, &cycle, &[50]);
    let before = bus.sweeps();
    run(set, 1_000 * MS);
    let turns = bus.sweeps().saturating_sub(before);
    // A loaded host runs fewer fallbacks; the wakes per fallback are the claim.
    let fallbacks = cycle.steps();
    assert!(fallbacks >= 1, "no fallback ran in 1 s");
    assert!(turns <= 3 * fallbacks + 2, "{turns} turns for {fallbacks} fallbacks");
}

#[test]
fn a_wildcard_among_triggers_polls_at_a_tenth_of_the_shortest_limit() {
    let bus = Bus::with_parameters("trigger_wild", &trigger_tables(&[100, 10_000]));
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let cycle = cycle(set, 0);
    let (_, _publisher, literal) = bus.topic(8);
    let pattern = format!("/{}/**", hypha_testkit::unique_name("wild"));
    let inputs =
        [literal, bus.subscriber(&pattern, 8)].map(|subscriber| source(set, Some(subscriber)));
    for (input, port) in inputs.iter().zip(["trigger_100", "trigger_10000"]) {
        let index = cycle.bind(set, input, Queued, 1).expect("an input");
        bus.supervise(set, &cycle, index, port, (true, false)).expect("a silence limit");
        safe::cycle_set_trigger(set, cycle.id, index).expect("a trigger");
    }
    safe::cycle_commit(set, cycle.id).expect("a commit");
    let before = bus.sweeps();
    run(set, 1_000 * MS);
    let turns = bus.sweeps().saturating_sub(before);
    // A 10 ms poll, a tenth of the 100 ms limit: about 100 turns and 10 fallbacks. A poll
    // at a tenth of the wildcard's own limit gives about 10, one every millisecond 1000.
    assert!((20..=400).contains(&turns), "{turns} turns in 1 s");
}

#[test]
fn each_trigger_wakes_the_waitset() {
    for port in 0..2_u32 {
        let bus = Bus::with_parameters("trigger_wake", &trigger_tables(&[10_000, 20_000]));
        let lease = bus.lease();
        let set = lease.waitset().expect("the WaitSet");
        let cycle = cycle_answering(set, 0, |_| CallbackAction::Stop);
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
        let held = [0, 1].map(|index| cycle.binding(index).health.capture.sample_count);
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
    assert_eq!(report.status, hypha_node::HyphaStatus::ClockRewound as i32);
}
