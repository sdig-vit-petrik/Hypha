//! A chunked port under resource pressure, races and long idle times
//! (`docs/architecture/shm-transport.md` §6.5): a class growth with a lagging reader, a
//! process out of file descriptors, a slot retaken while its unit is made, and a publisher
//! that sends nothing for long.
//! Each drives steady time with a test clock and counts; none times (#64).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use hypha_core::port::{PayloadCapacity, PortError};
use hypha_testkit::unique_name;

use super::chunks::sequences;
use super::kill::{Peer, read_line, say};
use super::{clocked, send, spec};
use crate::Transport;
use crate::chunk::{hook_steps, refuse_above, refuse_makes};
use crate::publisher::{AFTER_MAKE, GROWTH_WAITS, SHRINK_RUNS};
use crate::test_log::{install, logged};

const SECOND: u64 = 1_000_000_000;

fn clock() -> Arc<AtomicU64> {
    Arc::new(AtomicU64::new(SECOND))
}

fn advance(clock: &AtomicU64, nanos: u64) {
    clock.fetch_add(nanos, Ordering::AcqRel);
}

/// The open files of a process that runs out of them: enough for the endpoints of one test.
const LIMIT: u32 = 48;

/// Run `script` in a child of at most [`LIMIT`] open files. A hog under the limit of this
/// process could fill the host's table instead, and then any other process that closed a
/// file gave the hog's process a descriptor back.
fn run_short_of_descriptors(script: &str) {
    let mut peer = Peer::start_test_limited("fault_tests::chunks_pressure::child", script, LIMIT);
    peer.wait_for("passed");
    assert!(peer.ended().success(), "the child of '{script}' failed");
}

/// The child process of the two descriptor tests. Run alone, its stdin is empty and it does
/// nothing.
#[test]
#[ignore = "the child of the descriptor tests: it reads its script from stdin"]
fn child() {
    let Some(script) = read_line() else { return };
    match script.trim() {
        "chunk" => chunk_short_of_descriptors(),
        "region" => region_short_of_descriptors(),
        other => assert!(other.is_empty(), "the child knows no script '{other}'"),
    }
    say("passed");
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
    run_short_of_descriptors("chunk");
}

fn chunk_short_of_descriptors() {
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
    assert_eq!(failed, Some(PortError::ResourceLimit), "no descriptor is a resource limit");
    assert!(!logged(log::Level::Error, "cannot list the nodes"), "the line built itself quietly");
}

/// §6.5: a region the subscriber cannot open for want of descriptors is tried again a second
/// of steady time later, not only at the next chunk hint: with no later growth to move the
/// hint, the subscriber reads the publisher that admitted it. A publisher that never admits it is
/// still warned of: a later look that finds no region ends the refusal, and the wait starts.
#[test]
fn a_region_that_cannot_be_opened_is_tried_again_each_second() {
    run_short_of_descriptors("region");
}

fn region_short_of_descriptors() {
    install();
    let clock = clock();
    let name = unique_name("pressure_region");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let subscriber = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    send(&publisher, 1, 1).expect("a send makes the region and admits");
    let _idle = transport.publish(&spec(&topic, 4)).expect("a publisher that never tries");
    let hog = hog_descriptors();
    let under = subscriber.try_receive().map(|sample| sample.is_some());
    drop(hog);
    assert_eq!(under, Ok(false), "the region cannot be opened");
    send(&publisher, 1, 2).expect("a send");
    assert!(subscriber.try_receive().expect("a receive").is_none(), "not before the second");
    advance(&clock, SECOND);
    assert_eq!(sequences(&subscriber), [1, 2], "the region opens on the timer");
    for _ in 0..4 {
        advance(&clock, SECOND);
        assert!(subscriber.try_receive().expect("a receive").is_none());
    }
    let warning = format!("topic '{topic}': the publisher of node '{name}' has not admitted");
    assert!(logged(log::Level::Warn, &warning), "no line holds '{warning}'");
}

/// Free the entry of `publisher` with the epoch of the table as it was, then remove its files:
/// what a subscriber that read the table just before finds.
fn leave_unlisted(publisher: &crate::Publisher, subscriber: &crate::Subscriber) {
    let shared = publisher.shared();
    subscriber.with_entry(|table, _| {
        let state = crate::layout::control::HEADER_WORDS
            .saturating_add(crate::layout::control::TEXT_WORDS)
            .saturating_add(shared.entry.saturating_mul(crate::layout::control::PUBLISHER_WORDS))
            .saturating_add(crate::layout::publisher_entry::STATE);
        table.words()[state].store(0, Ordering::Release);
    });
    crate::chunk::remove_port_files(shared.control.directory(), publisher.port_id()).expect("rm");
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
    leave_unlisted(&publisher, &subscriber);
    let read = sequences(&subscriber);
    assert!(read.iter().all(|sequence| (2..=5).contains(sequence)), "{read:?}");
    let warning = format!("topic '{topic}': a ring named a chunk");
    assert!(!logged(log::Level::Warn, &warning), "a departed port is no faulty peer");
    assert!(!subscriber.maps_port(publisher.port_id()), "its reader goes once read out");
}

/// §6.5 When each runs: a loan runs the release at most once a second of steady time (here
/// a chunk a reader pins keeps an old class to release).
#[test]
fn a_loan_releases_at_most_once_a_second() {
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
    advance(&clock, SECOND);
    let runs = || SHRINK_RUNS.load(Ordering::Relaxed);
    let before = runs();
    for sequence in 3..103 {
        send(&publisher, 1, sequence).expect("a send");
    }
    assert_eq!(runs() - before, 1, "one loan released, within the second");
    advance(&clock, SECOND);
    send(&publisher, 1, 103).expect("a send");
    assert_eq!(runs() - before, 2, "and one a second later");
    drop(held);
}

/// `Transport::housekeep` lets go of the session's list of publishers before it grows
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
        let replay = scope.spawn(|| transport.housekeep());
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

/// `SHM-K3`: a slot taken again by another subscriber while the unit of the one before was
/// made: the chunk is installed with no owner, the region goes to the release, and the new
/// subscriber gets a unit of its own queue.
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
    assert!(!made.base_chunk, "and is no base chunk: it is unowned");
    send(&publisher, 1, 1).expect("a send that admits the second");
    let mine = publisher.chunks().into_iter().find(|chunk| chunk.owners == 0b1);
    assert_eq!(mine.map(|chunk| chunk.slots), Some(8 + 2), "a chunk of its own queue");
    let second = crate::locked(&second).take().expect("the second");
    assert_eq!(sequences(&second), [1]);
}

/// No subscriber is admitted while a class growth makes its files, by a tick either: the tick
/// waits for the growth, else the chunk it made would be of the class that ends, and the
/// subscriber would own none of the new one.
#[test]
fn no_subscriber_is_admitted_while_a_class_growth_makes_its_chunks() {
    let name = unique_name("pressure_class_admit");
    let transport = Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let growable =
        spec(&topic, 4).with_payload_capacity(PayloadCapacity::Growable).with_initial_payload(64);
    let publisher = transport.publish(&growable).expect("a publisher");
    let leaver = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    send(&publisher, 1, 1).expect("a send");
    drop(leaver);
    send(&publisher, 1, 2).expect("a send that sees it leave");
    let made = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let before = GROWTH_WAITS.load(Ordering::Relaxed);
    let joined = std::thread::scope(|scope| {
        let growth = scope.spawn(|| {
            let (hook_made, hook_publisher) = (Arc::clone(&made), publisher.shared().clone());
            after_make(move || {
                hook_made.store(true, Ordering::Release);
                let mut looks = 0_u64;
                while GROWTH_WAITS.load(Ordering::Relaxed) == before {
                    looks += 1;
                    assert!(looks < 10_000_000, "the tick did not wait for the growth");
                    std::thread::yield_now();
                }
                let admitted = hook_publisher.control.admitted(hook_publisher.entry);
                assert_eq!(admitted, 0, "not admitted during the growth");
            });
            super::storm::send_sized(&publisher, 1, 3, 1000).expect("a class growth");
        });
        let mut looks = 0_u64;
        while !made.load(Ordering::Acquire) {
            looks += 1;
            assert!(looks < 10_000_000, "the growth made no file");
            std::thread::yield_now();
        }
        let joined = transport.subscribe(&spec(&topic, 4)).expect("a join");
        publisher.housekeep();
        growth.join().expect("the growth");
        joined
    });
    let admitted = publisher.admitted();
    let current = publisher.chunks().iter().map(|chunk| chunk.slot_size).max().expect("a chunk");
    let owned: u64 = publisher
        .chunks()
        .iter()
        .filter(|chunk| chunk.slot_size == current)
        .fold(0, |bits, chunk| bits | chunk.owners);
    assert_eq!(admitted, 0b1, "the tick admitted it after the growth");
    assert_eq!(admitted & !owned, 0, "each admitted subscriber owns a chunk of the class");
    drop(joined);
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
/// housekeeping tick (`housekeep`, which a node's `WaitSet` calls each second) admits a
/// subscriber refused earlier once its try is due, and releases what a subscriber that left
/// held (review 3: an idle publisher still refused after 600 s).
#[test]
fn an_idle_publisher_admits_a_refused_subscriber_and_shrinks_at_the_housekeeping_tick() {
    let clock = clock();
    let name = unique_name("pressure_idle");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 8)).expect("a publisher");
    drop(refuse_makes(0, u32::MAX));
    let late = transport.subscribe(&spec(&topic, 8)).expect("a subscriber");
    transport.housekeep();
    assert_eq!(late.waiting_publishers(), 1, "refused");
    hook_steps(None);
    advance(&clock, SECOND);
    transport.housekeep();
    assert_eq!(late.waiting_publishers(), 0, "admitted with no send");
    drop(late);
    advance(&clock, SECOND);
    let growth = publisher.hold_growth();
    transport.housekeep();
    assert_eq!(publisher.regions().len(), 1, "with no admission due, a tick waits for no growth");
    drop(growth);
    advance(&clock, SECOND);
    transport.housekeep();
    assert_eq!(publisher.chunks().len(), 1, "the departed subscriber's chunk went");
    assert!(publisher.regions().is_empty(), "and its region");
}

/// §6.5 Retries: each waiting subscriber is admitted on its own, smallest unit first: a queue
/// that finds no room keeps no smaller one waiting, and a single refusal falls on the
/// smallest.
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
    drop((large, small));
    send(&publisher, 1, 2).expect("a send that sees them leave");
    let large = transport.subscribe(&spec(&topic, 3)).expect("a larger queue in slot 0");
    let small = transport.subscribe(&spec(&topic, 2)).expect("a smaller queue in slot 1");
    drop(refuse_makes(0, 1));
    send(&publisher, 1, 3).expect("a send");
    assert_eq!(small.waiting_publishers(), 1, "the one refusal fell on the smallest");
    assert_eq!(large.waiting_publishers(), 0);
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
    drop(refuse_makes(0, 1));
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

/// A class growth whose subscriber leaves while its chunks are made installs that subscriber's
/// new chunk unowned, and the loan's release lets it go: the port keeps no chunk for a slot
/// that left.
#[test]
fn a_class_chunk_of_a_subscriber_that_left_meanwhile_is_released() {
    let clock = clock();
    let name = unique_name("pressure_class_left");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let growable =
        spec(&topic, 4).with_payload_capacity(PayloadCapacity::Growable).with_initial_payload(64);
    let publisher = transport.publish(&growable).expect("a publisher");
    let stays = transport.subscribe(&spec(&topic, 4)).expect("a subscriber that stays");
    let leaves = transport.subscribe(&spec(&topic, 6)).expect("a subscriber that leaves");
    send(&publisher, 1, 1).expect("a send admits both");
    after_make(move || drop(leaves));
    super::storm::send_sized(&publisher, 1, 2, 1000).expect("a class growth");
    let class = crate::layout::slot_size(1024);
    let grown: Vec<_> = publisher.chunks().into_iter().filter(|c| c.slot_size == class).collect();
    assert!(grown.iter().all(|chunk| chunk.slots != 6 + 2), "the leaver's new chunk went");
    assert_eq!(grown.iter().filter(|chunk| chunk.owners == 0b1).count(), 1, "the other's");
    assert_eq!(publisher.admitted(), 0b1);
    assert_eq!(sequences(&stays), [1, 2]);
}

/// §6.5 Retries: a try is due at once for a new generation. The refused make of the subscriber
/// before does not hold back the one that took its slot meanwhile.
#[test]
fn a_refused_unit_does_not_back_off_the_next_subscriber_of_the_slot() {
    let clock = clock();
    let name = unique_name("pressure_backoff");
    let transport = Arc::new(clocked(&name, &clock));
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let mut loan = Some(publisher.loan(8).expect("a loan before the first joins"));
    let mut first = Some(transport.subscribe(&spec(&topic, 4)).expect("a subscriber"));
    let second = Arc::new(std::sync::Mutex::new(None));
    let (hook_transport, hook_topic) = (Arc::clone(&transport), topic.clone());
    let hook_second = Arc::clone(&second);
    // The first make is refused, after the subscriber left, another took its slot, and a send
    // of another thread read the table.
    hook_steps(Some(Box::new(move |step| {
        let crate::chunk::Step::Make(_) = step else { return false };
        let Some(leaver) = first.take() else { return false };
        drop(leaver);
        let next = hook_transport.subscribe(&spec(&hook_topic, 4)).expect("the slot again");
        *crate::locked(&hook_second) = Some(next);
        if let Some(mut loan) = loan.take() {
            loan.as_mut_bytes().copy_from_slice(&1_u64.to_le_bytes());
            loan.send_frame(super::metadata(1, 1), 0).expect("the send that reads the table");
        }
        true
    })));
    publisher.housekeep();
    hook_steps(None);
    send(&publisher, 1, 2).expect("a send whose loan admits the second");
    let second = crate::locked(&second).take().expect("the second");
    assert_eq!(sequences(&second), [2]);
}

/// `SHM-K4`: a port whose publisher left keeps the mappings it has until its ring is read out,
/// also when it leaves inside a refresh: after the table was read and before the files are
/// looked at (its entry is freed first, then its files go).
#[test]
fn queued_frames_of_a_publisher_that_leaves_inside_a_refresh_are_received() {
    let name = unique_name("pressure_leaves");
    let transport = Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let subscriber = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    send(&publisher, 1, 1).expect("a send admits");
    drop(subscriber.try_receive().expect("receive").expect("sample 1"));
    for sequence in 2..=4 {
        send(&publisher, 1, sequence).expect("a send into the chunk it mapped");
    }
    leave_unlisted(&publisher, &subscriber);
    publisher.shared().control.bump_chunks();
    assert_eq!(sequences(&subscriber), [2, 3, 4], "the frames of the mapped chunk");
}
