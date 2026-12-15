//! The done-when of #647: a chain of three components replays bit-identical outputs, run after
//! run in one process, under the deterministic executor (`hypha_replay::executor`) on a loaded
//! host.
//!
//! The chain is `ch_a -> ch_b -> ch_c` of the lockstep stages ([`Kind`]), each a rate cycle on
//! a node of the executor in a private domain. A run feeds one input a period with a fixed
//! stamp, advances the virtual clock to each next deadline, and records a transcript: the
//! deadlines, what each step read, and the words that came out with their transport and
//! framework stamps. Whole frames are not compared: the `publisher_id` embeds the pid. Every
//! transcript must equal the one worked out below from the formulas of [`Kind`], so an error
//! that every run repeats cannot pass. Load threads and short pauses between the executor's
//! calls perturb the host; nothing asserts how long anything took.
#![expect(
    clippy::arithmetic_side_effects,
    reason = "test timestamps and counts are small known constants"
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use hypha_node::safe::{self, HyphaWaitSet};
use hypha_replay::executor::Executor;

use crate::common::step::serve;
use crate::common::{Bus, MS, receive, send_at, turn};
use crate::lockstep_chain::{BASE, DEPTH, Kind, PERIOD, PERIODS, Record, STEPS, Stage, on, signed};

/// Virtual time zero of a run: far from the uptime of any host, so a stamp read off the real
/// clock cannot pass for a virtual one.
const START: i64 = 1_000_000_000_000_000;
/// The runs of the case, each on an executor of its own.
const RUNS: usize = 100;
/// The most passes one period may take to settle. The chain has three stages, so a settled
/// period takes a few; a loop without end reaches the cap and fails.
const PASS_CAP: u64 = 8;
/// `(START - BASE) / PERIOD`: the periods between the anchor of the lockstep formulas and the
/// start of a run, which a relay adds to its word as 1000 a period.
const RELAY_OFFSET: u64 = 99_999_900;
const LOAD_THREADS: usize = 4;

/// A word that a stage emitted, with its transport and framework send stamps.
type Emitted = (u64, u64, u64);

/// What one run leaves: the deadlines the clock went to, the steps of each stage, and the
/// words of each stage's output topic.
#[derive(Debug, PartialEq, Eq)]
struct Transcript {
    wakes: Vec<i64>,
    steps: [Vec<Record>; 3],
    outputs: [Vec<Emitted>; 3],
}

/// The transcript of a correct run, from the stage formulas alone. Step `k` (1 to 30) is due
/// at `START + 10 ms * k`. The input of period `k` is the feeder's `k`-th frame: publisher
/// sequence `k`, stamped before that deadline. A step of a replaying cycle reads the samples
/// stamped strictly before its deadline, and a stage emits its frame with the deadline as its
/// stamp, so a stage reads the frame its upstream emitted one step earlier.
///   * `ch_a` (relay) reads `k` and emits `k + 1000 * (RELAY_OFFSET + k)`.
///   * `ch_b` (sum) reads frame `k - 1` of `ch_a` (nothing at step 1) and emits that sum.
///   * `ch_c` (echo) reads frame `k - 1` of `ch_b` (nothing at step 1) and emits its deadline.
///
/// Every output frame is stamped with the deadline of the step that sent it, in both clocks.
fn expected() -> Transcript {
    let deadline = |k: u64| START + signed(k * PERIOD);
    let stamp = |k: u64| u64::try_from(deadline(k)).expect("a stamp");
    let each = |word: &dyn Fn(u64) -> u64| -> Vec<Emitted> {
        (1..=PERIODS).map(|k| (word(k), stamp(k), stamp(k))).collect()
    };
    let steps = |lag: u64| -> Vec<Record> {
        (1..=PERIODS)
            .map(|k| Record { scheduled: deadline(k), seen: (k > lag).then_some(k - lag) })
            .collect()
    };
    Transcript {
        wakes: (1..=PERIODS).map(deadline).collect(),
        steps: [steps(0), steps(1), steps(1)],
        outputs: [each(&|k| k + 1000 * (RELAY_OFFSET + k)), each(&|k| k - 1), each(&|k| stamp(k))],
    }
}

/// Threads that spin until dropped, so the host is busy while a run goes on.
struct Load {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<u64>>,
}

impl Load {
    fn start(count: usize) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let threads = (0..count)
            .map(|seed| {
                let stop = Arc::clone(&stop);
                thread::spawn(move || {
                    let mut state = u64::try_from(seed).expect("a seed") + 1;
                    while !stop.load(Ordering::Relaxed) {
                        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                    }
                    state
                })
            })
            .collect();
        Self { stop, threads }
    }
}

impl Drop for Load {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for thread in self.threads.drain(..) {
            thread.join().expect("a load thread");
        }
    }
}

/// A pause between two calls of the executor: it yields, and sometimes sleeps a short,
/// pseudo-random time, so the runs meet the scheduler differently. The pause is never measured.
fn jitter(state: &AtomicU64) {
    let word = state
        .fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed)
        .wrapping_mul(0xBF58_476D_1CE4_E5B9);
    thread::yield_now();
    if word >> 60 < 5 {
        thread::sleep(Duration::from_micros((word >> 40) % 300));
    }
}

/// Every frame `observer` holds: its word and its transport and framework stamps.
fn emitted(observer: &safe::HyphaSubscriber) -> Vec<Emitted> {
    let word = |payload: Vec<u8>| u64::from_le_bytes(payload.try_into().expect("a word"));
    std::iter::from_fn(|| receive(observer))
        .map(|(payload, transport, framework)| (word(payload), transport, framework))
        .collect()
}

/// One run on an executor of its own, dropped with the run so that simulated time ends and
/// the guard of the executor frees.
fn run(jitter_state: &AtomicU64) -> Transcript {
    let executor = Executor::new(START).expect("an executor");
    let node =
        |label: &str| Bus::of(executor.node(&hypha_testkit::unique_name(label)).expect("a node"));
    let topic = |label: &str| format!("/{}", hypha_testkit::unique_name(label));
    let topics = [topic("dc_in"), topic("dc_a"), topic("dc_b"), topic("dc_c")];
    let stage = |label: &str, kind: Kind, from: &str, to: &str| {
        Stage::on(node(label), kind, &[on(from, 0)], &[to], PERIOD)
    };
    let stages = [
        stage("dc_a", Kind::Relay, &topics[0], &topics[1]),
        stage("dc_b", Kind::Sum, &topics[1], &topics[2]),
        stage("dc_c", Kind::Echo, &topics[2], &topics[3]),
    ];
    let (feeder, observer) = (node("dc_feeder"), node("dc_observer"));
    let input = feeder.publisher(&topics[0], 0, 0);
    let observers: Vec<_> =
        topics[1..].iter().map(|name| observer.subscriber(name, DEPTH)).collect();

    let leases: Vec<_> = stages.iter().map(|stage| stage.bus.lease()).collect();
    let sets: Vec<&HyphaWaitSet> =
        leases.iter().map(|lease| lease.waitset().expect("the WaitSet")).collect();
    let settle = || executor.run_until_idle(&sets, serve).expect("a settled period");
    assert!(settle() <= PASS_CAP, "the first passes did not settle");

    let mut wakes = Vec::new();
    for period in 1..=PERIODS {
        // The period's input, stamped 1 ms before the deadline that reads it.
        jitter(jitter_state);
        let stamp = START + signed(period * PERIOD) - signed(MS);
        send_at(&input, &[1], stamp);
        jitter(jitter_state);
        let wake = executor.advance_to_next(&sets).expect("a wake").expect("a next wake");
        wakes.push(wake);
        jitter(jitter_state);
        let passes = settle();
        assert!(passes <= PASS_CAP, "period {period} took {passes} passes");
    }

    for stage in &stages {
        assert_eq!(safe::waitset_native_waits(&stage.bus.node), 0, "the manual pace never waits");
    }
    let outputs: Vec<Vec<Emitted>> = observers.iter().map(|observer| emitted(observer)).collect();
    let [a, b, c]: [Vec<Emitted>; 3] = outputs.try_into().expect("three outputs");
    // The virtual clock holds every stamp: the first period's deadline to the last one's.
    let (first, last) = (stamp_of(1), stamp_of(PERIODS));
    for (_, transport, framework) in a.iter().chain(&b).chain(&c) {
        assert!((first..=last).contains(transport), "transport stamp {transport} off the clock");
        assert!((first..=last).contains(framework), "framework stamp {framework} off the clock");
    }
    assert_eq!(executor.now(), signed(last));
    let [sa, sb, sc] = [0, 1, 2].map(|index| stages[index].steps());
    Transcript { wakes, steps: [sa, sb, sc], outputs: [a, b, c] }
}

/// The virtual time of the deadline of `period`, as a stamp.
fn stamp_of(period: u64) -> u64 {
    u64::try_from(START).expect("a start") + period * PERIOD
}

#[test]
fn a_chain_of_three_replays_bit_identical_outputs_in_a_hundred_runs_on_a_loaded_host() {
    const { assert!(RELAY_OFFSET * PERIOD + BASE == 1_000_000_000_000_000) };
    assert_eq!(PERIODS, 30);
    assert_eq!(STEPS, 30);
    let _turn = turn();
    let want = expected();
    let _load = Load::start(LOAD_THREADS);
    let jitter_state = AtomicU64::new(1);
    for index in 0..RUNS {
        assert_eq!(run(&jitter_state), want, "run {index}");
    }
}
