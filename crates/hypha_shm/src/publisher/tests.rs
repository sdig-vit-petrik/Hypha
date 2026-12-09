//! The tests of `publisher`.

use std::time::{Duration, Instant};

use hypha_core::port::{PortError, TopicSpec};
use hypha_testkit::unique_name;

use super::{Port, PortState, remove_ports};
use crate::locked;
use crate::registry::{Access, Registry, count};
use crate::segment::segment_path;
use crate::test_log::{install, logged};
use crate::transport::Transport;

/// A publisher sizes and reserves its segment before it takes the registry lock, which it
/// holds for the id, the table entry and the rename alone (#680).
#[test]
fn a_publisher_reserves_its_segment_without_the_registry_lock() {
    let transport = Transport::with_name(&unique_name("reserve")).expect("transport");
    let topic = format!("/{}", unique_name("reserve"));
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data");
    let _ = count::take_reserved_under_lock();
    let publisher = transport.publish(&spec).expect("publisher");
    assert!(!count::take_reserved_under_lock(), "the segment was reserved under the lock");
    assert!(publisher.loan(1).is_ok());
}

/// A port is prepared, its pool reserved, while another holder has the registry: only the
/// placing waits for the lock, and only then does the table gain the entry.
#[test]
fn a_port_is_prepared_while_the_registry_is_held_and_placed_after() {
    let transport = Transport::with_name(&unique_name("prepare")).expect("transport");
    let topic = format!("/{}", unique_name("prepare"));
    let spec = TopicSpec::new(&topic)
        .with_type("hypha_test/Data")
        .with_payload_capacity(hypha_core::port::PayloadCapacity::Growable);
    let publisher = transport.publish(&spec).expect("publisher");
    let shared = publisher.shared();
    let context = super::PortContext {
        session: &shared.session,
        control: &shared.control,
        topic: &shared.topic,
        policy: &shared.policy,
        max_loans: shared.max_loans,
        preallocate_all: true,
    };
    let held = Registry::lock(shared.session.directory(), Access::Write).expect("lock");
    // A second lock of this process would wait 2 s and fail: the preparing takes none.
    let prepared = Port::prepare(&context, 1 << 20).expect("prepare").expect("a stream");
    let entries = shared.control.publishers().count();
    let port = Port::place(prepared, &held, &context, Some(1)).expect("place").expect("placed");
    assert_eq!(shared.control.publishers().count(), entries + 1, "placing adds the entry");
    assert!(segment_path(shared.control.directory(), port.id).exists());
    assert_eq!(port.segment.shape().slots, port.segment.masks().expect("masks").slots());
    shared.control.set_publisher_state(&held, port.entry, PortState::Free);
    drop(held);
    remove_ports(shared, &[std::sync::Arc::new(port)]);
}

/// A loan takes no registry lock. The loan that grows the pool takes it once, to place
/// the new port, and reserves nothing under it; the first loan after it removes the
/// drained old port under it; every later loan takes none.
#[test]
fn loans_take_no_registry_lock_and_growth_takes_it_only_to_place_the_port() {
    let transport = Transport::with_name(&unique_name("grow_lock")).expect("transport");
    let topic = format!("/{}", unique_name("grow_lock"));
    let spec = TopicSpec::new(&topic)
        .with_type("hypha_test/Data")
        .with_payload_capacity(hypha_core::port::PayloadCapacity::Growable)
        .with_initial_payload(64);
    let publisher = transport.publish(&spec).expect("publisher");
    let first = publisher.port_id();
    let _ = count::take_reserved_under_lock();

    let before = count::writes();
    for _ in 0..8 {
        drop(publisher.loan(64).expect("a loan that fits"));
    }
    assert_eq!(count::writes(), before, "a loan that fits takes no registry lock");

    drop(publisher.loan(1000).expect("a loan that grows the pool"));
    assert_ne!(publisher.port_id(), first, "the pool grew");
    assert_eq!(count::writes(), before + 1, "growth takes the lock once, to place the port");
    assert!(!count::take_reserved_under_lock(), "the new segment was reserved under the lock");

    drop(publisher.loan(1000).expect("a loan that removes the drained port"));
    assert_eq!(count::writes(), before + 2, "the drained old port is removed under the lock");
    for _ in 0..8 {
        drop(publisher.loan(1000).expect("a loan after the growth"));
    }
    assert_eq!(count::writes(), before + 2, "a loan takes no registry lock");
}

/// A pool that has no free slot refuses a loan below the publisher's loan limit, without
/// keeping the loan it counted; a run of such refusals that lasts is reported once.
#[test]
fn an_exhausted_pool_refuses_loans_and_a_lasting_refusal_is_reported() {
    install();
    let transport = Transport::with_name(&unique_name("pool_out")).expect("transport");
    let topic = format!("/{}", unique_name("pool_out"));
    let publisher =
        transport.publish(&TopicSpec::new(&topic).with_type("hypha_test/Data")).expect("publisher");
    let shared = publisher.shared();
    let port = std::sync::Arc::clone(&locked(&shared.ports).current);
    let masks = port.segment.masks().expect("masks");
    let held: Vec<usize> = (0..masks.slots()).filter(|slot| masks.claim(*slot)).collect();
    assert_eq!(held.len(), masks.slots(), "every slot is claimed");

    // A refusal that began two seconds ago: the next one shows the run has lasted.
    let began = Instant::now().checked_sub(Duration::from_secs(2)).expect("an instant");
    assert!(!locked(&shared.pool_refusals).observe(true, || began));
    assert_eq!(publisher.loan(1).err(), Some(PortError::PoolExhausted));
    assert_eq!(publisher.loan(1).err(), Some(PortError::PoolExhausted), "no loan is kept");
    let line = format!("topic '{topic}' refuses loans although this publisher is below");
    assert!(logged(log::Level::Warn, &line), "no line holds '{line}'");

    for slot in held {
        masks.unloan(slot);
    }
    assert!(publisher.loan(1).is_ok(), "a free slot ends the refusals");
    assert!(!shared.pool_refusing.load(std::sync::atomic::Ordering::Relaxed));
}

/// A loan sent after its port retired moves to the current port. When that port has no free
/// slot the send is refused, and the loan's old slot is free again: the retired port drains.
#[test]
fn a_loan_of_a_retired_port_that_cannot_move_frees_its_slot() {
    let transport = Transport::with_name(&unique_name("rehome")).expect("transport");
    let topic = format!("/{}", unique_name("rehome"));
    let spec = TopicSpec::new(&topic)
        .with_type("hypha_test/Data")
        .with_payload_capacity(hypha_core::port::PayloadCapacity::Growable)
        .with_initial_payload(64);
    let publisher = transport.publish(&spec).expect("publisher");
    let early = publisher.loan(8).expect("a loan of the first port");
    let grown = publisher.loan(1000).expect("a loan that grows the pool");
    let shared = publisher.shared();
    let current = std::sync::Arc::clone(&locked(&shared.ports).current);
    let masks = current.segment.masks().expect("masks");
    let taken: Vec<usize> = (0..masks.slots()).filter(|slot| masks.claim(*slot)).collect();

    let metadata = hypha_wire::frame::FrameMetadata {
        schema_hash: 1,
        publisher_id: 1,
        sequence: 1,
        transport_sent_nanos: 1,
        framework_sent_nanos: 1,
    };
    assert_eq!(early.send_frame(metadata, 0).err(), Some(PortError::PoolExhausted));
    let old = locked(&shared.ports).retired.first().cloned().expect("a retired port");
    assert!(old.is_drained(shared), "the slot of the refused loan is free");

    for slot in taken {
        masks.unloan(slot);
    }
    drop(grown);
    assert_eq!(shared.loans.load(std::sync::atomic::Ordering::Relaxed), 0, "no loan is counted");
}

/// A stream that its last port left is removed, and another endpoint may create it again at
/// the same path while a publisher that opened the old one waits for the registry lock. The
/// waiting publisher must not add its entry to the old table, which nobody lists: its port
/// would be unseen, and the stream removed again with its segment inside (#743).
#[test]
fn a_port_is_not_placed_in_a_stream_that_was_made_again() {
    let transport = Transport::with_name(&unique_name("remade")).expect("transport");
    let topic = format!("/{}", unique_name("remade"));
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data");
    let first = transport.publish(&spec).expect("publisher");
    let directory = first.shared().control.directory().to_path_buf();
    let stale = std::sync::Arc::new(
        crate::control::Control::open(&directory).expect("a segment").expect("a stream"),
    );
    drop(first);
    assert!(!directory.exists(), "the last port removed the stream");

    let second = transport.publish(&spec).expect("a publisher of the stream made again");
    let shared = second.shared();
    assert!(shared.control.is_current());
    assert!(!stale.is_current(), "the old segment is another file at the same path");
    let context = super::PortContext {
        session: &shared.session,
        control: &stale,
        topic: &shared.topic,
        policy: &shared.policy,
        max_loans: shared.max_loans,
        preallocate_all: false,
    };
    let prepared = Port::prepare(&context, 64).expect("prepare").expect("a stream");
    let held = Registry::lock(shared.session.directory(), Access::Write).expect("lock");
    let entries = shared.control.publishers().count();
    let placed = Port::place(prepared, &held, &context, None).expect("place");
    assert!(placed.is_none(), "no port is placed in the old table");
    assert_eq!(stale.publishers().count(), 0, "the old table gained no entry");
    assert_eq!(shared.control.publishers().count(), entries, "the new table is as it was");
}
