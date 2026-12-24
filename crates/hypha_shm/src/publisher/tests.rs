//! The tests of `publisher`.

use std::sync::atomic::AtomicU64;
use std::time::{Duration, Instant};

use hypha_core::port::{PortError, TopicSpec};
use hypha_testkit::unique_name;

use super::chunks::Port;
use super::{Publisher, PublisherSettings};
use crate::layout::MAX_CHUNKS;
use crate::locked;
use crate::registry::{Access, Registry, count};
use crate::ring::Ring;
use crate::test_log::{install, logged};
use crate::transport::Transport;

/// One slot chunk of a port, as a test sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChunkInfo {
    pub(crate) serial: u64,
    pub(crate) base: usize,
    pub(crate) slots: usize,
    pub(crate) slot_size: usize,
    /// The subscriber slots that own it.
    pub(crate) owners: u64,
    /// True for the chunk of the latch and the loans.
    pub(crate) base_chunk: bool,
}

/// The views of a publisher that the tests of this crate read.
impl Publisher {
    /// The free slots and all slots of every chunk, once the port has caught up with the
    /// subscriber table (SHM-P4): a slot held in a chunk that only drains is held all the
    /// same.
    pub(crate) fn pool(&self) -> (usize, usize) {
        let mut port = locked(&self.shared.port);
        port.sync(&self.shared);
        port.pool()
    }

    /// The id of the publisher's port.
    pub(crate) fn port_id(&self) -> u64 {
        self.shared.port_id
    }

    /// The slot chunks of the port, by base index.
    pub(crate) fn chunks(&self) -> Vec<ChunkInfo> {
        locked(&self.shared.port).chunk_infos()
    }

    /// The subscriber slot and generation of each region the port maps.
    pub(crate) fn regions(&self) -> Vec<(usize, u64)> {
        locked(&self.shared.port).regions()
    }

    /// Make the port's next chunk take serial `serial`.
    pub(crate) fn set_next_serial(&self, serial: u64) {
        locked(&self.shared.port).set_next_serial(serial);
    }

    /// Read the ring of subscriber slot `slot` in the publisher's mapping of its region.
    pub(crate) fn with_ring<R>(&self, slot: usize, read: impl FnOnce(&Ring<'_>) -> R) -> Option<R> {
        locked(&self.shared.port).with_ring(slot, read)
    }

    /// Read every word of subscriber slot `slot`'s region, as the publisher maps it.
    pub(crate) fn with_region<R>(
        &self,
        slot: usize,
        read: impl FnOnce(&[AtomicU64]) -> R,
    ) -> Option<R> {
        locked(&self.shared.port).with_region(slot, read)
    }

    /// Set every hold word of every admitted subscriber's region to `value`, as a faulty
    /// subscriber can.
    pub(crate) fn set_all_holds(&self, value: u64) {
        locked(&self.shared.port).set_all_holds(value);
    }

    /// Run what the housekeeping tick runs, at the session's steady time.
    pub(crate) fn housekeep(&self) {
        super::chunks::housekeep(&self.shared);
    }

    /// Grow the slot class for a loan of `size` bytes, as a loan that found it too small does.
    pub(crate) fn grow_class_for(&self, size: usize) -> Result<(), PortError> {
        super::chunks::grow_class(&self.shared, size)
    }

    /// The subscriber slots admitted, from the table's `ADMITTED` word.
    pub(crate) fn admitted(&self) -> u64 {
        self.shared.control.admitted(self.shared.entry)
    }

    /// Hold the growth mutex, as a thread that makes a chunk does.
    pub(crate) fn hold_growth(&self) -> std::sync::MutexGuard<'_, ()> {
        locked(&self.shared.growth)
    }

    /// The subscriber slots waiting to be admitted, from the publisher's own state.
    pub(crate) fn waiting_slots(&self) -> Vec<usize> {
        locked(&self.shared.port).waiting_slots()
    }
}

/// A publisher creates its port's entry under the registry lock and makes its base chunk
/// with no lock held (#680).
#[test]
fn a_publisher_reserves_its_base_chunk_without_the_registry_lock() {
    let transport = Transport::with_name(&unique_name("reserve")).expect("transport");
    let topic = format!("/{}", unique_name("reserve"));
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data");
    let _ = count::take_reserved_under_lock();
    let publisher = transport.publish(&spec).expect("publisher");
    assert!(!count::take_reserved_under_lock(), "the chunk was reserved under the lock");
    assert!(publisher.loan(1).is_ok());
    let chunks = publisher.chunks();
    assert_eq!(chunks.len(), 1, "a publisher with no subscriber holds its base chunk alone");
    assert_eq!((chunks[0].base, chunks[0].slots), (0, 3), "the latch and two loans");
    assert!(publisher.regions().is_empty(), "and no region");
}

/// A loan takes no registry lock, a growth neither: chunks are made and renamed in the
/// stream with no lock, and the port's entry does not change.
#[test]
fn loans_and_growth_take_no_registry_lock() {
    let transport = Transport::with_name(&unique_name("grow_lock")).expect("transport");
    let topic = format!("/{}", unique_name("grow_lock"));
    let spec = TopicSpec::new(&topic)
        .with_type("hypha_test/Data")
        .with_payload_capacity(hypha_core::port::PayloadCapacity::Growable)
        .with_initial_payload(64);
    let publisher = transport.publish(&spec).expect("publisher");
    let subscriber = transport.subscribe(&spec).expect("a subscriber");
    let before = count::writes();
    for _ in 0..8 {
        drop(publisher.loan(64).expect("a loan that fits"));
    }
    drop(publisher.loan(1000).expect("a loan that grows the class"));
    for _ in 0..8 {
        drop(publisher.loan(1000).expect("a loan after the growth"));
    }
    assert_eq!(count::writes(), before, "no loan or growth took the registry lock");
    assert_eq!(publisher.waiting_slots(), Vec::<usize>::new(), "the subscriber was admitted");
    drop(subscriber);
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
    let held = locked(&shared.port).claim_all();
    assert_eq!(publisher.pool().0, 0, "every slot is claimed");

    // A refusal that began two seconds ago: the next one shows the run has lasted.
    let began = Instant::now().checked_sub(Duration::from_secs(2)).expect("an instant");
    assert!(!locked(&shared.pool_refusals).observe(true, || began));
    assert_eq!(publisher.loan(1).err(), Some(PortError::PoolExhausted));
    assert_eq!(publisher.loan(1).err(), Some(PortError::PoolExhausted), "no loan is kept");
    let line = format!("topic '{topic}' refuses loans although this publisher is below");
    assert!(logged(log::Level::Warn, &line), "no line holds '{line}'");

    locked(&shared.port).unloan_all(&held);
    assert!(publisher.loan(1).is_ok(), "a free slot ends the refusals");
    assert!(!shared.pool_refusing.load(std::sync::atomic::Ordering::Relaxed));
}

/// A stream that its last port left is removed, and another endpoint may create it again at
/// the same path while a publisher that opened the old one waits for the registry lock. The
/// waiting publisher must not add its entry to the old table, which nobody lists: its port
/// would be unseen, and the stream removed again with its chunks inside (#743).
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
    assert!(!stale.is_current(), "the old segment is another file at the same path");
    let entries = shared.control.publishers().count();
    let create = |control, held| {
        let settings = PublisherSettings {
            session: std::sync::Arc::clone(&shared.session),
            control: std::sync::Arc::clone(control),
            topic: topic.clone(),
            latched: false,
            max_payload: Some(8),
            initial_payload: 8,
            max_loans: 2,
        };
        let release = crate::schema::SchemaRelease::new(&hypha_core::port::stream::Stream {
            topic: topic.clone(),
            schema_hash: 0,
        });
        Publisher::create(settings, release, held).expect("create")
    };
    assert!(create(&stale, None).is_none(), "no port is placed in the old table");
    assert_eq!(stale.publishers().count(), 0, "the old table gained no entry");
    assert_eq!(shared.control.publishers().count(), entries, "the new table is as it was");

    // The last try of `Transport::create_publisher` holds the registry lock throughout.
    let held = Registry::lock(shared.session.directory(), Access::Write).expect("the lock");
    let placed = create(&shared.control, Some(held));
    assert!(placed.is_some(), "placed under the lock its caller held");
    assert_eq!(shared.control.publishers().count(), entries + 1);
}

/// A port with the most chunks it may hold refuses one more, and takes the one before it.
#[test]
fn a_port_takes_its_last_chunk_and_refuses_the_one_past_it() {
    let transport = Transport::with_name(&unique_name("most_chunks")).expect("transport");
    let spec = TopicSpec::new(&format!("/{}", unique_name("most_chunks")));
    let publisher = transport.publish(&spec.with_type("hypha_test/Data")).expect("publisher");
    let mut port = locked(&publisher.shared().port);
    // The port holds its base chunk already.
    assert_eq!(port.refusal_after(MAX_CHUNKS - 2), None);
    let refused = port.refusal_after(MAX_CHUNKS - 1).expect("a refusal");
    assert_eq!(refused, format!("the port holds the {MAX_CHUNKS} chunks it may"));
}

/// A base chunk that cannot be made refuses the publisher with a resource limit and a
/// line, and leaves no entry in the table; the next publisher is made.
#[test]
fn a_base_chunk_that_cannot_be_made_refuses_the_publisher_and_leaves_no_entry() {
    install();
    let transport = Transport::with_name(&unique_name("base_refused")).expect("transport");
    let topic = format!("/{}", unique_name("base_refused"));
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data");
    let keeper = transport.subscribe(&spec).expect("a subscriber keeps the stream");
    let made = crate::chunk::refuse_makes(0, 1);
    assert_eq!(transport.publish(&spec).err(), Some(PortError::ResourceLimit));
    assert_eq!(made.get(), 1, "the base chunk was refused");
    let table = keeper.with_entry(|control, _| control.publishers().count()).expect("a stream");
    assert_eq!(table, 0, "the refused publisher left no entry");
    let line = format!("topic '{topic}': the publisher is refused: its base chunk of");
    assert!(logged(log::Level::Error, &line), "no line holds '{line}'");
    assert!(transport.publish(&spec).is_ok(), "the next publisher is made");
}

impl Port {
    /// The free slots and all slots of every chunk.
    fn pool(&self) -> (usize, usize) {
        self.chunk_masks().fold((0, 0), |(free, slots), masks| {
            (free.saturating_add(masks.free_slots()), slots.saturating_add(masks.slots()))
        })
    }

    /// Claim every free slot of every chunk; the claims, to give back.
    fn claim_all(&self) -> Vec<(usize, usize)> {
        self.chunk_masks()
            .enumerate()
            .flat_map(|(at, masks)| {
                (0..masks.slots())
                    .filter(move |slot| masks.claim(*slot))
                    .map(move |slot| (at, slot))
            })
            .collect()
    }

    /// Give back claims of [`Self::claim_all`].
    fn unloan_all(&self, claims: &[(usize, usize)]) {
        let masks: Vec<_> = self.chunk_masks().collect();
        for (at, slot) in claims {
            masks[*at].unloan(*slot);
        }
    }
}

/// An endpoint whose stream was removed under it (its entry reclaimed) and made again at the
/// same path by another endpoint does not remove the new stream when it drops (review 5).
#[test]
fn an_endpoint_does_not_remove_a_stream_made_again_at_its_path() {
    let transport = Transport::with_name(&unique_name("remade_drop")).expect("transport");
    let topic = format!("/{}", unique_name("remade_drop"));
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data");
    let reclaim = |control: &crate::control::Control, publisher: Option<usize>, index: usize| {
        let registry = crate::registry::Registry::lock(
            crate::domain::directory().expect("the domain"),
            crate::registry::Access::Write,
        )
        .expect("the lock");
        match publisher {
            Some(entry) => {
                control.set_publisher_state(&registry, entry, crate::layout::PortState::Free);
            }
            None => control.remove_subscriber(&registry, index),
        }
        std::fs::remove_dir_all(control.directory()).expect("the stream goes");
    };
    let subscriber = transport.subscribe(&spec).expect("a subscriber");
    subscriber.with_entry(|control, index| reclaim(control, None, index)).expect("an entry");
    let publisher = transport.publish(&spec).expect("a publisher makes the stream again");
    let directory = publisher.shared().control.directory().to_path_buf();
    drop(subscriber);
    assert!(directory.join("ctl").exists(), "the subscriber left the new stream");
    let shared = std::sync::Arc::clone(publisher.shared());
    reclaim(&shared.control, Some(shared.entry), 0);
    drop(shared);
    let again = transport.subscribe(&spec).expect("a subscriber makes it again");
    drop(publisher);
    assert!(directory.join("ctl").exists(), "the publisher left the new stream");
    drop(again);
}
