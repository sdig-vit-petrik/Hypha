//! A node on simulated time is in the replay lockstep unless `HYPHA_OPEN_LOOP=1` (#102,
//! #549): a replay cycle that lost input samples warns and keeps running. Each lockstep
//! case beside it shows the lockstep. Plain
//! callbacks run as their samples arrive in both modes (#153).
#![expect(clippy::expect_used, reason = "a test fails on a refused setup step")]
#![expect(clippy::arithmetic_side_effects, reason = "test times are small constants")]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use hypha_node::cycle::{
    CycleSnapshots, CycleStepHandler, EmissionView, HyphaCycleBindingOptions, HyphaCycleInputMode,
    HyphaCycleTime, ImageView,
};
use hypha_node::safe;
use hypha_node::safe::CallbackAction;
use hypha_node::status::HyphaStatus;
use hypha_sdk::{BusNode, PublisherOptions, RawPublisher, WaitSet};
use hypha_testkit::unique_name;

const CLOCK_MD5: &str = "a9c97c1d230cfc112e270351a944ee47";
const DATA_TYPE: &str = "std_msgs/UInt8";
const DATA_MD5: &str = "7c8164229e7d2c17eb95e9231617fdee";
const DATA_DEFINITION: &str = "uint8 data\n";
const SECOND: u64 = 1_000_000_000;
const MILLISECOND: u64 = 1_000_000;
/// 2026-10-08T12:00:00Z: the simulated time the tests start at.
const BASE: u64 = 1_791_460_800 * SECOND;
/// One run: long enough for the `WaitSet` to read the samples already queued.
const TURN: Duration = Duration::from_millis(50);

/// Create a node with `create` on simulated time, with `HYPHA_OPEN_LOOP` set to `open_loop`
/// (`None`: the variable unset, the lockstep). The variables are removed again, so the
/// feeder that the test creates next is on host time and takes no part in the replay.
fn on_simulated_time<T>(open_loop: Option<&str>, create: impl FnOnce() -> T) -> T {
    hypha_replay::install();
    hypha_testkit::set_env("HYPHA_USE_SIM_TIME", "1");
    match open_loop {
        Some(value) => hypha_testkit::set_env("HYPHA_OPEN_LOOP", value),
        None => hypha_testkit::remove_env("HYPHA_OPEN_LOOP"),
    }
    let created = create();
    hypha_testkit::remove_env("HYPHA_USE_SIM_TIME");
    hypha_testkit::remove_env("HYPHA_OPEN_LOOP");
    created
}

/// A second node, on host time: the `/clock` publisher and the data publisher.
struct Feeder {
    clock: RawPublisher,
    data: RawPublisher,
    topic: String,
    /// A `/clock_progress` publisher that never reports: the feeder then looks to a
    /// cycle as an upstream in the lockstep that has not run its deadlines.
    _progress: Option<RawPublisher>,
    _node: BusNode,
}

impl Feeder {
    fn new() -> Self {
        Self::create(false)
    }

    fn silent_upstream() -> Self {
        Self::create(true)
    }

    fn create(silent_upstream: bool) -> Self {
        let node = BusNode::new(&unique_name("feeder")).expect("feeder node");
        let clock = node
            .publish_raw_configured(
                "/clock",
                "rosgraph_msgs/Clock",
                CLOCK_MD5,
                "",
                PublisherOptions::default(),
            )
            .expect("/clock publisher");
        let topic = format!("/{}", unique_name("data"));
        let data = node
            .publish_raw_configured(
                &topic,
                DATA_TYPE,
                DATA_MD5,
                DATA_DEFINITION,
                PublisherOptions::default(),
            )
            .expect("data publisher");
        let progress = silent_upstream.then(|| {
            use hypha_sdk::msgs::hypha_msgs::ReplayProgress;
            node.publish_raw_configured(
                "/clock_progress",
                ReplayProgress::TYPE_NAME,
                ReplayProgress::SCHEMA_HASH,
                "",
                PublisherOptions::default(),
            )
            .expect("progress publisher")
        });
        Self { clock, data, topic, _progress: progress, _node: node }
    }

    fn clock(&mut self, nanos: u64) {
        let secs = u32::try_from(nanos / SECOND).expect("ROS time");
        let subsec = u32::try_from(nanos % SECOND).expect("ROS time");
        let mut payload = [0_u8; 8];
        payload[..4].copy_from_slice(&secs.to_le_bytes());
        payload[4..].copy_from_slice(&subsec.to_le_bytes());
        assert!(self.clock.publish(&payload), "/clock is sent");
    }

    fn send(&mut self, value: u8, stamp: u64) {
        assert!(self.data.publish_at_framework_nanos(&[value], stamp), "a sample is sent");
    }
}

/// Run a node with one plain subscription: the clock stands at `BASE`, and one sample
/// stamped ten seconds later is queued. Returns how many callbacks ran.
fn callbacks_run_for_a_sample_ahead_of_the_clock(open_loop: Option<&str>) -> usize {
    let node =
        on_simulated_time(open_loop, || BusNode::new(&unique_name("callbacks"))).expect("node");
    let mut feeder = Feeder::new();
    let subscriber = node.subscribe_raw(&feeder.topic, 8).expect("subscriber");
    let ran = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&ran);
    let mut waitset = WaitSet::new(&node).expect("waitset");
    waitset
        .attach_subscription(subscriber, move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
            Ok(())
        })
        .expect("attach");
    feeder.clock(BASE);
    let first = waitset.run_for(TURN);
    assert!(first.ok(), "{:?}", first.err());
    feeder.send(1, BASE + 10 * SECOND);
    let second = waitset.run_for(TURN);
    assert!(second.ok(), "{:?}", second.err());
    ran.load(Ordering::Relaxed)
}

#[test]
fn an_open_loop_callback_runs_as_its_sample_arrives() {
    assert_eq!(callbacks_run_for_a_sample_ahead_of_the_clock(Some("1")), 1);
}

#[test]
fn a_lockstep_callback_runs_as_its_sample_arrives_too() {
    // Only cycles take part in the lockstep (#153): a plain callback is not held.
    assert_eq!(callbacks_run_for_a_sample_ahead_of_the_clock(None), 1);
}

/// Counts the steps of a cycle.
struct CountSteps(Arc<AtomicUsize>);

impl CycleStepHandler for CountSteps {
    fn step(
        &mut self,
        _image: &ImageView<'_>,
        _time: &HyphaCycleTime,
        _emission: &mut EmissionView<'_, '_>,
    ) -> CallbackAction {
        self.0.fetch_add(1, Ordering::Relaxed);
        CallbackAction::Continue
    }
}

/// What one replay cycle's runs showed.
struct Cycled {
    /// The status the last run ended with.
    status: i32,
    /// The steps the cycle ran in all.
    steps: usize,
    /// The samples its input counted as lost.
    lost: u64,
}

/// Who feeds the cycle's input.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Upstream {
    /// A node on host time, which takes no part in the replay.
    None,
    /// A node on `/clock_progress` that never reports its progress.
    Silent,
}

/// A node on simulated time, with `HYPHA_OPEN_LOOP` at `open_loop`, that runs a 20 ms replay
/// cycle over one four-deep queued input. `drive` feeds it and runs its `WaitSet`, and
/// returns the report of the last run.
fn run_replay_cycle(
    open_loop: Option<&str>,
    upstream: Upstream,
    drive: impl FnOnce(&mut Feeder, &safe::HyphaWaitSet, &AtomicUsize) -> safe::HyphaWaitSetRunReport,
) -> Cycled {
    let node =
        on_simulated_time(open_loop, || safe::node_create(&unique_name("cycled"), None, None))
            .expect("node");
    let mut feeder = match upstream {
        Upstream::None => Feeder::new(),
        Upstream::Silent => Feeder::silent_upstream(),
    };
    let identity = safe::SubscriberIdentity {
        data_type: DATA_TYPE,
        expected_md5: Some(DATA_MD5),
        definition: DATA_DEFINITION,
    };
    let settings = safe::SubscriberSettings {
        depth: 4,
        no_publisher_warning_after_nanos: 0,
        request: hypha_node::safe::QosRequest::Undeclared,
    };
    let subscriber =
        safe::subscribe_typed(&node, &feeder.topic, &identity, settings).expect("subscriber");
    let lease = safe::node_default_waitset(&node).expect("waitset");
    let set = lease.waitset().expect("the lent waitset");
    let source = safe::input_source_create(set, Some(subscriber)).map_err(|(error, _)| error);
    let source = source.expect("input source");
    let steps = Arc::new(AtomicUsize::new(0));
    let handler = CountSteps(Arc::clone(&steps));
    let snapshots = Arc::new(std::sync::OnceLock::new());
    let kept = Arc::clone(&snapshots);
    let adopt = move |_, held: &Arc<CycleSnapshots>| -> Box<dyn CycleStepHandler> {
        kept.get_or_init(|| Arc::clone(held));
        Box::new(handler)
    };
    let cycle =
        safe::cycle_create(set, "cycled", 20 * MILLISECOND, Some(adopt)).expect("cycle created");
    let bind = HyphaCycleBindingOptions {
        mode: HyphaCycleInputMode::Queued as u32,
        max_samples_per_iteration: 64,
        optional: 0,
    };
    safe::cycle_bind_input(set, cycle, &source, &bind).expect("input bound");
    safe::cycle_commit(set, cycle).expect("cycle committed");

    let report = drive(&mut feeder, set, &steps);
    let binding = snapshots.get().map(|held| safe::cycle_binding(held, 0));
    let lost = binding.expect("the cycle's snapshots").expect("binding 0").health.overrun_total;
    safe::cycle_destroy(set, cycle).expect("cycle destroyed");
    assert!(safe::input_source_destroy(source).is_ok(), "source destroyed");
    drop(lease);
    safe::node_destroy(&node);
    Cycled { status: report.status, steps: steps.load(Ordering::Relaxed), lost }
}

/// The first clock value anchors the grid; one sample, which the step at 20 ms takes,
/// gives the transport a sequence to compare a burst with.
fn anchor(feeder: &mut Feeder, set: &safe::HyphaWaitSet) {
    feeder.clock(BASE);
    let anchored = safe::waitset_run(set, Some(TURN)).expect("the anchoring run");
    assert_eq!(anchored.status, 0, "the anchoring run fails nothing");
    feeder.send(0, BASE + MILLISECOND);
    feeder.clock(BASE + 25 * MILLISECOND);
    let first = safe::waitset_run(set, Some(TURN)).expect("the first run");
    assert_eq!(first.status, 0, "the first run fails nothing");
}

/// A burst of sixteen samples overflows the four-deep queue before the clock reaches
/// 200 ms.
fn after_a_replay_loss(open_loop: Option<&str>) -> Cycled {
    run_replay_cycle(open_loop, Upstream::None, |feeder, set, steps| {
        anchor(feeder, set);
        assert_eq!(steps.load(Ordering::Relaxed), 1, "the step at 20 ms ran");
        // Stamped after the deadlines that have run: the queue keeps the last four.
        for value in 1..=16_u8 {
            feeder.send(value, BASE + 30 * MILLISECOND + 10 * MILLISECOND * u64::from(value));
        }
        feeder.clock(BASE + 200 * MILLISECOND);
        safe::waitset_run(set, Some(TURN)).expect("the lossy run")
    })
}

/// The input's publisher is on `/clock_progress` and never reports.
fn with_a_silent_upstream(open_loop: Option<&str>) -> Cycled {
    run_replay_cycle(open_loop, Upstream::Silent, |feeder, set, _| {
        feeder.clock(BASE);
        let anchored = safe::waitset_run(set, Some(TURN)).expect("the anchoring run");
        assert_eq!(anchored.status, 0, "the anchoring run fails nothing");
        feeder.send(0, BASE + MILLISECOND);
        feeder.clock(BASE + 100 * MILLISECOND);
        safe::waitset_run(set, Some(TURN)).expect("the run")
    })
}

/// A cycle holds no deadline for another node, in the open loop or in the lockstep: the
/// scheduler orders a lockstep replay, and a node reads no report of another.
fn holds_no_deadline_for_a_silent_node(open_loop: Option<&str>) {
    let cycled = with_a_silent_upstream(open_loop);
    assert_eq!(cycled.status, 0, "{}", cycled.status);
    assert_eq!(cycled.steps, 5, "the deadlines 20 ms to 100 ms ran");
}

#[test]
fn an_open_loop_replay_cycle_holds_no_deadline_for_a_silent_node_on_the_progress_topic() {
    holds_no_deadline_for_a_silent_node(Some("1"));
}

#[test]
fn a_lockstep_replay_cycle_holds_no_deadline_for_a_silent_node_on_the_progress_topic() {
    holds_no_deadline_for_a_silent_node(None);
}

#[test]
fn an_open_loop_replay_cycle_warns_of_a_lost_sample_and_keeps_running() {
    let lossy = after_a_replay_loss(Some("TRUE"));
    assert_eq!(lossy.status, 0, "a loss outside the lockstep fails no run");
    assert_eq!(lossy.steps, 10, "every deadline up to the clock ran a step");
    assert!(lossy.lost > 0, "the loss is counted, never silent");
}

#[test]
fn a_lockstep_replay_cycle_fails_its_run_on_a_lost_sample() {
    let lossy = after_a_replay_loss(None);
    assert_eq!(lossy.status, HyphaStatus::SequenceGap as i32, "a lossy lockstep step fails");
    assert!(lossy.lost > 0, "the loss is counted");
}

#[test]
fn an_open_loop_value_that_is_not_a_switch_refuses_the_node() {
    let refused = on_simulated_time(Some("off"), || BusNode::new(&unique_name("refused")));
    assert!(refused.is_err(), "'off' is not an open-loop value");
    let kept = on_simulated_time(Some("FALSE"), || BusNode::new(&unique_name("lockstep")));
    assert!(kept.is_ok(), "'FALSE' keeps the lockstep");
}

/// A launch that still sets a retired variable is refused instead of changing mode in
/// silence.
#[test]
fn a_retired_lockstep_variable_refuses_the_node() {
    for retired in ["HYPHA_ENABLE_LOCKSTEP", "HYPHA_REPLAY_LOCKSTEP"] {
        hypha_testkit::set_env(retired, "1");
        let refused = on_simulated_time(None, || BusNode::new(&unique_name("retired")));
        hypha_testkit::remove_env(retired);
        assert!(refused.is_err(), "{retired} is gone");
    }
}

/// A cycle triggered by two inputs of two publishers (#412). It steps on input A's sample
/// stamped 87 ms; input B's sample, stamped 2 ms, arrives after that step. Returns the
/// status of the second run and the steps run.
fn two_triggers_out_of_order(open_loop: Option<&str>) -> (i32, usize) {
    let node = on_simulated_time(open_loop, || {
        safe::node_create(&unique_name("two_triggers"), None, None)
    })
    .expect("node");
    let mut first = Feeder::new();
    let mut second = Feeder::new();
    let identity = safe::SubscriberIdentity {
        data_type: DATA_TYPE,
        expected_md5: Some(DATA_MD5),
        definition: DATA_DEFINITION,
    };
    let settings = || safe::SubscriberSettings {
        depth: 4,
        no_publisher_warning_after_nanos: 0,
        request: hypha_node::safe::QosRequest::Undeclared,
    };
    let lease = safe::node_default_waitset(&node).expect("waitset");
    let set = lease.waitset().expect("the lent waitset");
    let steps = Arc::new(AtomicUsize::new(0));
    let handler = CountSteps(Arc::clone(&steps));
    let adopt =
        move |_, _: &Arc<CycleSnapshots>| -> Box<dyn CycleStepHandler> { Box::new(handler) };
    let cycle = safe::cycle_create(set, "two_triggers", 0, Some(adopt)).expect("cycle created");
    let bind = HyphaCycleBindingOptions {
        mode: HyphaCycleInputMode::Queued as u32,
        max_samples_per_iteration: 4,
        optional: 0,
    };
    let mut sources = Vec::new();
    for topic in [first.topic.clone(), second.topic.clone()] {
        let subscriber =
            safe::subscribe_typed(&node, &topic, &identity, settings()).expect("subscriber");
        let source = safe::input_source_create(set, Some(subscriber)).map_err(|(error, _)| error);
        let source = source.expect("input source");
        let index = safe::cycle_bind_input(set, cycle, &source, &bind).expect("input bound");
        safe::cycle_set_trigger(set, cycle, index).expect("a trigger");
        sources.push(source);
    }
    safe::cycle_commit(set, cycle).expect("cycle committed");

    first.clock(BASE);
    first.send(1, BASE + 87 * MILLISECOND);
    first.clock(BASE + 100 * MILLISECOND);
    let stepped = safe::waitset_run(set, Some(TURN)).expect("the first run");
    assert_eq!(stepped.status, 0, "the first run fails nothing");
    assert_eq!(steps.load(Ordering::Relaxed), 1, "the step at 87 ms ran");
    second.send(2, BASE + 2 * MILLISECOND);
    first.clock(BASE + 110 * MILLISECOND);
    let report = safe::waitset_run(set, Some(TURN)).expect("the second run");

    safe::cycle_destroy(set, cycle).expect("cycle destroyed");
    for source in sources {
        assert!(safe::input_source_destroy(source).is_ok(), "source destroyed");
    }
    drop(lease);
    safe::node_destroy(&node);
    (report.status, steps.load(Ordering::Relaxed))
}

#[test]
fn an_open_loop_cycle_steps_on_a_trigger_of_another_publisher_stamped_before_its_last_step() {
    let (status, steps) = two_triggers_out_of_order(Some("1"));
    assert_eq!(status, 0, "the late trigger stops nothing");
    assert_eq!(steps, 2, "the late trigger runs the next step");
}

#[test]
fn a_lockstep_cycle_refuses_a_trigger_stamped_before_its_last_step() {
    let (status, steps) = two_triggers_out_of_order(None);
    assert_eq!(status, HyphaStatus::SequenceGap as i32, "the lockstep's order is kept");
    assert_eq!(steps, 1);
}
