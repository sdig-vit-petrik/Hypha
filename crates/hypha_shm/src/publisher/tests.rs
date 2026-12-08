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
    let port = Port::place(prepared, &held, &context, true).expect("place").expect("placed");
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
