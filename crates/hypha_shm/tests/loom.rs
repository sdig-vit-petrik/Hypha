//! Loom model checks of the lock-free parts of the transport: the ring (SHM-R1..R4) and
//! the slot masks (SHM-P1..P4). Loom runs each model under every interleaving of its
//! threads, within a preemption bound, and lets a Relaxed or Acquire load return any
//! store the memory model allows.
//!
//! The modules are compiled again here, with `crate::atomic` bound to loom's atomics.
//! Payload bytes are modelled two ways. A Relaxed atomic word shows a missing
//! Release/Acquire edge as a stale read. A loom `UnsafeCell` marks each access, and
//! loom fails the model when a write and a read of it are not ordered by
//! happens-before: that catches a slot reused while a reader still reads it (SHM-P3),
//! which no value check can, since loom never lets a load read a later store. The
//! cell is only marked, never dereferenced, so no `unsafe` is needed. Run with
//! `scripts/loom.sh`.
#![cfg(loom)]
#![expect(clippy::expect_used, reason = "a failed check stops the model with its message")]

/// Loom's atomics in place of `core`'s, for the modules below.
mod atomic {
    pub(crate) use loom::sync::atomic::{AtomicU64, Ordering};
}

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
use ring::{Ring, ring_words};

/// The model runner: a preemption bound of 3 finds the known classes of ordering bug
/// and keeps a run to seconds.
fn model(body: impl Fn() + Sync + Send + 'static) {
    let mut builder = loom::model::Builder::new();
    builder.preemption_bound = Some(3);
    builder.check(body);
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
