//! Loom models of a reader's order (#743): across a growth, past a skipped entry, and
//! for two threads that send on one publisher. Run with `scripts/loom.sh`.

use loom::sync::Arc;
use loom::thread;

use super::atomic::{AtomicU64, Ordering};
use super::ring::{Ring, Taken, ring_words, take_in_order};
use super::{model, words};

/// The slot of an entry [`take`] skips, as a frame sent before the subscriber.
const HISTORY: u64 = 9;

/// One receive of the models below, as `StreamReader::receive` makes it: `take_in_order`
/// over ports of the nodes `nodes`, with no reader at its borrow limit. The port it took from.
fn take(rings: &[Arc<Vec<AtomicU64>>], nodes: &[u64]) -> Option<usize> {
    let ring = |at: usize| Ring::new(rings.get(at).expect("a port")).expect("ring");
    match take_in_order(
        nodes,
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

/// A node sends a frame on its old port (0), then one on its new port (2), while the
/// reader skips a frame of another node's port (1) between them in id order, as history.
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

/// Two threads send on one publisher at once (#743). Each claims the publisher's numbering,
/// as `hypha_node::loan::Sequence` does, takes its number and pushes under the port's lock,
/// then releases the claim. A send that finds the claim held is refused. Every frame that
/// reaches the ring is in the order of its number. Without the claim, loom finds the
/// reader reading `[1, 0]`, and the frame checks drop frame 0.
#[test]
fn order_a_claimed_send_keeps_the_numbers_of_two_sending_threads_in_order() {
    model(|| {
        let ring = words(ring_words(4));
        let last = Arc::new(AtomicU64::new(0));
        let sending = Arc::new(loom::sync::atomic::AtomicBool::new(false));
        let port = Arc::new(loom::sync::Mutex::new(()));
        let sender = || {
            let (ring, last, sending, port) =
                (Arc::clone(&ring), Arc::clone(&last), Arc::clone(&sending), Arc::clone(&port));
            thread::spawn(move || {
                if sending.swap(true, Ordering::Acquire) {
                    return false;
                }
                let number = last.load(Ordering::Relaxed) + 1;
                last.store(number, Ordering::Relaxed);
                {
                    let _port = port.lock().expect("the port's lock");
                    Ring::new(&ring).expect("ring").push(4, number, |_| {});
                }
                sending.store(false, Ordering::Release);
                true
            })
        };
        let (a, b) = (sender(), sender());
        let sent = [a.join().expect("sender a"), b.join().expect("sender b")];
        let ring = Ring::new(&ring).expect("ring");
        let read: Vec<u64> = std::iter::from_fn(|| ring.pop()).collect();
        assert!(sent.iter().any(|sent| *sent), "one send always goes out");
        assert_eq!(read.len(), sent.iter().filter(|sent| **sent).count(), "read {read:?}");
        assert!(read.windows(2).all(|pair| pair.first() < pair.get(1)), "read {read:?}");
    });
}
