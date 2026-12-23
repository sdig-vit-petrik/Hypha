//! Which samples read in place keep their transport slot (#255), decided on fake slots:
//! a spent sample gives its slot back, the value of a `Latest` binding and the newest sample
//! stay, and the oldest is copied out for a receive that finds no slot free.

use std::sync::Arc;

use hypha_cycle::{
    BindingCapture, BindingOptions, CaptureMode, CycleHistory, InputVerdict, PinLedger,
    PinnedBytes, PinnedPayload, QueueOverflowPolicy, SampleOrigin, SamplePayload,
};

struct Slot(Vec<u8>);

impl PinnedBytes for Slot {
    fn bytes(&self) -> &[u8] {
        &self.0
    }
}

/// `count` samples in place, tracked oldest first; each holds its index as its byte.
fn pinned(ledger: &mut PinLedger, count: u8) -> Vec<Arc<PinnedPayload>> {
    (0..count)
        .map(|index| {
            let pin = PinnedPayload::new(Box::new(Slot(vec![index])));
            ledger.track(&pin);
            pin
        })
        .collect()
}

fn bytes(pin: &Arc<PinnedPayload>) -> Vec<u8> {
    SamplePayload::pinned(Arc::clone(pin)).to_vec()
}

#[test]
fn a_sample_every_queued_binding_took_gives_its_slot_back_and_reads_as_no_bytes() {
    let mut ledger = PinLedger::default();
    let pins = pinned(&mut ledger, 2);
    SamplePayload::pinned(Arc::clone(&pins[0])).mark_taken();
    ledger.release_spent(None, 1);
    assert_eq!(ledger.in_place(), 1);
    assert!(!pins[0].in_place() && bytes(&pins[0]).is_empty(), "released, not copied");
    assert!(pins[1].in_place(), "not taken yet");
}

#[test]
fn a_sample_is_spent_only_once_every_queued_binding_took_it() {
    let mut ledger = PinLedger::default();
    let pins = pinned(&mut ledger, 1);
    SamplePayload::pinned(Arc::clone(&pins[0])).mark_taken();
    ledger.release_spent(None, 2);
    assert!(pins[0].in_place(), "one of two bindings took it");
    SamplePayload::pinned(Arc::clone(&pins[0])).mark_taken();
    ledger.release_spent(None, 2);
    assert!(!pins[0].in_place());
}

#[test]
fn the_newest_sample_stays_for_a_latest_binding_that_reads_it_next() {
    for (newest_is_read, kept) in [(true, true), (false, false)] {
        let mut ledger = PinLedger::default();
        let pins = pinned(&mut ledger, 1);
        // No queued binding: every sample is taken by all of them.
        ledger.release_spent(pins.last().filter(|_| newest_is_read), 0);
        assert_eq!(pins[0].in_place(), kept);
    }
}

/// The value of a `Latest` binding keeps its bytes until the binding holds a newer value: a
/// newer sample that is late, or that a reader rejects, is none (cycles.md §6.1).
#[test]
fn the_value_of_a_latest_binding_keeps_its_bytes_until_a_newer_one_replaces_it() {
    let options = BindingOptions {
        mode: CaptureMode::Latest,
        silence_nanos: 50,
        max_samples_per_iteration: 1,
        overflow_policy: QueueOverflowPolicy::DropOldest,
    };
    let mut ledger = PinLedger::default();
    let mut history = CycleHistory::new(8).expect("a history");
    let mut binding = BindingCapture::new(&history, CaptureMode::Latest, 1).expect("a binding");
    // (byte, sent, captured, rejected by the reader, verdict, the value after it)
    let samples = [
        (1, 100, 100, false, InputVerdict::Usable, 1),
        (2, 110, 200, false, InputVerdict::Stale, 1), // late
        (3, 210, 210, true, InputVerdict::Stale, 1),  // does not decode
        (4, 220, 220, false, InputVerdict::Usable, 4),
        (5, 230, 230, true, InputVerdict::Usable, 4),
    ];
    for (byte, sent, captured, rejected, verdict, value) in samples {
        let newest = history.samples().back().and_then(|sample| sample.payload.as_pinned());
        ledger.release_spent(newest, 0);
        let pin = PinnedPayload::new(Box::new(Slot(vec![byte])));
        ledger.track(&pin);
        let sequence = history.push_pinned(pin, sent, sent, SampleOrigin::default());
        binding.capture(&history, options, captured);
        if rejected {
            assert!(history.reject(sequence));
            binding.reject(&history, sequence);
        }
        assert_eq!(binding.verdict, verdict, "sample {byte}");
        let held = binding.held().expect("a value");
        assert_eq!(held.payload.to_vec(), [value], "after sample {byte}");
        assert!(ledger.in_place() <= 3, "the value, the newest and the one before it");
    }
    drop((binding, history));
    ledger.release_spent(None, 0);
    assert!(ledger.is_empty(), "nothing holds a slot");
}

#[test]
fn the_oldest_sample_in_place_is_copied_out_first_and_keeps_its_bytes() {
    let mut ledger = PinLedger::default();
    let pins = pinned(&mut ledger, 3);
    assert!(pins[0].release(), "gone before");
    for (left, copied) in [(1, 1), (0, 2)] {
        assert!(ledger.copy_oldest());
        assert_eq!(ledger.in_place(), left);
        assert!(!pins[copied].in_place());
        assert_eq!(bytes(&pins[copied]), [u8::try_from(copied).expect("small")]);
    }
    assert!(!ledger.copy_oldest(), "none is in place");
    assert!(ledger.is_empty());
}

#[test]
fn a_dropped_or_already_copied_sample_leaves_the_ledger() {
    let mut ledger = PinLedger::default();
    let mut pins = pinned(&mut ledger, 3);
    assert!(pins[1].copy_out());
    pins.remove(0);
    assert_eq!(ledger.in_place(), 1);
    ledger.release_spent(None, 1);
    assert!(pins[1].in_place());
}

/// A payload equals another with the same bytes, in place or copied, and the same pin is
/// equal without reading it; its debug form shows only its length (#193).
#[test]
fn payloads_compare_by_bytes_and_print_their_length() {
    let pin = PinnedPayload::new(Box::new(Slot(vec![7, 8])));
    let in_place = SamplePayload::pinned(Arc::clone(&pin));
    assert_eq!(in_place, SamplePayload::pinned(pin));
    let mut history = hypha_cycle::CycleHistory::new(1).expect("a history");
    history.push(&[7, 8], 0, 0);
    let copied = history.samples()[0].payload.clone();
    assert_eq!(in_place, copied);
    assert_ne!(copied, SamplePayload::default());
    assert_eq!(SamplePayload::default().to_vec(), Vec::<u8>::new());
    assert_eq!(format!("{in_place:?}"), "SamplePayload(2)");
}

/// A slot goes back once: the second copy or release finds the bytes already gone from it.
#[test]
fn a_slot_given_back_cannot_be_given_back_again() {
    let copied = PinnedPayload::new(Box::new(Slot(vec![1, 2])));
    assert!(copied.copy_out());
    assert!(!copied.copy_out() && !copied.release());
    assert_eq!(bytes(&copied), [1, 2], "the copy stays readable");

    let released = PinnedPayload::new(Box::new(Slot(vec![3])));
    assert!(released.release());
    assert!(!released.release() && !released.copy_out());
    assert!(bytes(&released).is_empty());
}

#[test]
fn only_a_payload_read_in_place_names_its_pin() {
    let pin = PinnedPayload::new(Box::new(Slot(vec![5])));
    let pinned = SamplePayload::pinned(Arc::clone(&pin));
    assert!(pinned.as_pinned().is_some_and(|held| Arc::ptr_eq(held, &pin)));
    assert!(SamplePayload::default().as_pinned().is_none());
}
