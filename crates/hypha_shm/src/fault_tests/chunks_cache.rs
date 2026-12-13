//! The cache and the housekeeping of a port (`docs/architecture/shm-transport.md` §6.5
//! Release, `SHM-K7`): what the cache keeps, the housekeeping a loan runs for a publisher with
//! no `WaitSet`, the probes of dead endpoints on both sides, and the reservation lock that
//! empties no cache. Each drives steady time with a test clock and counts (#64).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use hypha_testkit::unique_name;

use super::chunks_units::dead_reader;
use super::{clocked, send, spec};
use crate::chunk::inject_refusals;
use crate::layout::GrowthStatus;
use crate::{Publisher, Subscriber};

const SECOND: u64 = 1_000_000_000;

fn clock() -> Arc<AtomicU64> {
    Arc::new(AtomicU64::new(SECOND))
}

fn advance(clock: &AtomicU64, nanos: u64) {
    clock.fetch_add(nanos, Ordering::AcqRel);
}

/// §6.5 Release, the cache: a port keeps at most one unowned unit chunk beyond those a waiting
/// subscriber can adopt; the others go at the next tick, not 10 s later (review 5 measured
/// 18 times the live bytes under churn).
#[test]
fn the_cache_keeps_one_unit_beyond_those_a_waiting_slot_can_adopt() {
    let clock = clock();
    let name = unique_name("units_cache");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let readers: Vec<Subscriber> = (2..=5)
        .map(|depth| transport.subscribe(&spec(&topic, depth)).expect("a subscriber"))
        .collect();
    send(&publisher, 1, 1).expect("a send admits them");
    drop(readers);
    let unowned = |publisher: &Publisher| {
        let chunks = publisher.chunks();
        let mut slots: Vec<usize> =
            chunks.iter().filter(|c| c.owners == 0 && !c.base_chunk).map(|c| c.slots).collect();
        slots.sort_unstable();
        slots
    };
    // A subscriber of depth 3 waits, its tries refused: the chunk of 5 slots is kept for it.
    inject_refusals(u32::MAX, GrowthStatus::Backend);
    let waiting = transport.subscribe(&spec(&topic, 3)).expect("a waiting subscriber");
    publisher.housekeep();
    assert_eq!(unowned(&publisher), [5, 7], "its chunk and the one unowned last");
    inject_refusals(0, GrowthStatus::Backend);
    drop(waiting);
    publisher.housekeep();
    assert_eq!(unowned(&publisher).len(), 1, "one unit beyond the waiting ones");
}

/// `SHM-K7` and Release on the loan path: a publisher whose node runs no `WaitSet` (a publish
/// and sleep loop) probes a dead reader and releases its unit at its loans, at most once a
/// second of steady time, and never waits for the registry: while another holder has it, the
/// probe is skipped and due again at the next loan.
#[test]
fn a_publisher_with_no_waitset_reclaims_a_dead_reader_at_its_loans_without_waiting() {
    let clock = clock();
    let name = unique_name("units_loans");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    dead_reader(&publisher, 1 << 40);
    send(&publisher, 1, 1).expect("a send admits it");
    assert_eq!(publisher.admitted(), 0b1, "the dead reader was admitted");
    let directory = publisher.shared().session.directory().to_path_buf();
    let held = crate::registry::Registry::lock(&directory, crate::registry::Access::Write)
        .expect("another holder");
    advance(&clock, 5 * SECOND);
    let waits = crate::registry::count::waits();
    send(&publisher, 1, 2).expect("a send while the registry is held");
    assert_eq!(crate::registry::count::waits(), waits, "the loan did not wait for it");
    assert_eq!(publisher.admitted(), 0b1, "the probe was skipped");
    drop(held);
    advance(&clock, SECOND);
    send(&publisher, 1, 3).expect("a send");
    assert_eq!(publisher.admitted(), 0, "the next loan's probe reclaimed it");
    assert!(publisher.regions().is_empty(), "and released its region");
    for sequence in 4..=13 {
        advance(&clock, SECOND);
        send(&publisher, 1, sequence).expect("a send");
    }
    assert_eq!(publisher.chunks().len(), 1, "a loan released its chunk 10 s later");
}

/// `SHM-K7`: a port's first probe is due 5 s of steady time after its first admission, not at
/// once: a subscriber just admitted lives, and a loan that probed at once would allocate.
#[test]
fn the_first_probe_is_due_5_s_after_the_first_admission() {
    let clock = clock();
    let name = unique_name("units_first_probe");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    dead_reader(&publisher, 1 << 43);
    send(&publisher, 1, 1).expect("a send admits it");
    advance(&clock, 5 * SECOND - 1);
    send(&publisher, 1, 2).expect("a send");
    assert_eq!(publisher.admitted(), 0b1, "not probed before 5 s");
    advance(&clock, 1);
    send(&publisher, 1, 3).expect("a send");
    assert_eq!(publisher.admitted(), 0, "probed at 5 s");
}

/// Release on the loan path: a region whose subscriber left, with no unowned chunk (the next
/// subscribers adopted them) and no probe due, is released by a loan once its second came.
#[test]
fn a_departed_region_alone_makes_a_loan_release() {
    let clock = clock();
    let name = unique_name("units_departed_loan");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let first = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    let second = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    send(&publisher, 1, 1).expect("a send admits both");
    drop(first);
    send(&publisher, 1, 2).expect("a send that housekeeps: the next is due a second later");
    drop(second);
    let joined: Vec<Subscriber> =
        (0..2).map(|_| transport.subscribe(&spec(&topic, 4)).expect("a subscriber")).collect();
    send(&publisher, 1, 3).expect("a send within the second: they adopt both chunks");
    assert_eq!(unowned(&publisher), Vec::<usize>::new());
    assert_eq!(publisher.regions().len(), 3, "their regions and the departed one");
    advance(&clock, SECOND);
    send(&publisher, 1, 4).expect("a send a second later");
    assert_eq!(publisher.regions().len(), 2, "the departed region went");
    drop(joined);
}

/// The unowned chunks of slots by size, smallest first.
fn unowned(publisher: &Publisher) -> Vec<usize> {
    let mut slots: Vec<usize> = publisher
        .chunks()
        .iter()
        .filter(|chunk| chunk.owners == 0 && !chunk.base_chunk)
        .map(|chunk| chunk.slots)
        .collect();
    slots.sort_unstable();
    slots
}

/// The cache keeps the chunk unowned last, and one whose time the steady source could not
/// give counts as the last.
#[test]
fn the_cache_counts_an_unread_unowned_time_as_the_last() {
    let clock = clock();
    let name = unique_name("units_cache_time");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let first = transport.subscribe(&spec(&topic, 2)).expect("a subscriber");
    let second = transport.subscribe(&spec(&topic, 3)).expect("a subscriber");
    send(&publisher, 1, 1).expect("a send admits both");
    advance(&clock, SECOND);
    drop(first);
    publisher.housekeep();
    let at = clock.swap(u64::MAX, Ordering::AcqRel);
    drop(second);
    publisher.housekeep();
    clock.store(at, Ordering::Release);
    assert_eq!(unowned(&publisher), [3 + 2], "the chunk unowned with no time read is kept");
}

/// The cache keeps a chunk for a waiting subscriber only of exactly its unit's size; a smaller
/// one is no adoption, and beyond the one unowned last it goes.
#[test]
fn the_cache_keeps_a_chunk_for_a_waiting_slot_of_its_exact_size_alone() {
    let name = unique_name("units_cache_size");
    let transport = crate::Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let readers: Vec<Subscriber> =
        [3, 5].map(|depth| transport.subscribe(&spec(&topic, depth)).expect("a subscriber")).into();
    send(&publisher, 1, 1).expect("a send admits them");
    drop(readers);
    inject_refusals(u32::MAX, GrowthStatus::Backend);
    let _waiting = transport.subscribe(&spec(&topic, 7)).expect("a waiting queue of 9 slots");
    publisher.housekeep();
    inject_refusals(0, GrowthStatus::Backend);
    assert_eq!(
        unowned(&publisher),
        [5 + 2],
        "the chunk unowned last alone: a smaller one is no adoption"
    );
}

/// A join that plans to adopt a cached chunk and whose region is refused for room releases
/// the other cached chunks under pressure, never the one it adopts: it is admitted with it.
#[test]
fn a_pressure_release_keeps_the_chunk_the_join_adopts() {
    let name = unique_name("units_keep");
    let transport = crate::Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let leaver = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    send(&publisher, 1, 1).expect("a send admits it");
    let cached = publisher.chunks()[1].serial;
    drop(leaver);
    let _back = transport.subscribe(&spec(&topic, 4)).expect("a subscriber of its size");
    inject_refusals(1, GrowthStatus::NoSpace);
    send(&publisher, 1, 2).expect("a send: its region is refused once, then made");
    let owned: Vec<u64> = publisher
        .chunks()
        .iter()
        .filter(|chunk| chunk.owners != 0)
        .map(|chunk| chunk.serial)
        .collect();
    assert_eq!(owned, [cached], "it adopted the cached chunk");
}

/// A join refused because another reservation of the domain held the lock past its bound is
/// tried again on the usual retries, and does not empty the cache: no release lifts it.
#[test]
fn a_busy_reservation_lock_releases_no_cached_chunk() {
    let clock = clock();
    let name = unique_name("units_busy");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let leaver = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    send(&publisher, 1, 1).expect("a send admits it");
    drop(leaver);
    publisher.housekeep();
    let cached = publisher.chunks().len();
    let directory = publisher.shared().session.directory().to_path_buf();
    let lock = crate::registry::open_private(&directory.join("reserve.lock"), true).expect("open");
    lock.lock().expect("another reservation holds it");
    let joiner = transport.subscribe(&spec(&topic, 8)).expect("a subscriber of another size");
    send(&publisher, 1, 2).expect("a send");
    assert_eq!(joiner.waiting_publishers(), 1, "refused while the lock is held");
    assert_eq!(publisher.chunks().len(), cached, "the cached chunk stays");
    lock.unlock().expect("unlock");
    advance(&clock, SECOND);
    send(&publisher, 1, 3).expect("a send");
    assert_eq!(joiner.waiting_publishers(), 0, "admitted at the next try");
}

/// A session that runs no housekeeping tick keeps no list of the endpoints that went: the
/// lists of its publishers and stream readers are as long as the live ones and one more.
#[test]
fn a_session_with_no_tick_lists_its_live_endpoints_alone() {
    let name = unique_name("units_lists");
    let transport = crate::Transport::with_name(&name).expect("a transport");
    for round in 0..50 {
        let topic = format!("/{name}_{round}");
        drop(transport.publish(&spec(&topic, 4)).expect("a publisher"));
        drop(transport.subscribe(&spec(&topic, 4)).expect("a subscriber"));
    }
    assert!(transport.watched().0 <= 1 && transport.watched().1 <= 1, "{:?}", transport.watched());
}

/// `SHM-K7` on the subscriber side: its probe of the publishers' nodes runs every 5 s of
/// steady time, and one that finds the registry busy runs again a second later, not at
/// every receive.
#[test]
fn a_subscriber_probes_every_5_s_and_a_second_after_a_busy_registry() {
    let clock = clock();
    let name = unique_name("units_sub_probe");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let subscriber = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    let node = 1_u64 << 42;
    let directory = crate::domain::directory().expect("the domain").to_path_buf();
    super::write_private(&directory.join(format!("nodes/{node}.node")), b"dead\n4242\nexe\n");
    subscriber.with_entry(|table, _| {
        let registry = crate::registry::Registry::lock(&directory, crate::registry::Access::Write)
            .expect("the registry");
        table.place_publisher(&registry, node, node).expect("a dead publisher's entry");
    });
    let listed = || subscriber.with_entry(|table, _| table.publishers().count()).expect("a stream");
    // The first receive probes before it lists the dead publisher: the next probe is due at
    // 6 s.
    assert!(subscriber.try_receive().expect("a receive").is_none(), "a first probe at 1 s");
    let receive = |nanos: u64| {
        advance(&clock, nanos);
        assert!(subscriber.try_receive().expect("a receive").is_none());
    };
    receive(4 * SECOND);
    assert_eq!(listed(), 1, "no probe within 5 s of the last");
    let held = crate::registry::Registry::lock(&directory, crate::registry::Access::Write)
        .expect("another holder");
    receive(SECOND);
    drop(held);
    receive(0);
    assert_eq!(listed(), 1, "the busy probe waits a second");
    receive(SECOND);
    assert_eq!(listed(), 0, "and then reclaims the dead publisher");
}

/// The reservation lock of `publisher`'s domain, held as another node holds it.
fn hold_reserve_lock(publisher: &Publisher) -> std::fs::File {
    let directory = publisher.shared().session.directory().to_path_buf();
    let lock = crate::registry::open_private(&directory.join("reserve.lock"), true).expect("open");
    lock.lock().expect("another node holds it");
    lock
}

/// This thread's tries of the reservation lock.
fn lock_tries() -> u64 {
    crate::chunk::LOCK_TRIES.with(std::cell::Cell::get)
}

/// A loan never waits for the reservation lock: with it held and three subscribers due, the
/// loan tries it once and admits nobody; loans within the next 10 ms of steady time do not
/// try it again; the slots stay due with no refused try, so once the lock is free the next
/// loan admits all three, with no back-off. `STATUS` says busy, never "no room".
#[test]
fn a_loan_tries_a_held_reservation_lock_once_and_the_slots_stay_due() {
    let clock = clock();
    let name = unique_name("cache_busy_loan");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let held = hold_reserve_lock(&publisher);
    let joiners: Vec<Subscriber> = (2..5)
        .map(|depth| transport.subscribe(&spec(&topic, depth)).expect("a subscriber"))
        .collect();
    let before = lock_tries();
    send(&publisher, 1, 1).expect("a send that does not wait");
    assert_eq!(lock_tries() - before, 1, "one try, no wait");
    assert_eq!(publisher.waiting_slots(), [0, 1, 2]);
    let shared = publisher.shared();
    assert_eq!(shared.control.status(shared.entry), Some(GrowthStatus::Busy));
    send(&publisher, 1, 2).expect("a send within 10 ms");
    assert_eq!(lock_tries() - before, 1, "no second try within 10 ms");
    drop(held);
    advance(&clock, 10_000_000);
    send(&publisher, 1, 3).expect("a send");
    assert!(publisher.waiting_slots().is_empty(), "all admitted, with no back-off");
    assert_eq!(shared.control.status(shared.entry), None);
    for joiner in &joiners {
        assert_eq!(super::drain(joiner), [3]);
    }
}

/// A class growth on a loan never waits for the reservation lock: held, that loan fails
/// with a retryable resource limit and nothing backs off; the next loan once it is free
/// grows the class at once.
#[test]
fn a_class_growth_with_the_lock_held_fails_that_loan_alone() {
    let name = unique_name("cache_busy_class");
    let transport = crate::Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let growable = spec(&topic, 4)
        .with_payload_capacity(hypha_core::port::PayloadCapacity::Growable)
        .with_initial_payload(64);
    let publisher = transport.publish(&growable).expect("a publisher");
    let held = hold_reserve_lock(&publisher);
    let before = lock_tries();
    assert_eq!(publisher.loan(1000).err(), Some(hypha_core::port::PortError::ResourceLimit));
    assert_eq!(lock_tries() - before, 1, "one try, no wait");
    drop(held);
    drop(publisher.loan(1000).expect("the next loan grows the class at once"));
}

/// The graph event and the tick may wait for the reservation lock, with one budget of tries
/// for all the admissions of the tick, not one per slot; a subscriber left waiting is told
/// that another node reserves, not that there is no room.
#[test]
fn a_tick_shares_one_budget_of_tries_and_the_waiting_warning_names_it() {
    crate::test_log::install();
    let clock = clock();
    let name = unique_name("cache_busy_tick");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let held = hold_reserve_lock(&publisher);
    let joiners: Vec<Subscriber> = (2..5)
        .map(|depth| transport.subscribe(&spec(&topic, depth)).expect("a subscriber"))
        .collect();
    let before = lock_tries();
    publisher.housekeep();
    let budget = u64::from(crate::chunk::RESERVE_TRIES_TICK);
    assert_eq!(lock_tries() - before, budget + 1, "one budget for the tick");
    // Receives at 1, 2 and 3 s: the subscriber warns after waiting 2 s.
    for _ in 0..3 {
        assert!(joiners[0].try_receive().expect("a receive").is_none());
        advance(&clock, SECOND);
    }
    let line = "another node of the domain is reserving shared memory; trying again";
    assert!(crate::test_log::logged(log::Level::Warn, line), "the waiting warning names it");
    drop(held);
    publisher.housekeep();
    assert!(publisher.waiting_slots().is_empty());
}
