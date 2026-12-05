//! The operational limits of one stream, each reached exactly, and a counter that wraps
//! (#593). A stream that keeps its policy never runs out of slots: the pool holds every
//! subscriber's full queue and borrowed samples, the latch and the publisher's loans
//! (`hypha_core::port::qos::pool_samples`). Past a limit the call that crosses it fails
//! with that limit's error, at once.

use hypha_core::port::qos::{MAX_BORROWED_SAMPLES, RESERVED_OBSERVER_SUBSCRIBERS};
use hypha_core::port::{PortError, QosPolicy, QosRequest, TopicSpec};

use super::{drain, send, whole_frame};
use crate::layout::subscriber_entry;
use crate::{Subscriber, Transport};

const DEPTH: usize = 2;
const SUBSCRIBERS: usize = 2;
const LOANS: usize = 2;

fn declared(topic: &str) -> TopicSpec {
    TopicSpec::new(topic)
        .with_type("std_msgs/String")
        .with_qos(QosRequest::Declared(QosPolicy::new("limits", 1, SUBSCRIBERS, DEPTH)))
        .keeping(DEPTH)
}

fn observer(topic: &str) -> TopicSpec {
    TopicSpec::new(topic).with_type("std_msgs/String").keeping(DEPTH)
}

/// Every subscriber slot taken, every queue full, every subscriber at its borrow limit,
/// the latch held: each loan up to the publisher's limit still gets a slot, and the next
/// is `LoanLimit`, not `PoolExhausted`. Each subscriber then reads its queue in order.
#[test]
fn a_stream_at_every_limit_still_lends_each_loan_it_allows() {
    const TOPIC: &str = "/limits/all";
    let transport = Transport::with_name("limits").expect("a transport");
    let publisher = transport
        .publish(&declared(TOPIC).latched().with_loaned_samples(LOANS))
        .expect("a publisher");
    let mut subscribers: Vec<Subscriber> = (0..SUBSCRIBERS)
        .map(|_| transport.subscribe(&declared(TOPIC).latched()).expect("a declared subscriber"))
        .chain(
            (0..RESERVED_OBSERVER_SUBSCRIBERS)
                .map(|_| transport.subscribe(&observer(TOPIC)).expect("an observer")),
        )
        .collect();
    assert_eq!(transport.subscribe(&declared(TOPIC)).err(), Some(PortError::ResourceLimit));
    assert_eq!(transport.subscribe(&observer(TOPIC)).err(), Some(PortError::ResourceLimit));
    let first = subscribers.first().expect("a declared subscriber");
    assert_eq!(first.topics_buffer_size(), DEPTH, "one topic, one queue of its depth");
    assert_eq!(first.queue_capacity(), DEPTH, "one publisher admitted, one queue");

    let mut next = 1_u64;
    let mut sent = |count: usize| {
        for _ in 0..count {
            send(&publisher, 1, next).expect("a send within the limits");
            next = next.saturating_add(1);
        }
    };
    sent(DEPTH);
    let held: Vec<_> = subscribers
        .iter()
        .flat_map(|subscriber| {
            let samples: Vec<_> = (0..MAX_BORROWED_SAMPLES)
                .map(|_| subscriber.try_receive().expect("a receive").expect("a sample"))
                .collect();
            sent_nothing_more(subscriber);
            samples
        })
        .collect();
    sent(DEPTH.saturating_add(1));
    for subscriber in &subscribers {
        assert_eq!(subscriber.try_receive().err(), Some(PortError::BorrowLimit));
    }

    let loans: Vec<_> =
        (0..LOANS).map(|_| publisher.loan(8).expect("a loan within the limit")).collect();
    assert_eq!(publisher.loan(8).err(), Some(PortError::LoanLimit), "the loan past the limit");
    drop(loans);
    drop(held);
    for subscriber in subscribers.drain(..) {
        assert_eq!(drain(&subscriber), [4, 5], "the last {DEPTH} frames, in order");
    }
    let (free, slots) = publisher.pool();
    assert_eq!(free.saturating_add(1), slots, "only the latched slot is held");
}

/// A subscriber at its borrow limit with nothing queued gets `None`, not `BorrowLimit`.
fn sent_nothing_more(subscriber: &Subscriber) {
    assert!(matches!(subscriber.try_receive(), Ok(None)), "the queue is empty");
}

/// Depth 1 keeps the newest frame alone, and counts each frame it evicts (SHM-R4).
#[test]
fn a_queue_of_depth_one_keeps_the_newest_frame_and_counts_the_rest() {
    const TOPIC: &str = "/limits/depth_one";
    let transport = Transport::with_name("limits_depth").expect("a transport");
    let publisher = transport.publish(&declared(TOPIC)).expect("a publisher");
    let subscriber = transport.subscribe(&declared(TOPIC).keeping(1)).expect("a subscriber");
    for sequence in 1..=5 {
        send(&publisher, 1, sequence).expect("a send");
    }
    let index = subscriber.with_entry(|_, index| index).expect("an entry");
    let drops = publisher.with_segment(|segment| segment.ring(index).map(|ring| ring.drops()));
    assert_eq!(drops, Some(4));
    assert_eq!(drain(&subscriber), [5]);
}

/// A subscriber generation that wraps past `u64::MAX` comes back to 1, the generation of
/// the subscriber that held the table slot first. The publisher then keeps that ring as it
/// is, with the old subscriber's frames queued. The new subscriber still gets none of
/// them: each was sent before it subscribed, and a subscriber drops a frame older than
/// itself that is not latched. Its own frames arrive, and no slot stays held.
#[test]
fn a_generation_that_wraps_onto_the_old_one_delivers_no_old_frame() {
    const TOPIC: &str = "/limits/generation";
    let transport = Transport::with_name("limits_generation").expect("a transport");
    let publisher = transport.publish(&declared(TOPIC)).expect("a publisher");
    let keeper = transport.subscribe(&declared(TOPIC)).expect("a subscriber that stays");
    let first = transport.subscribe(&declared(TOPIC)).expect("the first subscriber");
    let (index, generation) = first
        .with_entry(|table, index| (index, table.subscriber(index).map(|entry| entry.generation)))
        .expect("an entry");
    assert_eq!(generation, Some(1));
    send(&publisher, 1, 1).expect("a send");
    drop(first);
    keeper.with_entry(|table, _| {
        let words = table.subscriber_words(index).expect("the freed entry");
        words[subscriber_entry::GENERATION].store(u64::MAX, std::sync::atomic::Ordering::Release);
    });

    let second = transport.subscribe(&declared(TOPIC)).expect("the second subscriber");
    let wrapped =
        second.with_entry(|table, at| (at, table.subscriber(at).map(|entry| entry.generation)));
    assert_eq!(wrapped, Some((index, Some(1))), "the generation wrapped onto the old one");
    send(&publisher, 1, 2).expect("a send");
    let received: Vec<_> = std::iter::from_fn(|| second.try_receive().expect("a receive"))
        .map(|sample| whole_frame(&sample))
        .collect();
    assert_eq!(received, [(1, 2)], "only the frame sent after it subscribed");
    drop(second);
    drop(keeper);
    let (free, slots) = publisher.pool();
    assert_eq!(free, slots, "no slot stays held");
}
