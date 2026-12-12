//! Chunk and concurrent-sender loom models (`docs/architecture/shm-transport.md` §6.5, §6.6).

use loom::cell::UnsafeCell;
use loom::sync::Arc;
use loom::sync::atomic::Ordering;
use loom::thread;

use super::atomic::AtomicU64;
use super::layout::{decode, entry};
use super::masks::{HOLDERS, Holds, Masks, clear_hold, hold_words, pub_flag_words};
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
        let mut holds: Holds<'_> = [None; HOLDERS];
        holds[0] = Some(&region[..]);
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
