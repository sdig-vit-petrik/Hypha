//! The reader units of a port and their bounds (`docs/architecture/shm-transport.md` §6.5):
//! a unit or a class is placed whole or leaves no file, a send admits nobody, the last serial
//! and a latched slot of a unit chunk, and what a subscriber does with an entry it does not
//! take. Each drives steady time with a test clock and counts (#64).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use hypha_core::port::{PayloadCapacity, PortError};
use hypha_testkit::unique_name;
use hypha_wire::frame::FrameMetadata;

use super::chunks::sequences;
use super::{SCHEMA_HASH, clocked, send, spec, whole_frame};
use crate::chunk::{Step, hook_steps, refuse_makes, refuse_place_after};
use crate::layout::MAX_SERIAL;
use crate::test_log::{install, logged, logged_count};
use crate::{Loan, Publisher, Subscriber};

const SECOND: u64 = 1_000_000_000;

fn clock() -> Arc<AtomicU64> {
    Arc::new(AtomicU64::new(SECOND))
}

fn advance(clock: &AtomicU64, nanos: u64) {
    clock.fetch_add(nanos, Ordering::AcqRel);
}

/// The names of the files of `publisher`'s port, temporaries included.
fn port_files(publisher: &Publisher) -> Vec<String> {
    let directory = publisher.shared().control.directory();
    let mut names: Vec<String> = std::fs::read_dir(directory)
        .expect("the stream")
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| crate::chunk::port_of_name(name) == Some(publisher.port_id()))
        .collect();
    names.sort();
    names
}

/// Send `loan` as frame `sequence`.
fn send_loan(mut loan: Loan, sequence: u64) {
    loan.as_mut_bytes().copy_from_slice(&sequence.to_le_bytes());
    let metadata = FrameMetadata {
        schema_hash: SCHEMA_HASH,
        publisher_id: 1,
        sequence,
        transport_sent_nanos: 1,
        framework_sent_nanos: 1,
    };
    loan.send_frame(metadata, 0).expect("a send");
}

/// `SHM-K3`: a unit is placed whole or not at all. A refusal of its region, of its chunk or
/// of the region's rename (after the chunk was renamed into place) leaves no file of the try,
/// no temporary, and the subscriber waiting; the next due try admits, the chunk placed first.
#[test]
fn a_unit_refused_at_any_file_leaves_no_file_of_it() {
    let rows: [(&str, fn()); 3] = [
        ("the region", || drop(refuse_makes(0, 1))),
        ("the chunk", || drop(refuse_makes(1, 1))),
        ("the region's rename", || refuse_place_after(1)),
    ];
    for (label, refuse) in rows {
        let clock = clock();
        let name = unique_name("units_whole");
        let transport = clocked(&name, &clock);
        let topic = format!("/{name}");
        let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
        let before = port_files(&publisher);
        let subscriber = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
        refuse();
        send(&publisher, 1, 1).expect("a send; the admission is refused");
        assert_eq!(port_files(&publisher), before, "{label}: no file of the try stays");
        assert_eq!(subscriber.waiting_publishers(), 1, "{label}");
        let placed = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let seen = std::rc::Rc::clone(&placed);
        hook_steps(Some(Box::new(move |step| {
            if let Step::Place(path) = step {
                let name = path.file_name().map(|name| name.to_string_lossy().into_owned());
                seen.borrow_mut().extend(name);
            }
            false
        })));
        advance(&clock, SECOND);
        send(&publisher, 1, 2).expect("a send whose loan admits");
        hook_steps(None);
        assert_eq!(sequences(&subscriber), [2], "{label}: admitted at the next due try");
        assert_eq!(port_files(&publisher).len(), before.len() + 2, "{label}: its two files");
        let names = placed.borrow();
        assert!(
            names.len() == 2 && names[0].contains(".s") && names[1].contains(".g"),
            "{label}: chunk, then region: {names:?}"
        );
    }
}

/// §6.5 Class growth: a class is made whole or not at all. A refusal of its k-th file, or of
/// the k-th rename, unlinks every file the growth made and fails that loan; the class and the
/// files stay as they were, and the next due try grows.
#[test]
fn a_class_growth_refused_at_any_file_leaves_no_file_of_it() {
    install();
    let clock = clock();
    let name = unique_name("units_class");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let growable =
        spec(&topic, 4).with_payload_capacity(PayloadCapacity::Growable).with_initial_payload(64);
    let publisher = transport.publish(&growable).expect("a publisher");
    let readers: Vec<Subscriber> =
        (0..3).map(|_| transport.subscribe(&spec(&topic, 4)).expect("a subscriber")).collect();
    send(&publisher, 1, 1).expect("a send admits them");
    let (files, chunks) = (port_files(&publisher), publisher.chunks());
    for k in 0..4 {
        let rows: [fn(u32); 2] = [|k| drop(refuse_makes(k, 1)), refuse_place_after];
        for refuse in rows {
            refuse(k);
            let refused = publisher.loan(1000).map(drop);
            assert!(refused.is_err(), "file {k}: the loan fails");
            assert_eq!(port_files(&publisher), files, "file {k}: no file of the growth stays");
            assert_eq!(publisher.chunks(), chunks, "file {k}: the class is as it was");
            advance(&clock, 32 * SECOND);
        }
    }
    super::storm::send_sized(&publisher, 1, 2, 1000).expect("the next due try grows");
    for reader in &readers {
        assert_eq!(sequences(reader), [1, 2]);
    }
    let refusal = format!("topic '{topic}': the publisher cannot grow its slot class");
    assert!(logged(log::Level::Warn, &refusal), "the first refusal is warned of");
}

/// The hook of a test that removes the stream directory when the next file is made: the
/// stream goes away under an admission or a growth.
fn remove_stream_at_next_make(publisher: &Publisher) {
    let stream = publisher.shared().control.directory().to_path_buf();
    hook_steps(Some(Box::new(move |step| {
        if matches!(step, Step::Make(_)) {
            let _ = std::fs::remove_dir_all(&stream);
        }
        false
    })));
}

/// §6.5: a stream removed while a unit is made leaves nothing to admit into and is no
/// refusal: the subscriber keeps waiting and nothing backs off.
#[test]
fn a_stream_removed_while_a_unit_is_made_leaves_the_subscriber_waiting() {
    let clock = clock();
    let name = unique_name("units_stream_gone");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let _subscriber = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    remove_stream_at_next_make(&publisher);
    publisher.housekeep();
    hook_steps(None);
    assert_eq!(publisher.waiting_slots().len(), 1, "the subscriber still waits");
}

/// §6.5 Class growth: a stream removed while the class is made installs nothing and fails the
/// loan with the backend error of the registry.
#[test]
fn a_stream_removed_while_a_class_is_made_fails_the_loan() {
    let clock = clock();
    let name = unique_name("units_class_gone");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let growable =
        spec(&topic, 4).with_payload_capacity(PayloadCapacity::Growable).with_initial_payload(64);
    let publisher = transport.publish(&growable).expect("a publisher");
    let chunks = publisher.chunks();
    remove_stream_at_next_make(&publisher);
    let refused = publisher.loan(1000).map(drop);
    hook_steps(None);
    assert_eq!(refused, Err(PortError::Backend(crate::registry::BACKEND_REGISTRY)));
    assert_eq!(publisher.chunks(), chunks, "the class is as it was");
}

/// A port file that cannot be unlinked when its publisher closes stays, named in a warning
/// that points to `hypha clean`.
#[test]
fn a_port_file_that_cannot_be_removed_at_close_is_named() {
    install();
    let name = unique_name("units_close");
    let transport = clocked(&name, &clock());
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let stuck =
        publisher.shared().control.directory().join(format!("p{}.s99", publisher.port_id()));
    std::fs::create_dir_all(stuck.join("held")).expect("a directory in place of a chunk");
    drop(publisher);
    let line = format!("topic '{topic}': cannot remove {}", stuck.display());
    assert!(logged(log::Level::Warn, &line));
}

/// §6.5 When each runs: a send admits nobody and makes no file. A frame whose loan was taken
/// before a subscriber joined does not reach it; the next loan admits it.
#[test]
fn a_send_admits_nobody() {
    let name = unique_name("units_send");
    let transport = crate::Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let loan = publisher.loan(8).expect("a loan before the join");
    let subscriber = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    let made = refuse_makes(0, 0);
    send_loan(loan, 1);
    hook_steps(None);
    assert_eq!(made.get(), 0, "the send made no file");
    assert_eq!(publisher.waiting_slots(), [0], "and admitted nobody");
    send(&publisher, 1, 2).expect("a send whose loan admits it");
    assert_eq!(sequences(&subscriber), [2], "its stream starts at its admission");
}

/// The last serial a ring entry carries is taken, and its frames reach the subscriber; past
/// it a join is refused with a full table.
#[test]
fn the_last_serial_is_taken_and_a_join_past_it_is_refused() {
    let name = unique_name("units_serial");
    let transport = crate::Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    publisher.set_next_serial(MAX_SERIAL);
    let first = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    // The base chunk holds three slots: the fourth frame lies in the subscriber's chunk.
    for sequence in 1..=4 {
        send(&publisher, 1, sequence).expect("a send");
    }
    let serials: Vec<u64> = publisher.chunks().iter().map(|chunk| chunk.serial).collect();
    assert_eq!(serials, [1, MAX_SERIAL]);
    assert_eq!(sequences(&first), [1, 2, 3, 4], "the frame in the chunk of the last serial");
    let second = transport.subscribe(&spec(&topic, 5)).expect("another subscriber");
    send(&publisher, 1, 5).expect("a send");
    assert_eq!(second.waiting_publishers(), 1, "no serial left");
}

/// §6.4: a latched slot in a unit's chunk reaches a later subscriber at its global index, and
/// keeps that chunk once its subscriber left, until the latch moves.
#[test]
fn a_latched_slot_of_a_unit_chunk_reaches_a_joiner_and_keeps_its_chunk() {
    let clock = clock();
    let name = unique_name("units_latch");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4).latched()).expect("a publisher");
    let first = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    for sequence in 1..=4 {
        send(&publisher, 1, sequence).expect("a send");
    }
    let unit = publisher.chunks()[1];
    assert!(unit.base > 0 && unit.owners == 0b1, "frame 4 lies in its chunk: {unit:?}");
    assert_eq!(sequences(&first), [1, 2, 3, 4]);
    drop(first);
    let joiner = transport.subscribe(&spec(&topic, 5)).expect("a later subscriber");
    publisher.housekeep();
    let latched: Vec<_> = std::iter::from_fn(|| joiner.try_receive().expect("a receive"))
        .map(|sample| whole_frame(&sample))
        .collect();
    assert_eq!(latched, [(1, 4)], "the latched frame, at its global index");
    advance(&clock, 20 * SECOND);
    publisher.housekeep();
    assert!(publisher.chunks().iter().any(|chunk| chunk.serial == unit.serial), "latched: kept");
    send(&publisher, 1, 5).expect("a send moves the latch");
    advance(&clock, SECOND);
    publisher.housekeep();
    assert!(publisher.chunks().iter().all(|chunk| chunk.serial != unit.serial), "then it goes");
}

/// `SHM-K4`: a chunk mapping that a sample holds stays in the subscriber's cache when its
/// file goes, so a later entry of that chunk is read from it and not skipped.
#[test]
fn a_mapping_a_sample_holds_stays_when_its_file_goes() {
    let name = unique_name("units_held");
    let transport = crate::Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let subscriber = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    for sequence in 1..=4 {
        send(&publisher, 1, sequence).expect("a send");
    }
    let read: Vec<u64> = (0..3)
        .map(|_| whole_frame(&subscriber.try_receive().expect("a receive").expect("a frame")).1)
        .collect();
    assert_eq!(read, [1, 2, 3]);
    let held = subscriber.try_receive().expect("a receive").expect("frame 4, in the unit chunk");
    let unit = publisher.chunks()[1].serial;
    let shared = publisher.shared();
    let path = crate::chunk::slot_chunk_path(shared.control.directory(), shared.port_id, unit);
    std::fs::remove_file(path).expect("its file goes");
    shared.control.bump_chunks();
    // Three frames fill the base slots again; the fourth lies in the unit chunk.
    for sequence in 5..=8 {
        send(&publisher, 1, sequence).expect("a send");
    }
    assert_eq!(sequences(&subscriber), [5, 6, 7, 8], "frame 8 is read from the held mapping");
    drop(held);
}

/// `SHM-K5`: a chunk of another build is opened and named once; its later entries are
/// skipped with no new open, and each lets go of its hold.
#[test]
fn a_chunk_of_another_build_is_named_once() {
    use std::os::unix::fs::FileExt as _;
    install();
    let name = unique_name("units_foreign");
    let transport = crate::Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let subscriber = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    for sequence in 1..=3 {
        send(&publisher, 1, sequence).expect("a send");
    }
    assert_eq!(sequences(&subscriber), [1, 2, 3]);
    let shared = publisher.shared();
    let unit = publisher.chunks()[1].serial;
    let path = crate::chunk::slot_chunk_path(shared.control.directory(), shared.port_id, unit);
    let file = std::fs::OpenOptions::new().write(true).open(&path).expect("the unit chunk");
    file.write_all_at(&0_u64.to_le_bytes(), 0).expect("its magic overwritten");
    for round in 0..2 {
        let sequences: Vec<u64> = (1..=4).map(|at| 4 * round + 3 + at).collect();
        for &sequence in &sequences {
            send(&publisher, 1, sequence).expect("a send");
        }
        assert_eq!(super::chunks::sequences(&subscriber), sequences[..3], "round {round}");
    }
    let named = format!("{}: has no slot chunk magic", path.display());
    assert_eq!(logged_count(log::Level::Error, &named), 1, "named once");
    assert_eq!(publisher.pool().0, publisher.pool().1, "every skipped entry let go of its hold");
}

/// §6.5 Failure: a subscriber that a live publisher has not admitted warns once after 2 s of
/// steady time, not before.
#[test]
fn a_waiting_subscriber_warns_after_2_s_of_steady_time() {
    install();
    let clock = clock();
    let name = unique_name("units_wait");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    drop(refuse_makes(0, u32::MAX));
    let subscriber = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    send(&publisher, 1, 1).expect("a send; the admission is refused");
    hook_steps(None);
    let warning = format!("topic '{topic}': the publisher of node");
    let warnings = |clock_step: u64| {
        advance(&clock, clock_step);
        assert!(subscriber.try_receive().expect("a receive").is_none());
        logged_count(log::Level::Warn, &warning)
    };
    assert_eq!(warnings(0), 0, "the wait starts");
    assert_eq!(warnings(2 * SECOND - 1), 0, "not before 2 s");
    assert_eq!(warnings(1), 1, "at 2 s");
    assert_eq!(warnings(10 * SECOND), 1, "once");
    advance(&clock, 32 * SECOND);
    publisher.housekeep();
    let _ = subscriber.try_receive().expect("a receive");
    let admitted = format!("topic '{topic}': publisher port");
    assert!(logged(log::Level::Info, &admitted), "an admitted subscriber that warned says so");
}

/// `SHM-K5`: an entry a faulty peer wrote (an unknown serial) is popped, skipped and lets go
/// of the hold bit at its index.
#[test]
fn an_entry_of_an_unknown_serial_lets_go_of_its_hold() {
    let name = unique_name("units_unknown");
    let transport = crate::Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let subscriber = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    send(&publisher, 1, 1).expect("a send: base slot 0, held by the subscriber");
    assert_eq!(publisher.pool().0, publisher.pool().1 - 1);
    let head = crate::ring::RING_HEADER_WORDS;
    publisher
        .with_region(0, |words| words[head].store(crate::layout::entry(999, 0), Ordering::Release))
        .expect("its region");
    assert!(subscriber.try_receive().expect("a receive").is_none(), "the entry is skipped");
    assert_eq!(publisher.pool().0, publisher.pool().1, "and its hold let go");
}

/// A class growth for a loan the class already holds (another thread grew it first) makes no
/// file.
#[test]
fn a_class_growth_for_a_size_the_class_holds_makes_nothing() {
    let name = unique_name("units_held_class");
    let transport = crate::Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let growable =
        spec(&topic, 4).with_payload_capacity(PayloadCapacity::Growable).with_initial_payload(64);
    let publisher = transport.publish(&growable).expect("a publisher");
    let chunks = publisher.chunks();
    publisher.grow_class_for(64).expect("nothing to grow");
    assert_eq!(publisher.chunks(), chunks);
}

/// `SHM-K3`: a waiting slot taken again before its own try began (here while the unit of
/// another subscriber was made) is not made for the generation that left: no file is made
/// for it, and the new generation is admitted at its own try.
#[test]
fn a_slot_taken_again_before_its_try_makes_no_unit_for_the_one_that_left() {
    let name = unique_name("units_retaken");
    let transport = Arc::new(crate::Transport::with_name(&name).expect("a transport"));
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let first = transport.subscribe(&spec(&topic, 2)).expect("the smaller unit, made first");
    let second = transport.subscribe(&spec(&topic, 4)).expect("a subscriber in slot 1");
    let (hook_transport, hook_topic) = (Arc::clone(&transport), topic.clone());
    let again = Arc::new(std::sync::Mutex::new(None));
    let hook_again = Arc::clone(&again);
    crate::publisher::AFTER_MAKE.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(move || {
            drop(second);
            let taken = hook_transport.subscribe(&spec(&hook_topic, 4)).expect("slot 1 again");
            *crate::locked(&hook_again) = Some(taken);
        }));
    });
    let made = refuse_makes(0, 0);
    publisher.housekeep();
    hook_steps(None);
    assert_eq!(made.get(), 2, "the first unit's two files alone");
    assert!(publisher.chunks().iter().all(|chunk| chunk.owners != 0 || chunk.base_chunk));
    publisher.housekeep();
    assert!(publisher.waiting_slots().is_empty(), "the new generation at its own try");
    drop((first, crate::locked(&again).take()));
}

/// `SHM-K5`: a region file shorter than a region is another build's or a faulty peer's: the
/// subscriber names it and maps nothing, so no read passes its end.
#[test]
fn a_region_shorter_than_a_region_is_refused() {
    install();
    let name = unique_name("units_short");
    let transport = crate::Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let subscriber = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    drop(publisher.loan(1).expect("a loan admits it"));
    let [(slot, generation)] = publisher.regions()[..] else { panic!("one region") };
    let shared = publisher.shared();
    let path =
        crate::chunk::region_path(shared.control.directory(), shared.port_id, slot, generation);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("the region")
        .set_len(64)
        .expect("cut");
    assert!(subscriber.try_receive().expect("a receive").is_none());
    let named = format!("{}: is shorter than a region", path.display());
    assert_eq!(logged_count(log::Level::Error, &named), 1);
    let refused = format!("its region of publisher port {} of node '{name}'", shared.port_id);
    assert!(crate::test_log::logged(log::Level::Error, &refused), "the line names the node");
}

/// A subscriber that cannot open its own region names that refusal and does not also warn
/// that the publisher has not admitted it (#880).
#[test]
fn a_subscriber_that_cannot_open_its_region_does_not_blame_the_publisher() {
    install();
    let clock = clock();
    let name = unique_name("units_own_refusal");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let subscriber = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    drop(publisher.loan(1).expect("a loan admits it"));
    let [(slot, generation)] = publisher.regions()[..] else { panic!("one region") };
    let shared = publisher.shared();
    let path =
        crate::chunk::region_path(shared.control.directory(), shared.port_id, slot, generation);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("the region")
        .set_len(64)
        .expect("cut");
    for _ in 0..3 {
        assert!(subscriber.try_receive().expect("a receive").is_none());
        advance(&clock, 2 * SECOND);
    }
    let refused = format!("its region of publisher port {} of node '{name}'", shared.port_id);
    assert!(crate::test_log::logged(log::Level::Error, &refused), "its own refusal is named");
    assert_eq!(logged_count(log::Level::Warn, &format!("topic '{topic}': the publisher of")), 0);
}

/// Place a subscriber entry of a node that is dead (its node file holds no lock) in the stream
/// of `publisher`, as a reader killed after it joined leaves it.
pub(super) fn dead_reader(publisher: &Publisher, node: u64) {
    let directory = publisher.shared().session.directory().to_path_buf();
    let nodes = directory.join("nodes");
    super::write_private(&nodes.join(format!("{node}.node")), b"dead\n4242\nexe\n");
    let registry = crate::registry::Registry::lock(&directory, crate::registry::Access::Write)
        .expect("the registry");
    publisher
        .shared()
        .control
        .place_subscriber(&registry, node, node, 4, "/dead")
        .expect("an entry");
}

/// `SHM-K4`: a receive whose chunk hint stood still does no file work; one whose hint moved
/// looks at the files once.
#[test]
fn a_receive_looks_at_the_files_only_when_the_hint_moved() {
    let name = unique_name("units_hint");
    let transport = crate::Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let subscriber = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    send(&publisher, 1, 1).expect("a send");
    assert_eq!(super::chunks::sequences(&subscriber), [1]);
    let work = || crate::subscriber::HINT_WORK.with(std::cell::Cell::get);
    let before = work();
    for _ in 0..50 {
        assert!(subscriber.try_receive().expect("a receive").is_none());
    }
    assert_eq!(work(), before, "no file work while the hint stands");
    publisher.shared().control.bump_chunks();
    assert!(subscriber.try_receive().expect("a receive").is_none());
    assert_eq!(work(), before + 1, "once when it moved");
}

/// A subscriber does not warn that a publisher that is not alive has not admitted it: here one
/// whose node file is gone, which no probe reclaims (it may be a live node's) and which never
/// admits it.
#[test]
fn no_waiting_warning_names_a_publisher_that_is_not_alive() {
    install();
    let clock = clock();
    let name = unique_name("units_dead_wait");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let subscriber = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    let node = 1_u64 << 41;
    subscriber.with_entry(|table, _| {
        let directory = crate::domain::directory().expect("the domain");
        let registry = crate::registry::Registry::lock(directory, crate::registry::Access::Write)
            .expect("the registry");
        table.place_publisher(&registry, node, node).expect("a dead publisher's entry");
    });
    for _ in 0..3 {
        assert!(subscriber.try_receive().expect("a receive").is_none());
        advance(&clock, 2 * SECOND);
    }
    assert_eq!(logged_count(log::Level::Warn, &format!("topic '{topic}': the publisher of")), 0);
}

/// `SHM-K5`: the chunks of another build that a subscriber met are remembered, more than one:
/// each is named once, however often its entries come back.
#[test]
fn each_chunk_of_another_build_is_named_once() {
    install();
    let name = unique_name("units_foreign_two");
    let transport = crate::Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 8)).expect("a publisher");
    let subscriber = transport.subscribe(&spec(&topic, 8)).expect("a subscriber");
    send(&publisher, 1, 1).expect("a send admits it");
    assert_eq!(super::chunks::sequences(&subscriber), [1]);
    let shared = publisher.shared();
    let paths: Vec<_> = [900, 901]
        .map(|serial| {
            crate::chunk::slot_chunk_path(shared.control.directory(), shared.port_id, serial)
        })
        .into();
    for path in &paths {
        super::write_private(path, &[0_u8; 128]);
    }
    for _ in 0..2 {
        publisher
            .with_ring(0, |ring| {
                for serial in [900, 901] {
                    ring.push(8, crate::layout::entry(serial, 0), |_| {});
                }
            })
            .expect("its ring");
        assert!(subscriber.try_receive().expect("a receive").is_none());
    }
    for path in &paths {
        let named = format!("{}: has no slot chunk magic", path.display());
        assert_eq!(logged_count(log::Level::Error, &named), 1, "{named}");
    }
}
