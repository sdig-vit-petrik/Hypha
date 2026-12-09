//! Reader-order and concurrent-sender loom models (`docs/architecture/shm-transport.md` §6.5, §6.6).

use loom::sync::Arc;
use loom::sync::atomic::Ordering;
use loom::thread;

use super::atomic::AtomicU64;
use super::ring::{Ring, Taken, ring_words, take_in_order};
use super::{model, words};

/// The slot of an entry [`take`] skips, as a frame sent before the subscriber.
const HISTORY: u64 = 9;

/// One receive of the models below, as `StreamReader::receive` makes it: `take_in_order`
/// over ports of the publishers `publishers`, with no reader at its borrow limit. The port it
/// took from.
fn take(rings: &[Arc<Vec<AtomicU64>>], publishers: &[u64]) -> Option<usize> {
    let ring = |at: usize| Ring::new(rings.get(at).expect("a port")).expect("ring");
    match take_in_order(
        publishers,
        &[],
        2,
        |at| !ring(at).is_empty(),
        |_| false,
        |at| ring(at).pop().map(|slot| (slot != HISTORY).then_some(at)),
    ) {
        Taken::Entry(at) => Some(at),
        Taken::Empty | Taken::AtLimit => None,
    }
}

/// A growth (§6.5): a frame goes out on the old port under the port's lock unless the port
/// is retired, and the frame that grew the pool goes out on the new port after the
/// retirement. The reader takes with `take_in_order`, as `StreamReader::receive` does: it
/// never reads the new port's frame before the old port's, wherever the sends fall in its
/// scan (#743). A reader that took the first ring with an entry, with no second look,
/// fails this model.
#[test]
fn order_a_frame_of_a_retired_port_is_read_before_its_successors() {
    model(|| {
        let rings: Arc<Vec<_>> = Arc::new((0..2).map(|_| words(ring_words(2))).collect());
        let retired = Arc::new(loom::sync::Mutex::new(false));
        let (early_rings, early_retired) = (Arc::clone(&rings), Arc::clone(&retired));
        let early = thread::spawn(move || {
            let retired = early_retired.lock().expect("the port's lock");
            if !*retired {
                let old = early_rings.first().expect("the old port");
                Ring::new(old).expect("ring").push(2, 0, |_| {});
            }
        });
        let reader_rings = Arc::clone(&rings);
        let reader = thread::spawn(move || {
            let take = || take(&reader_rings, &[1, 1]);
            [take(), take()].into_iter().flatten().collect::<Vec<_>>()
        });
        *retired.lock().expect("the port's lock") = true;
        Ring::new(rings.get(1).expect("the new port")).expect("ring").push(2, 0, |_| {});
        early.join().expect("the early sender");
        let mut read = reader.join().expect("the reader");
        read.extend(std::iter::from_fn(|| take(&rings, &[1, 1])));
        assert!(read.windows(2).all(|pair| pair.first() <= pair.get(1)), "read {read:?}");
    });
}

/// A publisher sends a frame on its old port (0), then one on its new port (2), while the
/// reader skips a frame of another publisher's port (1) between them in id order, as history.
/// The reader reads port 0's frame first, wherever the sends fall in its receive. A reader
/// that went on from the port it skipped, with no look back, read port 2's frame first:
/// the kill storm met it on Linux (#743).
#[test]
fn order_a_skipped_entry_lets_no_later_port_pass_an_earlier_one() {
    model(|| {
        let rings: Arc<Vec<_>> = Arc::new((0..3).map(|_| words(ring_words(2))).collect());
        let push = |at: usize, slot| {
            Ring::new(rings.get(at).expect("a port")).expect("ring").push(2, slot, |_| {});
        };
        push(1, HISTORY);
        let reader_rings = Arc::clone(&rings);
        let reader = thread::spawn(move || take(&reader_rings, &[1, 2, 1]));
        push(0, 0);
        push(2, 0);
        let mut read: Vec<usize> = reader.join().expect("the reader").into_iter().collect();
        read.extend(std::iter::from_fn(|| take(&rings, &[1, 2, 1])));
        assert_eq!(read.len(), 2, "read {read:?}");
        assert!(read.windows(2).all(|pair| pair.first() < pair.get(1)), "read {read:?}");
    });
}

/// Two threads send on one publisher at once (#743): each assigns its sequence number at
/// commit time inside `Port::deliver`'s `PortSync` lock right before pushing to the ring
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
