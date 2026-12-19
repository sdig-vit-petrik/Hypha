//! Chunk, reader unit and concurrent-sender loom models (`docs/architecture/shm-transport.md`
//! §6.5, §6.6).

use loom::cell::UnsafeCell;
use loom::sync::Arc;
use loom::sync::atomic::Ordering;
use loom::thread;

use super::atomic::AtomicU64;
use super::layout::{decode, entry};
use super::masks::{HOLDERS, Handed, Hold, Holds, Masks, clear_hold, hold_words, pub_flag_words};
use super::ring::{Ring, ring_words};
use super::{model, words};

/// The serial of the chunk of these models.
const SERIAL: u64 = 3;
/// The global index of the chunk's first slot.
const BASE: usize = 64;

/// `SHM-K1`: a chunk is placed (its words written, here a flag that stands for the file and
/// its header) before any ring entry names it. A subscriber that pops the entry finds the
/// chunk and the slot's bytes: the push's `Release` store of `tail` orders them. A push
/// before the placing fails this model.
#[test]
fn chunk_a_popped_entry_names_a_placed_chunk() {
    model(|| {
        let ring = words(ring_words(2));
        let placed = words(1);
        let bytes = Arc::new(UnsafeCell::new(0_u64));
        let (sub_ring, sub_placed, sub_bytes) =
            (Arc::clone(&ring), Arc::clone(&placed), Arc::clone(&bytes));
        let subscriber = thread::spawn(move || {
            let ring = Ring::new(&sub_ring).expect("ring");
            if let Some(popped) = ring.pop() {
                assert_eq!(decode(popped), (SERIAL, BASE), "the entry names the chunk");
                let serial = sub_placed.first().expect("a word").load(Ordering::Relaxed);
                assert_eq!(serial, SERIAL, "SHM-K1: the chunk is placed before its entry");
                sub_bytes.with(|_| ());
            }
        });
        bytes.with_mut(|_| ());
        placed.first().expect("a word").store(SERIAL, Ordering::Relaxed);
        Ring::new(&ring).expect("ring").push(2, entry(SERIAL, BASE), |_| {});
        subscriber.join().expect("subscriber");
    });
}

/// `SHM-K2`: a chunk is released only after `Acquire` reads of zero in its loan bit and in
/// every region's hold bit of its slot. The subscriber pops the slot, reads its bytes and
/// clears its hold bit (`Release`) while the publisher tries to release the chunk: the
/// release (a write of the bytes, as the unmap and a reuse would be) happens after the read
/// or not at all, and a popped entry never names a released chunk. A `Relaxed` hold read at
/// the release, or a release before the read, fails this model.
#[test]
fn chunk_a_release_waits_for_the_hold_of_a_popped_slot() {
    model(|| {
        let flags = words(pub_flag_words(1));
        let region = words(hold_words(BASE + 1));
        let ring = words(ring_words(2));
        let live = words(1);
        let bytes = Arc::new(UnsafeCell::new(0_u64));
        live.first().expect("a word").store(1, Ordering::Relaxed);
        let (sub_region, sub_ring, sub_live, sub_bytes) =
            (Arc::clone(&region), Arc::clone(&ring), Arc::clone(&live), Arc::clone(&bytes));
        let handed = Handed::new(BASE + 1);
        let mut holds: Holds<'_> = [None; HOLDERS];
        holds[0] = Some(Hold { shared: &region[..], handed: &handed });
        let masks = Masks::new(&flags, BASE, 1, &holds).expect("masks");
        assert!(masks.claim(0));
        bytes.with_mut(|_| ());
        masks.hand_over(0, [0], false);
        Ring::new(&ring).expect("ring").push(2, entry(SERIAL, BASE), |_| {});
        let subscriber = thread::spawn(move || {
            let ring = Ring::new(&sub_ring).expect("ring");
            if let Some(popped) = ring.pop() {
                let (_, index) = decode(popped);
                assert_eq!(sub_live.first().expect("a word").load(Ordering::Relaxed), 1, "SHM-K2");
                sub_bytes.with(|_| ());
                assert!(clear_hold(&sub_region, index), "the subscriber held the slot");
            }
        });
        if masks.is_free(0) {
            live.first().expect("a word").store(0, Ordering::Relaxed);
            bytes.with_mut(|_| ());
        }
        subscriber.join().expect("subscriber");
    });
}

/// `SHM-K3`: a reader unit is placed whole (its region and its chunk, here a flag each) before
/// the chunk hint or a ring entry names either. A subscriber that sees the hint move finds its
/// region, and one that pops the latched entry finds its chunk: the hint's `Release` bump and
/// the push's `Release` store of `tail` order them. Bumping the hint before the region is
/// placed, or placing the chunk after the push, fails this model.
#[test]
fn unit_an_admitted_subscriber_finds_its_region_and_its_chunk_placed() {
    model(|| {
        let ring = words(ring_words(2));
        let placed = words(2);
        let hint = words(1);
        let (sub_ring, sub_placed, sub_hint) =
            (Arc::clone(&ring), Arc::clone(&placed), Arc::clone(&hint));
        let subscriber = thread::spawn(move || {
            if sub_hint[0].load(Ordering::Acquire) != 0 {
                assert_eq!(sub_placed[0].load(Ordering::Relaxed), 1, "the region is placed");
            }
            let ring = Ring::new(&sub_ring).expect("ring");
            if ring.generation() == GENERATION
                && let Some(popped) = ring.pop()
            {
                assert_eq!(decode(popped), (SERIAL, BASE));
                assert_eq!(sub_placed[1].load(Ordering::Relaxed), 1, "the chunk is placed");
            }
        });
        placed[0].store(1, Ordering::Relaxed);
        placed[1].store(1, Ordering::Relaxed);
        let ring = Ring::new(&ring).expect("ring");
        ring.reset(GENERATION);
        ring.push(2, entry(SERIAL, BASE), |_| {});
        hint[0].fetch_add(1, Ordering::AcqRel);
        subscriber.join().expect("subscriber");
    });
}

/// The subscriber generation of the unit models.
const GENERATION: u64 = 2;

/// The region file of subscriber generation `generation` of one slot, as an index into the
/// files of a model: a region is named by its slot and its generation.
const fn region_of(generation: u64) -> usize {
    if generation == GENERATION { 1 } else { 0 }
}

/// Regions named by generation: the publisher releases the region of the subscriber of
/// generation 1 that left (its unmap, a write) while the subscriber of generation 2 of the same
/// slot reads the region it opened once the hint moved. They are two files, so the release
/// never races the read; a region named by its slot alone (one file for both) fails this model.
#[test]
fn unit_a_new_generation_never_reads_the_region_being_released() {
    model(|| {
        let regions = Arc::new([UnsafeCell::new(0_u64), UnsafeCell::new(0_u64)]);
        let hint = words(1);
        let (sub_regions, sub_hint) = (Arc::clone(&regions), Arc::clone(&hint));
        let subscriber = thread::spawn(move || {
            if sub_hint[0].load(Ordering::Acquire) != 0 {
                sub_regions[region_of(GENERATION)].with(|_| ());
            }
        });
        regions[region_of(GENERATION)].with_mut(|_| ());
        hint[0].fetch_add(1, Ordering::AcqRel);
        regions[region_of(1)].with_mut(|_| ());
        subscriber.join().expect("subscriber");
    });
}

/// Two threads send on one publisher at once (#743): each assigns its sequence number at
/// commit time inside the port's lock right before pushing to the ring
/// (`Loan::send_frame_sequenced`). Both frames always arrive in strict ascending sequence
/// order `[1, 2]`. Taking the sequence number before locking fails this model with `[2, 1]`.
#[test]
fn order_concurrent_senders_commit_in_monotonic_sequence_order() {
    model(|| {
        let ring = words(ring_words(4));
        let counter = Arc::new(AtomicU64::new(0));
        let port_sync = Arc::new(loom::sync::Mutex::new(()));
        let spawn_sender = || {
            let (ring, counter, port_sync) =
                (Arc::clone(&ring), Arc::clone(&counter), Arc::clone(&port_sync));
            thread::spawn(move || {
                let _guard = port_sync.lock().expect("port sync");
                let seq = counter.fetch_add(1, Ordering::Relaxed) + 1;
                Ring::new(&ring).expect("ring").push(4, seq, |_| {});
            })
        };
        let (a, b) = (spawn_sender(), spawn_sender());
        a.join().expect("sender a");
        b.join().expect("sender b");
        let ring = Ring::new(&ring).expect("ring");
        let read: Vec<u64> = std::iter::from_fn(|| ring.pop()).collect();
        assert_eq!(read, [1, 2], "commit-time sequencing always delivers [1, 2]");
    });
}
