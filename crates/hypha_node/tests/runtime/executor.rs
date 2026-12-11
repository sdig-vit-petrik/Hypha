//! Nodes of the deterministic executor (`hypha_replay::executor`): the executor serves their
//! `WaitSet`s at the manual pace on a virtual clock, so the samples and their stamps follow
//! from the program alone. The clock and the idle rule are unit tests of the executor.

use std::sync::atomic::{AtomicU8, Ordering};

use hypha_node::safe::{self, CallbackAction};
use hypha_replay::executor::Executor;

use crate::common::step::{attach_subscription, push, serve};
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
    let declaration = safe::Declaration::undeclared(safe::PayloadCapacity::Bounded(8));
    let settings = safe::PublisherSettings { latch: true, loaned_samples: 0, declaration };
    let publisher = safe::publish_with_qos(&writer.node, &topic, TYPE, MD5, "", settings)
        .expect("a latched publisher");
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
