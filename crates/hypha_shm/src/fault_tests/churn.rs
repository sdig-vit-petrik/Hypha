//! Publishers and subscribers that keep joining and leaving while frames flow (#593
//! item 4). The first test runs one schedule on one thread, so every count is exact: for
//! each publisher and subscriber that were alive together, the frames pushed to the
//! subscriber's queue equal those it received, plus those the queue evicted and counted
//! (SHM-R4), plus those still queued when the publisher left before the subscriber mapped
//! its port. A subscriber maps a port at its first receive after the port joined, so a
//! publisher that leaves first takes those frames with it (`docs/failure-analysis.md` FM-15, #616). The
//! second runs the endpoints on threads of their own; it checks what holds under any
//! interleaving: order, whole frames, and no slot held at the end.

use std::collections::HashMap;
use std::sync::atomic::Ordering;

use hypha_core::port::PortError;

use super::{Schedule, send, spec, whole_frame};
use crate::{Publisher, Sample, Subscriber, Transport};

const TOPIC: &str = "/churn";
/// The depth of every queue: small, so queues overflow and evict.
const DEPTH: usize = 3;

/// A live publisher: its instance and the next sequence it sends.
struct Sender {
    publisher: Publisher,
    instance: u64,
    next: u64,
}

/// A live subscriber: its instance, the samples it holds, and the last sequence it got
/// of each publisher instance.
struct Receiver {
    subscriber: Subscriber,
    instance: u64,
    held: Vec<Sample>,
    last: HashMap<u64, u64>,
}

/// Counts of one publisher and one subscriber instance.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Pair {
    pushed: u64,
    received: u64,
    dropped: u64,
    /// Queued when the publisher left, its port never mapped by the subscriber.
    unmapped: u64,
}

#[derive(Default)]
struct Ledger {
    pairs: HashMap<(u64, u64), Pair>,
}

impl Ledger {
    fn pair(&mut self, sender: u64, receiver: u64) -> &mut Pair {
        self.pairs.entry((sender, receiver)).or_default()
    }

    /// Count what `receiver` takes: each sample a whole frame, newer than the last of its
    /// publisher.
    fn take(&mut self, receiver: &mut Receiver, sample: &Sample) {
        let (sender, sequence) = whole_frame(sample);
        let last = receiver.last.insert(sender, sequence).unwrap_or(0);
        assert!(sequence > last, "publisher {sender}: {sequence} after {last}");
        let pair = self.pair(sender, receiver.instance);
        pair.received = pair.received.saturating_add(1);
    }

    /// Record the evictions of `receiver`'s queue in `sender`'s segment: they stop growing
    /// once either leaves, so this is called just before one does. A queue the sender never
    /// set up for this receiver's generation (it sent nothing since) evicted nothing. When
    /// the sender leaves, what the queue holds is lost to a receiver that never mapped it.
    fn close(&mut self, sender: &Sender, receiver: &Receiver, sender_leaves: bool) {
        let (index, generation) = receiver
            .subscriber
            .with_entry(|table, index| {
                (index, table.subscriber(index).map(|entry| entry.generation))
            })
            .expect("an entry");
        // Every port of the publisher counts: a port grows when subscribers join, and the
        // old one drains while it is retired (§6.5).
        let mut dropped =
            generation.map_or(0, |generation| sender.publisher.removed_drops(index, generation));
        let (mut unmapped, mut mapped, mut ports) = (0_u64, false, 0_usize);
        let grew = sender.publisher.grew();
        sender.publisher.for_each_port(|id, segment| {
            ports = ports.saturating_add(1);
            let Some(ring) =
                segment.ring(index).filter(|ring| Some(ring.generation()) == generation)
            else {
                return;
            };
            let shape = segment.shape();
            let at = shape.sub_ring_word(index).expect("ring offset");
            let words = segment.control_words();
            let word = |field: usize| words[at.saturating_add(field)].load(Ordering::Acquire);
            dropped = dropped.saturating_add(ring.drops());
            if receiver.subscriber.maps_port(id) {
                mapped = true;
            } else {
                unmapped = unmapped.saturating_add(word(2).wrapping_sub(word(1)));
            }
        });
        let pair = self.pair(sender.instance, receiver.instance);
        pair.dropped = dropped;
        if sender_leaves {
            // A port that drained and was removed is no longer listed, so a subscriber that
            // read only such a port maps none of the ports left: the check needs one port.
            if !mapped && ports == 1 && !grew {
                assert_eq!(pair.received, 0, "a subscriber reads only a port it mapped");
            }
            pair.unmapped = unmapped;
        }
    }
}

/// Release `receiver`'s samples and take every pending one.
fn empty(ledger: &mut Ledger, receiver: &mut Receiver) {
    receiver.held.clear();
    while let Some(sample) = receiver.subscriber.try_receive().expect("a receive") {
        ledger.take(receiver, &sample);
    }
}

#[test]
fn churn_on_one_thread_accounts_for_every_frame_and_holds_no_slot_at_the_end() {
    let transport = Transport::with_name("churn").expect("a transport");
    let mut schedule = Schedule(593);
    let mut ledger = Ledger::default();
    let mut senders: [Option<Sender>; 3] = Default::default();
    let mut receivers: [Option<Receiver>; 4] = Default::default();
    let mut instances = 0_u64;
    for _ in 0..4_000 {
        let roll = schedule.below(100);
        if roll < 4 {
            // A publisher joins or leaves.
            let slot = &mut senders[usize::try_from(schedule.below(3)).expect("a slot")];
            if let Some(sender) = slot.take() {
                for receiver in receivers.iter().flatten() {
                    ledger.close(&sender, receiver, true);
                }
            } else {
                instances = instances.wrapping_add(1);
                let publisher = transport.publish(&spec(TOPIC, DEPTH)).expect("a publisher");
                *slot = Some(Sender { publisher, instance: instances, next: 1 });
            }
        } else if roll < 10 {
            // A subscriber joins or leaves.
            let slot = &mut receivers[usize::try_from(schedule.below(4)).expect("a slot")];
            if let Some(mut receiver) = slot.take() {
                empty(&mut ledger, &mut receiver);
                for sender in senders.iter().flatten() {
                    ledger.close(sender, &receiver, false);
                }
            } else {
                instances = instances.wrapping_add(1);
                let subscriber = transport.subscribe(&spec(TOPIC, DEPTH)).expect("a subscriber");
                *slot = Some(Receiver {
                    subscriber,
                    instance: instances,
                    held: Vec::new(),
                    last: HashMap::new(),
                });
            }
        } else if roll < 60 {
            // A publisher sends.
            let Some(sender) =
                senders[usize::try_from(schedule.below(3)).expect("a slot")].as_mut()
            else {
                continue;
            };
            send(&sender.publisher, sender.instance, sender.next).expect("a send never waits");
            sender.next = sender.next.saturating_add(1);
            for receiver in receivers.iter().flatten() {
                let pair = ledger.pair(sender.instance, receiver.instance);
                pair.pushed = pair.pushed.saturating_add(1);
            }
        } else {
            // A subscriber takes a sample, and holds it or lets one go.
            let Some(receiver) =
                receivers[usize::try_from(schedule.below(4)).expect("a slot")].as_mut()
            else {
                continue;
            };
            match receiver.subscriber.try_receive() {
                Ok(Some(sample)) => {
                    ledger.take(receiver, &sample);
                    receiver.held.push(sample);
                }
                Ok(None) => {}
                // It holds MAX_BORROWED_SAMPLES of the one port with frames pending.
                Err(cause) => assert_eq!(cause, PortError::BorrowLimit, "a receive failed"),
            }
            if receiver.held.len() >= crate::MAX_BORROWED_SAMPLES || schedule.below(2) == 0 {
                receiver.held.pop();
            }
        }
    }
    for mut receiver in receivers.into_iter().flatten() {
        empty(&mut ledger, &mut receiver);
        for sender in senders.iter().flatten() {
            ledger.close(sender, &receiver, false);
        }
    }
    for sender in senders.into_iter().flatten() {
        let (free, slots) = sender.publisher.pool();
        assert_eq!(free, slots, "publisher {}: no slot held at the end", sender.instance);
    }
    assert!(ledger.pairs.len() > 20, "the schedule paired many endpoints: {}", ledger.pairs.len());
    assert!(ledger.pairs.values().any(|pair| pair.dropped > 0), "some queue overflowed");
    for (&(sender, receiver), pair) in &ledger.pairs {
        assert_eq!(
            pair.pushed,
            pair.received.saturating_add(pair.dropped).saturating_add(pair.unmapped),
            "publisher {sender} to subscriber {receiver}: {pair:?}"
        );
    }
    assert!(!stream_left(), "the stream is removed with its last endpoint");
}

#[test]
fn churn_on_threads_keeps_order_and_holds_no_slot_at_the_end() {
    const FRAMES: u64 = 3_000;
    let (publishers, received) = std::thread::scope(|scope| {
        let senders: Vec<_> = (1..=3_u64)
            .map(|id| {
                scope.spawn(move || {
                    let transport =
                        Transport::with_name(&format!("churn_pub_{id}")).expect("a transport");
                    let publisher = transport.publish(&spec(TOPIC, DEPTH)).expect("a publisher");
                    for sequence in 1..=FRAMES {
                        send(&publisher, id, sequence).expect("a send never waits");
                        std::thread::yield_now();
                    }
                    (transport, publisher)
                })
            })
            .collect();
        let receivers: Vec<_> = (1..=3_u64)
            .map(|id| {
                scope.spawn(move || {
                    let transport =
                        Transport::with_name(&format!("churn_sub_{id}")).expect("a transport");
                    let mut received = 0_u64;
                    for _ in 0..30 {
                        let subscriber =
                            transport.subscribe(&spec(TOPIC, DEPTH)).expect("a subscriber");
                        let mut last = HashMap::new();
                        let mut held = Vec::new();
                        for _ in 0..200 {
                            match subscriber.try_receive() {
                                Ok(Some(sample)) => {
                                    let (sender, sequence) = whole_frame(&sample);
                                    let before = last.insert(sender, sequence).unwrap_or(0);
                                    assert!(
                                        sequence > before,
                                        "{sender}: {sequence} after {before}"
                                    );
                                    received = received.saturating_add(1);
                                    held.push(sample);
                                    if held.len() > 2 {
                                        held.remove(0);
                                    }
                                }
                                Ok(None) => std::thread::yield_now(),
                                Err(cause) => {
                                    assert_eq!(cause, PortError::BorrowLimit, "a receive failed");
                                    std::thread::yield_now();
                                }
                            }
                        }
                    }
                    received
                })
            })
            .collect();
        let received: u64 =
            receivers.into_iter().map(|thread| thread.join().expect("a receiver")).sum();
        let publishers: Vec<_> =
            senders.into_iter().map(|thread| thread.join().expect("a sender")).collect();
        (publishers, received)
    });
    assert!(received > 0, "the subscribers received frames");
    for (_, publisher) in &publishers {
        let (free, slots) = publisher.pool();
        assert_eq!(free, slots, "no slot held once every subscriber left");
    }
    assert!(stream_left(), "the stream stays while its publishers do");
    drop(publishers);
    assert!(!stream_left(), "the stream is removed with its last endpoint");
}

/// True while the directory of this test's stream exists. A test's domain is that of its
/// nextest slot, which earlier tests of the slot may have left streams in, so only this
/// stream is looked at.
fn stream_left() -> bool {
    let service = hypha_core::port::stream::stream_service_name(TOPIC, 0);
    let directory = crate::domain::directory().expect("the domain");
    crate::control::stream_directory(directory, &service).exists()
}

/// A subscriber keeps a departed publisher's port mapped until it has read what the port
/// queued for it, then lets the mapping go; the table then names no publisher port.
#[test]
fn a_departed_publisher_s_port_is_read_out_then_unmapped() {
    let transport = Transport::with_name("churn_departed").expect("a transport");
    let subscriber = transport.subscribe(&spec(TOPIC, DEPTH)).expect("a subscriber");
    let publisher = transport.publish(&spec(TOPIC, DEPTH)).expect("a publisher");
    let port = publisher.port_id();
    assert!(subscriber.has_publisher_ports(), "the table names the publisher's port");
    send(&publisher, 1, 1).expect("a send");
    let first = subscriber.try_receive().expect("a receive").expect("frame 1");
    assert_eq!(whole_frame(&first), (1, 1));
    drop(first);
    send(&publisher, 1, 2).expect("a send");
    drop(publisher);
    assert!(!subscriber.has_publisher_ports(), "the port left the table with its publisher");
    assert!(subscriber.maps_port(port), "frame 2 is still queued on the mapped port");
    assert_eq!(super::drain(&subscriber), [2]);
    assert!(!subscriber.maps_port(port), "a read-out port of a departed publisher is unmapped");
}
