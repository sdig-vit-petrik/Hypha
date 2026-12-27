//! A cycle that drives `/clock` for a simulator: what it refuses to become, and a driver
//! that steps once its participants acknowledged the last value, in any turn order. Its
//! schedule (start value, resends, timeouts, pace, open loop) is tested in `hypha_cycle`
//! (`clock_barrier/tests/driver.rs`). The participants are the lockstep stages of
//! [`crate::lockstep_chain`]; a step identifies a sample by its publisher sequence.
#![expect(clippy::arithmetic_side_effects, reason = "test arithmetic on small known values")]

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hypha_core::message::{DecodeOwned as _, EncodeInto as _};
use hypha_msgs::hypha_msgs::ReplayProgress;
use hypha_msgs::rosgraph_msgs::Clock;
use hypha_node::HyphaClockDriverOptions;
use hypha_node::cycle::HyphaCycleInputMode::Queued;
use hypha_node::safe::{self, CallbackAction, Error, HyphaPublisher};
use hypha_node::timeline::{HostClock, SystemClock};

use crate::common::step::{push, run_pulled};
use crate::common::{
    Bus, CLOCK_MD5, Cycle, HANG_LIMIT, Log, MS, ReplayOn, clock_publisher, cycle, log, receive,
    run_status, send, stepping, trigger_tables,
};
use hypha_testkit::unique_name;

use crate::lockstep_chain::{Input, Kind, PERIOD, Record, SILENCE, Stage, on};

const START: i64 = 1_000_000_000;
/// The subscriber queue of the driver's input.
const DEPTH: usize = 8;

fn options() -> HyphaClockDriverOptions {
    HyphaClockDriverOptions { start_nanos: START, timeout_nanos: 300 * MS, real_time_factor: 0.0 }
}

/// The deadline of the driver's `step`-th step: the start value is the barrier, so the
/// first step is one period after it.
fn deadline(step: usize) -> i64 {
    START + i64::try_from(step).expect("a step") * i64::try_from(PERIOD).expect("a period")
}

/// Set the open-loop switch of the launch, which a driver reads when it commits; off is
/// the variable unset, the lockstep.
fn open_loop(on: bool) {
    if on {
        hypha_testkit::set_env("HYPHA_OPEN_LOOP", "1");
    } else {
        hypha_testkit::remove_env("HYPHA_OPEN_LOOP");
    }
}

#[test]
fn a_cycle_refuses_driver_options_it_cannot_run() {
    let bus = Bus::with_parameters("driver_options", &trigger_tables(&[100]));
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let set_driver = |cycle: &Cycle, options| safe::cycle_set_clock_driver(set, cycle.id, options);
    let rate = cycle(set, PERIOD);
    // `/clock` carries seconds in 32 bits: 2^32 s is the first value it cannot hold.
    let limit = (1_i64 << 32) * 1_000_000_000;
    let refused = [
        HyphaClockDriverOptions { timeout_nanos: 0, ..options() },
        HyphaClockDriverOptions { real_time_factor: -1.0, ..options() },
        HyphaClockDriverOptions { real_time_factor: f64::NAN, ..options() },
        HyphaClockDriverOptions { start_nanos: -1, ..options() },
        HyphaClockDriverOptions { start_nanos: limit, ..options() },
    ];
    for options in refused {
        assert_eq!(set_driver(&rate, options), Err(Error::InvalidArgument), "{options:?}");
    }
    assert!(safe::last_error().contains("4294967296 s"), "the text names the limit");
    let largest = HyphaClockDriverOptions { start_nanos: limit - 1, ..options() };
    assert_eq!(set_driver(&rate, largest), Ok(()));
    assert_eq!(set_driver(&cycle(set, 0), options()), Err(Error::InvalidArgument), "no rate");
    let triggered = cycle(set, 0);
    let input = bus.topic(4).2;
    let index = triggered.bind(set, Some(input), Queued, 1).expect("an input");
    bus.trigger(set, &triggered, index, "trigger_100");
    assert_eq!(set_driver(&triggered, options()), Err(Error::InvalidArgument), "a trigger");
    // A participant needs a driver and a name.
    let plain = cycle(set, PERIOD);
    let expect = |cycle: &Cycle, name| safe::cycle_expect_participant(set, cycle.id, name);
    assert_eq!(expect(&plain, "stage_a"), Err(Error::InvalidArgument), "not a driver");
    assert_eq!(expect(&rate, ""), Err(Error::InvalidArgument), "an empty name");
    assert_eq!(expect(&rate, "stage_a"), Ok(()));
}

/// The commit of a driver cycle on a plain node: `prepare` runs before it, with the
/// `WaitSet`, and `participant` names its participant. The process clock after the commit.
fn driver_commit(
    bus: &Bus,
    participant: Option<&str>,
    prepare: impl FnOnce(&safe::HyphaWaitSet),
) -> (Result<(), Error>, bool) {
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let driver = cycle(set, PERIOD);
    safe::cycle_set_clock_driver(set, driver.id, options()).expect("a driver");
    if let Some(name) = participant {
        safe::cycle_expect_participant(set, driver.id, name).expect("a participant");
    }
    prepare(set);
    open_loop(false);
    let committed = safe::cycle_commit(set, driver.id);
    (committed, safe::clock_is_sim_time())
}

/// No preparation before a driver commit.
fn nothing(_: &safe::HyphaWaitSet) {}

#[test]
fn a_driver_commits_only_where_it_alone_owns_the_clock() {
    let peer = Some("peer");
    let bus = Bus::new("driver_commit");
    assert_eq!(driver_commit(&bus, None, nothing), (Err(Error::InvalidArgument), false), "alone");
    let enable = |_: &safe::HyphaWaitSet| safe::clock_enable_sim_time(0).expect("simulated time");
    let refused = driver_commit(&bus, peer, enable);
    assert_eq!(refused.0, Err(Error::InvalidState), "simulated time is already on");
    safe::clock_disable_sim_time();
    let other = Bus::peer("other_clock");
    let clock = clock_publisher(&other);
    let refused = driver_commit(&bus, peer, nothing);
    assert_eq!(refused, (Err(Error::InvalidState), false), "another clock publisher");
    drop((clock, other));
    // A cycle committed before refuses a driver after.
    let commit_first = |set: &safe::HyphaWaitSet| cycle(set, PERIOD).commit(set);
    let refused = driver_commit(&bus, peer, commit_first);
    assert_eq!(refused, (Err(Error::InvalidState), false), "a node with another cycle");
    drop(bus);
    let reader = Bus::on_clock_topic("driver_sim", false);
    safe::clock_disable_sim_time();
    let refused = driver_commit(&reader, peer, nothing);
    assert_eq!(refused.0, Err(Error::InvalidState), "a node that reads /clock");
}

#[test]
fn a_driver_owns_the_clock_from_its_start_until_its_destroy_and_runs_alone() {
    let bus = Bus::new("driver_owns");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let driver = cycle(set, PERIOD);
    safe::cycle_set_clock_driver(set, driver.id, options()).expect("a driver");
    safe::cycle_expect_participant(set, driver.id, "peer").expect("a participant");
    open_loop(false);
    driver.commit(set);
    assert!(safe::clock_is_sim_time(), "the driver owns simulated time");
    assert_eq!(safe::clock_now_nanos(), START);
    let other = cycle(set, PERIOD);
    assert_eq!(safe::cycle_commit(set, other.id), Err(Error::InvalidState), "a second cycle");
    safe::cycle_destroy(set, driver.id).expect("a destroy");
    assert!(!safe::clock_is_sim_time(), "destroying the driver gives simulated time back");
}

/// A driver cycle on its own plain node, which emits its deadline and records what it read.
struct Driver {
    /// The publisher that declared the input's topic.
    _declarer: HyphaPublisher,
    steps: Log<Record>,
    _cycle: Cycle,
    bus: Bus,
}

impl Driver {
    /// The driver on `bus`, reading `input` and writing `output`, which waits for
    /// `expected` within `timeout` and runs in the lockstep when `closed`.
    fn new(bus: Bus, (input, output): (&str, &str), expected: &[&str], closed: bool) -> Self {
        let lease = bus.lease();
        let set = lease.waitset().expect("the WaitSet");
        let steps = Log::default();
        let kept = Arc::clone(&steps);
        let cycle = stepping(set, PERIOD, move |step| {
            let seen = step.samples(0).last().map(|sample| sample.origin.sequence);
            push(&kept, Record { scheduled: step.time.scheduled_nanos, seen });
            let word = u64::try_from(step.time.scheduled_nanos).expect("a deadline");
            step.emit(0, &word.to_le_bytes()).expect("a message");
            CallbackAction::Continue
        });
        // A publisher opens the topic before the participants do.
        let declarer = bus.publisher(input, 0, 0);
        let reader = bus.subscriber(input, DEPTH);
        cycle.bind(set, Some(reader), Queued, DEPTH).expect("an input");
        cycle.output(set, bus.publisher(output, 0, 0), 1);
        let options = HyphaClockDriverOptions { timeout_nanos: 5_000 * MS, ..options() };
        safe::cycle_set_clock_driver(set, cycle.id, options).expect("a driver");
        for name in expected {
            safe::cycle_expect_participant(set, cycle.id, name).expect("a participant");
        }
        // The participants put the process on a placeholder clock; the driver takes it over.
        safe::clock_disable_sim_time();
        open_loop(!closed);
        cycle.commit(set);
        open_loop(false);
        drop(lease);
        Self { _declarer: declarer, steps, _cycle: cycle, bus }
    }

    fn steps(&self) -> Vec<Record> {
        log(&self.steps)
    }

    fn run(&self, nanos: u64) -> i32 {
        run_status(self.bus.lease().waitset().expect("the WaitSet"), nanos)
    }
}

/// A driver and its participants; the drop ends simulated time.
struct Loop {
    stages: Vec<Stage>,
    driver: Driver,
}

impl Loop {
    /// Run the stages and the driver alternately, the stages first with `stages_first`,
    /// until the driver ran `steps` steps.
    fn run(&self, steps: usize, stages_first: bool) {
        let turned = turns_until(|| {
            if !stages_first {
                assert_eq!(self.driver.run(2 * MS), 0, "a driver run failed");
            }
            for stage in &self.stages {
                assert_eq!(stage.run(2 * MS), 0, "a stage run failed");
            }
            if stages_first {
                assert_eq!(self.driver.run(2 * MS), 0, "a driver run failed");
            }
            self.driver.steps().len() >= steps
        });
        assert!(turned, "the driver stalled: a hang");
    }
}

/// Call `turn` until it says done; false when only a hang would end it.
fn turns_until(mut turn: impl FnMut() -> bool) -> bool {
    let began = Instant::now();
    while !turn() {
        if began.elapsed() >= HANG_LIMIT {
            return false;
        }
    }
    true
}

impl Drop for Loop {
    fn drop(&mut self) {
        self.stages.clear();
        safe::clock_disable_sim_time();
    }
}

/// A driver and one participant of `kind` on `inputs` (the first reads the driver), rate
/// for a `period`, else triggered; created in the order clock ownership needs.
fn one_stage(kind: Kind, extra: Option<&str>, period: u64) -> Loop {
    let bus = Bus::new("driver");
    let to_stage = format!("/{}", hypha_testkit::unique_name("drv_out"));
    let to_driver = format!("/{}", hypha_testkit::unique_name("drv_back"));
    let mut inputs = vec![on(&to_stage, SILENCE)];
    inputs.extend(extra.map(|topic| Input { topic, silence: 6 * PERIOD, depth: DEPTH }));
    let stage = Stage::new("stage", kind, &inputs, &[&to_driver], period);
    let driver = Driver::new(bus, (&to_driver, &to_stage), &[stage.name()], true);
    Loop { stages: vec![stage], driver }
}

#[test]
fn a_driver_steps_after_its_participant_acknowledged_and_reads_its_output_a_step_later() {
    let run = one_stage(Kind::Echo, None, PERIOD);
    run.run(50, false);
    let driver = run.driver.steps();
    let expected: Vec<i64> = (1..=driver.len()).map(deadline).collect();
    assert_eq!(driver.iter().map(|step| step.scheduled).collect::<Vec<_>>(), expected);
    // Step k + 1 waits for the stage to acknowledge step k: it is never two behind.
    let stage = run.stages.first().expect("a stage").steps();
    assert!(stage.len() + 2 >= driver.len(), "stage {}, driver {}", stage.len(), driver.len());
    drop(run);
    // A triggered stage answers each driver step; the driver reads that answer, the k-th
    // sample of the stage, in its step k + 1.
    for stages_first in [false, true] {
        let run = one_stage(Kind::Echo, None, 0);
        run.run(30, stages_first);
        let seen: Vec<Option<u64>> = run.driver.steps().iter().map(|step| step.seen).collect();
        let expected: Vec<Option<u64>> =
            (0..seen.len() as u64).map(|k| (k > 0).then_some(k)).collect();
        assert_eq!(seen, expected, "stages first {stages_first}");
    }
}

#[test]
fn a_two_trigger_participant_acknowledges_every_driver_step() {
    let quiet = format!("/{}", hypha_testkit::unique_name("drv_quiet"));
    let run = one_stage(Kind::Echo, Some(&quiet), 0);
    run.run(30, false);
    // The quiet second trigger holds nothing back: the stage steps on each driver output.
    let stage: Vec<i64> = run
        .stages
        .first()
        .expect("a stage")
        .steps()
        .iter()
        .filter(|step| step.seen.is_some())
        .map(|step| step.scheduled)
        .collect();
    let driver: Vec<i64> = run.driver.steps().iter().map(|step| step.scheduled).collect();
    assert!(stage.len() + 2 >= driver.len(), "stage {stage:?}, driver {driver:?}");
    assert_eq!(Some(stage.as_slice()), driver.get(..stage.len()));
}

/// The steps of a two-trigger stage whose first trigger reads a peer that echoes the
/// driver, and whose second reads the driver, until the driver ran 20 steps.
fn two_participant_steps(stages_first: bool) -> Vec<Record> {
    let bus = Bus::new("driver");
    let unique = |label| format!("/{}", hypha_testkit::unique_name(label));
    let (echo, to_driver, from_driver) = (unique("drv_echo"), unique("drv_back"), unique("drv_in"));
    let stage = Stage::new(
        "stage",
        Kind::Echo,
        &[on(&echo, SILENCE), Input { topic: &from_driver, silence: 6 * PERIOD, depth: DEPTH }],
        &[&to_driver],
        0,
    );
    let peer = Stage::new("peer", Kind::Echo, &[on(&from_driver, SILENCE)], &[&echo], 0);
    let expected = [stage.name(), peer.name()];
    let driver = Driver::new(bus, (&to_driver, &from_driver), &expected, true);
    let run = Loop { stages: vec![stage, peer], driver };
    run.run(20, stages_first);
    let stage = run.stages.first().expect("the stage").steps();
    stage.into_iter().filter(|step| step.scheduled <= deadline(15)).collect()
}

#[test]
fn two_samples_of_one_instant_from_two_rounds_step_in_round_order_in_any_turn_order() {
    let reference = two_participant_steps(false);
    assert_eq!(reference, two_participant_steps(true), "the turn order changed the steps");
    // At each deadline the driver's sample (port 1) went out with the driver's step,
    // before `/clock`: the stage steps on it in the first round. The peer's echo (port 0)
    // is sent in that round, so the stage steps on it in the next, whichever node turns
    // first (replay-flow-control.md §4.2).
    let (pairs, _) = reference.as_chunks::<2>();
    assert!(pairs.len() >= 10, "{reference:?}");
    for [first, second] in pairs {
        assert_eq!(first.scheduled, second.scheduled, "{reference:?}");
        assert_eq!((first.seen, second.seen.is_some()), (None, true), "{reference:?}");
    }
}

#[test]
fn a_participant_that_stops_fails_the_driver() {
    let run = one_stage(Kind::Echo, None, PERIOD);
    let clock = run.driver.bus.reader("/clock", CLOCK_MD5, 64);
    let progress = run.driver.bus.reader("/clock_progress", ReplayProgress::SCHEMA_HASH, DEPTH);
    run.run(10, false);
    // Only the driver runs from here: its participant falls silent past the timeout.
    let began = Instant::now();
    let mut status = 0;
    while status == 0 && began.elapsed() < HANG_LIMIT {
        status = run.driver.run(50 * MS);
    }
    assert_eq!(status, hypha_node::status::Error::Timeout as i32);
    // What a step reads is cut at the send time of its round's sample: a repeat keeps it.
    let reports = std::iter::from_fn(|| receive(&progress));
    let (report, _, _) = reports.last().expect("the participant's last report");
    let answered = ReplayProgress::decode_from(&report).expect("a report").clock_sent_nanos;
    let sent = std::iter::from_fn(|| receive(&clock)).map(|(_, sent, _)| sent);
    let unanswered: BTreeSet<u64> = sent.filter(|&sent| sent > answered).collect();
    assert_eq!(unanswered.len(), 1, "a round has one send time: {unanswered:?}");
}

/// The system's monotonic clock with a tick of 10 ms, rounded up: a frame of the past is
/// history to a subscriber.
struct CoarseClock;

impl HostClock for CoarseClock {
    fn steady(&self) -> hypha_time::Time {
        const TICK: i64 = 10_000_000;
        let ticks = SystemClock.steady().nanos() / TICK + 1;
        hypha_time::Time::from_nanos(ticks * TICK)
    }

    fn try_wall(&self) -> Option<hypha_time::Time> {
        SystemClock.try_wall()
    }

    fn instant(&self) -> Instant {
        SystemClock.instant()
    }
}

/// A step's output and the `/clock` sample behind it can fall in one tick of the host clock.
/// The sample still has the later send time, or the round would hold the output back.
#[test]
fn a_clock_sample_is_stamped_after_the_output_sent_before_it() {
    let bus = Bus::on_source("driver", &ReplayOn(&CoarseClock, None));
    let to_stage = format!("/{}", hypha_testkit::unique_name("drv_out"));
    let to_driver = format!("/{}", hypha_testkit::unique_name("drv_back"));
    let stage = Stage::new("stage", Kind::Echo, &[on(&to_stage, SILENCE)], &[&to_driver], 0);
    let driver = Driver::new(bus, (&to_driver, &to_stage), &[stage.name()], true);
    let outputs = stage.bus.subscriber(&to_stage, DEPTH);
    let clock = stage.bus.reader("/clock", CLOCK_MD5, 64);
    let run = Loop { stages: vec![stage], driver };
    run.run(5, false);
    let clocks: Vec<u64> = std::iter::from_fn(|| receive(&clock)).map(|(_, at, _)| at).collect();
    let outputs: Vec<u64> = std::iter::from_fn(|| receive(&outputs)).map(|(_, at, _)| at).collect();
    assert_eq!(outputs.len(), 5, "one output a step");
    let ties: Vec<&u64> = outputs.iter().filter(|at| clocks.contains(at)).collect();
    assert_eq!(ties.len(), 0, "a sample tied with an output: {clocks:?} {outputs:?}");
}

/// #994: an acknowledgement wakes the driver. It looked for one every millisecond, so no step was
/// shorter; a driver that looks once an hour would make none here.
#[test]
fn an_acknowledgement_wakes_the_driver() {
    const HOUR: Duration = Duration::from_secs(3600);
    let bus = Bus::on_source("driver", &ReplayOn(&SystemClock, Some(HOUR)));
    let peer = Bus::peer("answers");
    let clock = peer.reader("/clock", CLOCK_MD5, 64);
    let identity = (ReplayProgress::TYPE_NAME, ReplayProgress::SCHEMA_HASH, "");
    let progress = peer.framework_publisher("/clock_progress", identity);
    let topics = ["drv_back", "drv_out"].map(|label| format!("/{}", unique_name(label)));
    let driver = Driver::new(bus, (&topics[0], &topics[1]), &[&peer.name], true);
    let steps = Arc::clone(&driver.steps);
    let lease = driver.bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let shared = Arc::clone(&set.shared);
    std::thread::scope(|scope| {
        // The participant answers each `/clock` sample until the driver made 5 steps.
        scope.spawn(|| {
            turns_until(|| {
                while let Some((payload, sent, _)) = receive(&clock) {
                    let read = Clock::decode_from(&payload).expect("a /clock value").clock;
                    let report = ReplayProgress {
                        node: peer.name.clone(),
                        clock_nanos: u64::from(read.secs) * 1_000_000_000 + u64::from(read.nsecs),
                        clock_sent_nanos: sent,
                        next_nanos: u64::MAX,
                        sent: 0,
                    };
                    let mut bytes = vec![0; report.encoded_len()];
                    report.encode_into(&mut bytes).expect("a report");
                    send(&progress, &bytes);
                }
                log(&steps).len() >= 5
            });
            shared.request_stop().expect("a stop");
        });
        let report = run_pulled(set, None);
        assert_eq!(report.reason, safe::HYPHA_RUN_REASON_STOPPED);
    });
    assert!(log(&steps).len() >= 5, "an acknowledgement did not wake the driver");
}

#[test]
fn an_expected_participant_that_joins_late_reads_the_first_step() {
    let bus = Bus::new("driver");
    let to_stage = format!("/{}", hypha_testkit::unique_name("drv_out"));
    let to_driver = format!("/{}", hypha_testkit::unique_name("drv_back"));
    let inputs = [on(&to_stage, SILENCE)];
    // The participant's node exists first, as the driver needs, but none of its ports.
    let node = Bus::lockstep_peer("stage", &Stage::tables(&inputs, 0));
    let name = node.name.clone();
    let driver = Driver::new(bus, (&to_driver, &to_stage), &[&name], true);
    for _ in 0..5 {
        assert_eq!(driver.run(2 * MS), 0);
    }
    let stage = Stage::on(node, Kind::Echo, &inputs, &[&to_driver], 0);
    let run = Loop { stages: vec![stage], driver };
    run.run(5, false);
    // The driver's first step emits; the stage's first step must read it, the driver's
    // first sample.
    let sent = run.driver.steps().first().expect("a driver step").scheduled;
    let first = run.stages.first().expect("the stage").steps().first().copied();
    assert_eq!(first, Some(Record { scheduled: sent, seen: Some(1) }), "the first output was lost");
}

#[test]
fn an_open_loop_driver_steps_with_no_participant_report() {
    let bus = Bus::new("driver");
    let topic = format!("/{}", hypha_testkit::unique_name("drv_open"));
    let reader = Bus::peer("clock_reader");
    let clock = reader.reader("/clock", CLOCK_MD5, 32);
    // A named participant that never reports must not hold an open-loop driver.
    let driver = Driver::new(bus, (&topic, &format!("{topic}_out")), &["nobody"], false);
    let stepped = turns_until(|| {
        assert_eq!(driver.run(20 * MS), 0);
        driver.steps().len() >= 3
    });
    assert!(stepped, "the driver stalled: a hang");
    let deadlines: Vec<i64> = driver.steps().iter().map(|step| step.scheduled).collect();
    assert_eq!(deadlines.get(..3), Some(&[deadline(1), deadline(2), deadline(3)][..]));
    let sent = std::iter::from_fn(|| receive(&clock)).count();
    assert!(sent >= 4, "the start value and a value per step went out: {sent}");
    drop((clock, reader, driver));
    safe::clock_disable_sim_time();
}
