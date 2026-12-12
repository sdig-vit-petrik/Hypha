//! The tests of `publisher`.

use std::time::{Duration, Instant};

use hypha_core::port::{PortError, TopicSpec};
use hypha_testkit::unique_name;

use std::sync::Arc;

use super::growth::remove_ports;
use super::{Port, Publisher};
use crate::layout::PortState;
use crate::locked;
use crate::registry::{Access, Registry, count};
use crate::segment::Segment;
use crate::segment::segment_path;
use crate::test_log::{install, logged};
use crate::transport::Transport;

/// The views of a publisher that the tests of this crate read.
impl Publisher {
    /// The free slots and all slots of every port, the current one and the retired ones,
    /// once each has caught up with the subscriber table (SHM-P4): a slot held in a retired
    /// port is held all the same.
    pub(crate) fn pool(&self) -> (usize, usize) {
        let ports = {
            let ports = locked(&self.shared.ports);
            let mut all = ports.retired.clone();
            all.push(Arc::clone(&ports.current));
            all
        };
        ports.iter().fold((0, 0), |(free, slots), port| {
            let mut sync = locked(&port.sync);
            port.sync_subscribers(&self.shared, &mut sync);
            port.segment.masks().map_or((free, slots), |masks| {
                (free.saturating_add(masks.free_slots()), slots.saturating_add(masks.slots()))
            })
        })
    }

    /// The retired ports this publisher still holds.
    pub(crate) fn retired(&self) -> usize {
        locked(&self.shared.ports).retired.len()
    }

    /// The stable id of this publisher: the id of its first port (#761).
    pub(crate) fn publisher_id(&self) -> u64 {
        self.shared.publisher_id
    }

    /// The entries removed ports still queued for subscriber slot `index` of `generation`,
    /// with the id of each port.
    pub(crate) fn stranded(&self, index: usize, generation: u64) -> Vec<(u64, u64)> {
        locked(&self.shared.stranded)
            .iter()
            .filter(|(_, at, of, _)| (*at, *of) == (index, generation))
            .map(|(port, _, _, held)| (*port, *held))
            .collect()
    }

    /// The id of the current port.
    pub(crate) fn port_id(&self) -> u64 {
        locked(&self.shared.ports).current.id
    }

    /// Read the segment of the current port.
    pub(crate) fn with_segment<R>(&self, read: impl FnOnce(&Segment) -> R) -> R {
        let port = Arc::clone(&locked(&self.shared.ports).current);
        read(&port.segment)
    }

    /// The evictions that removed ports made from subscriber slot `index` of `generation`.
    pub(crate) fn removed_drops(&self, index: usize, generation: u64) -> u64 {
        locked(&self.shared.removed_drops).get(&(index, generation)).copied().unwrap_or(0)
    }

    /// True when the publisher's port is not its first: it grew at least once.
    pub(crate) fn grew(&self) -> bool {
        locked(&self.shared.ports).current.id != self.shared.publisher_id
    }

    /// Read the id and segment of every port: the retired ones still draining, then the
    /// current one.
    pub(crate) fn for_each_port(&self, mut read: impl FnMut(u64, &Segment)) {
        let ports = {
            let ports = locked(&self.shared.ports);
            let mut all = ports.retired.clone();
            all.push(Arc::clone(&ports.current));
            all
        };
        for port in ports {
            read(port.id, &port.segment);
        }
    }
}

impl Port {
    /// True when no slot is held: every ring is drained and every sample dropped.
    fn is_drained(&self, shared: &super::Shared) -> bool {
        let mut sync = locked(&self.sync);
        self.sync_subscribers(shared, &mut sync);
        self.segment.masks().is_some_and(|masks| masks.free_slots() == masks.slots())
    }
}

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
    };
    let held = Registry::lock(shared.session.directory(), Access::Write).expect("lock");
    // A second lock of this process would wait 2 s and fail: the preparing takes none.
    let prepared = Port::prepare(&context, 1 << 20, (8, 1)).expect("prepare").expect("a stream");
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
    let context =
        super::PortContext { session: &shared.session, control: &stale, topic: &shared.topic };
    let prepared = Port::prepare(&context, 64, (8, 1)).expect("prepare").expect("a stream");
    let held = Registry::lock(shared.session.directory(), Access::Write).expect("lock");
    let entries = shared.control.publishers().count();
    let placed = Port::place(prepared, &held, &context, None).expect("place");
    assert!(placed.is_none(), "no port is placed in the old table");
    assert_eq!(stale.publishers().count(), 0, "the old table gained no entry");
    assert_eq!(shared.control.publishers().count(), entries, "the new table is as it was");
}

/// A first port holds the slots one subscriber of the default queue needs, not the stream's
/// worst case. Subscribers that join and never read make the port grow before a send could
/// find the pool empty: every send goes out, and the port holds what its queues need (#650).
#[test]
fn a_port_grows_with_its_subscribers_and_no_send_is_refused() {
    use hypha_core::port::PUBLISHER_LOANED_SAMPLES;
    use hypha_core::port::qos::{DEFAULT_QUEUE, pool_samples_for, worst_case_pool_samples};

    let transport = Transport::with_name(&unique_name("grow_slots")).expect("transport");
    let topic = format!("/{}", unique_name("grow_slots"));
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data");
    let publisher = transport.publish(&spec).expect("publisher");
    let first = pool_samples_for([DEFAULT_QUEUE], PUBLISHER_LOANED_SAMPLES);
    assert_eq!(publisher.pool(), (first, first), "the first port: one default queue");
    let worst = worst_case_pool_samples(PUBLISHER_LOANED_SAMPLES);
    assert!(first < worst, "{first} slots, not the worst case of {worst}");

    let subscribers: Vec<_> = (0..3)
        .map(|_| transport.subscribe(&spec.clone().keeping(DEFAULT_QUEUE)))
        .collect::<Result<_, _>>()
        .expect("subscribers");
    // Each idle subscriber keeps a full queue: enough sends to fill every queue twice.
    for sequence in 1..=DEFAULT_QUEUE.saturating_mul(2) {
        let sequence = u64::try_from(sequence).expect("a sequence");
        crate::fault_tests::send(&publisher, 1, sequence)
            .expect("a send never finds the pool empty");
    }
    let needed = pool_samples_for([DEFAULT_QUEUE; 3], PUBLISHER_LOANED_SAMPLES);
    let (_, slots) = publisher.pool();
    assert!(
        slots >= needed && slots <= worst,
        "{slots} slots for {needed} needed, at most {worst}"
    );
    assert!(publisher.grew(), "the port grew for its subscribers");
    drop(subscribers);
}

/// A first port holds one subscriber region, not one for each of the stream's 64 slots.
/// A subscriber that takes a slot past the port's regions gets nothing from that port; the
/// next loan grows the port to the regions in use rounded up to four, and the send reaches
/// every subscriber.
/// A subscriber past the regions of a latched publisher's port gets the latched frame from
/// a port grown at the replay, with no new send (#650).
#[test]
fn a_port_grows_its_subscriber_regions_when_a_subscriber_joins_past_them() {
    let transport = Transport::with_name(&unique_name("grow_regions")).expect("transport");
    let topic = format!("/{}", unique_name("grow_regions"));
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data").keeping(2);
    let publisher = transport.publish(&spec).expect("publisher");
    let regions =
        |publisher: &Publisher| publisher.with_segment(|segment| segment.shape().subscribers);
    assert_eq!(regions(&publisher), 1, "a first port with no subscriber holds one region");

    let subscribers: Vec<_> =
        (0..3).map(|_| transport.subscribe(&spec)).collect::<Result<_, _>>().expect("subscribers");
    assert_eq!(regions(&publisher), 1, "a subscriber that joins grows nothing by itself");
    crate::fault_tests::send(&publisher, 1, 1).expect("a send");
    assert_eq!(regions(&publisher), 4, "the loan grew the regions to three, rounded to four");
    for subscriber in &subscribers {
        let sample = subscriber.try_receive().expect("a receive").expect("the frame");
        assert_eq!(sample.header().metadata.sequence, 1);
        assert!(subscriber.try_receive().expect("a receive").is_none(), "one frame, once");
    }

    let latched_topic = format!("/{}", unique_name("grow_regions_latched"));
    let latched_spec = TopicSpec::new(&latched_topic).with_type("hypha_test/Data").keeping(2);
    let latched = transport.publish(&latched_spec.clone().latched()).expect("publisher");
    let first = transport.subscribe(&latched_spec).expect("a subscriber in the first region");
    crate::fault_tests::send(&latched, 1, 1).expect("a send");
    let late = transport.subscribe(&latched_spec).expect("a subscriber past the regions");
    transport.replay_latched();
    assert_eq!(regions(&latched), 4, "the replay grew the port for the late subscriber");
    let replayed = late.try_receive().expect("a receive").expect("the latched frame");
    assert_eq!(replayed.header().metadata.sequence, 1);
    assert!(first.try_receive().expect("a receive").is_some(), "the first got the send");
    assert!(first.try_receive().expect("a receive").is_none(), "and no copy of it");
}
