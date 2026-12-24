//! A cycle input reads a large frame in place, where it arrived: a slot goes back once the
//! binding took its sample, and a sample held past the borrow budget is copied out. On
//! simulated time an open-loop playback reads in place as host time does, and the lockstep
//! copies each frame into the history. Each step reads every byte of its frames. The ledger rules are tested in `hypha_cycle`
//! (`tests/pin_ledger.rs`).
#![expect(clippy::arithmetic_side_effects, reason = "test arithmetic on small known values")]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use hypha_cycle::HistorySample;
use hypha_node::cycle::HyphaCycleInputMode::{self, Latest, Queued};
use hypha_node::safe::{self, CallbackAction, HyphaPublisher};

use crate::common::step::{Log, push};
use crate::common::{
    Bus, Cycle, MS, clock_publisher, log, publish_clock, run_until, send, stepping,
};

/// Large enough to be read in place (`PIN_MIN_BYTES` is 64 KiB). A frame of value `v` is
/// `FRAME_BYTES` bytes, each of them `v`.
const FRAME_BYTES: usize = 100_000;

/// A frame of this value does not decode: the step rejects it and reads the input again.
const UNDECODABLE: u8 = 255;

/// What one step saw: the value of each sample it read (the held sample last, for a
/// `Latest` input), and how many samples the input held in place during the step.
type Read = (Vec<u8>, usize);

/// The value of a frame whose every byte the step read intact; zero for any other.
fn frame_value(sample: &HistorySample) -> u8 {
    sample.payload.with_bytes(|bytes| match bytes.first() {
        Some(&value) if bytes.len() == FRAME_BYTES && bytes.iter().all(|byte| *byte == value) => {
            value
        }
        _ => 0,
    })
}

/// A node, a large-frame publisher and a 10 ms cycle with one input of `mode` that records
/// what each step read.
struct Rig {
    bus: Bus,
    publisher: HyphaPublisher,
    /// What the input held in place during the last step, and what it copied out until then.
    last_in_place: Arc<Mutex<(usize, u64)>>,
    _cycle: Cycle,
    reads: Log<Read>,
}

impl Rig {
    fn new(bus: Bus, mode: HyphaCycleInputMode) -> Self {
        let lease = bus.lease();
        let set = lease.waitset().expect("the WaitSet");
        let (_, publisher, subscriber) = bus.topic(4);
        let reads: Log<Read> = Log::default();
        let last_in_place: Arc<Mutex<(usize, u64)>> = Arc::default();
        let (kept, last) = (Arc::clone(&reads), Arc::clone(&last_in_place));
        let cycle = stepping(set, 10 * MS, move |step| {
            let mut values: Vec<u8> = step.samples(0).into_iter().map(frame_value).collect();
            if mode == Latest {
                let held = safe::image_held(step.image, 0).ok();
                if let Some(held) = held.filter(|held| frame_value(held) == UNDECODABLE) {
                    safe::image_reject_sample(step.image, 0, held.sequence).expect("a rejection");
                }
                values.extend(safe::image_held(step.image, 0).map(|held| frame_value(&held)));
            }
            let in_place = safe::image_in_place(step.image, 0).expect("the input");
            *last.lock().expect("the last step") = in_place;
            if !values.is_empty() {
                push(&kept, (values, in_place.0));
            }
            CallbackAction::Continue
        });
        cycle.bind(set, Some(subscriber), mode, 4).expect("an input");
        cycle.commit(set);
        drop(lease);
        Self { bus, publisher, last_in_place, _cycle: cycle, reads }
    }

    fn send(&self, value: u8) {
        send(&self.publisher, &vec![value; FRAME_BYTES]);
    }

    /// Run until a step read `value`.
    fn run_until_read(&self, value: u8) {
        let lease = self.bus.lease();
        let read = || log(&self.reads).iter().any(|(values, _)| values.contains(&value));
        assert!(run_until(lease.waitset().expect("the WaitSet"), read), "{value} was never read");
    }

    /// `(held in place, copied out)` of the input in the last step.
    fn in_place(&self) -> (usize, u64) {
        *self.last_in_place.lock().expect("the last step")
    }

    fn reads(&self) -> Vec<Read> {
        std::mem::take(&mut *self.reads.lock().expect("reads"))
    }
}

#[test]
fn arrivals_read_each_large_frame_in_place_and_give_the_slot_back_once_taken() {
    let rig = Rig::new(Bus::new("in_place"), Queued);
    for value in 1..=6 {
        rig.send(value);
        rig.run_until_read(value);
        let (in_place, copied) = rig.in_place();
        assert!(in_place <= 1, "frame {value} at most is read in place, the ones before went back");
        assert_eq!(copied, 0, "a frame each step takes is never copied");
    }
    let reads = rig.reads();
    let values: Vec<u8> = reads.iter().flat_map(|read| read.0.clone()).collect();
    assert_eq!(values, [1, 2, 3, 4, 5, 6]);
    assert!(reads.iter().all(|read| read.1 == 1), "each step read its frame where it arrived");
}

#[test]
fn a_burst_past_the_borrow_budget_copies_the_oldest_out() {
    let rig = Rig::new(Bus::new("in_place_burst"), Queued);
    for value in [6, 7, 8, 9] {
        rig.send(value);
    }
    rig.run_until_read(9);
    let (_, copied) = rig.in_place();
    assert!(copied >= 2, "two frames fill the budget: the two oldest were copied out ({copied})");
    let values: Vec<u8> = rig.reads().into_iter().flat_map(|read| read.0).collect();
    assert_eq!(values, [6, 7, 8, 9], "every frame is read, once");
}

#[test]
fn a_latest_input_keeps_only_the_newest_frame_in_place() {
    let rig = Rig::new(Bus::new("in_place_latest"), Latest);
    for value in [3, 4, 5] {
        rig.send(value);
    }
    rig.run_until_read(5);
    assert_eq!(rig.in_place(), (1, 0), "the newest frame in place, the others went back");
    let reads = rig.reads();
    assert!(
        reads.iter().all(|read| read.1 == 1 && read.0.iter().all(|value| *value == 5)),
        "{reads:?}"
    );
    rig.send(6);
    rig.run_until_read(6);
    assert!(rig.in_place().0 <= 2, "the value before it stays while the step may reject it");
    let reads = rig.reads();
    rig.run_until_read(6);
    assert_eq!(rig.in_place(), (1, 0), "the next drain gave its slot back");
    assert!(reads.iter().all(|read| read.0.iter().all(|value| *value == 6)), "{reads:?}");
}

/// cycles.md §6.1: a frame that does not decode leaves a `Latest` input its previous value, in
/// the step that rejects it and in the steps after.
#[test]
fn a_latest_input_keeps_the_bytes_of_its_value_when_the_next_frame_does_not_decode() {
    let rig = Rig::new(Bus::new("in_place_reject"), Latest);
    rig.send(3);
    rig.run_until_read(3);
    for _ in 0..3 {
        rig.reads();
        rig.send(UNDECODABLE);
        rig.run_until_read(UNDECODABLE);
        let last = rig.reads().pop().expect("a step");
        assert_eq!(last.0.last(), Some(&3), "the step that rejects the frame: {last:?}");
        rig.run_until_read(3);
    }
    rig.send(4);
    rig.run_until_read(4);
}

/// Play frames 1 to 3 on simulated time, one `/clock` period after each, and say what the
/// steps saw: the samples in place during each step that read a frame, and the frames read.
fn play_on_simulated_time(mode: HyphaCycleInputMode, lockstep: bool) -> (Vec<usize>, Vec<u8>) {
    // Simulated time never goes back in a process: each case starts a minute after the last.
    static CASES: AtomicU64 = AtomicU64::new(0);
    let start = 60_000_000_000 * CASES.fetch_add(1, Ordering::Relaxed).saturating_add(1);
    let rig = Rig::new(Bus::on_clock_topic("in_place_sim", lockstep), mode);
    let clock = clock_publisher(&rig.bus);
    let lease = rig.bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let at =
        |nanos: u64| move || u64::try_from(safe::clock_now_nanos()).is_ok_and(|now| now >= nanos);
    publish_clock(&clock, start);
    assert!(run_until(set, at(start)));
    for value in 1..=3 {
        rig.send(value);
        publish_clock(&clock, start + u64::from(value) * 10 * MS);
        let read = || log(&rig.reads).iter().any(|(values, _)| values.contains(&value));
        assert!(run_until(set, read), "{value} was never read");
    }
    let reads = rig.reads();
    let in_step = reads.iter().map(|read| read.1).collect();
    let mut frames: Vec<u8> = reads.into_iter().flat_map(|read| read.0).collect();
    // A `Latest` step also reads the held sample again.
    frames.dedup();
    (in_step, frames)
}

#[test]
fn on_simulated_time_an_open_loop_reads_in_place_and_the_lockstep_copies_into_the_history() {
    // (mode, lockstep, samples in place during each step)
    let cases = [
        (Queued, false, [1, 1, 1], "an open-loop playback reads each frame in place"),
        (Queued, true, [0, 0, 0], "the lockstep gives the slot back at the drain"),
        (Latest, false, [0, 0, 0], "an open-loop latest input copies a frame a cut may leave"),
    ];
    for (mode, lockstep, in_place, case) in cases {
        let (in_step, frames) = play_on_simulated_time(mode, lockstep);
        assert_eq!(frames, [1, 2, 3], "every frame is read: {case}");
        assert_eq!(in_step, in_place, "{case}");
    }
}
