//! The progress a node in the replay lockstep reports on `/clock_progress`: one report per
//! `/clock` sample with its send time, after the outputs of its steps, never before a
//! deadline it names has stepped. The report's fields are computed in `hypha_cycle`
//! (`replay_progress`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use hypha_core::dispatch::BATCH_SIZE;
use hypha_core::message::{DecodeOwned as _, EncodeInto as _};
use hypha_msgs::hypha_msgs::ReplayProgress;
use hypha_node::cycle::HyphaCycleInputMode::Queued;
use hypha_node::safe::{self, CallbackAction, Error, HyphaPublisher, HyphaSubscriber};

use crate::common::step::{send_value, stopper};
use crate::common::{
    Bus, CLOCK_MD5, HANG_LIMIT, Log, MS, Seen, clock_publisher, log, publish_clock, receive,
    recording, repeat_clock, run, run_pulled, run_status, send, stepping,
};

const SECOND: u64 = 1_000_000_000;
/// The first clock value of every case; the cycles anchor on it.
const BASE: u64 = SECOND;
/// The cycles run at 50 Hz, so the deadlines fall every 20 ms after the anchor.
const PERIOD: u64 = 20 * MS;

/// A node in the lockstep, its `/clock` publisher and a reader of `/clock_progress`.
struct Lockstep {
    clock: HyphaPublisher,
    progress: Arc<HyphaSubscriber>,
    bus: Bus,
}

impl Lockstep {
    fn new() -> Self {
        let bus = Bus::on_clock_topic("replay_progress", true);
        let progress = bus.reader("/clock_progress", ReplayProgress::SCHEMA_HASH, 8);
        Self { clock: clock_publisher(&bus), progress, bus }
    }

    /// A 50 Hz recording cycle, committed.
    fn cycle(&self) -> Log<Seen> {
        let lease = self.bus.lease();
        let set = lease.waitset().expect("the WaitSet");
        let (cycle, seen) = recording(set, PERIOD);
        cycle.commit(set);
        seen
    }

    fn reports(&self) -> Vec<ReplayProgress> {
        let decode = |(payload, _, _): (Vec<u8>, u64, u64)| ReplayProgress::decode_from(&payload);
        std::iter::from_fn(|| receive(&self.progress))
            .map(decode)
            .collect::<Result<_, _>>()
            .expect("reports")
    }

    /// Publish `/clock` at `nanos` and run until the node reports it; the report.
    fn ack(&self, nanos: u64) -> ReplayProgress {
        publish_clock(&self.clock, nanos);
        let lease = self.bus.lease();
        let set = lease.waitset().expect("the WaitSet");
        let mut heard = Vec::new();
        let reported = crate::common::run_until(set, || {
            heard.extend(self.reports());
            heard.iter().any(|report| report.clock_nanos == nanos)
        });
        assert!(reported, "the progress for {nanos} ns never came");
        let [report] = <[ReplayProgress; 1]>::try_from(heard).expect("exactly one report");
        report
    }

    /// Publish `/clock` at `nanos` and run until a run ends with a status; the status.
    fn fail_at(&self, nanos: u64) -> i32 {
        publish_clock(&self.clock, nanos);
        let lease = self.bus.lease();
        let set = lease.waitset().expect("the WaitSet");
        let mut status = 0;
        crate::common::run_until(set, || {
            status = run_status(set, MS);
            status != 0
        });
        status
    }
}

/// A turn reads one batch of `/clock` samples, and the next turn reads the rest with no new sample
/// to wake it. The queue of a publisher holds one sample, so several publishers fill a batch.
#[test]
fn the_clock_samples_past_one_batch_are_read_with_no_new_sample() {
    let node = Lockstep::new();
    let _seen = node.cycle();
    let stamps: Vec<u64> = (1..=u64::from(BATCH_SIZE) + 1).collect();
    let clocks: Vec<HyphaPublisher> = stamps.iter().map(|_| clock_publisher(&node.bus)).collect();
    for (clock, sent_nanos) in clocks.iter().zip(&stamps) {
        repeat_clock(clock, BASE, *sent_nanos);
    }
    let lease = node.bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    // One run, which ends after two turns: a new run would read the rest anyway.
    let (stop, begun) = (stopper(set), node.bus.sweeps());
    std::thread::scope(|scope| {
        scope.spawn(|| {
            hypha_testkit::wait_until(HANG_LIMIT, || node.bus.sweeps() >= begun + 2);
            stop();
        });
        run_pulled(set, None);
    });
    let reported: Vec<u64> = node.reports().iter().map(|report| report.clock_sent_nanos).collect();
    assert_eq!(reported, [u64::from(BATCH_SIZE), u64::from(BATCH_SIZE) + 1], "one report a turn");
}

#[test]
fn each_clock_sample_is_reported_with_its_clock_and_send_time() {
    let node = Lockstep::new();
    let clock_reader = node.bus.reader("/clock", CLOCK_MD5, 8);
    let seen = node.cycle();
    let anchor = node.ack(BASE);
    assert_eq!((anchor.node.as_str(), anchor.clock_nanos), (node.bus.name.as_str(), BASE));
    // The send time is the one the transport stamped on the very frame the node read.
    assert_eq!(anchor.clock_sent_nanos, receive(&clock_reader).expect("the frame").1);
    // The first value anchors the grid: the next event is the deadline after it. The cycle
    // has no output; the `/clock` sample this node published is one it sent.
    assert_eq!((anchor.next_nanos, anchor.sent), (BASE + PERIOD, 1));
    let next = node.ack(BASE + 50 * MS);
    assert_eq!(next.clock_sent_nanos, receive(&clock_reader).expect("the frame").1);
    assert!(next.clock_sent_nanos > anchor.clock_sent_nanos);
    // The jump expired the deadlines at 1.02 and 1.04, one step each.
    let steps: Vec<(i64, u64)> =
        log(&seen).iter().map(|step| (step.scheduled, step.missed)).collect();
    assert_eq!(steps, [(1_020_000_000, 0), (1_040_000_000, 0)]);
    assert_eq!(next.next_nanos, BASE + 3 * PERIOD, "the deadline at 1.06 has not run");
    // The same value again is acknowledged again; a value that expires no deadline too.
    let again = node.ack(BASE + 50 * MS);
    assert!(again.clock_sent_nanos > next.clock_sent_nanos);
    assert_eq!(node.ack(BASE + 55 * MS).clock_nanos, BASE + 55 * MS);
    assert_eq!(log(&seen).len(), 2, "no deadline expired before 1.06");
    // A forward step without an announcement runs each period: 1.06 to 1.50 is 23 periods.
    node.ack(BASE + 500 * MS);
    let steps = log(&seen);
    assert_eq!(steps.len(), 25);
    assert!(steps.iter().all(|step| step.missed == 0), "{steps:?}");
    assert_eq!(steps.last().map(|step| step.scheduled), Some(1_500_000_000));
}

#[test]
fn a_chunk_that_expires_no_deadline_is_drained_before_it_is_acknowledged() {
    let node = Lockstep::new();
    let lease = node.bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    // A queue of 4, and a queued input whose history holds 4 + 16.
    let (_, publisher, subscriber) = node.bus.topic(4);
    let (cycle, seen) = recording(set, PERIOD);
    cycle.bind(set, Some(subscriber), Queued, 16).expect("an input");
    cycle.commit(set);
    drop(lease);
    node.ack(BASE);
    // Three chunks of a full queue, each acknowledged before the next is sent, and no
    // deadline expires before 1.02.
    for chunk in 0..3_u64 {
        for sample in 0..4_u64 {
            let stamp = i64::try_from(BASE + (chunk * 5 + sample + 1) * MS).expect("a stamp");
            send_value(&publisher, u8::try_from(chunk * 4 + sample).expect("a value"), stamp);
        }
        node.ack(BASE + (chunk + 1) * 5 * MS);
    }
    node.ack(BASE + PERIOD);
    let taken: Vec<(i64, usize, Option<u8>)> =
        log(&seen).iter().map(|step| (step.scheduled, step.samples, step.newest)).collect();
    assert_eq!(taken, [(1_020_000_000, 12, Some(11))], "every sample of the three chunks");
}

#[test]
fn a_rewind_of_the_bus_clock_ends_the_run_of_a_replay_cycle() {
    let node = Lockstep::new();
    node.cycle();
    node.ack(BASE);
    node.ack(BASE + 100 * MS);
    assert_eq!(node.fail_at(BASE + 50 * MS), Error::ClockRewound as i32);
    assert!(node.reports().is_empty(), "the rewound sample is not acknowledged");
}

#[test]
fn progress_is_published_after_the_outputs_of_its_step() {
    let node = Lockstep::new();
    let (_, output, reader) = node.bus.topic(16);
    let probe = node.bus.reader("/clock_progress", ReplayProgress::SCHEMA_HASH, 8);
    // Steps whose progress was already queued when they sent their output.
    let early = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&early);
    let lease = node.bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let cycle = stepping(set, PERIOD, move |step| {
        let scheduled = step.time.scheduled_nanos;
        while let Some((payload, _, _)) = receive(&probe) {
            let report = ReplayProgress::decode_from(&payload).expect("a report");
            if i64::try_from(report.clock_nanos) == Ok(scheduled) {
                counted.fetch_add(1, Ordering::SeqCst);
            }
        }
        send(&output, &scheduled.to_le_bytes());
        CallbackAction::Continue
    });
    cycle.commit(set);
    drop(lease);
    node.ack(BASE);
    // Each sample advances the clock one period, so each runs exactly one step.
    for index in 1..=200_u64 {
        let nanos = BASE + index * PERIOD;
        let report = node.ack(nanos);
        // The step's sample beside the `/clock` sample this node publishes.
        assert_eq!((report.sent, report.next_nanos), (2, nanos + PERIOD), "sample {index}");
        let (payload, _, _) = receive(&reader).expect("the output is already queued");
        assert_eq!(payload, nanos.to_le_bytes(), "sample {index}");
    }
    assert_eq!(early.load(Ordering::SeqCst), 0, "a step's progress came before its output");
}

/// A report of node `name` at `clock_nanos`, encoded.
fn report(name: &str, clock_nanos: u64) -> Vec<u8> {
    let report = ReplayProgress {
        node: name.to_owned(),
        clock_nanos,
        clock_sent_nanos: clock_nanos,
        ..ReplayProgress::default()
    };
    let mut payload = vec![0_u8; report.encoded_len()];
    let written = report.encode_into(&mut payload).expect("a report encodes");
    payload.truncate(written);
    payload
}

#[test]
fn a_progress_input_keeps_one_report_of_each_publisher_and_counts_a_burst_past_its_depth() {
    // `hypha_shm` gives each publisher its own ring, so a depth bounds the unread
    // reports of one publisher, not of all of them.
    let bus = Bus::new("progress_premise");
    let message = (
        ReplayProgress::TYPE_NAME,
        ReplayProgress::SCHEMA_HASH,
        hypha_replay::rules::replay_progress::REPLAY_PROGRESS_DEFINITION,
    );
    let drain = |input: &HyphaSubscriber| {
        (std::iter::from_fn(|| receive(input)).count(), input.missing_sequences())
    };
    let input = bus.reader("/clock_progress", ReplayProgress::SCHEMA_HASH, 1);
    let publishers: Vec<HyphaPublisher> =
        (0..8).map(|_| bus.framework_publisher("/clock_progress", message)).collect();
    for (index, publisher) in publishers.iter().enumerate() {
        send(publisher, &report(&format!("peer_{index}"), 1_000));
    }
    assert_eq!(drain(&input), (8, 0), "eight publishers, one report each, depth 1");
    // A gap shows against the last report read, so one is read first.
    let input = bus.reader("/clock_progress", ReplayProgress::SCHEMA_HASH, 2);
    let publisher = &publishers[0];
    send(publisher, &report("burst", 0));
    assert_eq!(drain(&input), (1, 0));
    (1..=3).for_each(|clock| send(publisher, &report("burst", clock)));
    assert_eq!(drain(&input), (2, 1), "the oldest report is overwritten and counted");
}

#[test]
fn a_reader_on_another_thread_finds_the_output_sent_before_the_progress() {
    const ITERATIONS: u64 = 3_000;
    /// How far the writer may run ahead of the reader. The queues hold 16 samples.
    const WINDOW: u64 = 8;
    let bus = Bus::new("ordering_threads");
    let (_, output, output_reader) = bus.topic(16);
    let (_, progress, progress_reader) = bus.topic(16);
    let consumed = std::sync::atomic::AtomicU64::new(0);
    let reader_stopped = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for index in 0..ITERATIONS {
                let ahead = || index >= consumed.load(Ordering::Acquire) + WINDOW;
                while ahead() && !reader_stopped.load(Ordering::Acquire) {
                    std::thread::yield_now();
                }
                send(&output, &index.to_le_bytes());
                send(&progress, &index.to_le_bytes());
            }
        });
        let _stop = StopOnDrop(&reader_stopped);
        for index in 0..ITERATIONS {
            let mut report = None;
            let arrived = hypha_testkit::wait_until(HANG_LIMIT, || {
                report = receive(&progress_reader);
                report.is_some()
            });
            assert!(arrived, "progress {index} never arrived");
            assert_eq!(report.map(|frame| frame.0), Some(index.to_le_bytes().to_vec()));
            // The output was sent before the progress, so it is the next sample taken.
            let sent = receive(&output_reader).expect("the output sent before the progress");
            assert_eq!(sent.0, index.to_le_bytes(), "output {index}");
            consumed.store(index + 1, Ordering::Release);
        }
    });
}

/// Sets the flag when it drops, also by a panic.
struct StopOnDrop<'a>(&'a AtomicBool);

impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

#[test]
fn progress_never_names_a_clock_whose_deadline_is_not_stepped_while_the_waitset_runs_on_another_thread()
 {
    const SAMPLES: u64 = 300;
    let node = Lockstep::new();
    let seen = node.cycle();
    // Every report so far must name a clock whose deadline the cycle stepped: the newest.
    let check = || {
        let reports = node.reports();
        for report in &reports {
            let deadline = report.clock_nanos / PERIOD * PERIOD;
            let stepped =
                log(&seen).iter().any(|step| u64::try_from(step.scheduled) == Ok(deadline));
            assert!(
                deadline <= BASE || stepped,
                "clock {} named before {deadline} stepped",
                report.clock_nanos
            );
        }
        reports.last().map(|report| report.clock_nanos)
    };
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let _stop = StopOnDrop(&stop);
        let runner = Arc::clone(&node.bus.node);
        let stop = &stop;
        scope.spawn(move || {
            let lease = safe::node_default_waitset(&runner).expect("the WaitSet");
            let set = lease.waitset().expect("lent");
            while !stop.load(Ordering::Acquire) {
                run(set, MS);
            }
        });
        // The cycle anchors at the first value its `WaitSet` sees: the anchor settles first.
        publish_clock(&node.clock, BASE);
        let mut newest = None;
        assert!(hypha_testkit::wait_until(HANG_LIMIT, || {
            newest = check().or(newest);
            newest == Some(BASE)
        }));
        for index in 1..=SAMPLES {
            publish_clock(&node.clock, BASE + index * PERIOD);
            if index == SAMPLES {
                // The runner reports the last sample before this loop drains it, as a loaded
                // host may order them (#897): its step is logged, then one more turn ends.
                let at = i64::try_from(BASE + index * PERIOD).expect("the last deadline");
                while !log(&seen).iter().any(|step| step.scheduled == at) {
                    std::hint::spin_loop();
                }
                let turns = node.bus.sweeps();
                while node.bus.sweeps() <= turns {
                    std::hint::spin_loop();
                }
            }
            // A report drained here may be the last one: the node sends each report once.
            newest = check().or(newest);
        }
        // The last sample is reported once its deadline has stepped.
        let last = BASE + SAMPLES * PERIOD;
        assert!(hypha_testkit::wait_until(HANG_LIMIT, || {
            newest = check().or(newest);
            newest == Some(last)
        }));
    });
}
