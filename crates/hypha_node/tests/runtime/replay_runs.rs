//! How a node runs replay cycles on simulated time: every deadline of a clock jump runs once,
//! in bounded slices; a step judges and cuts its inputs by data time and stamps its outputs
//! with its deadline; the drains of a turn; plain callbacks take no part in the lockstep
//! (#153). The deadline windows are tested in `hypha_cycle` (`replay_steps`).
#![expect(clippy::indexing_slicing, reason = "a test asserts on known values and fails loudly")]

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU8, Ordering};
use std::time::Duration;

use hypha_core::message::EncodeInto as _;
use hypha_msgs::hypha_msgs::ReplayProgress;
use hypha_node::cycle::HyphaCycleInputMode::{Latest, Queued};
use hypha_node::cycle::{HYPHA_CYCLE_VERDICT_STALE, HYPHA_CYCLE_VERDICT_USABLE};
use hypha_node::safe::{self, CallbackAction};

use crate::common::step::{attach_timer, push, send_value};
use crate::common::{
    Bus, Log, MS, log, options, receive, recording, run, run_status, run_until, send, set_clock,
    source, stepping,
};

const NANOS: i64 = 1_000_000;
const SECOND: i64 = 1_000_000_000;
/// The period of a 50 Hz cycle.
const PERIOD: u64 = 20 * MS;

#[test]
fn a_clock_jump_runs_every_deadline_once_in_slices_of_at_most_1024_steps() {
    // (the jump, the runs it may take) 300 periods run in one turn, 3000 over several.
    for (jump, runs) in [(6 * SECOND, 1), (60 * SECOND, 100)] {
        let bus = Bus::simulated("replay_jump", 0);
        let lease = bus.lease();
        let set = lease.waitset().expect("the WaitSet");
        let (cycle, seen) = recording(set, PERIOD);
        cycle.commit(set);
        set_clock(jump);
        let expected = usize::try_from(jump / 20 / NANOS).expect("a count");
        for _ in 0..runs {
            if log(&seen).len() < expected {
                run(set, 5 * MS);
            }
        }
        let steps = log(&seen);
        assert_eq!(steps.len(), expected, "every deadline of {jump} ns runs once");
        let at_own_deadline =
            steps.iter().zip(1_i64..).all(|(step, index)| step.scheduled == index * 20 * NANOS);
        assert!(at_own_deadline && steps.iter().all(|step| step.missed == 0), "no period skipped");
    }
}

#[test]
fn a_bounded_run_ends_after_one_slice_of_a_long_jump() {
    let bus = Bus::simulated("replay_slice_budget", 0);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    // A step of at least 2 ms: 200 of them outlast the 50 ms slice budget of a turn on any
    // host. The step holds the thread, as a busy step does.
    let cycle = stepping(set, PERIOD, |_| {
        let began = std::time::Instant::now();
        while began.elapsed() < Duration::from_millis(2) {
            std::hint::spin_loop();
        }
        CallbackAction::Continue
    });
    cycle.commit(set);
    set_clock(4 * SECOND);
    run(set, 5 * MS);
    let ran = cycle.steps();
    assert!((1..200).contains(&ran), "the slice ended the turn, not the 200 steps: {ran}");
    assert!(run_until(set, || cycle.steps() >= 200), "the rest runs on later turns");
    assert_eq!(cycle.steps(), 200);
}

#[test]
fn a_plain_timer_fires_once_for_a_jump_and_counts_the_missed_periods() {
    let bus = Bus::simulated("plain_timer", 0);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let missed: Log<u64> = Log::default();
    let kept = Arc::clone(&missed);
    attach_timer(set, PERIOD, move |periods| {
        push(&kept, periods);
        CallbackAction::Continue
    });
    // Ten periods at once: one callback that counts the nine it did not run.
    set_clock(10 * 20 * NANOS);
    run(set, 5 * MS);
    assert_eq!(log(&missed), [9]);
}

#[test]
fn a_replay_step_judges_and_cuts_its_input_by_data_time() {
    // (the sample's stamp, the verdict of the step at 1 s, its newest value) A sample sent at
    // 0.4 s and received at once is 600 ms old in data time at 1 s: stale under 500 ms.
    for (stamp, verdict, newest) in
        [(400, HYPHA_CYCLE_VERDICT_STALE, None), (520, HYPHA_CYCLE_VERDICT_USABLE, Some(9))]
    {
        let bus =
            Bus::simulated_with("replay_age", 0, "[ports.inputs.replay_in]\nsilence_ms = 500\n");
        let lease = bus.lease();
        let set = lease.waitset().expect("the WaitSet");
        let (_, publisher, subscriber) = bus.topic(32);
        let input = source(set, Some(subscriber));
        let (cycle, seen) = recording(set, PERIOD);
        let index = cycle.bind(set, &input, Latest, 64).expect("an input");
        bus.supervise(set, &cycle, index, "replay_in", (true, false)).expect("a silence limit");
        cycle.commit(set);
        send_value(&publisher, newest.unwrap_or(7), stamp * NANOS);
        set_clock(SECOND);
        run(set, 5 * MS);
        let at_deadline = log(&seen).into_iter().find(|step| step.scheduled == SECOND);
        let at_deadline = at_deadline.expect("the 1.0 s deadline ran");
        assert_eq!(
            (at_deadline.verdict, at_deadline.newest),
            (verdict, newest),
            "stamped {stamp} ms"
        );
    }
    // A sample stamped at a deadline is not before it: the step at 40 ms takes 30 ms.
    let bus = Bus::simulated("replay_cut", 0);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, publisher, subscriber) = bus.topic(32);
    let input = source(set, Some(subscriber));
    let (cycle, seen) = recording(set, PERIOD);
    cycle.bind(set, &input, Latest, 64).expect("an input");
    cycle.commit(set);
    send_value(&publisher, 1, 30 * NANOS);
    send_value(&publisher, 2, 40 * NANOS);
    for clock in [40, 60] {
        set_clock(clock * NANOS);
        run(set, 5 * MS);
    }
    let newest = |at: i64| {
        log(&seen).iter().find(|step| step.scheduled == at * NANOS).and_then(|step| step.newest)
    };
    assert_eq!((newest(40), newest(60)), (Some(1), Some(2)));
}

#[test]
fn the_outputs_of_a_replay_step_carry_its_deadline_as_the_send_stamp() {
    let bus = Bus::simulated("replay_outputs", 0);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, publisher, subscriber) = bus.topic(16);
    let cycle = stepping(set, PERIOD, |step| {
        step.emit(0, &[1]).expect("a message");
        CallbackAction::Continue
    });
    cycle.output(set, publisher, 1);
    cycle.commit(set);
    // Five deadlines, 20 ms to 100 ms, all run in one turn of the clock.
    set_clock(100 * NANOS);
    run(set, 5 * MS);
    let stamps: Vec<u64> =
        std::iter::from_fn(|| receive(&subscriber)).map(|frame| frame.2).collect();
    assert_eq!(stamps, (1..=5).map(|index| index * PERIOD).collect::<Vec<_>>());
}

#[test]
fn a_rate_cycle_beside_a_triggered_cycle_drains_on_every_turn() {
    // One `WaitSet`: a triggered cycle, which drains its inputs on every turn, and a 200 ms
    // rate cycle whose queued input holds one chunk: it is drained on the turns that run no
    // step of it too.
    let bus = Bus::simulated_with(
        "replay_both",
        10 * NANOS,
        "[ports.inputs.trigger]\nsilence_ms = 1000\n",
    );
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, trigger, trigger_subscriber) = bus.topic(4);
    let trigger_input = source(set, Some(trigger_subscriber));
    let (triggered, fired) = recording(set, 0);
    let port = triggered.bind_with(set, &trigger_input, options(Queued, 4)).expect("a trigger");
    bus.trigger(set, &triggered, port, "trigger");
    triggered.commit(set);
    let (_, data, data_subscriber) = bus.topic(10);
    let data_input = source(set, Some(data_subscriber));
    let (rate, stepped) = recording(set, 200 * MS);
    rate.bind_with(set, &data_input, options(Queued, 20)).expect("an input");
    rate.commit(set);
    let every_10_ms = |first: i64, last: i64| (first..=last).step_by(10).collect::<Vec<i64>>();
    let chunks =
        [(every_10_ms(10, 100), 50, 109), (vec![110], 110, 110), (every_10_ms(120, 210), 150, 210)];
    for (stamps, fires, close) in chunks {
        for stamp in stamps {
            send_value(&data, u8::try_from(stamp / 10).expect("a value"), stamp * NANOS);
        }
        send_value(&trigger, 1, fires * NANOS);
        set_clock(close * NANOS);
        assert_eq!(run_status(set, 5 * MS), 0, "the turn at {close} ms");
    }
    let times: Vec<i64> = log(&fired).iter().map(|step| step.scheduled / NANOS).collect();
    assert_eq!(times, [50, 110, 150], "one step per trigger sample");
    let rate_steps: Vec<(i64, usize)> =
        log(&stepped).iter().map(|step| (step.scheduled / NANOS, step.samples)).collect();
    assert_eq!(rate_steps, [(200, 19)], "10..190, every one");
}

#[test]
fn on_host_time_a_turn_without_a_step_drains_no_input() {
    let bus = Bus::new("host_no_drain");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, publisher, subscriber) = bus.topic(4);
    let input = source(set, Some(subscriber));
    // A 1 s cycle, so its first step comes long after the turns below.
    let (cycle, seen) = recording(set, 1_000 * MS);
    cycle.bind(set, &input, Queued, 16).expect("an input");
    cycle.commit(set);
    run(set, 2 * MS);
    for values in [1..=4, 5..=8] {
        values.for_each(|value| send_value(&publisher, value, 0));
        // A turn that runs no step leaves the samples in the queue.
        run(set, 2 * MS);
    }
    assert!(run_until(set, || !log(&seen).is_empty()), "the first step never ran");
    // The queue of 4 kept 5..8. Host time detects no loss before a publisher's first
    // accepted frame (communication-integrity.md §5).
    let first = log(&seen)[0];
    assert_eq!((first.samples, first.newest), (4, Some(8)));
}

#[test]
fn a_host_cycle_sharing_a_source_with_a_replay_cycle_keeps_its_samples() {
    // Both read one source, `Latest`: the host cycle's step drains it first on the turn at
    // 210, and the replay step at 200 must still find 150.
    let mut bus = Bus::new("host_and_replay");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, publisher, subscriber) = bus.topic(10);
    let input = source(set, Some(subscriber));
    let (host, host_steps) = recording(set, 100 * MS);
    host.bind(set, &input, Latest, 1).expect("an input");
    host.commit(set);
    drop(lease);
    bus.simulate(10 * NANOS);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (replay, replay_steps) = recording(set, 100 * MS);
    replay.bind(set, &input, Latest, 1).expect("an input");
    replay.commit(set);
    // The first turn anchors both on the clock at 10.
    assert_eq!(run_status(set, 5 * MS), 0);
    for (value, stamp) in [(14, 140), (15, 150), (21, 210)] {
        send_value(&publisher, value, stamp * NANOS);
    }
    set_clock(210 * NANOS);
    assert_eq!(run_status(set, 5 * MS), 0);
    assert!(!log(&host_steps).is_empty(), "the host cycle stepped on the turn at 210");
    let values: Vec<(i64, Option<u8>)> =
        log(&replay_steps).iter().map(|step| (step.scheduled / NANOS, step.newest)).collect();
    assert_eq!(values, [(100, None), (200, Some(15))]);
}

#[test]
fn an_in_process_producer_after_a_stepped_cycle_fits_a_queue_of_one_turn() {
    // A 100 ms replay cycle with a queued input of queue 4, and after it in the `WaitSet` a
    // 10 ms timer that publishes 3 frames into that input on each firing. The turn drains
    // the input again before it reports, so the queue holds one turn of the producer.
    let bus = Bus::simulated("turn_producer", 10 * NANOS);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, publisher, subscriber) = bus.topic(4);
    let publisher = Arc::new(publisher);
    let input = source(set, Some(subscriber));
    let (cycle, seen) = recording(set, 100 * MS);
    cycle.bind(set, &input, Queued, 20).expect("an input");
    cycle.commit(set);
    let stamp = Arc::new(AtomicI64::new(0));
    let (sender, stamped, value) = (Arc::clone(&publisher), Arc::clone(&stamp), AtomicU8::new(10));
    attach_timer(set, 10 * MS, move |_| {
        for _ in 0..3 {
            send_value(
                &sender,
                value.fetch_add(1, Ordering::Relaxed),
                stamped.load(Ordering::Relaxed),
            );
        }
        CallbackAction::Continue
    });
    // One frame the cycle drains first, so a later overflow is a sequence gap.
    send_value(&publisher, 1, 50 * NANOS);
    for clock in [100, 150, 200] {
        stamp.store(clock * NANOS - 1, Ordering::Relaxed);
        set_clock(clock * NANOS);
        // A 1 ns run is one turn.
        assert_eq!(run_status(set, 1), 0, "the turn at {clock} ms");
    }
    let counts: Vec<(i64, usize)> =
        log(&seen).iter().map(|step| (step.scheduled / NANOS, step.samples)).collect();
    assert_eq!(counts, [(100, 1), (200, 6)], "{:?}", cycle.binding(0).health);
}

#[test]
fn plain_callbacks_take_no_part_in_the_lockstep() {
    // A node with only plain callbacks publishes no progress, so no one waits for it.
    let bus = Bus::on_clock_topic("plain", true);
    let observer = Bus::peer("observer");
    let reader = observer.reader("/clock_progress", ReplayProgress::SCHEMA_HASH, 8);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let missed: Log<u64> = Log::default();
    let kept = Arc::clone(&missed);
    attach_timer(set, 100 * MS, move |periods| {
        push(&kept, periods);
        CallbackAction::Continue
    });
    // A turn on the placeholder zero, before any clock value, then the first values: the
    // timer starts on the first value, one period later and with none missed.
    run(set, MS);
    for clock in [1_000 * SECOND, 1_000 * SECOND + 100 * NANOS] {
        set_clock(clock);
        run(set, MS);
    }
    assert_eq!(log(&missed), [0]);
    assert_eq!(safe::subscriber_publisher_count(&reader), Ok(0), "no progress publisher");
}

#[test]
fn a_replay_node_is_on_the_progress_topic_before_any_clock_and_reads_no_report() {
    let bus = Bus::on_clock_topic("early_progress", true);
    let observer = Bus::peer("early_observer");
    let progress_publishers = || {
        let mut publishers = 0;
        let count = &mut |port: &safe::ListedServicePort<'_>| {
            if port.name.to_bytes() == b"/clock_progress" {
                publishers += port.publishers;
            }
        };
        safe::list_service_ports(&observer.node, count).expect("the ports");
        publishers
    };
    assert_eq!(progress_publishers(), 0, "no node publishes progress yet");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    crate::common::cycle(set, 10 * MS).commit(set);
    // No `/clock` sample has come, so the node has reported nothing; its progress publisher
    // is open already, so a downstream sees the node wait for it.
    assert_eq!(progress_publishers(), 1, "the committed replay node is visible");
    // The scheduler orders the nodes: a node reads no report of another, so nothing on the
    // topic reaches its run, not even a payload that is no report.
    let message = (
        ReplayProgress::TYPE_NAME,
        ReplayProgress::SCHEMA_HASH,
        hypha_replay::rules::replay_progress::REPLAY_PROGRESS_DEFINITION,
    );
    let progress = observer.framework_publisher("/clock_progress", message);
    for (node, clock_nanos) in [("another_node", 500), (bus.name.as_str(), 900)] {
        let report = ReplayProgress {
            node: node.to_owned(),
            clock_nanos,
            clock_sent_nanos: clock_nanos,
            ..ReplayProgress::default()
        };
        let mut payload = vec![0_u8; report.encoded_len()];
        report.encode_into(&mut payload).expect("a report encodes");
        send(&progress, &payload);
    }
    send(&progress, &[1, 2, 3]);
    assert_eq!(run_status(set, 5 * MS), 0);
}
