//! The replacement of a publisher's port under load (§6.5): publishers that grow past a
//! reader that stalls, a growth the system refuses, a port that shrinks once its readers
//! leave, and the queue a large message is held to. Each counts and none times (#64).

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use hypha_core::port::qos::{MAX_PUBLISHERS, MAX_QUEUE, MAX_QUEUE_BYTES, pool_samples_for};
use hypha_core::port::{PUBLISHER_LOANED_SAMPLES as LOANS, PayloadCapacity, PortError};
use hypha_wire::integrity::SequenceValidator;

use super::{drain, send, spec, whole_frame};
use crate::test_log::{install, logged, logged_count};
use crate::transport::Steady;
use crate::waitset::Pace;
use crate::{Publisher, Subscriber, Transport};

/// The subscriber slot and generation of `subscriber`'s entry.
fn entry_of(subscriber: &Subscriber) -> (usize, u64) {
    subscriber
        .with_entry(|table, index| {
            (index, table.subscriber(index).map(|entry| entry.generation).expect("an entry"))
        })
        .expect("a stream")
}

/// The frames `publisher` evicted from the queue of subscriber slot `index` of `generation`
/// in every port it had, and those its removed ports still queued for it in ports the
/// subscriber never mapped: what the subscriber lost.
fn lost(publisher: &Publisher, subscriber: &Subscriber, (index, generation): (usize, u64)) -> u64 {
    let mut lost = publisher.removed_drops(index, generation);
    publisher.for_each_port(|_, segment| {
        if let Some(ring) = segment.ring(index).filter(|ring| ring.generation() == generation) {
            lost = lost.saturating_add(ring.drops());
        }
    });
    let stranded = publisher.stranded(index, generation);
    stranded
        .iter()
        .filter(|(port, _)| !subscriber.mapped_ever(*port))
        .map(|(_, held)| *held)
        .fold(lost, u64::saturating_add)
}

/// The reviewer's case (#869): publishers grow at each subscriber that joins while one
/// reader reads nothing. No send and no publisher up to the topic's limit is refused, each
/// publisher keeps one retired port at most, the table full of current and retired ports
/// still lets every publisher grow, and what the reader lost is exactly what its sequence
/// gaps count: the evictions of its queues and the samples of removed ports it never
/// mapped. It then drops its reader of each removed port without an error.
#[test]
fn publishers_growing_past_a_stalled_reader_are_never_refused_and_its_losses_are_counted() {
    const FIRST: u64 = 24;
    let topic = "/growth/stalled";
    let transport = Transport::with_name("growth_stalled").expect("a transport");
    let stalled = transport.subscribe(&spec(topic, 4)).expect("the stalled reader");
    let mut publishers: Vec<(Publisher, u64)> = (1..=FIRST)
        .map(|id| (transport.publish(&spec(topic, 4)).expect("a publisher"), id))
        .collect();
    let mut next = vec![1_u64; MAX_PUBLISHERS];
    let mut send_all = |publishers: &[(Publisher, u64)]| {
        for (publisher, id) in publishers {
            let at = usize::try_from(*id).expect("an index").saturating_sub(1);
            send(publisher, *id, next[at]).expect("a send is never refused");
            next[at] = next[at].saturating_add(1);
            assert!(publisher.retired() <= 1, "publisher {id} keeps one retired port at most");
        }
    };
    // The reader maps each first port and takes its first frame, so every gap is counted.
    send_all(&publishers);
    let mut first_frames = SequenceValidator::new();
    let mut received = 0_u64;
    while let Some(sample) = stalled.try_receive().expect("a receive") {
        let (id, sequence) = whole_frame(&sample);
        assert!(first_frames.accept(id, sequence) && sequence == 1, "frame 1 of {id}");
        received = received.saturating_add(1);
    }
    assert_eq!(received, FIRST);

    let mut joined = Vec::new();
    for _ in 0..12 {
        joined.push(transport.subscribe(&spec(topic, 8)).expect("a subscriber"));
        send_all(&publishers);
        send_all(&publishers);
    }
    for id in FIRST.saturating_add(1)..=u64::try_from(MAX_PUBLISHERS).expect("a count") {
        let publisher = transport.publish(&spec(topic, 4)).expect("no publisher is refused");
        publishers.push((publisher, id));
    }
    assert_eq!(transport.publish(&spec(topic, 4)).err(), Some(PortError::ResourceLimit));
    // Every publisher grows again: the table holds 64 current and up to 64 retired ports.
    for _ in 0..4 {
        joined.push(transport.subscribe(&spec(topic, 8)).expect("a subscriber"));
        send_all(&publishers);
    }
    assert!(publishers.iter().all(|(publisher, _)| publisher.grew()), "each grew");

    let entry = entry_of(&stalled);
    // The first publishers' frames, whose first frame the reader took, and the later ones',
    // whose first frames may be lost before it took any: only the first are counted exactly.
    let mut later_frames = SequenceValidator::new();
    while let Some(sample) = stalled.try_receive().expect("a receive never fails") {
        let (id, sequence) = whole_frame(&sample);
        let validator = if id <= FIRST { &mut first_frames } else { &mut later_frames };
        assert!(validator.accept(id, sequence), "publisher {id}: {sequence} in order");
        received = received.saturating_add(u64::from(id <= FIRST));
    }
    let first = publishers.get(..usize::try_from(FIRST).expect("a count")).expect("the first");
    let expected: u64 =
        first.iter().map(|(publisher, _)| lost(publisher, &stalled, entry)).sum::<u64>();
    let sent: u64 = next.iter().take(first.len()).map(|next| next.saturating_sub(1)).sum();
    assert!(
        first.iter().any(|(publisher, _)| !publisher.stranded(entry.0, entry.1).is_empty()),
        "removed ports still queued for the stalled reader"
    );
    assert_eq!(first_frames.missing_sequences(), expected, "the gaps count every frame lost");
    assert_eq!(sent, received.saturating_add(expected), "every frame is received or lost");
    for (port, _) in stalled.opened() {
        let listed = publishers.iter().any(|(publisher, _)| {
            let mut found = false;
            publisher.for_each_port(|id, _| found |= id == port);
            found
        });
        assert!(listed || !stalled.maps_port(port), "port {port}: removed and read out");
    }
    drop(joined);
}

/// A replacement the system refuses keeps the current port: the subscriber it holds gets
/// every frame, one past its regions waits, one warning goes out while the clock stands,
/// and the replacement is tried after 1, 2, 4 … loans, not at each. Once the system has
/// room the next try replaces the port and the waiting subscriber gets frames.
#[test]
fn a_refused_growth_keeps_the_current_port_serving_and_is_tried_again_later() {
    install();
    let topic = "/growth/refused";
    let clock = Arc::new(AtomicI64::new(1));
    let now = Arc::clone(&clock);
    let steady = Steady::new(move || hypha_time::Time::from_nanos(now.load(Ordering::Relaxed)));
    let transport = Transport::with_clock("growth_refused", steady, Pace::Host).expect("one");
    let held = transport.subscribe(&spec(topic, 4)).expect("a subscriber");
    let publisher = transport.publish(&spec(topic, 4)).expect("a publisher");
    let first = publisher.port_id();
    send(&publisher, 1, 1).expect("a send");
    assert_eq!(drain(&held), [1]);

    crate::segment::inject_refusals(u32::MAX);
    let waiting = transport.subscribe(&spec(topic, 4)).expect("a subscriber past the region");
    for sequence in 2..=40 {
        send(&publisher, 1, sequence).expect("a refused growth never stops a send");
        assert_eq!(drain(&held), [sequence], "the held subscriber gets every frame");
    }
    assert!(drain(&waiting).is_empty(), "the subscriber past the regions waits");
    assert_eq!(publisher.port_id(), first, "the current port keeps serving");
    // Tries at loans 1, 3, 6, 11, 20 and 37 of 39: a doubling backoff, not one per loan.
    assert_eq!(u32::MAX.saturating_sub(crate::segment::injected_left()), 6);
    let line = format!("topic '{topic}': cannot replace its port of");
    assert_eq!(logged_count(log::Level::Warn, &line), 1, "one warning while the clock stands");
    assert!(logged(log::Level::Warn, "an injected refusal; the current port keeps serving"));
    // A loan its slots cannot hold fails while the growth waits, and keeps no loan.
    for _ in 0..3 {
        assert_eq!(publisher.loan(1 << 20).err(), Some(PortError::ResourceLimit));
    }
    assert!(publisher.loan(8).is_ok(), "the refused loans kept none of the loan limit");

    crate::segment::inject_refusals(0);
    clock.store(3_000_000_000, Ordering::Relaxed);
    for sequence in 41..=90 {
        send(&publisher, 1, sequence).expect("a send");
        drain(&held);
    }
    assert_ne!(publisher.port_id(), first, "the next try replaced the port");
    assert!(!drain(&waiting).is_empty(), "the waiting subscriber gets frames");
}

/// A port its subscribers need a quarter of is replaced by one sized to their need at the
/// next loan, and the subscriber that stays gets every frame across it. A port between the
/// need and four times it stays: a subscriber that joins and leaves again grows it once.
#[test]
fn a_port_shrinks_after_its_readers_leave_and_does_not_thrash() {
    let topic = "/growth/shrink";
    let transport = Transport::with_name("growth_shrink").expect("a transport");
    let publisher = transport.publish(&spec(topic, 0)).expect("a publisher");
    let stays = transport.subscribe(&spec(topic, 0)).expect("a subscriber");
    let mut leave: Vec<_> =
        (0..5).map(|_| transport.subscribe(&spec(topic, 0)).expect("one")).collect();
    let (mut sequence, mut sent, mut got) = (0_u64, Vec::new(), Vec::new());
    // Each frame is read at once, so the subscriber maps each port before it retires.
    let mut send_one = || {
        sequence = sequence.saturating_add(1);
        send(&publisher, 1, sequence).expect("a send");
        sent.push(sequence);
        got.extend(drain(&stays));
    };
    send_one();
    let default = hypha_core::port::qos::DEFAULT_QUEUE;
    let slots = || publisher.with_segment(|segment| segment.shape().slots);
    assert_eq!(slots(), pool_samples_for([default; 6], LOANS), "grown to six queues");

    leave.clear();
    let before = publisher.port_id();
    send_one();
    assert_ne!(publisher.port_id(), before, "a port of six queues for one shrinks");
    assert_eq!(slots(), pool_samples_for([default], LOANS), "shrunk to one queue");

    let joins = transport.subscribe(&spec(topic, 0)).expect("a subscriber");
    send_one();
    let grown = publisher.port_id();
    assert_eq!(slots(), pool_samples_for([default; 2], LOANS), "grown to two queues");
    drop(joins);
    for _ in 0..4 {
        send_one();
    }
    assert_eq!(publisher.port_id(), grown, "two queues for one is no shrink");
    assert_eq!(got, sent, "the subscriber that stays gets every frame");
}

/// A queue holds at most 64 MiB of samples in a port: a deep queue of large messages is
/// held to what fits, the port is sized to it, a warning names it, and a full queue drops
/// its oldest frame, counted.
#[test]
fn a_deep_queue_of_large_messages_is_held_to_64_mib_and_its_drops_are_counted() {
    install();
    let topic = "/growth/large";
    let payload = MAX_QUEUE_BYTES / 2 + 1;
    let transport = Transport::with_name("growth_large").expect("a transport");
    let deep = transport.subscribe(&spec(topic, MAX_QUEUE)).expect("a subscriber");
    let bounded = spec(topic, MAX_QUEUE).with_payload_capacity(PayloadCapacity::Bounded(payload));
    let publisher = transport.publish(&bounded).expect("a publisher");
    let (_, slots) = publisher.pool();
    assert_eq!(slots, pool_samples_for([1], LOANS), "the port holds one sample of the queue");
    for sequence in 1..=3 {
        send(&publisher, 1, sequence).expect("a send");
    }
    let line = format!("topic '{topic}': the queue of {MAX_QUEUE} samples of subscriber slot");
    assert!(logged(log::Level::Warn, &line), "no line holds '{line}'");
    assert!(logged(log::Level::Warn, &format!("is held to 1 for messages of {payload} bytes")));
    let (index, generation) = entry_of(&deep);
    let drops = publisher.with_segment(|segment| {
        segment.ring(index).filter(|ring| ring.generation() == generation).map(|ring| ring.drops())
    });
    assert_eq!(drops, Some(2), "two frames dropped from a queue of one");
    assert_eq!(drain(&deep), [3]);
}
