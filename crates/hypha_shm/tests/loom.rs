//! Loom model checks of the lock-free parts of the transport: the ring (SHM-R1..R4), the
//! slot masks (SHM-P1..P4), the wake-up flag (SHM-W1, W2), the lock-free reads of the
//! table entries, the order of a reader across a growth and the replay of a latched slot. Loom runs each model under every interleaving of its
//! threads and lets a Relaxed or Acquire load return any store the memory model allows.
//!
//! The modules are compiled again here, with `crate::atomic` bound to loom's atomics.
//! Payload bytes are modelled two ways. A Relaxed atomic word shows a missing
//! Release/Acquire edge as a stale read. A loom `UnsafeCell` marks each access, and
//! loom fails the model when a write and a read of it are not ordered by
//! happens-before: that catches a slot reused while a reader still reads it (SHM-P3),
//! which no value check can, since loom never lets a load read a later store. The
//! cell is only marked, never dereferenced, so no `unsafe` is needed. Run with
//! `scripts/loom.sh`.
//!
//! Loom orders a store against the last access of its atomic only. A push reads the tail
//! it then stores, so a load made earlier by another thread is hidden behind that read
//! and never reordered. A model that checks a pop against a push therefore pops on a
//! spawned thread and pushes first, on the main thread: with the pop on the main thread
//! it passes on one interleaving (#743).
#![cfg(loom)]
#![expect(clippy::expect_used, reason = "a failed check stops the model with its message")]

/// Loom's atomics in place of `core`'s, for the modules below.
mod atomic {
    pub(crate) use loom::sync::atomic::{AtomicU64, Ordering};
}

#[path = "../src/layout.rs"]
#[allow(dead_code, reason = "the models use part of the module")]
mod layout;
#[path = "../src/masks.rs"]
#[allow(dead_code, reason = "the models use part of the module")]
mod masks;
#[path = "../src/ring.rs"]
#[allow(dead_code, reason = "the models use part of the module")]
mod ring;

use atomic::{AtomicU64, Ordering};
use loom::cell::UnsafeCell;
use loom::sync::Arc;
use loom::thread;
use masks::{Masks, words_per_slot};
use ring::{Ring, first_in_order, ring_words};

/// The model runner. No preemption bound: each model is small enough that loom runs every
/// interleaving it can produce, in seconds. `LOOM_MAX_PREEMPTIONS` sets a bound.
fn model(body: impl Fn() + Sync + Send + 'static) {
    loom::model::Builder::new().check(body);
}

fn words(count: usize) -> Arc<Vec<AtomicU64>> {
    Arc::new((0..count).map(|_| AtomicU64::new(0)).collect())
}

/// SHM-R1, SHM-R2, SHM-R4: a publisher pushes into a full ring while the subscriber
/// pops. Every index is popped or evicted exactly once, the pops keep their order, and
/// the drop counter matches the evictions.
#[test]
fn ring_every_entry_is_taken_once() {
    const PUSHES: u64 = 4;
    model(|| {
        let ring_words_ = words(ring_words(2));
        let consumer_words = Arc::clone(&ring_words_);
        let consumer = thread::spawn(move || {
            let ring = Ring::new(&consumer_words).expect("ring");
            [ring.pop(), ring.pop()].into_iter().flatten().collect::<Vec<_>>()
        });
        let ring = Ring::new(&ring_words_).expect("ring");
        let mut evicted = Vec::new();
        for slot in 0..PUSHES {
            ring.push(2, slot, |old| evicted.push(old));
        }
        let popped = consumer.join().expect("consumer");
        let mut rest = Vec::new();
        while let Some(slot) = ring.pop() {
            rest.push(slot);
        }
        assert!(popped.windows(2).all(|pair| pair.first() < pair.get(1)), "order kept");
        assert_eq!(ring.drops(), u64::try_from(evicted.len()).expect("count"), "SHM-R4");
        let mut all: Vec<u64> = popped.into_iter().chain(rest).chain(evicted).collect();
        all.sort_unstable();
        assert_eq!(all, (0..PUSHES).collect::<Vec<_>>(), "SHM-R1: each taken exactly once");
    });
}

/// A push into a full ring of two entries evicts one and appends one: the ring holds an
/// entry at every moment. A pop that reads `head` before the push and `tail` after it must
/// not take the ring for an empty or a corrupt one, and `is_empty` must say no (#743). A
/// ring of one entry is no model of this: it is empty between the eviction and the append.
#[test]
fn ring_a_full_ring_is_never_seen_empty_while_a_push_evicts() {
    model(|| {
        let shared = words(ring_words(2));
        let ring = Ring::new(&shared).expect("ring");
        ring.push(2, 0, |_| {});
        ring.push(2, 1, |_| {});
        let consumer_words = Arc::clone(&shared);
        let consumer = thread::spawn(move || {
            let ring = Ring::new(&consumer_words).expect("ring");
            (ring.is_empty(), ring.pop())
        });
        ring.push(2, 2, |_| {});
        let (empty, popped) = consumer.join().expect("consumer");
        assert!(!empty, "the ring held an entry at every moment");
        assert!(popped.is_some(), "and the pop took one");
    });
}

/// SHM-R3: the payload written before a push is the one the subscriber reads after
/// the pop. Each push names a slot of its own, so only the push/pop ordering can make
/// the read correct.
#[test]
fn ring_a_popped_slot_shows_its_payload() {
    const PUSHES: u64 = 3;
    model(|| {
        let ring_words_ = words(ring_words(2));
        let payload = words(usize::try_from(PUSHES).expect("count"));
        let (consumer_words, consumer_payload) = (Arc::clone(&ring_words_), Arc::clone(&payload));
        let consumer = thread::spawn(move || {
            let ring = Ring::new(&consumer_words).expect("ring");
            for _ in 0..2 {
                if let Some(slot) = ring.pop() {
                    let word = consumer_payload
                        .get(usize::try_from(slot).expect("slot"))
                        .expect("payload word");
                    assert_eq!(word.load(Ordering::Relaxed), slot + 100, "SHM-R3");
                }
            }
        });
        let ring = Ring::new(&ring_words_).expect("ring");
        for slot in 0..PUSHES {
            payload
                .get(usize::try_from(slot).expect("slot"))
                .expect("payload word")
                .store(slot + 100, Ordering::Relaxed);
            ring.push(2, slot, |_| {});
        }
        consumer.join().expect("consumer");
    });
}

/// A ring set up again for a new subscriber generation (`reset`, as the publisher's
/// subscriber sync does): the new subscriber sees the new generation only together with
/// the emptied ring, so it never pops an entry left for the old generation, and it pops
/// the entry pushed for it.
#[test]
fn ring_a_new_generation_sees_only_its_own_entries() {
    const OLD: [u64; 2] = [7, 8];
    const NEW: u64 = 1;
    model(|| {
        let ring_words_ = words(ring_words(2));
        let ring = Ring::new(&ring_words_).expect("ring");
        ring.reset(1);
        for slot in OLD {
            ring.push(2, slot, |_| {});
        }
        let sub_words = Arc::clone(&ring_words_);
        let subscriber = thread::spawn(move || {
            let ring = Ring::new(&sub_words).expect("ring");
            if ring.generation() != 2 || ring.is_empty() {
                return Vec::new();
            }
            [ring.pop(), ring.pop()].into_iter().flatten().collect::<Vec<_>>()
        });
        ring.reset(2);
        ring.push(2, NEW, |_| {});
        let popped = subscriber.join().expect("subscriber");
        assert!(popped.iter().all(|slot| *slot == NEW), "no entry of the old generation");
        let rest: Vec<u64> = std::iter::from_fn(|| ring.pop()).collect();
        assert_eq!(popped.len() + rest.len(), 1, "the new entry is taken once");
    });
}

/// SHM-P1..P3 with the ring, one subscriber slot: the subscriber's bit and the loan bit
/// share a mask word.
#[test]
fn masks_a_slot_is_reused_only_after_its_holder_let_go() {
    slot_reuse(1);
}

/// SHM-P3 when the subscriber's bit (word 0) and the loan bit (word 1) lie in different
/// mask words: only the Acquire read of the zero mask orders the reuse after the
/// holder's Release clear.
#[test]
fn masks_a_slot_is_reused_only_after_its_holder_let_go_across_words() {
    slot_reuse(65);
}

/// One slot of a stream of `subscribers` subscriber slots is sent to subscriber 0, read
/// and freed, then claimed and sent again. The subscriber always reads the payload of
/// the message it popped, the publisher's next write of the slot happens after the
/// subscriber's read of it, and the slot ends free.
fn slot_reuse(subscribers: usize) {
    const SUBSCRIBER: usize = 0;
    model(move || {
        let mask_words = words(words_per_slot(subscribers));
        let ring_words_ = words(ring_words(2));
        let payload = words(1);
        let bytes = Arc::new(UnsafeCell::new(0_u64));
        let (sub_masks, sub_ring, sub_payload, sub_bytes) = (
            Arc::clone(&mask_words),
            Arc::clone(&ring_words_),
            Arc::clone(&payload),
            Arc::clone(&bytes),
        );
        let subscriber = thread::spawn(move || {
            let masks = Masks::new(&sub_masks, subscribers).expect("masks");
            let ring = Ring::new(&sub_ring).expect("ring");
            let mut seen = Vec::new();
            for _ in 0..2 {
                if let Some(slot) = ring.pop() {
                    let slot = usize::try_from(slot).expect("slot");
                    let word = sub_payload.get(slot).expect("payload word");
                    seen.push(word.load(Ordering::Relaxed));
                    sub_bytes.with(|_| ());
                    assert!(masks.clear(slot, SUBSCRIBER), "SHM-P2: the holder's bit was set");
                }
            }
            seen
        });
        let masks = Masks::new(&mask_words, subscribers).expect("masks");
        let ring = Ring::new(&ring_words_).expect("ring");
        let word = payload.first().expect("payload word");
        let mut sent = 0_u64;
        for message in [1_u64, 2] {
            if !masks.claim(0) {
                continue;
            }
            bytes.with_mut(|_| ());
            word.store(message, Ordering::Relaxed);
            masks.hand_over(0, [SUBSCRIBER], false);
            ring.push(2, 0, |old| {
                let old = usize::try_from(old).expect("slot");
                masks.clear(old, SUBSCRIBER);
            });
            sent = message;
        }
        let seen = subscriber.join().expect("subscriber");
        while let Some(slot) = ring.pop() {
            masks.clear(usize::try_from(slot).expect("slot"), SUBSCRIBER);
        }
        assert!(seen.windows(2).all(|pair| pair.first() < pair.get(1)), "in order, no repeat");
        assert!(seen.iter().all(|message| (1..=sent).contains(message)), "only sent payloads");
        assert!(masks.is_free(0), "SHM-P2: the slot ends free");
    });
}

/// SHM-P4: the publisher reclaims a dead subscriber's bit while a live subscriber
/// clears its own bit in the same word. Neither clear is lost, and only the dead
/// subscriber's slot is counted.
#[test]
fn masks_a_reclaim_does_not_lose_a_concurrent_clear() {
    model(|| {
        let mask_words = words(words_per_slot(2));
        let masks = Masks::new(&mask_words, 2).expect("masks");
        assert!(masks.claim(0));
        masks.hand_over(0, [0, 1], false);
        let live_words = Arc::clone(&mask_words);
        let live = thread::spawn(move || {
            let masks = Masks::new(&live_words, 2).expect("masks");
            assert!(masks.clear(0, 0), "the live subscriber held the slot");
        });
        assert_eq!(masks.reclaim(1), 1, "the dead subscriber held one slot");
        live.join().expect("live subscriber");
        assert!(masks.is_free(0), "both bits are gone");
    });
}

/// SHM-W1, SHM-W2: a publisher pushes and wakes while a `WaitSet` reads its wait word and
/// takes the pending flag. The flag steps are those of `Waker::wake_entry` (`wake.rs`) and
/// `Listener::take` (`waitset.rs`); the wait word is a counter. Every push is
/// either seen by the scan or changes the word after the read, so the next wait on the
/// value read returns: no wake-up is lost.
#[test]
fn wake_a_push_is_seen_by_the_scan_or_changes_the_word_after_the_read() {
    model(|| {
        let ring_words_ = words(ring_words(2));
        let flags = Arc::new((AtomicU64::new(0), AtomicU64::new(0)));
        let (publisher_words, publisher_flags) = (Arc::clone(&ring_words_), Arc::clone(&flags));
        let publisher = thread::spawn(move || {
            let ring = Ring::new(&publisher_words).expect("ring");
            let (pending, word) = &*publisher_flags;
            for slot in 0..2 {
                ring.push(2, slot, |_| {});
                if pending.swap(1, Ordering::AcqRel) == 0 {
                    word.fetch_add(1, Ordering::AcqRel);
                }
            }
        });
        let ring = Ring::new(&ring_words_).expect("ring");
        let (pending, word) = &*flags;
        let mut popped = Vec::new();
        // One turn of the WaitSet: the word first, then the flag (SHM-W2).
        let seen = word.load(Ordering::Acquire);
        if pending.swap(0, Ordering::AcqRel) != 0 {
            popped.extend(std::iter::from_fn(|| ring.pop()));
        }
        publisher.join().expect("publisher");
        // The wait on `seen` returns at once when the word moved on.
        let rung = word.load(Ordering::Acquire) != seen;
        assert!(
            ring.is_empty() || rung,
            "entries left with no ring to end the next wait (popped {popped:?})"
        );
    });
}

/// SHM-P2, SHM-P3 with two subscribers: the publisher hands one slot to both, each pops it
/// from its own ring, reads it and lets it go, while the publisher waits to write the slot
/// again. It claims the slot only after both reads, and the slot ends free.
#[test]
fn masks_a_slot_of_two_subscribers_is_reused_only_after_both_let_go() {
    model(|| {
        let mask_words = words(words_per_slot(2));
        let rings: Vec<_> = (0..2).map(|_| words(ring_words(2))).collect();
        let bytes = Arc::new(UnsafeCell::new(0_u64));
        let masks = Masks::new(&mask_words, 2).expect("masks");
        assert!(masks.claim(0));
        bytes.with_mut(|_| ());
        masks.hand_over(0, [0, 1], false);
        for ring in &rings {
            Ring::new(ring).expect("ring").push(2, 0, |_| {});
        }
        let readers: Vec<_> = rings
            .iter()
            .enumerate()
            .map(|(holder, ring)| {
                let (ring, mask_words, bytes) =
                    (Arc::clone(ring), Arc::clone(&mask_words), Arc::clone(&bytes));
                thread::spawn(move || {
                    let masks = Masks::new(&mask_words, 2).expect("masks");
                    let slot = Ring::new(&ring).expect("ring").pop().expect("the slot");
                    bytes.with(|_| ());
                    assert!(masks.clear(usize::try_from(slot).expect("slot"), holder));
                })
            })
            .collect();
        let reused = masks.claim(0);
        if reused {
            bytes.with_mut(|_| ());
            masks.unloan(0);
        }
        for reader in readers {
            reader.join().expect("subscriber");
        }
        assert!(masks.is_free(0), "SHM-P2: the slot ends free");
    });
}

/// The lock-free read of a subscriber entry while the registry's writer frees it and
/// takes it again for another port: the reader gets the old entry whole, the new entry
/// whole, or none, never a mix of the two.
#[test]
fn entry_a_read_during_a_remove_and_re_add_is_never_a_mix() {
    use layout::subscriber_entry::{Snapshot, free, read, take};
    model(|| {
        let entry = words(8);
        let first = take(&entry, 1, 10, 4, false);
        let old = Snapshot { generation: first, node: 1, port: 10, depth: 4, observer: false };
        let writer_entry = Arc::clone(&entry);
        let writer = thread::spawn(move || {
            free(&writer_entry);
            take(&writer_entry, 2, 20, 8, true)
        });
        let seen = read(&entry);
        let second = writer.join().expect("writer");
        let new = Snapshot { generation: second, node: 2, port: 20, depth: 8, observer: true };
        assert!(seen.is_none() || seen == Some(old) || seen == Some(new), "a torn entry: {seen:?}");
        assert_eq!(read(&entry), Some(new));
    });
}

/// Two publishers of one topic send to one subscriber and wake it through its one pending
/// flag, with the steps of `Waker::wake_entry`, while the `WaitSet` takes its turn. The
/// sender that finds the flag raised rings nothing and relies on the other's ring: every
/// entry is still seen by the scan, or the word moved after the read (SHM-W1, SHM-W2).
#[test]
fn wake_two_senders_on_one_flag_lose_no_wake_up() {
    model(|| {
        let rings: Vec<_> = (0..2).map(|_| words(ring_words(2))).collect();
        let flags = Arc::new((AtomicU64::new(0), AtomicU64::new(0)));
        let senders: Vec<_> = rings
            .iter()
            .map(|ring| {
                let (ring, flags) = (Arc::clone(ring), Arc::clone(&flags));
                thread::spawn(move || {
                    Ring::new(&ring).expect("ring").push(2, 0, |_| {});
                    let (pending, word) = &*flags;
                    if pending.swap(1, Ordering::AcqRel) == 0 {
                        word.fetch_add(1, Ordering::AcqRel);
                    }
                })
            })
            .collect();
        let (pending, word) = &*flags;
        let seen = word.load(Ordering::Acquire);
        if pending.swap(0, Ordering::AcqRel) != 0 {
            for ring in &rings {
                let ring = Ring::new(ring).expect("ring");
                while ring.pop().is_some() {}
            }
        }
        for sender in senders {
            sender.join().expect("sender");
        }
        let left = rings.iter().any(|ring| !Ring::new(ring).expect("ring").is_empty());
        assert!(!left || word.load(Ordering::Acquire) != seen, "an entry left and no ring");
    });
}

/// One receive of the model below: the port `first_in_order` names, with its oldest entry
/// taken.
fn take(rings: &[Arc<Vec<AtomicU64>>]) -> Option<usize> {
    let ring = |at: usize| Ring::new(rings.get(at).expect("a port")).expect("ring");
    let at = first_in_order(0..rings.len(), |at| !ring(at).is_empty())?;
    ring(at).pop().map(|_| at)
}

/// A growth (§6.5): a frame goes out on the old port under the port's lock unless the port
/// is retired, and the frame that grew the pool goes out on the new port after the
/// retirement. The reader takes with `first_in_order`, as `StreamReader::receive` does: it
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
            [take(&reader_rings), take(&reader_rings)].into_iter().flatten().collect::<Vec<_>>()
        });
        *retired.lock().expect("the port's lock") = true;
        Ring::new(rings.get(1).expect("the new port")).expect("ring").push(2, 0, |_| {});
        early.join().expect("the early sender");
        let mut read = reader.join().expect("the reader");
        read.extend(std::iter::from_fn(|| take(&rings)));
        assert!(read.windows(2).all(|pair| pair.first() <= pair.get(1)), "read {read:?}");
    });
}

/// A subscriber lists the publisher table while a growth adds the new port and retires
/// the old one. Each entry it reads is whole, the old port is listed at every moment, and
/// a listing made at the last epoch shows the table as the growth left it: the reader
/// that sees another epoch lists again (`StreamReader::refresh`).
#[test]
fn table_a_listing_during_a_growth_is_whole_and_current_at_its_epoch() {
    use layout::PortState::{Active, Retired};
    use layout::publisher_entry::{read, set_state, take};
    model(|| {
        let table: Arc<Vec<_>> = Arc::new((0..2).map(|_| words(4)).collect());
        let epoch = Arc::new(AtomicU64::new(0));
        take(table.first().expect("entry"), 1, 10);
        let (writer_table, writer_epoch) = (Arc::clone(&table), Arc::clone(&epoch));
        let writer = thread::spawn(move || {
            take(writer_table.get(1).expect("entry"), 1, 11);
            writer_epoch.fetch_add(1, Ordering::AcqRel);
            set_state(writer_table.first().expect("entry"), Retired);
            writer_epoch.fetch_add(1, Ordering::AcqRel);
        });
        let seen = epoch.load(Ordering::Acquire);
        let listed: Vec<_> = table.iter().filter_map(|entry| read(entry)).collect();
        writer.join().expect("writer");
        let last = [(Retired, 1, 10), (Active, 1, 11)];
        assert!(listed.iter().all(|entry| *entry == (Active, 1, 10) || last.contains(entry)));
        assert!(listed.iter().any(|entry| entry.2 == 10), "the old port is always listed");
        if seen == epoch.load(Ordering::Acquire) {
            assert_eq!(listed, last, "a listing at the last epoch is the last table");
        }
    });
}

/// A latched publisher replays its latched slot to a new subscriber (`sync_subscribers`),
/// then sends the next frame, which evicts the replay from a queue of one unless the
/// subscriber took it. The subscriber reads the replayed slot, the new one, or both in
/// that order; the publisher writes the replayed slot again only after the subscriber's
/// read of it, and only the slot latched last stays held.
#[test]
fn latch_a_replayed_slot_is_read_or_evicted_and_freed() {
    const SUBSCRIBER: usize = 0;
    model(|| {
        let mask_words = words(2 * words_per_slot(1));
        let ring_words_ = words(ring_words(2));
        let bytes: Arc<Vec<_>> = Arc::new((0..2).map(|_| UnsafeCell::new(0_u64)).collect());
        let masks = Masks::new(&mask_words, 1).expect("masks");
        assert!(masks.claim(0));
        masks.hand_over(0, [], true);
        let (sub_masks, sub_ring, sub_bytes) =
            (Arc::clone(&mask_words), Arc::clone(&ring_words_), Arc::clone(&bytes));
        let subscriber = thread::spawn(move || {
            let masks = Masks::new(&sub_masks, 1).expect("masks");
            let ring = Ring::new(&sub_ring).expect("ring");
            let mut seen = Vec::new();
            for _ in 0..2 {
                if ring.generation() != 1 {
                    continue;
                }
                if let Some(slot) = ring.pop().and_then(|slot| usize::try_from(slot).ok()) {
                    sub_bytes.get(slot).expect("slot").with(|_| ());
                    assert!(masks.clear(slot, SUBSCRIBER), "the subscriber held the slot");
                    seen.push(slot);
                }
            }
            seen
        });
        let ring = Ring::new(&ring_words_).expect("ring");
        let evict = |old: u64| {
            masks.clear(usize::try_from(old).expect("slot"), SUBSCRIBER);
        };
        // The replay of the latched slot 0 to the subscriber's new generation.
        masks.reclaim(SUBSCRIBER);
        ring.reset(1);
        masks.set(0, SUBSCRIBER);
        ring.push(1, 0, evict);
        // The send of slot 1, as `Port::deliver`: it takes the latch from slot 0.
        assert!(masks.claim(1));
        bytes.get(1).expect("slot").with_mut(|_| ());
        masks.hand_over(1, [SUBSCRIBER], true);
        masks.unlatch(0);
        ring.push(1, 1, evict);
        if masks.claim(0) {
            bytes.first().expect("slot").with_mut(|_| ());
            masks.unloan(0);
        }
        let seen = subscriber.join().expect("subscriber");
        std::iter::from_fn(|| ring.pop()).for_each(evict);
        assert!(seen.windows(2).all(|pair| pair.first() < pair.get(1)), "in order: {seen:?}");
        assert!(masks.is_free(0), "the replayed slot ends free");
        assert!(!masks.is_free(1), "the slot latched last is held");
        masks.unlatch(1);
        assert!(masks.is_free(1), "by the latch alone");
    });
}
