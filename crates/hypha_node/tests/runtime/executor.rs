//! Nodes of the deterministic executor (`hypha_replay::executor`): the executor serves their
//! `WaitSet`s at the manual pace on a virtual clock, so the samples and their stamps follow
//! from the program alone. It also holds the tests of the executor's clocks and guard.

use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use hypha_node::safe::{self, CallbackAction};
use hypha_replay::executor::Executor;

use crate::common::step::{attach_subscription, attach_timer, push, serve};
use crate::common::{Bus, Log, MD5, MS, TYPE, log, send, stepping, turn};

const START: i64 = 1_000_000_000;
const PERIOD: u64 = 10 * MS;
/// The periods the test runs, and the most passes of a period it accepts.
const PERIODS: i64 = 5;
const PASS_CAP: u64 = 4;

#[test]
fn an_executor_delivers_a_rate_cycle_to_a_subscriber_in_order_and_never_waits() {
    let _turn = turn();
    let executor = Executor::new(START).expect("an executor");
    let producer = Bus::of(executor.node(&hypha_testkit::unique_name("exec_pub")).expect("node"));
    let consumer = Bus::of(executor.node(&hypha_testkit::unique_name("exec_sub")).expect("node"));
    let (producer_lease, consumer_lease) = (producer.lease(), consumer.lease());
    let sets = [
        producer_lease.waitset().expect("the WaitSet"),
        consumer_lease.waitset().expect("the WaitSet"),
    ];
    let (_, publisher, subscriber) = producer_and_reader(&producer, &consumer);
    let counter = AtomicU8::new(0);
    let cycle = stepping(sets[0], PERIOD, move |step| {
        let value = counter.fetch_add(1, Ordering::SeqCst) + 1;
        step.emit(0, &[value]).expect("a message");
        CallbackAction::Continue
    });
    cycle.output(sets[0], publisher, 1);
    cycle.commit(sets[0]);
    let delivered: Log<(u8, u64, u64)> = Log::default();
    let kept = std::sync::Arc::clone(&delivered);
    attach_subscription(sets[1], subscriber, move |sample| {
        let identity = sample.identity;
        push(
            &kept,
            (sample.payload[0], identity.transport_sent_nanos, identity.framework_sent_nanos),
        );
        CallbackAction::Continue
    });

    let mut wakes = Vec::new();
    executor.run_until_idle(&sets, serve).expect("the first passes");
    for _ in 0..PERIODS {
        wakes.push(executor.advance_to_next(&sets).expect("a wake").expect("a next wake"));
        let passes = executor.run_until_idle(&sets, serve).expect("a settled period");
        assert!(passes <= PASS_CAP, "a period took {passes} passes");
    }

    let stamp = |period: i64| u64::try_from(START + period * 10_000_000).expect("a stamp");
    let expected: Vec<i64> = (1..=PERIODS).map(|period| START + period * 10_000_000).collect();
    assert_eq!(wakes, expected, "each advance goes to the next deadline");
    assert_eq!(executor.now(), expected[expected.len() - 1]);
    let sent: Vec<(u8, u64, u64)> = (1..=PERIODS)
        .map(|period| (u8::try_from(period).expect("a value"), stamp(period), stamp(period)))
        .collect();
    assert_eq!(log(&delivered), sent, "every sample arrives once, stamped with its deadline");
    for bus in [&producer, &consumer] {
        assert_eq!(safe::waitset_native_waits(&bus.node), 0, "the manual pace never waits");
    }
}

/// A topic of `writer`, read by `reader`: its publisher and the reader's subscriber.
fn producer_and_reader(
    writer: &Bus,
    reader: &Bus,
) -> (String, safe::HyphaPublisher, std::sync::Arc<safe::HyphaSubscriber>) {
    let topic = format!("/{}", hypha_testkit::unique_name("topic"));
    let publisher = writer.publisher(&topic, 0, 0);
    let subscriber = reader.subscriber(&topic, 16);
    (topic, publisher, subscriber)
}

#[test]
fn a_latched_sample_reaches_a_late_subscriber_before_the_executor_is_idle() {
    let _turn = turn();
    let executor = Executor::new(START).expect("an executor");
    let writer =
        Bus::of(executor.node(&hypha_testkit::unique_name("exec_latch_pub")).expect("node"));
    let reader =
        Bus::of(executor.node(&hypha_testkit::unique_name("exec_latch_sub")).expect("node"));
    let (writer_lease, reader_lease) = (writer.lease(), reader.lease());
    let sets = [
        writer_lease.waitset().expect("the WaitSet"),
        reader_lease.waitset().expect("the WaitSet"),
    ];
    let topic = format!("/{}", hypha_testkit::unique_name("latched"));
    let settings = safe::PublisherSettings {
        latch: true,
        ..safe::PublisherSettings::bounded_by(safe::PayloadCapacity::Bounded(8))
    };
    let publisher =
        safe::publish(&writer.node, &topic, TYPE, MD5, "", settings).expect("a latched publisher");
    send(&publisher, &[42]);
    executor.run_until_idle(&sets, serve).expect("the writer settles");
    // The subscriber joins after the sample was sent: only a replay hands it the sample.
    let delivered: Log<u8> = Log::default();
    let kept = std::sync::Arc::clone(&delivered);
    attach_subscription(sets[1], reader.subscriber(&topic, 4), move |sample| {
        push(&kept, sample.payload[0]);
        CallbackAction::Continue
    });
    // The reader's set comes first, so a pass reaches it before the writer's replay.
    executor.run_until_idle(&[sets[1], sets[0]], serve).expect("the reader settles");
    assert_eq!(log(&delivered), [42]);
}

#[test]
fn a_set_that_has_nothing_to_do_ends_a_pass_and_a_delivery_takes_one_more() {
    let _turn = turn();
    let executor = Executor::new(START).expect("an executor");
    let producer = Bus::of(executor.node(&hypha_testkit::unique_name("idle_pub")).expect("node"));
    let consumer = Bus::of(executor.node(&hypha_testkit::unique_name("idle_sub")).expect("node"));
    let (producer_lease, consumer_lease) = (producer.lease(), consumer.lease());
    let sets = [
        producer_lease.waitset().expect("the WaitSet"),
        consumer_lease.waitset().expect("the WaitSet"),
    ];
    let (_, publisher, subscriber) = producer_and_reader(&producer, &consumer);
    let delivered: Log<u8> = Log::default();
    let kept = std::sync::Arc::clone(&delivered);
    attach_subscription(sets[1], subscriber, move |sample| {
        push(&kept, sample.payload[0]);
        CallbackAction::Continue
    });
    // The first runs settle the graph events of the endpoints just made.
    executor.run_until_idle(&sets, serve).expect("the graph settles");
    assert_eq!(executor.run_until_idle(&sets, serve), Ok(1), "nothing to do: the first pass");
    assert_eq!(hypha_node::waitset::waitset_run_acted(sets[1]), Ok(false));

    send(&publisher, &[7]);
    assert_eq!(executor.run_until_idle(&sets, serve), Ok(2), "a delivery, then an idle pass");
    assert_eq!(log(&delivered), [7]);
    assert_eq!(executor.run_until_idle(&sets, serve), Ok(1));
}

#[test]
fn a_run_that_is_stopped_before_its_deadline_is_refused_with_its_reason() {
    let _turn = turn();
    let executor = Executor::new(START).expect("an executor");
    let bus = Bus::of(executor.node(&hypha_testkit::unique_name("exec_stop")).expect("node"));
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    executor.run_until_idle(&[set], serve).expect("the set settles");

    safe::waitset_request_stop(set).expect("a stop");
    assert_eq!(executor.run_until_idle(&[set], serve), Err(safe::Error::InvalidState));
    let reason = hypha_node::last_error::last_error();
    assert!(reason.contains("was stopped before its deadline"), "{reason}");
    // The run consumed the stop: the next one goes on.
    assert_eq!(executor.run_until_idle(&[set], serve), Ok(1));
}

#[test]
fn a_node_keeps_the_executor_state_until_the_last_of_them_is_dropped() {
    let _turn = turn();
    let executor = Executor::new(START).expect("an executor");
    let source = executor.source();
    let node = executor.node(&hypha_testkit::unique_name("exec_lease")).expect("node");
    executor.advance_to(START + 5_000).expect("forward");
    drop(executor);

    assert!(hypha_time::is_sim_time(), "the node still holds simulated time");
    assert_eq!(node.host_clock().steady().nanos(), START + 5_000);
    assert_eq!(hypha_time::now().nanos(), START + 5_000);
    assert_eq!(Executor::new(0).err(), Some(safe::Error::InvalidState), "one executor a process");

    drop(node);
    assert!(!hypha_time::is_sim_time(), "the last of them ended simulated time");
    let late =
        hypha_node::node::node_create(source, &hypha_testkit::unique_name("exec_late"), None, None);
    assert_eq!(late.err(), Some(safe::Error::InvalidState), "no node of a gone executor");
    drop(Executor::new(0).expect("a new executor once they are gone"));
}

#[test]
fn the_virtual_clock_reads_the_one_simulated_time_in_every_form() {
    let _turn = turn();
    let executor = Executor::new(5_000).expect("an executor");
    let clock = executor.source().host_clock();
    let offset = clock.wall().nanos() - clock.steady().nanos();
    assert_ne!(offset, 0, "the wall clock reads a fixed offset from the steady clock");
    let first = clock.instant();
    executor.advance_to(7_500).expect("forward");
    assert_eq!(hypha_time::now().nanos(), 7_500, "the one simulated time moved");
    assert_eq!(clock.steady().nanos(), 7_500);
    assert_eq!(clock.wall().nanos(), 7_500 + offset);
    assert_eq!(clock.instant() - first, Duration::from_nanos(2_500));
    assert!(!clock.sleeps(), "a virtual clock never sleeps");
    // A time set outside the executor moves every reading with it: there is no copy.
    hypha_node::clock::clock_set_sim_time(9_000).expect("simulated time");
    assert_eq!((executor.now(), clock.steady().nanos()), (9_000, 9_000));
}

#[test]
fn a_time_the_clocks_cannot_read_is_refused_and_leaves_the_time() {
    let _turn = turn();
    let latest = i64::MAX - 1_000_000_000_000_000_000;
    assert_eq!(Executor::new(i64::MAX).err(), Some(safe::Error::InvalidArgument));
    assert_eq!(Executor::new(latest + 1).err(), Some(safe::Error::InvalidArgument));
    let executor = Executor::new(1_000).expect("an executor");
    for refused in [i64::MAX, latest + 1] {
        assert_eq!(executor.advance_to(refused), Err(safe::Error::InvalidArgument));
        assert_eq!(executor.now(), 1_000);
        assert_eq!(hypha_time::now().nanos(), 1_000);
    }
    let clock = executor.source().host_clock();
    assert_eq!(
        clock.try_wall().map(hypha_time::Time::nanos),
        Some(1_000 + 1_000_000_000_000_000_000)
    );
    let first = clock.instant();
    executor.advance_to(2_000).expect("a time the base instant holds");
    assert_eq!(clock.instant() - first, Duration::from_nanos(1_000));
}

#[test]
fn an_executor_moves_both_clocks_together_and_never_back() {
    let _turn = turn();
    let executor = Executor::new(1_000).expect("an executor");
    assert!(hypha_time::is_sim_time());
    assert_eq!(executor.now(), 1_000);
    executor.advance_to(2_500).expect("forward");
    assert_eq!(executor.now(), 2_500);
    assert_eq!(hypha_time::now().nanos(), 2_500);
    assert_eq!(executor.source().host_clock().steady().nanos(), 2_500);
    assert_eq!(executor.advance_to(2_499), Err(safe::Error::ClockRewound));
    assert_eq!(executor.now(), 2_500);
    assert_eq!(executor.advance_to_next(&[]), Ok(None), "no wake, no move");
    assert_eq!(executor.now(), 2_500);
}

#[test]
fn one_executor_lives_in_a_process_and_its_drop_ends_simulated_time() {
    let _turn = turn();
    assert_eq!(Executor::new(-1).err(), Some(safe::Error::InvalidArgument));
    let executor = Executor::new(0).expect("an executor");
    assert_eq!(Executor::new(0).err(), Some(safe::Error::InvalidState));
    drop(executor);
    assert!(!hypha_time::is_sim_time());
    drop(Executor::new(0).expect("a new executor after the drop"));
}

/// FSR-13: the pass of the executor is a run of one turn, so more registrations than a turn
/// has calls are served over several passes.
#[test]
fn a_subscription_behind_more_timers_than_a_turn_has_calls_gets_its_sample() {
    let _turn = turn();
    let executor = Executor::new(START).expect("an executor");
    let bus = Bus::of(executor.node(&hypha_testkit::unique_name("exec_many")).expect("node"));
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, publisher, subscriber) = producer_and_reader(&bus, &bus);
    for _ in 0..64 {
        attach_timer(set, 3_600_000 * MS, |_| CallbackAction::Continue);
    }
    let delivered: Log<u8> = Log::default();
    let kept = std::sync::Arc::clone(&delivered);
    attach_subscription(set, subscriber, move |sample| {
        push(&kept, sample.payload[0]);
        CallbackAction::Continue
    });
    send(&publisher, &[42]);
    executor.run_until_idle(&[set], serve).expect("a settled set");
    assert_eq!(log(&delivered), [42]);
}
