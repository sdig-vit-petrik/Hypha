//! How the clock rules a triggered cycle's turn: a sample the host clock finds late runs no
//! step and is counted, nothing runs before the first clock value, and a clock that goes back
//! ends the run. Which sample is late is decided in `hypha_cycle::trigger_schedule`; the
//! steps' times are tested in `trigger_steps.rs`.

use std::time::{SystemTime, UNIX_EPOCH};

use hypha_node::HyphaStatus;
use hypha_node::cycle::HyphaCycleInputMode::Queued;
use hypha_node::safe::{CallbackAction, HyphaInputSource, HyphaPublisher};

use crate::common::{Bus, Cycle, MS, run, run_until, send, send_at, set_clock, source, stepping};

const SECOND: i64 = 1_000_000_000;

/// A cycle that a trigger port of silence limit 60 s steps on every sample.
struct Rig {
    cycle: Cycle,
    trigger: HyphaPublisher,
    bus: Bus,
    _input: HyphaInputSource,
}

impl Rig {
    fn new(bus: Bus) -> Self {
        let lease = bus.lease();
        let set = lease.waitset().expect("the WaitSet");
        let (topic, trigger, _) = bus.topic(16);
        let input = source(set, Some(bus.subscriber(&topic, 16)));
        let cycle = stepping(set, 0, |_| CallbackAction::Continue);
        let index = cycle.bind(set, &input, Queued, 1).expect("an input");
        bus.trigger(set, &cycle, index, "trigger");
        cycle.commit(set);
        drop(lease);
        Self { cycle, trigger, bus, _input: input }
    }

    fn with_table(bus: impl FnOnce(&str) -> Bus) -> Self {
        Self::new(bus("[ports.inputs.trigger]\nsilence_ms = 60000\n"))
    }

    /// Run until `steps` steps ran in all.
    fn run_until_steps(&self, steps: u64) {
        let lease = self.bus.lease();
        let set = lease.waitset().expect("the WaitSet");
        assert!(run_until(set, || self.cycle.steps() >= steps), "{steps} steps did not run");
    }
}

fn wall_now() -> i64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).expect("UTC");
    i64::try_from(elapsed.as_nanos()).expect("wall time fits i64")
}

#[test]
fn on_host_time_a_sample_older_than_its_limit_or_than_its_ports_last_step_is_late() {
    let rig = Rig::with_table(|table| Bus::with_parameters("trigger_late", table));
    let age_rejections = || rig.cycle.binding(0).health.age_rejections_total;
    let step_stamp = wall_now();
    send_at(&rig.trigger, &[1], step_stamp);
    rig.run_until_steps(1);
    assert_eq!(age_rejections(), 0);
    // Stamped before the sample that stepped: it runs no step, and the sample behind it does.
    send_at(&rig.trigger, &[2], step_stamp - 5 * SECOND);
    send(&rig.trigger, &[3]);
    rig.run_until_steps(2);
    assert_eq!(age_rejections(), 1, "the sample before the last step of its port");
    // Older than the 60 s limit.
    send_at(&rig.trigger, &[4], wall_now() - 120 * SECOND);
    send(&rig.trigger, &[5]);
    rig.run_until_steps(3);
    assert_eq!(age_rejections(), 2, "the sample older than the limit of its port");
    assert_eq!(rig.cycle.steps(), 3, "a late sample runs no step");
}

#[test]
fn a_triggered_cycle_runs_nothing_before_the_first_clock_value() {
    let rig = Rig::with_table(|table| Bus::on_clock("trigger_no_clock", true, table));
    send_at(&rig.trigger, &[1], 5 * SECOND);
    let lease = rig.bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let report = run(set, 20 * MS);
    assert_eq!(report.status, 0);
    assert_eq!(rig.cycle.steps(), 0);
}

#[test]
fn a_clock_that_goes_back_ends_the_run_of_a_triggered_cycle() {
    let rig = Rig::with_table(|table| Bus::simulated_with("trigger_rewind", 1_000 * SECOND, table));
    let lease = rig.bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    assert_eq!(run(set, MS).status, 0);
    set_clock(500 * SECOND);
    assert_eq!(run(set, 20 * MS).status, HyphaStatus::ClockRewound as i32);
}
