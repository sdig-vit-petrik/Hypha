//! What a replay cycle's input takes when the player's chunks and `/clock` reach it through
//! a subscriber queue: each `/clock` drains the queue, the history holds what is unread, and
//! a lost sample fails the step unless the input is advisory (#222, #247, #402, #435). The
//! eviction rules are tested in `hypha_cycle` (`tests/replay_latest_fidelity.rs`); these cases
//! test the drains of the node between the transport and the history. Each value is its
//! stamp in ms over 10.
#![expect(
    clippy::arithmetic_side_effects,
    reason = "test step counts and timestamps are small known constants"
)]

use std::sync::Arc;

use hypha_node::cycle::{HyphaCycleBindingOptions, HyphaCycleInputMode, InputState};
use hypha_node::safe::{self, CallbackAction, Error};

use crate::common::step::{push, send_value};
use crate::common::{Bus, Log, MS, Seen, log, options, run_status, set_clock, source, stepping};

use HyphaCycleInputMode::{Latest, Queued};

const NANOS: i64 = 1_000_000;
const OK: i32 = 0;
const GAP: i32 = Error::SequenceGap as i32;
const LATEST: HyphaCycleBindingOptions =
    HyphaCycleBindingOptions { mode: Latest, max_samples_per_iteration: 1, optional: false };

/// A queued (`Arrivals`) binding that takes up to `per_step` samples a step.
fn queued(per_step: usize) -> HyphaCycleBindingOptions {
    options(Queued, per_step)
}

/// The input of a case: how its cycle binds it, the depth of its queue, the period of its
/// cycle in ms, and how many publishers send on its topic. Publisher 0 came before the
/// subscriber, the others after it.
#[derive(Clone, Copy)]
struct Input {
    bind: HyphaCycleBindingOptions,
    queue: usize,
    period_ms: u64,
    publishers: usize,
}

/// A chunk of the player: each sample's publisher and stamp in ms, then the `/clock` in ms
/// that closes it.
type Chunk = (Vec<(usize, i64)>, i64);

/// What a case gave: the status of each run, the binding's health and the steps.
type Replayed = (Vec<i32>, Health, Vec<Seen>);

/// The losses of a binding: the history's, those and the transport's, and the work policy's.
#[derive(Debug, Clone, Copy)]
struct Health {
    lost: u64,
    overrun: u64,
    work_limit: u64,
}

impl From<InputState> for Health {
    fn from(input: InputState) -> Self {
        let loss = input.loss;
        Self {
            lost: loss.overflow,
            overrun: loss.overflow + loss.sequence,
            work_limit: loss.work_limit,
        }
    }
}

/// Replay `chunks` into `input` from a first clock at `start` ms; the step at `reject` ms
/// rejects the newest sample of that binding as undecodable.
fn replay_into(input: Input, start: i64, chunks: &[Chunk], reject: Option<(i64, u32)>) -> Replayed {
    let bus = Bus::simulated("replay_input", start * NANOS);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let topic = format!("/{}", hypha_testkit::unique_name("replay_input"));
    let mut senders = vec![bus.publisher(&topic, 0, 0)];
    let subscriber = bus.subscriber(&topic, input.queue);
    senders.extend((1..input.publishers).map(|_| bus.publisher(&topic, 0, 0)));
    let reader = source(set, Some(subscriber));
    let seen: Log<Seen> = Log::default();
    let kept = Arc::clone(&seen);
    let cycle = stepping(set, input.period_ms * MS, move |step| {
        push(&kept, Seen::of(step));
        if let Some((_, binding)) = reject.filter(|(at, _)| step.time.scheduled_nanos == at * NANOS)
        {
            let newest = *step.samples(binding).last().expect("a sample to reject");
            safe::image_reject_sample(step.image, binding, newest.sequence).expect("a rejection");
        }
        CallbackAction::Continue
    });
    cycle.bind_with(set, &reader, input.bind).expect("an input");
    if reject.is_some_and(|(_, binding)| binding == 1) {
        cycle.bind_with(set, &reader, queued(1)).expect("a co-reader");
    }
    cycle.commit(set);
    let mut statuses = Vec::new();
    for (samples, close) in chunks {
        for &(sender, stamp) in samples {
            let value = u8::try_from(stamp / 10).expect("a small value");
            send_value(&senders[sender], value, stamp * NANOS);
        }
        set_clock(close * NANOS);
        statuses.push(run_status(set, 5 * MS));
    }
    (statuses, Health::from(cycle.binding(0)), log(&seen))
}

/// [`replay_into`] with one publisher, a 100 ms cycle and chunks of `(stamps, close)`.
fn replay(
    bind: HyphaCycleBindingOptions,
    queue: usize,
    start: i64,
    chunks: &[(Vec<i64>, i64)],
) -> Replayed {
    let input = Input { bind, queue, period_ms: 100, publishers: 1 };
    replay_into(input, start, &of_one(chunks), None)
}

/// The chunks of `(stamps, close)` sent by publisher 0.
fn of_one(chunks: &[(Vec<i64>, i64)]) -> Vec<Chunk> {
    chunks
        .iter()
        .map(|(stamps, close)| (stamps.iter().map(|stamp| (0, *stamp)).collect(), *close))
        .collect()
}

/// The stamps from `first` through `last` ms, every 10 ms.
fn every_10_ms(first: i64, last: i64) -> Vec<i64> {
    (first..=last).step_by(10).collect()
}

/// The chunks of `hypha play --chunk 100` for a 100 Hz topic from `start` ms through the
/// boundaries `closes`: each closed at `T` holds every sample stamped at or before `T`.
fn chunks_of_100_ms(start: i64, closes: &[i64]) -> Vec<(Vec<i64>, i64)> {
    let mut first = start;
    closes
        .iter()
        .map(|&close| {
            let stamps = every_10_ms(first, close);
            first = close + 10;
            (stamps, close)
        })
        .collect()
}

/// The chunks from 10 ms into a queue of 10: the first, 10..110, is one sample past the
/// queue, so the player closes it at 109 and sends 110 alone (4.3).
fn split_off_the_grid() -> Vec<(Vec<i64>, i64)> {
    vec![
        (every_10_ms(10, 100), 109),
        (vec![110], 110),
        (every_10_ms(120, 210), 210),
        (every_10_ms(220, 310), 310),
        (every_10_ms(320, 410), 410),
    ]
}

/// The chunks from 90 ms into a queue of 10: every chunk after the first closes 10 ms
/// before a deadline, so the `/clock` that runs a step brings 10 samples at or after it.
fn chunks_from_90() -> Vec<(Vec<i64>, i64)> {
    vec![
        (every_10_ms(90, 180), 189),
        (vec![190], 190),
        (every_10_ms(200, 290), 290),
        (every_10_ms(300, 390), 390),
    ]
}

/// Each step's deadline in ms, the samples it took and the newest one's value.
fn taken(steps: &[Seen]) -> Vec<(i64, usize, Option<u8>)> {
    steps.iter().map(|step| (step.scheduled / NANOS, step.samples, step.newest)).collect()
}

fn all_ok(statuses: &[i32]) -> bool {
    statuses.iter().all(|status| *status == OK)
}

#[test]
fn a_latest_input_sized_for_its_chunks_takes_the_newest_sample_before_each_deadline() {
    let on_grid = vec![
        (every_10_ms(0, 90), 99),
        (vec![100], 100),
        (every_10_ms(110, 200), 200),
        (every_10_ms(210, 300), 300),
    ];
    let mut silent = vec![(every_10_ms(10, 100), 109), (vec![110], 110)];
    silent.extend([210, 310, 410, 510, 610].map(|close| (Vec::new(), close)));
    silent.extend([(every_10_ms(620, 710), 710), (every_10_ms(720, 810), 810)]);
    let held_through_the_silence: Vec<Option<u8>> =
        [&[Some(9)][..], &[Some(11); 5], &[Some(69), Some(79)]].concat();
    // (case, queue, start, chunks, the newest value of each step)
    let cases = [
        // (100 ms chunk + 100 ms period) x 100 Hz: the documented size of a `Latest` input.
        (
            "a queue of two chunks",
            20,
            10,
            chunks_of_100_ms(10, &[110, 210, 310, 410]),
            vec![Some(9), Some(19), Some(29), Some(39)],
        ),
        // The `/clock` at 110 runs no step and still drains 110; the history evicts samples
        // the selection supersedes, which is no loss.
        (
            "a queue of one chunk off the grid",
            10,
            10,
            split_off_the_grid(),
            vec![Some(9), Some(19), Some(29), Some(39)],
        ),
        // A queue of 11 cannot keep 100..220 in a history of 12; no step could take the
        // evicted 100 and 200, which 190 and 290 supersede.
        (
            "a queue that fits each drain",
            11,
            20,
            chunks_of_100_ms(20, &[120, 220, 320]),
            vec![Some(9), Some(19), Some(29)],
        ),
        (
            "chunks closing 10 ms before a deadline",
            10,
            90,
            chunks_from_90(),
            vec![Some(9), Some(19), Some(29)],
        ),
        ("on the deadline grid", 10, 0, on_grid, vec![Some(9), Some(19), Some(29)]),
        ("five empty chunks hold 110", 10, 10, silent, held_through_the_silence),
    ];
    for (case, queue, start, chunks, newest) in cases {
        let (statuses, health, steps) = replay(LATEST, queue, start, &chunks);
        assert!(all_ok(&statuses), "{case}: {statuses:?} {health:?}");
        assert_eq!((health.lost, health.overrun), (0, 0), "{case}: {health:?}");
        let values: Vec<Option<u8>> = steps.iter().map(|step| step.newest).collect();
        assert_eq!(values, newest, "{case}");
    }
}

#[test]
fn a_queued_input_takes_every_sample_its_queue_and_per_step_admit() {
    // (case, per step, queue, start, chunks, the runs' statuses, (lost, dropped), the steps)
    let cases = [
        // A queue and a `perStep` of 100 ms x 100 Hz: the `/clock` at 110 still drains 110.
        (
            "a queue of one chunk",
            10,
            10,
            10,
            split_off_the_grid(),
            vec![OK; 5],
            (0, 0),
            vec![(100, 9, Some(9)), (200, 10, Some(19)), (300, 10, Some(29)), (400, 10, Some(39))],
        ),
        // Each step brings at most 2 samples at or after its deadline: the history of 10 + 9
        // holds what is unread, and each step drops the oldest due sample on purpose.
        (
            "a per step below the rate that brings little",
            9,
            10,
            10,
            split_off_the_grid(),
            vec![OK; 5],
            (0, 3),
            vec![(100, 9, Some(9)), (200, 9, Some(19)), (300, 9, Some(29)), (400, 9, Some(39))],
        ),
        // From 90 the `/clock` of the step at 200 brings 200..290: the history of 10 + 9
        // evicts 100, which the step at 100 left unread.
        (
            "a per step below the rate that brings a full chunk",
            9,
            10,
            90,
            chunks_from_90(),
            vec![OK, OK, GAP, GAP],
            (2, 0),
            vec![(100, 1, Some(9)), (200, 9, Some(19)), (300, 9, Some(29))],
        ),
        (
            "a per step of period x rate on the same phase",
            10,
            10,
            90,
            chunks_from_90(),
            vec![OK; 4],
            (0, 0),
            vec![(100, 1, Some(9)), (200, 10, Some(19)), (300, 10, Some(29))],
        ),
    ];
    for (case, per_step, queue, start, chunks, expected, (lost, dropped), steps) in cases {
        let (statuses, health, seen) = replay(queued(per_step), queue, start, &chunks);
        assert_eq!(statuses, expected, "{case}: {health:?}");
        assert_eq!((health.lost, health.work_limit), (lost, dropped), "{case}: {health:?}");
        assert_eq!(taken(&seen), steps, "{case}");
    }
}

#[test]
fn the_first_period_of_a_cycle_longer_than_its_queue_takes_every_frame_its_history_holds() {
    // #247: the first step, at 200, comes two chunks after the first frame; each `/clock`
    // before it drains its chunk. (case, per step, start, chunks, statuses, (lost, overrun,
    // dropped), the samples of the step at 200)
    let off_grid =
        vec![(every_10_ms(10, 100), 109), (vec![110], 110), (every_10_ms(120, 210), 210)];
    let on_grid = vec![(every_10_ms(0, 90), 99), (every_10_ms(100, 190), 199), (vec![200], 200)];
    let fifty = vec![
        (every_10_ms(10, 60), 60),
        (every_10_ms(70, 110), 110),
        (every_10_ms(120, 160), 160),
        (every_10_ms(170, 210), 210),
    ];
    let cases = [
        ("10..190, every one", 20, 10, 10, off_grid.clone(), vec![OK; 3], (0, 0, 0), 19),
        ("0..190 on the grid, every one", 20, 10, 0, on_grid, vec![OK; 3], (0, 0, 0), 20),
        // A history of 10 + 10 cannot hold 10..210: 10 is lost, and 20..90 are dropped.
        (
            "a history too short fails the step",
            10,
            10,
            10,
            off_grid,
            vec![OK, OK, GAP],
            (1, 1, 8),
            10,
        ),
        // Four `/clock` values before the first step, three of them run no step.
        ("several clocks between two deadlines", 20, 6, 10, fifty, vec![OK; 4], (0, 0, 0), 19),
    ];
    for (case, per_step, queue, start, chunks, expected, counts, samples) in cases {
        let input = Input { bind: queued(per_step), queue, period_ms: 200, publishers: 1 };
        let (statuses, health, steps) = replay_into(input, start, &of_one(&chunks), None);
        assert_eq!(statuses, expected, "{case}: {health:?}");
        let counted = (health.lost, health.overrun, health.work_limit);
        assert_eq!(counted, counts, "{case}: {health:?}");
        assert_eq!(
            steps.iter().map(|step| (step.scheduled / NANOS, step.samples)).collect::<Vec<_>>(),
            [(200, samples)],
            "{case}"
        );
    }
}

#[test]
fn a_lost_sample_fails_a_replay_step_and_is_counted() {
    // A publisher stamped ahead of the clock, which the player never is: the drain at 210
    // evicts 190, the newest sample before 200, and every one kept is at or after 200.
    let mut early = vec![190];
    early.extend(every_10_ms(200, 280));
    let (statuses, health, steps) = replay(LATEST, 10, 10, &[(early, 109), (vec![290, 300], 210)]);
    assert_eq!(statuses, [OK, GAP]);
    assert_eq!((health.lost, health.overrun), (1, 1), "{health:?}");
    assert_eq!(taken(&steps).iter().map(|step| step.2).collect::<Vec<_>>(), [None, None]);
    // #247: all 11 frames of a first chunk reach a queue of 10 before any turn. The loss is
    // counted for a publisher that came after the subscriber, whose first frame was owed to
    // it, and not for one from before it, which may have sent it before the subscriber.
    for (start, taken_at_100) in [(10, 8), (0, 9)] {
        for (publisher, expected, overrun) in [(1, GAP, 1), (0, OK, 0)] {
            let input = Input { bind: queued(10), queue: 10, period_ms: 100, publishers: 2 };
            let chunk = (
                every_10_ms(start, start + 100).into_iter().map(|at| (publisher, at)).collect(),
                start + 100,
            );
            let (statuses, health, steps) = replay_into(input, start, &[chunk], None);
            let case = format!("publisher {publisher} from {start}");
            assert_eq!(statuses, [expected], "{case}: {health:?}");
            assert_eq!(health.overrun, overrun, "{case}: {health:?}");
            assert_eq!(
                steps.iter().map(|step| (step.scheduled / NANOS, step.samples)).collect::<Vec<_>>(),
                [(100, taken_at_100)],
                "{case}"
            );
        }
    }
}

#[test]
fn a_rejection_by_a_queued_co_reader_loses_the_sample_before_it_for_latest() {
    // The step at 200 rejects 190 as the sample of the queued binding on the same source.
    // A history of 8 keeps 180, which the step at 300 takes; one of 3 evicts it after 200.
    let chunks = [(vec![80, 90], 109), (vec![180, 190], 210), (vec![300, 305], 310)];
    let input = |queue| Input { bind: LATEST, queue, period_ms: 100, publishers: 1 };
    let (statuses, health, steps) = replay_into(input(8), 10, &of_one(&chunks), Some((200, 1)));
    assert_eq!((statuses, health.overrun), (vec![OK; 3], 0), "{health:?}");
    let values = |steps: &[Seen]| steps.iter().map(|step| step.newest).collect::<Vec<_>>();
    assert_eq!(values(&steps), [Some(9), Some(19), Some(18)]);
    let (statuses, health, steps) = replay_into(input(2), 10, &of_one(&chunks), Some((200, 1)));
    assert_eq!(statuses, [OK, OK, GAP], "{health:?}");
    assert_eq!((health.lost, health.overrun), (1, 1), "180 is lost: {health:?}");
    assert_eq!(values(&steps), [Some(9), Some(19), None]);
}

#[test]
fn two_publishers_on_one_input_are_drained_and_delivered_in_stamp_order() {
    // Each chunk brings 5 samples of publisher 0 and 3 of publisher 1 into a queue of 5 per
    // publisher: a drain that stopped after one queue's worth would overflow one.
    let chunk = |first: i64| -> Vec<(usize, i64)> {
        let player = (first..first + 50).step_by(10).filter(|stamp| *stamp < 200);
        let other = (first + 5..first + 35).step_by(10);
        player.map(|stamp| (0, stamp)).chain(other.map(|stamp| (1, stamp))).collect()
    };
    let mut chunks: Vec<Chunk> =
        [10, 60, 110, 160].into_iter().map(|first| (chunk(first), first + 49)).collect();
    chunks.push((Vec::new(), 210));
    let input = Input { bind: queued(64), queue: 5, period_ms: 200, publishers: 2 };
    let (statuses, health, steps) = replay_into(input, 10, &chunks, None);
    assert!(all_ok(&statuses) && health.overrun == 0, "{statuses:?} {health:?}");
    // 10..190 of publisher 0 and the 12 samples of publisher 1.
    assert_eq!(
        steps.iter().map(|step| (step.scheduled / NANOS, step.samples)).collect::<Vec<_>>(),
        [(200, 31)]
    );
    // The history merges the publishers by stamp (#435): what the step at 200 takes does not
    // depend on the turn at 160 or on which send arrived first; 150 is the last sample.
    for bind in [LATEST, queued(8)] {
        let count = if bind.mode == LATEST.mode { 1 } else { 2 };
        for turn_between in [true, false] {
            for in_stamp_order in [false, true] {
                let (first, second) =
                    if in_stamp_order { ((0, 140), (1, 150)) } else { ((1, 150), (0, 140)) };
                let chunks: Vec<Chunk> = if turn_between {
                    vec![(vec![(0, 90)], 110), (vec![first], 160), (vec![second], 210)]
                } else {
                    vec![(vec![(0, 90)], 110), (vec![first, second], 160), (Vec::new(), 210)]
                };
                let input = Input { bind, queue: 10, period_ms: 100, publishers: 2 };
                let (statuses, _, steps) = replay_into(input, 10, &chunks, None);
                let case = format!("turn between {turn_between}, in stamp order {in_stamp_order}");
                assert!(all_ok(&statuses), "{case}");
                assert_eq!(taken(&steps), [(100, 1, Some(9)), (200, count, Some(15))], "{case}");
            }
        }
    }
}

#[test]
fn a_replay_loss_fails_the_run_unless_the_input_is_advisory_and_is_always_counted_and_written() {
    // A four-deep queue: sixteen sends stamped after the deadlines that ran overflow it.
    // (case, binding, the run's status)
    let required = |mode, per_step| options(mode, per_step);
    let advisory = HyphaCycleBindingOptions { optional: true, ..queued(64) };
    // With `co_reader`, a required binding reads the same source behind the first one.
    for (case, bind, co_reader, expected) in [
        ("a required queued input", required(Queued, 64), false, GAP),
        ("a required latest input", required(Latest, 1), false, GAP),
        ("an advisory queued input", advisory, false, OK),
        ("an advisory input beside a required one", advisory, true, GAP),
    ] {
        let mut chunks = vec![(vec![(0, 1)], 25)];
        let lines = hypha_log::health().lines_written;
        chunks.push(((1..=16).map(|value| (0, 30 + 10 * value)).collect(), 200));
        let input = Input { bind, queue: 4, period_ms: 20, publishers: 1 };
        // No step runs at -1: the co-reader rejects nothing.
        let reject = co_reader.then_some((-1, 1));
        let (statuses, health, _) = replay_into(input, 0, &chunks, reject);
        assert_eq!(statuses.last(), Some(&expected), "{case}: {health:?}");
        assert!(health.overrun > 0, "{case}: the losses are counted, never silent");
        assert!(hypha_log::health().lines_written > lines, "{case}: the loss is written");
    }
}
