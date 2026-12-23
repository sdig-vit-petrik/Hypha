//! Nodes in the replay lockstep, driven as the player drives them: a node runs a deadline
//! once its upstream reported it, so chains, loops and triggers give the same output in any
//! turn order. The player's rounds are `hypha_replay::rules::clock_barrier` (tested there).
//!
//! A step identifies a sample by its publisher sequence: the k-th frame of a publisher
//! carries k ([`Step::samples`]).
#![expect(
    clippy::arithmetic_side_effects,
    reason = "test step counts and timestamps are small known constants"
)]

use std::sync::Arc;
use std::time::Instant;

use hypha_core::message::DecodeOwned as _;
use hypha_msgs::hypha_msgs::ReplayProgress;
use hypha_node::cycle::HyphaCycleInputMode::Queued;
use hypha_node::safe::{self, CallbackAction, HyphaInputSource, HyphaPublisher, HyphaSubscriber};
use hypha_replay::rules::clock_barrier::{Activity, Participants, Round, next_value, round_state};

use crate::common::step::push;
use crate::common::{
    Bus, CLOCK_MD5, Cycle, HANG_LIMIT, Log, MS, Step, clock_publisher, log, publish_clock, receive,
    repeat_clock, run_status, send_at, source, stepping, trigger_tables,
};

pub(crate) const SECOND: u64 = 1_000_000_000;
/// The first clock value of every case; the cycles anchor on it.
pub(crate) const BASE: u64 = SECOND;
pub(crate) const PERIOD: u64 = 10 * MS;
pub(crate) const PERIODS: u64 = 30;
/// [`PERIODS`] as a count of steps.
pub(crate) const STEPS: usize = 30;
/// The subscriber queue of every topic; it holds a whole case.
pub(crate) const DEPTH: usize = 32;
/// The silence limit of a triggered stage's trigger.
pub(crate) const SILENCE: u64 = 5 * PERIOD;

pub(crate) fn signed(nanos: u64) -> i64 {
    i64::try_from(nanos).expect("a time in range")
}

/// What a step reads of its inputs and emits.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Emits its newest input plus 1000 times the step index.
    Relay,
    /// Emits the sum of the inputs it captured.
    Sum,
    /// Emits its own deadline, and reads its newest input.
    Echo,
    /// Emits the input of the trigger port that fired plus a million times the port's
    /// position plus one; 0 on a fallback.
    Tag,
    /// Reads a trigger, its first binding, and a partner, its second, and keeps what each
    /// held; emits the trigger's.
    Pair,
}

/// One step as the test reads it back: its deadline and what it read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Record {
    pub(crate) scheduled: i64,
    pub(crate) seen: Option<u64>,
}

/// The publisher sequences binding `index` holds in `step`.
fn captured(step: &Step<'_, '_, '_, '_>, index: u32) -> Vec<u64> {
    step.samples(index).iter().map(|sample| sample.origin.sequence).collect()
}

/// What a step of `kind` reads, and the word it emits.
fn compute(
    kind: Kind,
    step: &Step<'_, '_, '_, '_>,
    pairs: &Log<(Vec<u64>, Vec<u64>)>,
) -> (Option<u64>, u64) {
    let scheduled = u64::try_from(step.time.scheduled_nanos).expect("a deadline");
    let newest = captured(step, 0).last().copied();
    match kind {
        Kind::Relay => (newest, newest.unwrap_or(0) + 1000 * ((scheduled - BASE) / PERIOD)),
        Kind::Sum => {
            let values = captured(step, 0);
            let sum = values.iter().sum();
            (newest.map(|_| sum), sum)
        }
        Kind::Echo => (newest, scheduled),
        Kind::Tag => {
            let ports = (0..).map_while(|port| step.binding(port).ok().map(|_| port));
            let fired = ports.zip(0_u64..).find_map(|(port, position)| {
                captured(step, port).first().map(|value| (position + 1) * 1_000_000 + value)
            });
            (fired, fired.unwrap_or(0))
        }
        Kind::Pair => {
            let (trigger, partner) = (captured(step, 0), captured(step, 1));
            push(pairs, (trigger, partner));
            (newest, newest.unwrap_or(0))
        }
    }
}

/// One input of a stage: its topic, the silence limit of its port when it is a trigger
/// (zero for an input that is no trigger), and the depth of its subscriber.
#[derive(Clone, Copy)]
pub(crate) struct Input<'a> {
    pub(crate) topic: &'a str,
    pub(crate) silence: u64,
    pub(crate) depth: usize,
}

pub(crate) fn on(topic: &str, silence: u64) -> Input<'_> {
    Input { topic, silence, depth: DEPTH }
}

/// One node in the lockstep with a cycle that reads its inputs and writes its outputs.
pub(crate) struct Stage {
    pub(crate) cycle: Cycle,
    /// Each input's source, and the publisher that declared its topic.
    _inputs: Vec<(HyphaInputSource, HyphaPublisher)>,
    steps: Log<Record>,
    pairs: Log<(Vec<u64>, Vec<u64>)>,
    pub(crate) bus: Bus,
}

impl Stage {
    /// A stage of a rate cycle of `period`, or of a triggered cycle for a `period` of 0,
    /// whose inputs with a silence limit are its triggers.
    pub(crate) fn new(
        label: &str,
        kind: Kind,
        inputs: &[Input<'_>],
        outputs: &[&str],
        period: u64,
    ) -> Self {
        let bus = Bus::lockstep_peer(label, &Self::tables(inputs, period));
        Self::on(bus, kind, inputs, outputs, period)
    }

    /// The parameter file of a stage: a trigger table per input with a silence limit.
    pub(crate) fn tables(inputs: &[Input<'_>], period: u64) -> String {
        let limits: Vec<u64> = inputs
            .iter()
            .filter(|input| period == 0 && input.silence > 0)
            .map(|input| input.silence / MS)
            .collect();
        trigger_tables(&limits)
    }

    /// [`Stage::new`] on `bus`, a node of [`Stage::tables`] created before.
    pub(crate) fn on(
        bus: Bus,
        kind: Kind,
        inputs: &[Input<'_>],
        outputs: &[&str],
        period: u64,
    ) -> Self {
        let is_trigger = |input: &Input<'_>| period == 0 && input.silence > 0;
        let lease = bus.lease();
        let set = lease.waitset().expect("the WaitSet");
        let publishers: Vec<HyphaPublisher> =
            outputs.iter().map(|topic| bus.publisher(topic, 0, 0)).collect();
        let count = u32::try_from(publishers.len()).expect("a few outputs");
        let (steps, pairs) = (Log::default(), Log::default());
        let (kept, paired) = (Arc::clone(&steps), Arc::clone(&pairs));
        let cycle = stepping(set, period, move |step| {
            let (seen, word) = compute(kind, step, &paired);
            push(&kept, Record { scheduled: step.time.scheduled_nanos, seen });
            for output in 0..count {
                step.emit(output, &word.to_le_bytes()).expect("a message");
            }
            CallbackAction::Continue
        });
        let inputs = inputs
            .iter()
            .map(|input| {
                // A publisher opens the topic; the player feeds it later.
                let declarer = bus.publisher(input.topic, 0, 0);
                let reader = source(set, Some(bus.subscriber(input.topic, input.depth)));
                let index = cycle.bind(set, &reader, Queued, input.depth).expect("an input");
                if is_trigger(input) {
                    bus.trigger(set, &cycle, index, &format!("trigger_{}", input.silence / MS));
                }
                (reader, declarer)
            })
            .collect();
        for publisher in publishers {
            cycle.output(set, publisher, 1);
        }
        cycle.commit(set);
        drop(lease);
        Self { cycle, _inputs: inputs, steps, pairs, bus }
    }

    pub(crate) fn steps(&self) -> Vec<Record> {
        log(&self.steps)
    }

    /// The name of the stage's node, as a driver expects it.
    pub(crate) fn name(&self) -> &str {
        &self.bus.name
    }

    pub(crate) fn deadlines(&self) -> Vec<i64> {
        self.steps().iter().map(|step| step.scheduled).collect()
    }

    /// Run the stage's `WaitSet` for `nanos`, and return the run's status.
    pub(crate) fn run(&self, nanos: u64) -> i32 {
        run_status(self.bus.lease().waitset().expect("the WaitSet"), nanos)
    }

    /// Run the stage in short slices until a run ends with a status, and return it.
    pub(crate) fn run_until_failure(&self) -> i32 {
        let began = Instant::now();
        loop {
            let status = self.run(2 * MS);
            if status != 0 || began.elapsed() >= HANG_LIMIT {
                return status;
            }
        }
    }
}

/// A player node, which publishes the inputs and `/clock` and publishes no progress, and
/// the stages under test.
pub(crate) struct Chain {
    stages: Vec<Stage>,
    inputs: Vec<HyphaPublisher>,
    clock: HyphaPublisher,
    clock_reader: Arc<HyphaSubscriber>,
    progress: Arc<HyphaSubscriber>,
    /// The newest report of each node: its clock and the send time of its sample.
    participants: Participants,
    /// The last `/clock` value the stages settled.
    settled: Option<u64>,
    player: Bus,
}

impl Chain {
    pub(crate) fn new() -> Self {
        let player = Bus::new("upstream_player");
        Self {
            stages: Vec::new(),
            inputs: Vec::new(),
            clock: clock_publisher(&player),
            clock_reader: player.reader("/clock", CLOCK_MD5, 8),
            progress: player.reader("/clock_progress", ReplayProgress::SCHEMA_HASH, DEPTH),
            participants: Participants::new(Instant::now()),
            settled: None,
            player,
        }
    }

    pub(crate) fn add(
        &mut self,
        label: &str,
        kind: Kind,
        inputs: &[Input<'_>],
        outputs: &[&str],
        period: u64,
    ) -> usize {
        self.stages.push(Stage::new(label, kind, inputs, outputs, period));
        self.stages.len() - 1
    }

    /// A rate stage that reads `input` and writes `output`.
    pub(crate) fn rate(&mut self, label: &str, kind: Kind, input: &str, output: &str) -> usize {
        self.add(label, kind, &[on(input, 0)], &[output], PERIOD)
    }

    /// A stage that runs on each sample of `input`, falling back after `SILENCE`.
    pub(crate) fn triggered(
        &mut self,
        label: &str,
        kind: Kind,
        input: &str,
        output: &str,
    ) -> usize {
        self.add(label, kind, &[on(input, SILENCE)], &[output], 0)
    }

    pub(crate) fn stage(&self, index: usize) -> &Stage {
        &self.stages[index]
    }

    /// A reader of `topic` on the player.
    pub(crate) fn observe(&self, topic: &str) -> Arc<HyphaSubscriber> {
        self.player.subscriber(topic, DEPTH)
    }

    /// A publisher of `topic` on the player.
    pub(crate) fn publisher(&mut self, topic: &str) -> usize {
        self.inputs.push(self.player.publisher(topic, 0, 0));
        self.inputs.len() - 1
    }

    /// Send on input `publisher` one frame stamped `stamp`.
    pub(crate) fn send(&self, publisher: usize, stamp: u64) {
        send_at(&self.inputs[publisher], &[1], i64::try_from(stamp).expect("a stamp"));
    }

    /// Publish `count` inputs on `topic`, the one of index `i` stamped `BASE + PERIOD * i`.
    pub(crate) fn feed(&mut self, topic: &str, count: u64) {
        let publisher = self.publisher(topic);
        (0..count).for_each(|index| self.send(publisher, BASE + index * PERIOD));
    }

    /// Publish `/clock` at `nanos`, and return the send time of that sample.
    pub(crate) fn tick(&self, nanos: u64) -> u64 {
        publish_clock(&self.clock, nanos);
        receive(&self.clock_reader).expect("the clock sample is queued").1
    }

    pub(crate) fn drain_progress(&mut self) {
        while let Some((payload, _, _)) = receive(&self.progress) {
            let report = ReplayProgress::decode_from(&payload).expect("a progress report decodes");
            let activity = Activity { next_nanos: report.next_nanos, sent: report.sent };
            let (clock, sent) = (report.clock_nanos, report.clock_sent_nanos);
            self.participants.observe_activity(&report.node, clock, sent, activity, Instant::now());
        }
    }

    /// Settle `/clock` at `nanos` as the player does (replay-flow-control.md §4.3): publish
    /// it, run the stages in `order`, and publish it again while a stage is below it or sent
    /// a sample in the round. False when only a hang would end it.
    fn settle(&mut self, nanos: u64, order: &[usize], awaited: &[String]) -> bool {
        self.participants.begin_round();
        let mut floor = self.tick(nanos);
        let began = Instant::now();
        while began.elapsed() < HANG_LIMIT {
            for &index in order {
                self.stage(index).run(2 * MS);
            }
            self.drain_progress();
            match round_state(&self.participants, awaited, floor, nanos) {
                Round::Settled => return true,
                Round::Again(_) => {
                    self.participants.begin_round();
                    floor = self.tick(nanos);
                }
                Round::Waiting(_) => {}
            }
        }
        false
    }

    /// Take `/clock` to `nanos` as the player does: settle the last value again, then each
    /// earliest event the stages report, at most `nanos`.
    pub(crate) fn advance(&mut self, nanos: u64, order: &[usize]) {
        let awaited: Vec<String> = self.stages.iter().map(|stage| stage.bus.name.clone()).collect();
        let mut value = self.settled.map_or(nanos, |settled| settled.min(nanos));
        loop {
            let settled = self.settle(value, order, &awaited);
            assert!(settled, "clock {value} did not settle: a hang; {:?}", self.participants);
            self.settled = Some(value);
            if value >= nanos {
                return;
            }
            value = next_value(&self.participants, &awaited, value, nanos);
        }
    }

    /// A case: the anchor, then the clock in steps of `chunk` periods, calling `after` once
    /// every stage acknowledged each value.
    pub(crate) fn replay(&mut self, chunk: u64, order: &[usize], mut after: impl FnMut()) {
        self.advance(BASE, order);
        after();
        let mut at = 0;
        while at < PERIODS {
            at = (at + chunk).min(PERIODS);
            self.advance(BASE + at * PERIOD, order);
            after();
        }
    }
}

impl Drop for Chain {
    fn drop(&mut self) {
        self.stages.clear();
        // Simulated time belongs to the process and outlives its nodes: the next chain
        // starts on a fresh clock.
        safe::clock_disable_sim_time();
    }
}

/// Each word `observer` holds, with its framework send stamp.
pub(crate) fn observed(observer: &HyphaSubscriber) -> Vec<(u64, u64)> {
    let word = |payload: Vec<u8>| u64::from_le_bytes(payload.try_into().expect("a word"));
    std::iter::from_fn(|| receive(observer))
        .map(|(payload, _, stamp)| (word(payload), stamp))
        .collect()
}

/// The output of `ch_a -> ch_b` (`ch_b` triggered on `ch_a` with `triggered`) in steps of
/// `chunk` periods, `ch_b` run first with `b_first`, and the deadlines `ch_a` stepped.
fn chain_output(chunk: u64, b_first: bool, triggered: bool) -> (Vec<(u64, u64)>, Vec<i64>) {
    let mut chain = Chain::new();
    let a = chain.rate("ch_a", Kind::Relay, "/ch_in", "/ch_mid");
    let b = if triggered {
        chain.triggered("ch_b", Kind::Sum, "/ch_mid", "/ch_out")
    } else {
        chain.rate("ch_b", Kind::Sum, "/ch_mid", "/ch_out")
    };
    let observer = chain.observe("/ch_out");
    chain.feed("/ch_in", PERIODS);
    let order = if b_first { [b, a] } else { [a, b] };
    chain.replay(chunk, &order, || {});
    (observed(&observer), chain.stage(a).deadlines())
}

#[test]
fn two_chained_nodes_give_the_same_output_in_any_turn_order() {
    let (reference, _) = chain_output(1, false, false);
    assert_eq!(reference.len(), STEPS);
    for b_first in [true, false] {
        assert_eq!(chain_output(10, b_first, false).0, reference, "b first {b_first}");
    }
    // A triggered `ch_b`: each output carries the stamp of the sample that triggered it.
    let (reference, deadlines) = chain_output(1, false, true);
    let stamps: Vec<i64> =
        reference.iter().map(|&(_, stamp)| i64::try_from(stamp).expect("a stamp")).collect();
    assert_eq!(stamps, deadlines);
    for chunk in [1, 3, 7] {
        for b_first in [false, true] {
            assert_eq!(
                chain_output(chunk, b_first, true).0,
                reference,
                "chunk {chunk}, b first {b_first}"
            );
        }
    }
}

#[test]
fn a_feedback_loop_between_two_nodes_does_not_deadlock() {
    // Two rate stages, then a rate and a triggered stage, each reading the other's output.
    for b_period in [PERIOD, 0] {
        let mut chain = Chain::new();
        let a = chain.add("fb_a", Kind::Echo, &[on("/fb_b_out", 0)], &["/fb_a_out"], PERIOD);
        let b =
            chain.add("fb_b", Kind::Echo, &[on("/fb_a_out", SILENCE)], &["/fb_b_out"], b_period);
        if b_period == 0 {
            chain.replay(1, &[a, b], || {});
            let rate = chain.stage(a).deadlines();
            assert_eq!(rate.len(), STEPS);
            assert_eq!(chain.stage(b).deadlines(), rate, "one triggered step per rate output");
            continue;
        }
        chain.advance(BASE, &[a, b]);
        // One chunk of twenty periods: each node needs the other's progress for every step.
        chain.advance(BASE + 20 * PERIOD, &[a, b]);
        for index in [a, b] {
            let mut steps = chain.stage(index).steps();
            steps.sort_by_key(|step| step.scheduled);
            let expected: Vec<i64> =
                (1..=20).map(|periods| signed(BASE + periods * PERIOD)).collect();
            assert_eq!(steps.iter().map(|step| step.scheduled).collect::<Vec<_>>(), expected);
            // The step after the k-th reads the other's k-th output, the one of the deadline
            // before it.
            let seen: Vec<Option<u64>> = steps.iter().map(|step| step.seen).collect();
            let expected: Vec<Option<u64>> = (0..20).map(|k| (k > 0).then_some(k)).collect();
            assert_eq!(seen, expected);
        }
    }
}

#[test]
fn a_node_alone_answers_each_clock_sample_in_one_run() {
    let mut chain = Chain::new();
    let solo = chain.rate("solo", Kind::Relay, "/solo_in", "/solo_out");
    chain.feed("/solo_in", PERIODS);
    for periods in [0, 20] {
        let nanos = BASE + periods * PERIOD;
        let floor = chain.tick(nanos);
        // One run of the node, with no other node running: its progress arrives at once.
        chain.stage(solo).run(2 * MS);
        chain.drain_progress();
        let heard = chain.participants.get(&chain.stage(solo).bus.name);
        assert!(heard.is_some_and(|heard| heard.clock_nanos >= nanos && heard.sent_nanos >= floor));
    }
}

/// What each step of a cycle that steps on `/pp_imu` held of it and of its partner
/// `/pp_mag`, when one step of an upstream rate cycle sends one sample on both;
/// `pair_first` runs the pairing cycle first, and `observe` adds a reader of both topics.
fn pairs_output(chunk: u64, pair_first: bool, observe: bool) -> Vec<(Vec<u64>, Vec<u64>)> {
    let mut chain = Chain::new();
    let up = chain.add("pp_up", Kind::Relay, &[on("/pp_in", 0)], &["/pp_imu", "/pp_mag"], PERIOD);
    let pair = chain.add(
        "pp_pair",
        Kind::Pair,
        &[on("/pp_imu", SILENCE), on("/pp_mag", 0)],
        &["/pp_out"],
        0,
    );
    let observers: Vec<Arc<HyphaSubscriber>> = ["/pp_imu", "/pp_mag"]
        .into_iter()
        .filter(|_| observe)
        .map(|topic| chain.observe(topic))
        .collect();
    chain.feed("/pp_in", PERIODS);
    let order = if pair_first { [pair, up] } else { [up, pair] };
    chain.replay(chunk, &order, || observers.iter().for_each(|observer| drop(observed(observer))));
    log(&chain.stage(pair).pairs)
}

#[test]
fn a_pair_sent_by_one_upstream_step_is_matched_in_the_step_of_its_trigger_sample() {
    // #231: the partner is stamped with the trigger sample's time, and is in its step.
    let reference = pairs_output(1, false, false);
    assert_eq!(reference.len(), STEPS, "{reference:?}");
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

/// What a cycle that steps on `/rs_b` held of it and of its partner `/rs_a` at one deadline
/// of the two rate cycles that send them, when `/rs_a` comes from a slow node: the player
/// repeats its `/clock` sample `repeats` times before that node runs.
fn pair_beside_a_slow_node(repeats: usize) -> Vec<(Vec<u64>, Vec<u64>)> {
    let mut chain = Chain::new();
    let a = chain.rate("rs_a", Kind::Relay, "/rs_in", "/rs_a");
    let b = chain.rate("rs_b", Kind::Relay, "/rs_in", "/rs_b");
    let pair =
        chain.add("rs_pair", Kind::Pair, &[on("/rs_b", SILENCE), on("/rs_a", 0)], &["/rs_out"], 0);
    chain.feed("/rs_in", 1);
    chain.advance(BASE, &[a, b, pair]);
    let sent = chain.tick(BASE + PERIOD);
    chain.stage(b).run(2 * MS);
    chain.stage(pair).run(2 * MS);
    for _ in 0..repeats {
        repeat_clock(&chain.clock, BASE + PERIOD, sent);
        chain.stage(pair).run(2 * MS);
    }
    chain.stage(a).run(2 * MS);
    chain.settled = Some(BASE + PERIOD);
    chain.advance(BASE + PERIOD, &[a, b, pair]);
    log(&chain.stage(pair).pairs)
}

#[test]
fn a_clock_sample_repeated_in_a_round_does_not_change_what_a_step_reads() {
    let reference = pair_beside_a_slow_node(0);
    assert_eq!(reference, [(vec![1], vec![1])], "both samples of the round are in one step");
    assert_eq!(pair_beside_a_slow_node(2), reference);
}
