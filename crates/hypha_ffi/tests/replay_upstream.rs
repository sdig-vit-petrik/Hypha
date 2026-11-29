//! Upstream hold on simulated time: a node runs a deadline only after its upstream reported it.
#![expect(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "a failing test stops with its message"
)]

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use hypha_core::message::{DecodeOwned as _, EncodeInto as _};
use hypha_msgs::hypha_msgs::ReplayProgress;
use hypha_runtime::replay_progress::REPLAY_PROGRESS_DEFINITION;

mod common;
use crate::common::emit_message;
use crate::common::replay::*;
use crate::common::supervision::bind_trigger;
use crate::common::{c_text, create_node, unique};
use hypha_ffi::waitset::*;
use hypha_ffi::*;

const MS: u64 = 1_000_000;
const SECOND: u64 = 1_000_000_000;
/// The first clock value of every case; the cycles anchor on it.
const BASE: u64 = SECOND;
const PERIOD: u64 = 10 * MS;
const PERIODS: u64 = 30;
/// Subscriber queue depth of every topic; it holds a whole case.
const DEPTH: usize = 32;
/// The identity of the chain topics. Every stage and the player share it.
const CHAIN_MD5: &str = "d9d213e8c146065ec958333c617eb1a6";
const CHAIN_TYPE: &str = "std_msgs/Counter";
/// The silence limit of a triggered stage's trigger.
const SILENCE: u64 = 5 * PERIOD;

/// What a step emits, and what it reads from its input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// Emits the newest input byte plus 1000 times the step index.
    Relay,
    /// Emits the sum of the values it captured.
    Sum,
    /// Emits its own deadline, and reads the newest value captured.
    Echo,
    /// Emits the sample of the trigger port that fired plus a million times the port's
    /// position plus one; 0 on a fallback.
    Tag,
    /// Reads a trigger, its first binding, and a partner, its second, and keeps the words
    /// each held ([`Context::pairs`]); emits the trigger's word.
    Pair,
}

/// One step as the test reads it back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Record {
    scheduled: i64,
    /// The value the step read: the newest captured value, or the sum for `Sum`.
    /// `None` when it captured nothing.
    seen: Option<u64>,
}

struct Context {
    kind: Kind,
    /// How many outputs the cycle has; a step emits its word on each.
    outputs: u32,
    steps: Mutex<Vec<Record>>,
    /// For [`Kind::Pair`], the words of the trigger and of the partner of each step.
    pairs: Mutex<Vec<(Vec<u64>, Vec<u64>)>>,
}

/// The payloads binding `binding` of `image` captured, in order; `None` past the last
/// binding.
unsafe fn captured_by(image: *const HyphaCycleImage, binding: u32) -> Option<Vec<Vec<u8>>> {
    let mut view = HyphaCycleBindingView::default();
    if unsafe { hypha_cycle_image_binding(image, binding, &raw mut view) } != HyphaStatus::Ok {
        return None;
    }
    let mut payloads = Vec::new();
    for index in 0..view.health.capture.sample_count {
        let mut view = HyphaCycleSampleView {
            payload: ptr::null(),
            payload_len: 0,
            transport_sent_nanos: 0,
            sequence: 0,
            publisher_id: 0,
            publisher_sequence: 0,
        };
        let status = unsafe { hypha_cycle_image_sample(image, binding, index, &raw mut view) };
        assert_eq!(status, HyphaStatus::Ok);
        payloads
            .push(unsafe { std::slice::from_raw_parts(view.payload, view.payload_len) }.to_vec());
    }
    Some(payloads)
}

/// The payloads the first binding of `image` captured.
unsafe fn captured(image: *const HyphaCycleImage) -> Vec<Vec<u8>> {
    unsafe { captured_by(image, 0) }.expect("the first binding")
}

/// The binding of `image` that holds a sample, with that sample: the trigger port that fired.
unsafe fn fired(image: *const HyphaCycleImage) -> Option<(u64, Vec<u8>)> {
    (0..)
        .map_while(|binding| unsafe { captured_by(image, binding) })
        .zip(0_u64..)
        .find_map(|(payloads, port)| payloads.into_iter().next().map(|payload| (port, payload)))
}

/// A payload of up to eight bytes as a little-endian value: a player byte or a stage word.
fn little_endian(payload: &[u8]) -> u64 {
    payload.iter().rev().fold(0, |value, byte| value << 8 | u64::from(*byte))
}

fn word(payload: &[u8]) -> u64 {
    let bytes: [u8; 8] = payload.try_into().expect("an eight-byte value");
    u64::from_le_bytes(bytes)
}

extern "C" fn run_step(
    image: *const HyphaCycleImage,
    time: *const HyphaCycleTime,
    emission: *mut HyphaCycleEmission,
    context: *mut c_void,
) -> HyphaCallbackResult {
    let context = unsafe { &*context.cast::<Context>() };
    let scheduled = unsafe { (*time).scheduled_nanos };
    let payloads = unsafe { captured(image) };
    let (seen, emitted) = match context.kind {
        Kind::Relay => {
            let newest = payloads.last().and_then(|payload| payload.first().copied());
            let period = i64::try_from(PERIOD).unwrap();
            let index =
                u64::try_from((scheduled - i64::try_from(BASE).unwrap()) / period).unwrap_or(0);
            let emitted = u64::from(newest.unwrap_or(0)) + 1000 * index;
            (newest.map(u64::from), emitted)
        }
        Kind::Sum => {
            let values: Vec<u64> = payloads.iter().map(|payload| word(payload)).collect();
            let sum = values.iter().fold(0_u64, |total, value| total.saturating_add(*value));
            (if values.is_empty() { None } else { Some(sum) }, sum)
        }
        Kind::Echo => {
            let newest = payloads.last().map(|payload| word(payload));
            (newest, u64::try_from(scheduled).unwrap_or(0))
        }
        Kind::Tag => {
            let tagged = unsafe { fired(image) }
                .map(|(port, payload)| (port + 1) * 1_000_000 + little_endian(&payload));
            (tagged, tagged.unwrap_or(0))
        }
        Kind::Pair => {
            let words = |binding| -> Vec<u64> {
                let payloads = unsafe { captured_by(image, binding) }.expect("a binding");
                payloads.iter().map(|payload| word(payload)).collect()
            };
            let (trigger, partner) = (words(0), words(1));
            let newest = trigger.last().copied();
            context.pairs.lock().expect("pairs").push((trigger, partner));
            (newest, newest.unwrap_or(0))
        }
    };
    context.steps.lock().expect("steps").push(Record { scheduled, seen });
    for output in 0..context.outputs {
        let status = unsafe { emit_message(emission, output, &emitted.to_le_bytes()) };
        assert_eq!(status, HyphaStatus::Ok);
    }
    HyphaCallbackResult { action: HYPHA_ACTION_CONTINUE, status: 0 }
}

/// One node with a cycle that reads its inputs and writes its outputs; the cycle owns the
/// output publishers.
struct Stage {
    name: String,
    node: *mut HyphaNode,
    waitset: *mut HyphaWaitSet,
    /// The input source of each binding, with the publisher that declared its topic.
    inputs: Vec<(*mut HyphaInputSource, *mut HyphaPublisher)>,
    cycle: *mut HyphaCycle,
    context: Box<Context>,
}

/// One input of a stage: its topic, the silence limit of its port when it is a trigger
/// (zero for an input of a triggered stage that is no trigger), and the depth of its
/// subscriber.
#[derive(Clone, Copy)]
struct Input<'a> {
    topic: &'a str,
    silence: u64,
    depth: usize,
}

impl<'a> Input<'a> {
    /// An input on `topic` with a silence limit of `silence` and a queue of `DEPTH`.
    fn on(topic: &'a str, silence: u64) -> Self {
        Self { topic, silence, depth: DEPTH }
    }
}

impl Stage {
    fn new(label: &str, kind: Kind, input: &str, output: &str) -> Self {
        Self::build(label, kind, &[Input::on(input, 0)], &[output], PERIOD)
    }

    /// A stage whose cycle runs on each sample of `input`, falling back after `SILENCE`.
    fn triggered(label: &str, kind: Kind, input: &str, output: &str) -> Self {
        Self::triggers(label, kind, &[Input::on(input, SILENCE)], output)
    }

    /// A stage whose cycle runs on each sample of any of `triggers`.
    fn triggers(label: &str, kind: Kind, triggers: &[Input<'_>], output: &str) -> Self {
        Self::build(label, kind, triggers, &[output], 0)
    }

    /// A stage of a rate cycle of `period`, or of a triggered cycle for a `period` of 0.
    fn build(label: &str, kind: Kind, inputs: &[Input<'_>], outputs: &[&str], period: u64) -> Self {
        let triggered = period == 0;
        let name = unique(label);
        let millis = |silence: u64| i64::try_from(silence / MS).unwrap();
        let is_trigger = |input: &Input<'_>| triggered && input.silence > 0;
        let triggers = inputs.iter().filter(|input| is_trigger(input));
        let tables: Vec<i64> = triggers.map(|input| millis(input.silence)).collect();
        let node = create_sim_node_with_triggers(&name, &tables);
        let waitset = unsafe { create_waitset(node) };
        let outputs: Vec<*mut HyphaPublisher> = outputs
            .iter()
            .map(|output| unsafe { open_declared_publisher(node, output, CHAIN_TYPE, CHAIN_MD5) })
            .collect();
        let context = Box::new(Context {
            kind,
            outputs: u32::try_from(outputs.len()).unwrap(),
            steps: Mutex::new(Vec::new()),
            pairs: Mutex::new(Vec::new()),
        });
        let label = c_text(&name);
        let mut cycle = ptr::null_mut();
        let status = unsafe {
            hypha_cycle_create(
                waitset,
                label.as_ptr(),
                label.as_bytes().len(),
                period,
                Some(run_step),
                (&raw const *context).cast_mut().cast::<c_void>(),
                None,
                &raw mut cycle,
            )
        };
        assert_eq!(status, HyphaStatus::Ok);
        let inputs = inputs
            .iter()
            .map(|input| {
                // The input is created here by a publisher that declares the test policy, so
                // the subscriber may keep its depth. The player feeds the topic later.
                let declarer =
                    unsafe { open_declared_publisher(node, input.topic, CHAIN_TYPE, CHAIN_MD5) };
                let subscriber =
                    unsafe { open_subscriber(node, input.topic, CHAIN_MD5, input.depth) };
                let mut source = ptr::null_mut();
                let status =
                    unsafe { hypha_input_source_create(waitset, subscriber, &raw mut source) };
                assert_eq!(status, HyphaStatus::Ok);
                let bind = HyphaCycleBindingOptions {
                    mode: HyphaCycleInputMode::Queued as u32,
                    max_samples_per_iteration: input.depth,
                    optional: 0,
                };
                let mut index = 0_u32;
                let status = unsafe {
                    hypha_cycle_bind_input(cycle, source, &raw const bind, &raw mut index)
                };
                assert_eq!(status, HyphaStatus::Ok);
                if is_trigger(input) {
                    let bound = unsafe { bind_trigger(cycle, node, index, millis(input.silence)) };
                    assert_eq!(bound.status, HyphaStatus::Ok, "{}", bound.detail);
                    assert_eq!(unsafe { hypha_cycle_set_trigger(cycle, index) }, HyphaStatus::Ok);
                }
                (source, declarer)
            })
            .collect();
        for output in outputs {
            let mut out_index = 0_u32;
            let status = unsafe {
                hypha_cycle_bind_output(
                    cycle,
                    output,
                    HyphaCycleOutputFailure::FailRun as u32,
                    1,
                    &raw mut out_index,
                )
            };
            assert_eq!(status, HyphaStatus::Ok);
        }
        assert_eq!(unsafe { hypha_cycle_commit(cycle) }, HyphaStatus::Ok);
        Self { name, node, waitset, inputs, cycle, context }
    }

    fn steps(&self) -> Vec<Record> {
        self.context.steps.lock().expect("steps").clone()
    }

    fn pairs(&self) -> Vec<(Vec<u64>, Vec<u64>)> {
        self.context.pairs.lock().expect("pairs").clone()
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        unsafe {
            hypha_cycle_destroy(self.cycle);
            for &(source, declarer) in &self.inputs {
                hypha_input_source_destroy(source);
                hypha_publisher_destroy(declarer);
            }
            hypha_node_destroy(self.node);
        }
    }
}

/// A player node, which publishes the input and `/clock` and publishes no progress, and
/// the stages under test.
struct Bus {
    _serial: MutexGuard<'static, ()>,
    player: *mut HyphaNode,
    clock: *mut HyphaPublisher,
    clock_reader: *mut HyphaSubscriber,
    progress: *mut HyphaSubscriber,
    inputs: Vec<*mut HyphaPublisher>,
    stages: Vec<Stage>,
    /// The newest report of each node: its clock and the send time of its sample.
    latest: BTreeMap<String, (u64, u64)>,
}

impl Bus {
    fn new() -> Self {
        let serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let player = create_node(&unique("upstream_player"));
        Self {
            _serial: serial,
            player,
            clock: unsafe { clock_publisher(player) },
            clock_reader: unsafe { open_subscriber(player, "/clock", CLOCK_MD5, 8) },
            progress: unsafe {
                open_subscriber(player, "/clock_progress", ReplayProgress::SCHEMA_HASH, DEPTH)
            },
            inputs: Vec::new(),
            stages: Vec::new(),
            latest: BTreeMap::new(),
        }
    }

    fn add_stage(&mut self, label: &str, kind: Kind, input: &str, output: &str) -> usize {
        self.stages.push(Stage::new(label, kind, input, output));
        self.stages.len() - 1
    }

    /// A rate stage that writes each step's word to every one of `outputs`.
    fn add_fanout(&mut self, label: &str, kind: Kind, input: &str, outputs: &[&str]) -> usize {
        self.stages.push(Stage::build(label, kind, &[Input::on(input, 0)], outputs, PERIOD));
        self.stages.len() - 1
    }

    /// A [`Kind::Pair`] stage that steps on each sample of `trigger` and also reads the
    /// queued input `partner`, which is no trigger.
    fn add_pairing(&mut self, label: &str, trigger: &str, partner: &str, output: &str) -> usize {
        let inputs = [Input::on(trigger, SILENCE), Input::on(partner, 0)];
        self.stages.push(Stage::build(label, Kind::Pair, &inputs, &[output], 0));
        self.stages.len() - 1
    }

    /// A [`Kind::Sum`] rate stage of `period` that reads every one of `inputs`.
    fn add_rate_over(&mut self, label: &str, inputs: &[&str], output: &str, period: u64) -> usize {
        let inputs: Vec<Input<'_>> = inputs.iter().map(|topic| Input::on(topic, 0)).collect();
        self.stages.push(Stage::build(label, Kind::Sum, &inputs, &[output], period));
        self.stages.len() - 1
    }

    fn add_triggered(&mut self, label: &str, kind: Kind, input: &str, output: &str) -> usize {
        self.stages.push(Stage::triggered(label, kind, input, output));
        self.stages.len() - 1
    }

    fn add_triggers(
        &mut self,
        label: &str,
        kind: Kind,
        triggers: &[Input<'_>],
        output: &str,
    ) -> usize {
        self.stages.push(Stage::triggers(label, kind, triggers, output));
        self.stages.len() - 1
    }

    fn stage(&self, index: usize) -> &Stage {
        self.stages.get(index).expect("a stage of this case")
    }

    /// Publish one input on `topic`, stamped with each value's log time `PERIOD * index`.
    fn feed(&mut self, topic: &str, count: u64) {
        let publisher = unsafe { open_publisher(self.player, topic, CHAIN_TYPE, CHAIN_MD5, "") };
        for index in 0..count {
            let stamp = BASE + index * PERIOD;
            let value = u8::try_from(index + 1).expect("the input fits a byte");
            unsafe { send_stamped(publisher, value, i64::try_from(stamp).unwrap()) };
        }
        self.inputs.push(publisher);
    }

    /// Publish `/clock` at `nanos`, and return the send time of that sample.
    fn tick(&self, nanos: u64) -> u64 {
        unsafe { publish_clock(self.clock, nanos) };
        let (_, identity) =
            unsafe { receive_frame(self.clock_reader) }.expect("the clock sample is queued");
        identity.transport_sent_nanos
    }

    fn drain_progress(&mut self) {
        while let Some(payload) = unsafe { receive_payload(self.progress) } {
            let report = ReplayProgress::decode_from(&payload).expect("a progress report decodes");
            self.latest.insert(report.node, (report.clock_nanos, report.clock_sent_nanos));
        }
    }

    /// True when `name` reported a clock of at least `nanos` for a sample sent at or after
    /// `floor`, the send time of the sample that the case publishes for `nanos`.
    fn acked(&self, name: &str, nanos: u64, floor: u64) -> bool {
        self.latest.get(name).is_some_and(|&(clock, sent)| clock >= nanos && sent >= floor)
    }

    /// The player's rounds: once every stage of `awaited` has answered the newest sample
    /// of `nanos`, sent at `newest`, publish `nanos` again. A cycle sends on only after the
    /// other nodes have answered a later sample (replay-flow-control.md §4.2).
    fn next_round(&mut self, nanos: u64, newest: &mut u64, awaited: &[String]) {
        let answered =
            |name: &String| self.latest.get(name).is_some_and(|&(_, sent)| sent >= *newest);
        if awaited.iter().all(answered) {
            *newest = self.tick(nanos);
        }
    }

    /// [`Bus::advance`], waiting for the acknowledgement of the stages in `order` only.
    fn advance_only(&mut self, nanos: u64, order: &[usize]) {
        let floor = self.tick(nanos);
        let mut newest = floor;
        let awaited: Vec<String> =
            order.iter().map(|&index| self.stage(index).name.clone()).collect();
        let started = Instant::now();
        loop {
            for &index in order {
                run_for(self.stage(index).waitset, 2 * MS);
            }
            self.drain_progress();
            let acked =
                order.iter().all(|&index| self.acked(&self.stage(index).name, nanos, floor));
            if acked {
                return;
            }
            self.next_round(nanos, &mut newest, &awaited);
            assert!(
                started.elapsed() < common::HANG_LIMIT,
                "the stages did not acknowledge clock {nanos} ns: a hang"
            );
        }
    }

    /// Publish `nanos` and run the stages in `order` until every stage acknowledges it.
    fn advance(&mut self, nanos: u64, order: &[usize]) {
        let floor = self.tick(nanos);
        let mut newest = floor;
        let awaited: Vec<String> = self.stages.iter().map(|stage| stage.name.clone()).collect();
        let started = Instant::now();
        loop {
            for &index in order {
                run_for(self.stage(index).waitset, 2 * MS);
            }
            self.drain_progress();
            let all_acked = self.stages.iter().all(|stage| self.acked(&stage.name, nanos, floor));
            if all_acked {
                return;
            }
            self.next_round(nanos, &mut newest, &awaited);
            assert!(
                started.elapsed() < common::HANG_LIMIT,
                "the stages did not acknowledge clock {nanos} ns: a hang; reports {:?}, stages {:?}",
                self.latest,
                self.stages.iter().map(|stage| stage.name.clone()).collect::<Vec<_>>()
            );
        }
    }

    /// A case: the anchor, then the clock in steps of `chunk` periods.
    fn replay(&mut self, chunk: u64, order: &[usize]) {
        self.replay_with(chunk, order, || {});
    }

    /// [`Bus::replay`], calling `after` once every stage acknowledged each clock value.
    fn replay_with(&mut self, chunk: u64, order: &[usize], mut after: impl FnMut()) {
        self.advance(BASE, order);
        after();
        let mut at = 0;
        while at < PERIODS {
            at = (at + chunk).min(PERIODS);
            self.advance(BASE + at * PERIOD, order);
            after();
        }
    }

    fn observed(observer: *mut HyphaSubscriber) -> Vec<(u64, u64)> {
        let mut seen = Vec::new();
        while let Some((payload, identity)) = unsafe { receive_frame(observer) } {
            seen.push((word(&payload), identity.framework_sent_nanos));
        }
        seen
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        self.stages.clear();
        unsafe {
            for publisher in &self.inputs {
                hypha_publisher_destroy(*publisher);
            }
            hypha_subscriber_destroy(self.progress);
            hypha_subscriber_destroy(self.clock_reader);
            hypha_publisher_destroy(self.clock);
            hypha_node_destroy(self.player);
        }
        // Simulated time belongs to the process and outlives its nodes: the next bus of
        // this process starts on a fresh clock.
        let _status = hypha_clock_disable_sim_time();
    }
}

/// The output of a chain `ch_a -> ch_b`; `ch_b_first` runs `ch_b` before `ch_a`.
fn chain_output(chunk: u64, ch_b_first: bool) -> Vec<(u64, u64)> {
    let mut bus = Bus::new();
    let a = bus.add_stage("ch_a", Kind::Relay, "/ch_in", "/ch_mid");
    let b = bus.add_stage("ch_b", Kind::Sum, "/ch_mid", "/ch_out");
    let observer = unsafe { open_subscriber(bus.player, "/ch_out", CHAIN_MD5, DEPTH) };
    bus.feed("/ch_in", PERIODS);
    let order = if ch_b_first { [b, a] } else { [a, b] };
    bus.replay(chunk, &order);
    let seen = Bus::observed(observer);
    unsafe { hypha_subscriber_destroy(observer) };
    seen
}

#[test]
fn two_chained_nodes_give_the_same_output_in_any_turn_order() {
    let one_period_per_chunk = chain_output(1, false);
    let b_first = chain_output(10, true);
    let a_first = chain_output(10, false);
    assert_eq!(one_period_per_chunk.len(), usize::try_from(PERIODS).unwrap());
    assert_eq!(b_first, one_period_per_chunk, "b before a changed the output");
    assert_eq!(a_first, one_period_per_chunk, "a before b changed the output");
}
#[test]
fn a_feedback_loop_between_two_nodes_does_not_deadlock() {
    let mut bus = Bus::new();
    let a = bus.add_stage("fb_a", Kind::Echo, "/fb_b_out", "/fb_a_out");
    let b = bus.add_stage("fb_b", Kind::Echo, "/fb_a_out", "/fb_b_out");
    bus.advance(BASE, &[a, b]);
    // One chunk of twenty periods: each node needs the other's progress for every step.
    bus.advance(BASE + 20 * PERIOD, &[a, b]);

    for index in [a, b] {
        let mut steps = bus.stage(index).steps();
        steps.sort_by_key(|step| step.scheduled);
        let expected: Vec<i64> =
            (1..=20).map(|periods| i64::try_from(BASE + periods * PERIOD).unwrap()).collect();
        let scheduled: Vec<i64> = steps.iter().map(|step| step.scheduled).collect();
        assert_eq!(scheduled, expected, "{} stepped every deadline once", bus.stage(index).name);
        for pair in steps.windows(2) {
            let [previous, step] = pair else { continue };
            let seen = step.seen.expect("a step after the first sees the other's output");
            assert_eq!(seen, u64::try_from(previous.scheduled).unwrap(), "{step:?}");
        }
    }
}

/// A rate cycle at half the rate of four triggered nodes ahead of it, as the EKF behind the
/// adapters of a localizer (#405): a 100 Hz source, four triggered nodes that step on each of
/// its samples, and a 50 Hz rate cycle that reads all four. The slow cycle takes no turn
/// while the others run the whole input, as a node that is busy or held does: far more
/// reports reach its progress input than it holds. It must still run every deadline once.
#[test]
fn a_slow_rate_cycle_that_missed_reports_of_its_upstreams_still_runs_every_deadline() {
    let mut bus = Bus::new();
    // One topic per reader: a stage declares the topics it reads, so four readers of one
    // topic would each count the other three as its upstreams.
    let middles: Vec<String> = (0..4).map(|index| format!("/fast{index}_mid")).collect();
    let outputs: Vec<String> = (0..4).map(|index| format!("/fast{index}_out")).collect();
    let middle_topics: Vec<&str> = middles.iter().map(String::as_str).collect();
    let source = bus.add_fanout("src", Kind::Relay, "/fast_in", &middle_topics);
    let mut upstream = vec![source];
    for (index, (middle, output)) in middles.iter().zip(&outputs).enumerate() {
        upstream.push(bus.add_triggered(&format!("fast{index}"), Kind::Relay, middle, output));
    }
    let topics: Vec<&str> = outputs.iter().map(String::as_str).collect();
    let slow = bus.add_rate_over("slow", &topics, "/slow_out", 2 * PERIOD);
    let mut everyone = upstream.clone();
    everyone.push(slow);
    bus.feed("/fast_in", PERIODS);
    bus.advance(BASE, &everyone);

    let end = BASE + PERIODS * PERIOD;
    // The upstreams run the whole input, one /clock per period as a player sends it, while
    // the slow cycle takes no turn: each of the five reports each clock.
    for periods in 1..=PERIODS {
        bus.advance_only(BASE + periods * PERIOD, &upstream);
    }
    // Now it runs, with a progress input that overflowed.
    bus.advance_only(end, &[slow]);

    let mut scheduled: Vec<i64> =
        bus.stage(slow).steps().iter().map(|step| step.scheduled).collect();
    scheduled.sort_unstable();
    let expected: Vec<i64> = (1..=PERIODS / 2)
        .map(|periods| i64::try_from(BASE + periods * 2 * PERIOD).unwrap())
        .collect();
    assert_eq!(scheduled, expected, "the slow cycle ran each of its deadlines once");
}

#[test]
fn a_node_whose_upstream_stops_reporting_holds_without_a_time_limit() {
    let mut bus = Bus::new();
    let up = bus.add_stage("up", Kind::Echo, "/up_in", "/up_out");
    let down = bus.add_stage("down", Kind::Echo, "/up_out", "/down_out");
    // Both read the anchor, and `up` reports it. Then `up` is never run again.
    let floor = bus.tick(BASE);
    for _ in 0..50 {
        run_for(bus.stage(up).waitset, 2 * MS);
        run_for(bus.stage(down).waitset, 2 * MS);
    }
    bus.drain_progress();
    assert!(bus.acked(&bus.stage(up).name, BASE, floor), "the upstream reported the anchor");
    bus.tick(BASE + 20 * PERIOD);

    let mut report =
        HyphaWaitSetRunReport { reason: 0, status: 0, attachment: 0, slow_callbacks: 0 };
    // The player's --timeout names a silent participant; the node itself only holds.
    let status = unsafe { hypha_waitset_run(bus.stage(down).waitset, 500 * MS, &raw mut report) };
    assert_eq!(status, HyphaStatus::Ok);
    assert_eq!(report.reason, hypha_ffi::waitset::HYPHA_RUN_REASON_DEADLINE, "the run only held");
    assert_eq!(report.status, HyphaStatus::Ok as i32);
    assert!(bus.stage(down).steps().is_empty(), "no deadline of the held node ran");
}

#[test]
fn an_input_published_only_by_the_player_never_holds() {
    let mut bus = Bus::new();
    let solo = bus.add_stage("solo", Kind::Relay, "/solo_in", "/solo_out");
    bus.feed("/solo_in", PERIODS);
    for periods in [0, 20] {
        let nanos = BASE + periods * PERIOD;
        let floor = bus.tick(nanos);
        // One run of the node, with no other node running: its progress arrives at once.
        run_for(bus.stage(solo).waitset, 2 * MS);
        bus.drain_progress();
        assert!(bus.acked(&bus.stage(solo).name, nanos, floor), "acked {nanos} ns in one run");
    }
}

/// The output of `ch_a -> ch_b` where `ch_b` runs on each sample of `ch_a`, and the
/// deadlines `ch_a` stepped.
fn triggered_chain_output(chunk: u64, ch_b_first: bool) -> (Vec<(u64, u64)>, Vec<i64>) {
    let mut bus = Bus::new();
    let a = bus.add_stage("tch_a", Kind::Relay, "/tch_in", "/tch_mid");
    let b = bus.add_triggered("tch_b", Kind::Sum, "/tch_mid", "/tch_out");
    let observer = unsafe { open_subscriber(bus.player, "/tch_out", CHAIN_MD5, DEPTH) };
    bus.feed("/tch_in", PERIODS);
    let order = if ch_b_first { [b, a] } else { [a, b] };
    bus.replay(chunk, &order);
    let seen = Bus::observed(observer);
    unsafe { hypha_subscriber_destroy(observer) };
    let deadlines = bus.stage(a).steps().iter().map(|step| step.scheduled).collect();
    (seen, deadlines)
}

#[test]
fn a_triggered_chain_gives_the_same_output_in_any_turn_order() {
    let (reference, deadlines) = triggered_chain_output(1, false);
    assert!(!reference.is_empty(), "the triggered stage produced output");
    let stamps: Vec<i64> =
        reference.iter().map(|&(_, stamp)| i64::try_from(stamp).unwrap()).collect();
    assert_eq!(stamps, deadlines, "each output carries the stamp of the sample that triggered it");
    for chunk in [1, 3, 7] {
        for ch_b_first in [false, true] {
            let (seen, _) = triggered_chain_output(chunk, ch_b_first);
            assert_eq!(seen, reference, "chunk {chunk}, ch_b first {ch_b_first}");
        }
    }
}

#[test]
fn a_feedback_loop_of_a_triggered_and_a_rate_cycle_does_not_deadlock() {
    let mut bus = Bus::new();
    let rate = bus.add_stage("fbt_rate", Kind::Echo, "/fbt_t_out", "/fbt_r_out");
    let triggered = bus.add_triggered("fbt_trig", Kind::Echo, "/fbt_r_out", "/fbt_t_out");
    bus.replay(1, &[rate, triggered]);
    let rate_steps = bus.stage(rate).steps();
    let triggered_steps = bus.stage(triggered).steps();
    assert_eq!(rate_steps.len(), usize::try_from(PERIODS).unwrap(), "{rate_steps:?}");
    let trigger_times: Vec<i64> = triggered_steps.iter().map(|step| step.scheduled).collect();
    let rate_times: Vec<i64> = rate_steps.iter().map(|step| step.scheduled).collect();
    assert_eq!(trigger_times, rate_times, "one triggered step per rate output");
}

#[test]
fn a_loop_of_two_triggered_cycles_holds_without_failing() {
    // Two triggered cycles that wait on each other hold for good under replay: accepted
    // (sim time is development only); the player's --timeout ends such a run.
    let mut bus = Bus::new();
    let a = bus.add_triggered("tloop_a", Kind::Echo, "/tloop_b_out", "/tloop_a_out");
    let b = bus.add_triggered("tloop_b", Kind::Echo, "/tloop_a_out", "/tloop_b_out");
    bus.feed("/tloop_b_out", 1);
    bus.tick(BASE);
    for _ in 0..10 {
        for index in [a, b] {
            let mut report =
                HyphaWaitSetRunReport { reason: 0, status: 0, attachment: 0, slow_callbacks: 0 };
            let waitset = bus.stage(index).waitset;
            let status = unsafe { hypha_waitset_run(waitset, 50 * MS, &raw mut report) };
            assert_eq!(status, HyphaStatus::Ok);
            assert_eq!(report.status, HyphaStatus::Ok as i32, "a hold never fails the run");
        }
    }
    assert!(bus.stage(a).steps().is_empty(), "the held trigger never ran");
}

/// What each step of a cycle that steps on `/pp_imu` held of `/pp_imu` and of its partner
/// `/pp_mag`, when one step of an upstream rate cycle sends one word on both; `pair_first`
/// runs the pairing cycle before the upstream one, and `observe` adds a reader of both
/// topics, as `hypha topic echo` would be.
fn pairs_output(chunk: u64, pair_first: bool, observe: bool) -> Vec<(Vec<u64>, Vec<u64>)> {
    let mut bus = Bus::new();
    let up = bus.add_fanout("pp_up", Kind::Relay, "/pp_in", &["/pp_imu", "/pp_mag"]);
    let pair = bus.add_pairing("pp_pair", "/pp_imu", "/pp_mag", "/pp_out");
    let observers: Vec<*mut HyphaSubscriber> = ["/pp_imu", "/pp_mag"]
        .into_iter()
        .filter(|_| observe)
        .map(|topic| unsafe { open_subscriber(bus.player, topic, CHAIN_MD5, DEPTH) })
        .collect();
    bus.feed("/pp_in", PERIODS);
    let order = if pair_first { [pair, up] } else { [up, pair] };
    bus.replay_with(chunk, &order, || {
        for &observer in &observers {
            let _ = Bus::observed(observer);
        }
    });
    for observer in observers {
        unsafe { hypha_subscriber_destroy(observer) };
    }
    bus.stage(pair).pairs()
}

#[test]
fn a_pair_sent_by_one_upstream_step_is_matched_in_the_step_of_its_trigger_sample() {
    // #231: the partner is stamped with the trigger sample's time, and is in its step.
    let reference = pairs_output(1, false, false);
    assert_eq!(reference.len(), usize::try_from(PERIODS).unwrap(), "{reference:?}");
    for (trigger, partner) in &reference {
        assert_eq!(trigger.len(), 1, "a trigger step: {reference:?}");
        assert_eq!(partner, trigger, "the partner of its own upstream step: {reference:?}");
    }
    for chunk in [1, 3, 7] {
        for pair_first in [false, true] {
            for observe in [false, true] {
                let seen = pairs_output(chunk, pair_first, observe);
                assert_eq!(
                    seen, reference,
                    "chunk {chunk}, pair first {pair_first}, observed {observe}"
                );
            }
        }
    }
}

fn fallback_times(chunk: u64) -> Vec<i64> {
    let mut bus = Bus::new();
    let stage = bus.add_triggered("tfall", Kind::Relay, "/tfall_in", "/tfall_out");
    bus.feed("/tfall_in", 10);
    bus.replay(chunk, &[stage]);
    bus.stage(stage).steps().iter().map(|step| step.scheduled).collect()
}

#[test]
fn a_triggered_cycle_falls_back_at_deterministic_times() {
    let base = i64::try_from(BASE).unwrap();
    let period = i64::try_from(PERIOD).unwrap();
    let silence = i64::try_from(SILENCE).unwrap();
    let last_trigger = base + 9 * period;
    let mut expected: Vec<i64> = (0..10).map(|index| base + index * period).collect();
    let end = base + i64::try_from(PERIODS).unwrap() * period;
    expected.extend((1..).map(|k| last_trigger + k * silence).take_while(|time| *time <= end));
    for chunk in [1, 4] {
        assert_eq!(fallback_times(chunk), expected, "chunk {chunk}");
    }
}

/// A `/clock` that goes back ends the run with `ClockRewound`, so that the process restarts.
#[test]
fn a_rewind_of_the_bus_clock_ends_the_run_of_a_triggered_cycle() {
    let mut bus = Bus::new();
    let stage = bus.add_triggered("trewind", Kind::Relay, "/trewind_in", "/trewind_out");
    bus.advance(BASE + 10 * PERIOD, &[stage]);
    bus.tick(BASE + 2 * PERIOD);
    let status = run_status(bus.stage(stage).waitset, 20 * MS);
    assert_eq!(status, HyphaStatus::ClockRewound as i32);
}

/// A node that publishes one input of a stage and reports its progress by hand: an
/// upstream that has run up to the clock it reports.
struct Upstream {
    name: String,
    node: *mut HyphaNode,
    data: *mut HyphaPublisher,
    progress: *mut HyphaPublisher,
}

impl Upstream {
    fn new(label: &str, topic: &str) -> Self {
        let name = unique(label);
        let node = create_node(&name);
        let data = unsafe { open_publisher(node, topic, CHAIN_TYPE, CHAIN_MD5, "") };
        let progress = unsafe {
            open_publisher(
                node,
                "/clock_progress",
                ReplayProgress::TYPE_NAME,
                ReplayProgress::SCHEMA_HASH,
                REPLAY_PROGRESS_DEFINITION,
            )
        };
        Self { name, node, data, progress }
    }

    /// Send `value` stamped `stamp`.
    fn send(&self, value: u8, stamp: u64) {
        unsafe { send_stamped(self.data, value, i64::try_from(stamp).unwrap()) };
    }

    /// Report that this node ran up to `clock_nanos`.
    fn report(&self, clock_nanos: u64) {
        let message =
            ReplayProgress { node: self.name.clone(), clock_nanos, clock_sent_nanos: clock_nanos };
        let mut payload = vec![0_u8; message.encoded_len()];
        message.encode_into(&mut payload).expect("a report encodes");
        unsafe { send_payload(self.progress, &payload) };
    }
}

impl Drop for Upstream {
    fn drop(&mut self) {
        unsafe {
            hypha_publisher_destroy(self.progress);
            hypha_publisher_destroy(self.data);
            hypha_node_destroy(self.node);
        }
    }
}

#[test]
fn a_single_trigger_waits_for_its_upstream_to_report_the_stamp() {
    let mut bus = Bus::new();
    let stage = bus.add_triggered("hold_t", Kind::Tag, "/hold_in", "/hold_out");
    let upstream = Upstream::new("hold_up", "/hold_in");
    let stamp = BASE + PERIOD;
    upstream.send(1, stamp);
    upstream.report(stamp - 1);
    bus.tick(BASE + 2 * PERIOD);
    let turns = |bus: &Bus| {
        for _ in 0..25 {
            run_for(bus.stage(stage).waitset, 2 * MS);
        }
    };
    turns(&bus);
    // At `stamp - 1` the upstream may still send another trigger stamped `stamp`.
    assert!(bus.stage(stage).steps().is_empty(), "{:?}", bus.stage(stage).steps());
    upstream.report(stamp);
    turns(&bus);
    let scheduled: Vec<i64> = bus.stage(stage).steps().iter().map(|step| step.scheduled).collect();
    assert_eq!(scheduled, [i64::try_from(stamp).unwrap()]);
}

#[test]
fn a_hold_reads_every_queued_report_before_it_waits_again() {
    // Each of four upstreams fills its own progress queue (`PROGRESS_INPUT_DEPTH`, 8), and
    // its last report releases the hold. A turn reads one batch of 8, and the burst wakes
    // the node fewer than four times, so in whatever order the transport hands the 32
    // reports out, a releasing report is left unless the drain goes on by itself (#439).
    let mut bus = Bus::new();
    let topics = ["/bl_a", "/bl_b", "/bl_c", "/bl_d"];
    let triggers: Vec<Input<'_>> =
        (1..).zip(topics).map(|(multiple, topic)| Input::on(topic, multiple * SILENCE)).collect();
    let stage = bus.add_triggers("bl", Kind::Tag, &triggers, "/bl_out");
    let upstreams = topics.map(|topic| Upstream::new("bl_up", topic));
    let stamp = BASE + PERIOD;
    for upstream in &upstreams {
        upstream.send(1, stamp);
    }
    // One `/clock`, sent once. The node takes it and the data, and holds.
    bus.tick(BASE + 2 * PERIOD);
    let waitset = bus.stage(stage).waitset;
    run_for(waitset, 20 * MS);
    assert!(bus.stage(stage).steps().is_empty(), "{:?}", bus.stage(stage).steps());
    // The reports come while the node is outside its run; no later sample wakes it.
    for upstream in &upstreams {
        for behind in (0..8).rev() {
            upstream.report(stamp - behind);
        }
    }
    run_for(waitset, 20 * MS);
    let scheduled: Vec<i64> = bus.stage(stage).steps().iter().map(|step| step.scheduled).collect();
    assert_eq!(scheduled, [i64::try_from(stamp).unwrap(); 4]);
}

/// The output of a cycle that steps on the outputs of two rate stages, which read one
/// player input and so tie at every deadline; `mux_first` runs it before them.
fn two_trigger_output(chunk: u64, mux_first: bool) -> Vec<(u64, u64)> {
    let mut bus = Bus::new();
    let a = bus.add_stage("tt_a", Kind::Relay, "/tt_in", "/tt_a");
    let b = bus.add_stage("tt_b", Kind::Relay, "/tt_in", "/tt_b");
    let triggers = [Input::on("/tt_a", SILENCE), Input::on("/tt_b", 2 * SILENCE)];
    let mux = bus.add_triggers("tt_mux", Kind::Tag, &triggers, "/tt_out");
    let observer = unsafe { open_subscriber(bus.player, "/tt_out", CHAIN_MD5, DEPTH) };
    bus.feed("/tt_in", PERIODS);
    let order = if mux_first { [mux, a, b] } else { [a, b, mux] };
    let mut seen = Vec::new();
    bus.replay_with(chunk, &order, || seen.extend(Bus::observed(observer)));
    unsafe { hypha_subscriber_destroy(observer) };
    seen
}

#[test]
fn two_triggers_give_the_same_output_in_any_turn_order() {
    let reference = two_trigger_output(1, false);
    assert_eq!(reference.len(), 2 * usize::try_from(PERIODS).unwrap(), "{reference:?}");
    for chunk in [1, 3, 7] {
        for mux_first in [false, true] {
            let seen = two_trigger_output(chunk, mux_first);
            assert_eq!(seen, reference, "chunk {chunk}, mux first {mux_first}");
        }
    }
}

#[test]
fn a_tie_runs_in_port_order_after_both_upstreams_report() {
    let output = two_trigger_output(3, true);
    assert_eq!(output.len(), 2 * usize::try_from(PERIODS).unwrap(), "{output:?}");
    let (pairs, rest) = output.as_chunks::<2>();
    assert_eq!(rest, []);
    for pair in pairs {
        let [(first, first_stamp), (second, second_stamp)] = pair;
        assert_eq!(first_stamp, second_stamp, "{pair:?}");
        assert_eq!((first / 1_000_000, second / 1_000_000), (1, 2), "port 0 first: {pair:?}");
    }
}

fn two_trigger_fallback_times(chunk: u64) -> Vec<i64> {
    let mut bus = Bus::new();
    let triggers = [Input::on("/ttf_a", SILENCE), Input::on("/ttf_b", 2 * SILENCE)];
    let stage = bus.add_triggers("ttf", Kind::Tag, &triggers, "/ttf_out");
    bus.feed("/ttf_a", 10);
    bus.feed("/ttf_b", 5);
    bus.replay(chunk, &[stage]);
    bus.stage(stage).steps().iter().map(|step| step.scheduled).collect()
}

#[test]
fn a_two_trigger_cycle_falls_back_at_deterministic_times() {
    let base = i64::try_from(BASE).unwrap();
    let period = i64::try_from(PERIOD).unwrap();
    let silence = i64::try_from(SILENCE).unwrap();
    // Both ports send at the first five periods, port 0 alone at the next five; then the
    // fallbacks count the shorter limit, port 0's.
    let mut expected: Vec<i64> = (0..10)
        .flat_map(|index| std::iter::repeat_n(base + index * period, if index < 5 { 2 } else { 1 }))
        .collect();
    let last_trigger = base + 9 * period;
    let end = base + i64::try_from(PERIODS).unwrap() * period;
    expected.extend((1..).map(|k| last_trigger + k * silence).take_while(|time| *time <= end));
    for chunk in [1, 4] {
        assert_eq!(two_trigger_fallback_times(chunk), expected, "chunk {chunk}");
    }
}

#[test]
fn a_loop_of_a_rate_cycle_and_a_two_trigger_cycle_does_not_deadlock() {
    let mut bus = Bus::new();
    let rate = bus.add_stage("lp_rate", Kind::Echo, "/lp_mux_out", "/lp_rate_out");
    let triggers = [Input::on("/lp_rate_out", SILENCE), Input::on("/lp_player", 2 * SILENCE)];
    let mux = bus.add_triggers("lp_mux", Kind::Tag, &triggers, "/lp_mux_out");
    bus.feed("/lp_player", PERIODS);
    bus.replay(1, &[rate, mux]);
    let rate_steps = bus.stage(rate).steps();
    assert_eq!(rate_steps.len(), usize::try_from(PERIODS).unwrap(), "{rate_steps:?}");
    // One step per rate output and one per player sample.
    let mux_steps = bus.stage(mux).steps();
    let fired = mux_steps.iter().filter(|step| step.seen.is_some()).count();
    assert_eq!(fired, 2 * usize::try_from(PERIODS).unwrap(), "{mux_steps:?}");
}

#[test]
fn a_rewind_ends_the_run_of_a_two_trigger_cycle() {
    let mut bus = Bus::new();
    let triggers = [Input::on("/trw_a", SILENCE), Input::on("/trw_b", 2 * SILENCE)];
    let stage = bus.add_triggers("trw", Kind::Tag, &triggers, "/trw_out");
    bus.advance(BASE + 10 * PERIOD, &[stage]);
    bus.tick(BASE + 2 * PERIOD);
    assert_eq!(run_status(bus.stage(stage).waitset, 20 * MS), HyphaStatus::ClockRewound as i32);
}

#[test]
fn a_trigger_port_overflow_fails_with_sequence_gap_on_that_port() {
    let mut bus = Bus::new();
    let small = Input { depth: 4, ..Input::on("/tov_b", 2 * SILENCE) };
    let stage =
        bus.add_triggers("tov", Kind::Tag, &[Input::on("/tov_a", SILENCE), small], "/tov_out");
    let player = |topic| unsafe { open_publisher(bus.player, topic, CHAIN_TYPE, CHAIN_MD5, "") };
    let (a, b) = (player("/tov_a"), player("/tov_b"));
    for publisher in [a, b] {
        unsafe { send_stamped(publisher, 1, i64::try_from(BASE).unwrap()) };
    }
    bus.advance(BASE, &[stage]);
    // Ten samples into a queue of four, before the step that reads them.
    for index in 1..=10_u8 {
        let stamp = BASE + u64::from(index) * PERIOD;
        unsafe { send_stamped(b, index, i64::try_from(stamp).unwrap()) };
    }
    bus.tick(BASE + 20 * PERIOD);
    let cycle = bus.stage(stage).cycle;
    assert_eq!(run_status(bus.stage(stage).waitset, 20 * MS), HyphaStatus::SequenceGap as i32);
    let overrun = |index: u32| {
        let mut view = HyphaCycleBindingView::default();
        assert_eq!(unsafe { hypha_cycle_binding(cycle, index, &raw mut view) }, HyphaStatus::Ok);
        view.health.overrun_total
    };
    assert_eq!(overrun(0), 0, "port 0 lost nothing");
    assert!(overrun(1) > 0, "port 1 lost its oldest samples");
    unsafe {
        hypha_publisher_destroy(a);
        hypha_publisher_destroy(b);
    }
}
