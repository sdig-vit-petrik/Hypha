//! A chunked port under resource pressure, races and long idle times
//! (`docs/architecture/shm-transport.md` §6.5): a class growth with a lagging reader, a
//! process out of file descriptors, a slot retaken while its chunk is made, a subscriber that
//! joins an idle rank under a region release, and a publisher that sends nothing for long.
//! Each drives steady time with a test clock and counts; none times (#64).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use hypha_core::port::{PayloadCapacity, PortError};
use hypha_testkit::unique_name;

use super::chunks::sequences;
use super::{clocked, send, spec};
use crate::chunk::{CREATED, inject_refusals, refuse_above};
use crate::control::Control;
use crate::layout::GrowthStatus;
use crate::publisher::{AFTER_MAKE, BEFORE_REGION_RELEASE, SHRINK_RUNS};
use crate::test_log::{install, logged};
use crate::{Subscriber, Transport};

const SECOND: u64 = 1_000_000_000;

fn clock() -> Arc<AtomicU64> {
    Arc::new(AtomicU64::new(SECOND))
}

fn advance(clock: &AtomicU64, nanos: u64) {
    clock.fetch_add(nanos, Ordering::AcqRel);
}

/// Hold every file descriptor this process may still open; they return when it drops.
fn hog_descriptors() -> Vec<std::fs::File> {
    std::iter::from_fn(|| std::fs::File::open("/dev/null").ok()).collect()
}

/// Run `hook` once on this thread after the next growth made its files.
fn after_make(hook: impl FnOnce() + 'static) {
    AFTER_MAKE.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

/// §4.2: a class growth gives each admitted subscriber a chunk of its queue at the new slot
/// size, and the publisher then pushes to that queue: a subscriber that lags evicts down to
/// it, counted, and never holds more slots than its chunk, so every loan finds a slot. A queue
/// kept at the old size made send 38 of a depth of 64 fail with `PoolExhausted` (review 3).
#[test]
fn a_class_growth_holds_each_queue_to_its_new_chunk_and_no_loan_finds_the_pool_empty() {
    let name = unique_name("pressure_requeue");
    let transport = Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let growable =
        spec(&topic, 64).with_payload_capacity(PayloadCapacity::Growable).with_initial_payload(64);
    let publisher = transport.publish(&growable).expect("a publisher");
    let lagging = transport.subscribe(&spec(&topic, 64)).expect("a subscriber that never reads");
    send(&publisher, 1, 1).expect("a send admits it");
    for sequence in 2..200 {
        super::storm::send_sized(&publisher, 1, sequence, 2 << 20).expect("a loan finds a slot");
    }
    let queue = crate::qos::effective_queue(64, crate::layout::slot_size(2 << 20));
    let held = publisher.with_ring(0, |ring| ring.entries().len()).expect("its ring");
    assert_eq!(held, queue, "the ring holds the queue of the new class, not 64");
    drop(lagging);
}

/// §6.5 `SHM-K5`: a chunk the subscriber cannot open for want of file descriptors (`EMFILE`)
/// is not popped: the receive fails with that error and tries again a second of steady time
/// later. No frame is skipped as a faulty peer's and no slot stays held: once descriptors
/// return the queue is read and every slot is free (review 3: 157 of 200 loans failed).
#[test]
fn a_chunk_that_cannot_be_opened_for_want_of_descriptors_is_not_popped_and_holds_no_slot() {
    install();
    let clock = clock();
    let name = unique_name("pressure_emfile");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let subscriber = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    send(&publisher, 1, 1).expect("a send admits");
    drop(subscriber.try_receive().expect("receive").expect("sample 1"));
    // The base slots fill, so later frames sit in the subscriber's own chunk, not yet mapped.
    for sequence in 2..=5 {
        send(&publisher, 1, sequence).expect("a send");
    }
    let hog = hog_descriptors();
    // The frames of the base chunk, mapped already, are read; the first entry of the chunk
    // that cannot be opened fails the receive.
    let mut under = Vec::new();
    let failed = loop {
        match subscriber.try_receive() {
            Ok(Some(sample)) => under.push(sample.header().metadata.sequence),
            Ok(None) => break None,
            Err(cause) => break Some(cause),
        }
    };
    let again = subscriber.try_receive().map(|sample| sample.is_some());
    drop(hog);
    assert!(failed.is_some(), "a receive fails: {under:?}");
    assert_eq!(again.err(), failed, "and the next one fails the same, with no new try");
    advance(&clock, SECOND);
    under.extend(sequences(&subscriber));
    assert_eq!(under, [2, 3, 4, 5], "nothing lost: the entries waited for the open");
    let (free, slots) = publisher.pool();
    assert_eq!(free, slots, "every slot is free again");
    assert!(!logged(log::Level::Warn, &format!("topic '{topic}': a ring named a chunk")));
    let lines = crate::test_log::logged_count(log::Level::Error, &format!("topic '{topic}'"));
    assert_eq!(lines, 1, "one line for the failure, not one per receive");
}

/// §6.5: a region the subscriber cannot open for want of descriptors is tried again a second
/// of steady time later, not only at the next chunk hint: with no later growth to move the
/// hint, the subscriber reads the publisher that admitted it.
#[test]
fn a_region_that_cannot_be_opened_is_tried_again_each_second() {
    let clock = clock();
    let name = unique_name("pressure_region");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let subscriber = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    send(&publisher, 1, 1).expect("a send makes the region and admits");
    let hog = hog_descriptors();
    let under = subscriber.try_receive().map(|sample| sample.is_some());
    drop(hog);
    assert_eq!(under, Ok(false), "the region cannot be opened");
    send(&publisher, 1, 2).expect("a send");
    assert!(subscriber.try_receive().expect("a receive").is_none(), "not before the second");
    advance(&clock, SECOND);
    assert_eq!(sequences(&subscriber), [1, 2], "the region opens on the timer");
}

/// `SHM-K4`: a growth that takes a free unowned chunk off a full table to make room bumps
/// every subscriber's chunk hint, so a subscriber that mapped it drops the mapping.
#[test]
fn a_chunk_released_to_make_room_moves_the_chunk_hint() {
    let clock = clock();
    let name = unique_name("pressure_room");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 1)).expect("a publisher");
    let steady = transport.subscribe(&spec(&topic, 1)).expect("a subscriber that stays");
    for depth in 2..=127 {
        let reader = transport.subscribe(&spec(&topic, depth)).expect("a subscriber");
        drop(publisher.loan(1).expect("a loan that admits it"));
        drop(reader);
    }
    assert_eq!(publisher.chunks().len(), 128, "a full table");
    let hint = || steady.with_entry(Control::chunks_hint).expect("an entry");
    let before = hint();
    let reader = transport.subscribe(&spec(&topic, 200)).expect("one more");
    drop(publisher.loan(1).expect("a loan that makes room"));
    assert!(hint() > before, "the release moved the hint");
    drop(reader);
}

/// A port that left the table between a subscriber's listing and its receive (its entry freed
/// with the epoch as it was, as a dead node's reclaim may leave it) is a departed publisher:
/// its queued frames in chunks the subscriber had not mapped are gone with it, with no
/// warning of a faulty peer.
#[test]
fn a_chunk_of_a_port_that_left_the_table_is_no_peer_s_fault() {
    install();
    let name = unique_name("pressure_left");
    let transport = Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let subscriber = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    send(&publisher, 1, 1).expect("a send admits");
    drop(subscriber.try_receive().expect("receive").expect("sample 1"));
    for sequence in 2..=5 {
        send(&publisher, 1, sequence).expect("a send");
    }
    let shared = publisher.shared();
    let entry = shared.entry;
    subscriber.with_entry(|table, _| {
        let at = crate::layout::control::HEADER_WORDS
            + crate::layout::control::TEXT_WORDS
            + entry * crate::layout::control::PUBLISHER_WORDS;
        table.words()[at + crate::layout::publisher_entry::STATE].store(0, Ordering::Release);
    });
    crate::chunk::remove_port_files(shared.control.directory(), publisher.port_id()).expect("rm");
    let read = sequences(&subscriber);
    assert!(read.iter().all(|sequence| (2..=5).contains(sequence)), "{read:?}");
    let warning = format!("topic '{topic}': a ring named a chunk");
    assert!(!logged(log::Level::Warn, &warning), "a departed port is no faulty peer");
}

/// A chunk that a reader pins (it never lets its samples go) keeps the port looking for
/// something to release; a loan looks at most once a second of steady time, not at each loan.
#[test]
fn a_pinned_chunk_is_looked_at_once_a_second_not_at_each_loan() {
    let clock = clock();
    let name = unique_name("pressure_pinned");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let growable =
        spec(&topic, 4).with_payload_capacity(PayloadCapacity::Growable).with_initial_payload(64);
    let publisher = transport.publish(&growable).expect("a publisher");
    let holder = transport.subscribe(&spec(&topic, 4)).expect("a holder");
    send(&publisher, 1, 1).expect("a send");
    let held = holder.try_receive().expect("a receive").expect("a sample");
    super::storm::send_sized(&publisher, 1, 2, 1000).expect("a class growth");
    let before = SHRINK_RUNS.load(Ordering::Relaxed);
    for sequence in 3..103 {
        send(&publisher, 1, sequence).expect("a send");
    }
    // The class growth's own loan looked; the next look is due a second later.
    assert_eq!(SHRINK_RUNS.load(Ordering::Relaxed) - before, 0, "no look within the second");
    advance(&clock, SECOND);
    send(&publisher, 1, 103).expect("a send");
    assert_eq!(SHRINK_RUNS.load(Ordering::Relaxed) - before, 1, "one look a second later");
    drop(held);
}

/// §4.2: after a class growth each subscriber owns a chunk of its own, so readers that leave
/// and come back within 10 s adopt theirs and make no file, and the port does not grow (review
/// 3 measured a port that doubled at each such cycle).
#[test]
fn readers_that_leave_and_come_back_after_a_class_growth_reuse_their_chunks() {
    let clock = clock();
    let name = unique_name("pressure_rejoin");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let growable =
        spec(&topic, 8).with_payload_capacity(PayloadCapacity::Growable).with_initial_payload(64);
    let publisher = transport.publish(&growable).expect("a publisher");
    let mut readers: Vec<Subscriber> =
        (0..4).map(|_| transport.subscribe(&spec(&topic, 8)).expect("a subscriber")).collect();
    send(&publisher, 1, 1).expect("a send");
    super::storm::send_sized(&publisher, 1, 2, 1000).expect("a class growth");
    advance(&clock, 20 * SECOND);
    publisher.housekeep();
    let size = |publisher: &crate::Publisher| -> usize {
        publisher.chunks().iter().map(|chunk| chunk.slots * chunk.slot_size).sum()
    };
    let grown = size(&publisher);
    let made = CREATED.load(Ordering::Relaxed);
    for cycle in 0..3 {
        readers.clear();
        send(&publisher, 1, 3 + cycle).expect("a send that sees them leave");
        advance(&clock, SECOND);
        readers = (0..4).map(|_| transport.subscribe(&spec(&topic, 8)).expect("again")).collect();
        send(&publisher, 1, 10 + cycle).expect("a send that admits them");
        assert!(publisher.waiting_slots().is_empty());
    }
    assert_eq!(CREATED.load(Ordering::Relaxed), made, "the comebacks made no file");
    assert!(size(&publisher) <= grown, "the port did not grow");
}

/// `Transport::replay_latched` lets go of the session's list of publishers before it grows
/// one: a growth that waits (here for another thread's) never keeps a new publisher of the
/// session from being made.
#[test]
fn a_growth_at_the_graph_event_does_not_hold_the_session_s_publishers() {
    let name = unique_name("pressure_graph");
    let transport = Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let _waiting = transport.subscribe(&spec(&topic, 4)).expect("a subscriber to admit");
    let held = publisher.hold_growth();
    let before = crate::publisher::GROWTH_WAITS.load(Ordering::Relaxed);
    std::thread::scope(|scope| {
        let replay = scope.spawn(|| transport.replay_latched());
        let mut looks = 0_u64;
        while crate::publisher::GROWTH_WAITS.load(Ordering::Relaxed) == before {
            looks += 1;
            assert!(looks < 10_000_000, "the graph event did not wait for the growth");
            std::thread::yield_now();
        }
        let other = scope.spawn(|| transport.publish(&spec(&format!("{topic}/other"), 4)).is_ok());
        let mut looks = 0_u64;
        while !other.is_finished() && looks < 10_000_000 {
            looks += 1;
            std::thread::yield_now();
        }
        let finished = other.is_finished();
        drop(held);
        replay.join().expect("the replay");
        assert!(other.join().expect("the publish"), "a publisher of the session");
        assert!(finished, "the new publisher was made while the growth waited");
    });
}

/// `SHM-K6`: a region is released only after the publisher reads again, under the registry
/// lock, that no subscriber took a slot of its rank. A subscriber that joins between the
/// publisher's look and the release keeps the region.
#[test]
fn a_subscriber_that_joins_an_idle_rank_under_the_release_keeps_its_region() {
    let clock = clock();
    let name = unique_name("pressure_k6");
    let transport = Arc::new(clocked(&name, &clock));
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let first = transport.subscribe(&spec(&topic, 4)).expect("a subscriber in rank 0");
    send(&publisher, 1, 1).expect("a send");
    drop(first);
    publisher.housekeep();
    advance(&clock, 10 * SECOND);
    let joiner = Arc::new(std::sync::Mutex::new(None));
    let (hook_transport, hook_joiner, hook_topic) =
        (Arc::clone(&transport), Arc::clone(&joiner), topic.clone());
    BEFORE_REGION_RELEASE.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(move || {
            let subscriber = hook_transport.subscribe(&spec(&hook_topic, 4)).expect("a join");
            *crate::locked(&hook_joiner) = Some(subscriber);
        }));
    });
    publisher.housekeep();
    assert_eq!(publisher.ranks(), [0], "the region of the joiner's rank stays");
    send(&publisher, 1, 2).expect("a send that admits the joiner");
    let late = crate::locked(&joiner).take().expect("the joiner");
    assert_eq!(sequences(&late), [2], "the joiner reads its region");
}

/// A slot taken again by another subscriber while the chunk of the one before was made: the
/// chunk is installed with no owner, and the new subscriber gets a chunk of its own queue.
#[test]
fn a_chunk_made_for_a_slot_retaken_meanwhile_is_installed_unowned() {
    let name = unique_name("pressure_retaken");
    let transport = Arc::new(Transport::with_name(&name).expect("a transport"));
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let first = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    let (hook_transport, hook_topic) = (Arc::clone(&transport), topic.clone());
    let second = Arc::new(std::sync::Mutex::new(None));
    let hook_second = Arc::clone(&second);
    after_make(move || {
        drop(first);
        let again = hook_transport.subscribe(&spec(&hook_topic, 8)).expect("the slot again");
        *crate::locked(&hook_second) = Some(again);
    });
    publisher.housekeep();
    let chunks = publisher.chunks();
    let made = chunks.iter().find(|chunk| chunk.slots == 4 + 2).expect("the first's chunk");
    assert_eq!(made.owners, 0, "the chunk of the subscriber that left owns nobody");
    send(&publisher, 1, 1).expect("a send that admits the second");
    let mine = publisher.chunks().into_iter().find(|chunk| chunk.owners == 0b1);
    assert_eq!(mine.map(|chunk| chunk.slots), Some(8 + 2), "a chunk of its own queue");
    let second = crate::locked(&second).take().expect("the second");
    assert_eq!(sequences(&second), [1]);
}

/// No subscriber is admitted while a class growth makes its files, by a send of another
/// thread either: its chunk would be of the class that ends, and it would own none of the
/// new one.
#[test]
fn no_subscriber_is_admitted_while_a_class_growth_makes_its_chunks() {
    let name = unique_name("pressure_class_admit");
    let transport = Arc::new(Transport::with_name(&name).expect("a transport"));
    let topic = format!("/{name}");
    let growable =
        spec(&topic, 4).with_payload_capacity(PayloadCapacity::Growable).with_initial_payload(64);
    let publisher = Arc::new(transport.publish(&growable).expect("a publisher"));
    let leaver = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    send(&publisher, 1, 1).expect("a send");
    drop(leaver);
    send(&publisher, 1, 2).expect("a send that sees it leave: its chunk is free to adopt");
    let (hook_transport, hook_publisher, hook_topic) =
        (Arc::clone(&transport), Arc::clone(&publisher), topic.clone());
    let joined = Arc::new(std::sync::Mutex::new(None));
    let hook_joined = Arc::clone(&joined);
    after_make(move || {
        let again = hook_transport.subscribe(&spec(&hook_topic, 4)).expect("a join");
        hook_publisher.admit_now();
        *crate::locked(&hook_joined) = Some(again);
    });
    super::storm::send_sized(&publisher, 1, 3, 1000).expect("a class growth");
    let admitted = publisher.admitted();
    let current = publisher.chunks().iter().map(|chunk| chunk.slot_size).max().expect("a chunk");
    let owned: u64 = publisher
        .chunks()
        .iter()
        .filter(|chunk| chunk.slot_size == current)
        .fold(0, |bits, chunk| bits | chunk.owners);
    assert_eq!(admitted & !owned, 0, "each admitted subscriber owns a chunk of the class");
    drop(crate::locked(&joined).take());
}

/// A waiting subscriber whose publisher's node is dead is no waiting publisher: the dead one
/// never admits it, and it is reclaimed at the next change of the table.
#[test]
fn a_dead_publisher_is_not_counted_as_waiting() {
    let name = unique_name("pressure_dead");
    let transport = Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let subscriber = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    subscriber.with_entry(|table, _| {
        let registry = crate::registry::Registry::lock(
            crate::domain::directory().expect("the domain"),
            crate::registry::Access::Write,
        )
        .expect("the lock");
        // Node 1 of the domain has no node file: it is not alive.
        table.place_publisher(&registry, u64::MAX - 1, 999_999).expect("a dead port");
    });
    assert!(subscriber.try_receive().expect("a receive").is_none());
    assert_eq!(subscriber.waiting_publishers(), 0, "a dead publisher admits nobody");
}

/// §5: the publisher's tries go by steady time even when it sends nothing: the session's
/// housekeeping tick (`replay_latched`, which a node's `WaitSet` calls each second) admits a
/// subscriber refused earlier once its try is due, and releases what a subscriber that left
/// held 10 s later (review 3: an idle publisher still refused after 600 s).
#[test]
fn an_idle_publisher_admits_a_refused_subscriber_and_shrinks_at_the_housekeeping_tick() {
    let clock = clock();
    let name = unique_name("pressure_idle");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 8)).expect("a publisher");
    inject_refusals(u32::MAX, GrowthStatus::NoSpace);
    let late = transport.subscribe(&spec(&topic, 8)).expect("a subscriber");
    transport.replay_latched();
    assert_eq!(late.waiting_publishers(), 1, "refused");
    inject_refusals(0, GrowthStatus::NoSpace);
    advance(&clock, SECOND);
    transport.replay_latched();
    assert_eq!(late.waiting_publishers(), 0, "admitted with no send");
    drop(late);
    transport.replay_latched();
    advance(&clock, 10 * SECOND);
    transport.replay_latched();
    advance(&clock, SECOND);
    transport.replay_latched();
    assert_eq!(publisher.chunks().len(), 1, "the departed subscriber's chunk went");
    assert!(publisher.ranks().is_empty(), "and its region");
}

/// §5: each waiting subscriber is admitted on its own, smallest first: a queue that finds no
/// room keeps no smaller one waiting.
#[test]
fn a_queue_that_finds_no_room_keeps_no_smaller_one_waiting() {
    let name = unique_name("pressure_smallest");
    let transport = Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let bounded = spec(&topic, 1).with_payload_capacity(PayloadCapacity::Bounded(1 << 20));
    let publisher = transport.publish(&bounded).expect("a publisher");
    let large = transport.subscribe(&spec(&topic, 256)).expect("a large queue");
    let small = transport.subscribe(&spec(&topic, 1)).expect("a small queue");
    refuse_above(10 << 20);
    let sent = send(&publisher, 1, 1);
    refuse_above(usize::MAX);
    assert_eq!(sent, Ok(()));
    assert_eq!(small.waiting_publishers(), 0, "the small queue is admitted");
    assert_eq!(large.waiting_publishers(), 1, "the large one waits");
    assert_eq!(sequences(&small), [1]);
}

/// A refused admission does not hold back a class growth: the two keep their own tries, so
/// a larger loan grows the class although a subscriber's next try is not due.
#[test]
fn a_refused_admission_does_not_fail_a_class_growth() {
    let clock = clock();
    let name = unique_name("pressure_split");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let growable =
        spec(&topic, 4).with_payload_capacity(PayloadCapacity::Growable).with_initial_payload(64);
    let publisher = transport.publish(&growable).expect("a publisher");
    inject_refusals(2, GrowthStatus::NoSpace);
    let waiting = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    send(&publisher, 1, 1).expect("a send; the admission is refused");
    assert_eq!(waiting.waiting_publishers(), 1);
    assert_eq!(
        super::storm::send_sized(&publisher, 1, 2, 1000)
            .map_err(|cause| cause == PortError::ResourceLimit),
        Ok(()),
        "the class grows"
    );
}

/// §5: each region and chunk of an admission is made on its own: one the system refuses keeps
/// no other subscriber waiting, whatever the order they were planned in.
#[test]
fn a_refused_chunk_keeps_no_other_subscriber_waiting() {
    let name = unique_name("pressure_each");
    let transport = Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 1)).expect("a publisher");
    // Two subscribers make the regions of ranks 0 and 1, then leave; their chunks stay 10 s.
    let earlier: Vec<Subscriber> =
        (0..2).map(|_| transport.subscribe(&spec(&topic, 8)).expect("a subscriber")).collect();
    send(&publisher, 1, 1).expect("a send");
    drop(earlier);
    send(&publisher, 1, 2).expect("a send that sees them leave");
    // Queues of other sizes adopt none: two chunks to make, the first refused.
    let first = transport.subscribe(&spec(&topic, 2)).expect("a subscriber");
    let second = transport.subscribe(&spec(&topic, 3)).expect("a subscriber");
    inject_refusals(1, GrowthStatus::NoSpace);
    send(&publisher, 1, 3).expect("a send");
    inject_refusals(0, GrowthStatus::NoSpace);
    assert_eq!(first.waiting_publishers(), 1, "the refused one waits");
    assert_eq!(second.waiting_publishers(), 0, "the other is admitted");
    assert_eq!(sequences(&second), [3]);
}
