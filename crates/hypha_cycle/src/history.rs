//! Bounded owned sample history shared by independent cycle bindings.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

mod pins;
pub use pins::PinLedger;

/// The bytes of one sample a transport holds where they arrived, read there.
pub trait PinnedBytes: Send {
    /// The message bytes.
    fn bytes(&self) -> &[u8];
}

/// Where the bytes of a pinned sample are: in place, copied out, or given back.
enum PinState {
    InPlace(Box<dyn PinnedBytes>),
    Copied(Vec<u8>),
    Released,
}

/// The bytes of one sample read in place, in the transport's slot, until the transport
/// needs the slot back: then they are copied ([`PinnedPayload::copy_out`]), or, for a sample
/// no reader takes again, given back ([`PinnedPayload::release`]). Readers that hold a
/// pointer to the bytes are done before either: both run between steps.
pub struct PinnedPayload {
    state: Mutex<PinState>,
    /// The queued bindings that took the sample (examined it), each once.
    taken: AtomicU32,
    /// One clone for each `Latest` binding whose value the sample is ([`SamplePayload::hold`]).
    held: Arc<()>,
}

impl PinnedPayload {
    /// The bytes of `bytes`, in place.
    #[must_use]
    pub fn new(bytes: Box<dyn PinnedBytes>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(PinState::InPlace(bytes)),
            taken: AtomicU32::new(0),
            held: Arc::new(()),
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, PinState> {
        crate::locked(&self.state)
    }

    /// True while the bytes are in the transport's slot.
    #[must_use]
    pub fn in_place(&self) -> bool {
        matches!(*self.state(), PinState::InPlace(_))
    }

    /// The queued bindings that took the sample.
    #[must_use]
    pub fn taken(&self) -> u32 {
        self.taken.load(Ordering::Acquire)
    }

    /// True while the sample is the value of a `Latest` binding.
    #[must_use]
    pub fn is_held(&self) -> bool {
        Arc::strong_count(&self.held) > 1
    }

    /// Copy the bytes out of the slot and give it back. True when they were in place.
    pub fn copy_out(&self) -> bool {
        let mut state = self.state();
        let PinState::InPlace(held) = &*state else {
            return false;
        };
        let copy = held.bytes().to_vec();
        *state = PinState::Copied(copy);
        true
    }

    /// Give the slot back without a copy: the sample reads as no bytes from here. True when
    /// they were in place.
    pub fn release(&self) -> bool {
        let mut state = self.state();
        if !matches!(*state, PinState::InPlace(_)) {
            return false;
        }
        *state = PinState::Released;
        true
    }

    fn with<T>(&self, read: impl FnOnce(&[u8]) -> T) -> T {
        let state = self.state();
        match &*state {
            PinState::InPlace(held) => read(held.bytes()),
            PinState::Copied(copy) => read(copy),
            PinState::Released => read(&[]),
        }
    }
}

#[derive(Clone)]
enum Storage {
    Owned(Vec<u8>),
    Pinned(Arc<PinnedPayload>),
}

/// The serialized message of a history sample: a reusable buffer, or bytes read in place.
#[derive(Clone)]
pub struct SamplePayload(Storage);

impl Default for SamplePayload {
    fn default() -> Self {
        Self(Storage::Owned(Vec::new()))
    }
}

impl SamplePayload {
    /// Bytes held in place.
    #[must_use]
    pub fn pinned(payload: Arc<PinnedPayload>) -> Self {
        Self(Storage::Pinned(payload))
    }

    /// Run `read` on the bytes.
    pub fn with_bytes<T>(&self, read: impl FnOnce(&[u8]) -> T) -> T {
        match &self.0 {
            Storage::Owned(bytes) => read(bytes),
            Storage::Pinned(payload) => payload.with(read),
        }
    }

    /// The address and length of the bytes, for a C reader of the step: valid until the
    /// bytes move, which [`PinnedPayload::copy_out`] and [`PinnedPayload::release`] do
    /// between steps, and the history's reuse of an evicted buffer does at a push.
    #[must_use]
    pub fn raw_parts(&self) -> (*const u8, usize) {
        self.with_bytes(|bytes| (bytes.as_ptr(), bytes.len()))
    }

    /// The bytes, copied.
    #[must_use]
    pub fn to_vec(&self) -> Vec<u8> {
        self.with_bytes(<[u8]>::to_vec)
    }

    /// The pinned bytes, for a payload read in place.
    #[must_use]
    pub fn as_pinned(&self) -> Option<&Arc<PinnedPayload>> {
        match &self.0 {
            Storage::Owned(_) => None,
            Storage::Pinned(payload) => Some(payload),
        }
    }

    /// Hold the sample as the value of a `Latest` binding: its slot is not given back unread
    /// while the token lives. `None` for an owned buffer, which needs none.
    #[must_use]
    pub fn hold(&self) -> Option<Arc<()>> {
        self.as_pinned().map(|payload| Arc::clone(&payload.held))
    }

    /// True for a pinned payload whose slot went back unread: it has no bytes.
    fn is_released(&self) -> bool {
        self.as_pinned().is_some_and(|payload| matches!(*payload.state(), PinState::Released))
    }

    /// Count one queued binding that took the sample; nothing for an owned buffer.
    pub fn mark_taken(&self) {
        if let Storage::Pinned(payload) = &self.0 {
            payload.taken.fetch_add(1, Ordering::AcqRel);
        }
    }
}

impl PartialEq for SamplePayload {
    fn eq(&self, other: &Self) -> bool {
        if let (Storage::Pinned(left), Storage::Pinned(right)) = (&self.0, &other.0)
            && Arc::ptr_eq(left, right)
        {
            return true;
        }
        self.with_bytes(|left| other.with_bytes(|right| left == right))
    }
}

impl Eq for SamplePayload {}

impl std::fmt::Debug for SamplePayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.with_bytes(|bytes| f.debug_tuple("SamplePayload").field(&bytes.len()).finish())
    }
}

/// Which frame of which publisher a sample came from. Zero for a sample pushed
/// without a frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SampleOrigin {
    /// The publisher instance that sent the frame.
    pub publisher_id: u64,
    /// The send sequence of that publisher. It wraps.
    pub sequence: u64,
}

/// One immutable serialized message retained below the ABI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistorySample {
    /// Sequence used by independent queued cursors.
    pub sequence: u64,
    /// ROS wire payload, without the hypha frame header.
    pub payload: SamplePayload,
    /// Host monotonic send timestamp from the validated frame.
    pub transport_sent_nanos: u64,
    /// Framework-time send timestamp from the validated frame (sim time on a sim-time node).
    pub framework_sent_nanos: u64,
    /// The publisher and its send sequence, from the validated frame.
    pub origin: SampleOrigin,
}

/// Current cumulative history outcomes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HistoryStats {
    /// Total samples accepted by this history.
    pub accepted: u64,
    /// Accepted samples a reader reported as undecodable (see [`CycleHistory::reject`]).
    pub rejected: u64,
}

/// Count-bounded owned sample history.
#[derive(Debug, Clone)]
pub struct CycleHistory {
    samples: VecDeque<Arc<HistorySample>>,
    max_samples: usize,
    next_sequence: u64,
    stats: HistoryStats,
    /// Descending adjacent framework timestamps in the retained history; nonzero disables
    /// timestamp binary search.
    timestamp_inversions: usize,
    /// The retained samples reported as undecodable, by sequence. Pruned on eviction.
    rejected: Vec<u64>,
    /// In a replay, the stamp below which a capture has taken or passed samples: a sample
    /// of another publisher is merged in by stamp, never in front of one stamped below it.
    /// `None` outside a replay, where samples stay in arrival order.
    settled_nanos: Option<u64>,
    /// The samples pushed since [`Self::begin_batch`]: outside a replay these are kept in the
    /// order of their sends. `None` before the first batch.
    batch: Option<usize>,
    /// The newest framework send stamp of an evicted sample.
    newest_evicted_sent_nanos: Option<u64>,
    /// The sequence of the newest evicted sample a reader had rejected: eviction prunes
    /// `rejected`, and a binding still has to know whether a sample it relied on was one.
    newest_evicted_rejected: Option<u64>,
}

impl CycleHistory {
    /// Create a history that retains at most `max_samples` samples.
    ///
    /// Returns `None` when `max_samples` is zero.
    #[must_use]
    pub fn new(max_samples: usize) -> Option<Self> {
        Self::with_initial_sequence(max_samples, 0)
    }

    /// Create a history whose next assigned sequence is `initial_sequence`.
    ///
    /// Also the seam used to exercise cursor wraparound.
    #[must_use]
    pub fn with_initial_sequence(max_samples: usize, initial_sequence: u64) -> Option<Self> {
        if max_samples == 0 {
            return None;
        }
        Some(Self {
            samples: VecDeque::new(),
            max_samples,
            next_sequence: initial_sequence,
            stats: HistoryStats::default(),
            timestamp_inversions: 0,
            rejected: Vec::new(),
            settled_nanos: None,
            batch: None,
            newest_evicted_sent_nanos: None,
            newest_evicted_rejected: None,
        })
    }

    /// Ensure the history can retain at least `min_samples`.
    pub fn ensure_capacity(&mut self, min_samples: usize) {
        if min_samples > self.max_samples {
            self.max_samples = min_samples;
        }
    }

    /// Clear all retained samples and counters, keeping capacity and the next sequence.
    pub fn reset(&mut self) {
        self.samples.clear();
        self.stats = HistoryStats::default();
        self.timestamp_inversions = 0;
        self.rejected.clear();
        self.settled_nanos = None;
        self.batch = None;
        self.newest_evicted_sent_nanos = None;
        self.newest_evicted_rejected = None;
    }

    /// Drop retained samples starting at `cursor` so a replacement batch in a headless step
    /// test does not duplicate uncaptured arrivals. The batch takes their sequences.
    pub fn discard_from(&mut self, cursor: u64) {
        let offset = self.cursor_offset(cursor);
        let Some(first) = self.samples.get(offset).map(|sample| sample.sequence) else {
            return;
        };
        let dropped = self.samples.len().saturating_sub(offset);
        self.samples.truncate(offset);
        self.next_sequence = first;
        self.stats.accepted =
            self.stats.accepted.wrapping_sub(u64::try_from(dropped).unwrap_or(u64::MAX));
    }

    /// Copy a payload into the history, evicting the oldest sample when the history
    /// is full, and return the sequence it assigned.
    pub fn push(
        &mut self,
        payload: &[u8],
        transport_sent_nanos: u64,
        framework_sent_nanos: u64,
    ) -> u64 {
        self.push_from(payload, transport_sent_nanos, framework_sent_nanos, SampleOrigin::default())
    }

    /// [`CycleHistory::push`] for a payload of the frame `origin` names.
    pub fn push_from(
        &mut self,
        payload: &[u8],
        transport_sent_nanos: u64,
        framework_sent_nanos: u64,
        origin: SampleOrigin,
    ) -> u64 {
        let sent = (transport_sent_nanos, framework_sent_nanos);
        self.push_with(sent, origin.publisher_id, |reused, sequence| {
            write_sample(
                reused,
                sequence,
                payload,
                transport_sent_nanos,
                framework_sent_nanos,
                origin,
            )
        })
    }

    /// [`CycleHistory::push_from`] for bytes read in place, where they arrived.
    pub fn push_pinned(
        &mut self,
        payload: Arc<PinnedPayload>,
        transport_sent_nanos: u64,
        framework_sent_nanos: u64,
        origin: SampleOrigin,
    ) -> u64 {
        let sent = (transport_sent_nanos, framework_sent_nanos);
        self.push_with(sent, origin.publisher_id, |_, sequence| {
            Arc::new(HistorySample {
                sequence,
                payload: SamplePayload::pinned(payload),
                transport_sent_nanos,
                framework_sent_nanos,
                origin,
            })
        })
    }

    /// A replay step takes the samples stamped before `bound_nanos`: from now on a sample is
    /// merged in at its place by stamp only after those. Of two cycles that share the history the
    /// one that read further settles it. Outside a replay it is never called.
    pub fn settle(&mut self, bound_nanos: u64) {
        self.settled_nanos = self.settled_nanos.max(Some(bound_nanos));
    }

    /// The samples pushed from here on come from one drain of a subscriber, which reads the
    /// queue of one publisher after the other: outside a replay each goes behind those of
    /// the batch sent before it, on the host monotonic clock. No capture runs in a batch.
    pub fn begin_batch(&mut self) {
        self.batch = Some(0);
    }

    /// Where a sample of `publisher`, sent at `transport` on the host clock and stamped
    /// `stamp`, goes: in a replay, after the samples
    /// that sort before it, by (stamp, publisher). It never passes a sample of its own
    /// publisher, whose order is its own, or one stamped below the settled bound, which a
    /// step may have taken. Otherwise it goes in send order into the batch
    /// ([`Self::begin_batch`]), or last.
    fn merge_position(&self, (transport, stamp): (u64, u64), publisher: u64) -> usize {
        let mut position = self.samples.len();
        let Some(settled) = self.settled_nanos else {
            return self.batch.map_or(position, |batch| {
                let batch = self.samples.iter().rev().take(batch);
                let sent_after = batch.take_while(|sample| sample.transport_sent_nanos > transport);
                position.saturating_sub(sent_after.count())
            });
        };
        while let Some(previous) = position.checked_sub(1).and_then(|at| self.samples.get(at)) {
            let sorts_after =
                (previous.framework_sent_nanos, previous.origin.publisher_id) > (stamp, publisher);
            let may_pass = previous.origin.publisher_id != publisher
                && previous.framework_sent_nanos >= settled
                && sorts_after;
            if !may_pass {
                break;
            }
            position = position.saturating_sub(1);
        }
        position
    }

    /// Make room at `position` for a new sample: the retained samples from there on move up
    /// one sequence, and so do their entries of `rejected`.
    fn open_sequence_at(&mut self, position: usize) {
        let Some(first) = self.samples.get(position).map(|sample| sample.sequence) else {
            return;
        };
        let moved = self.next_sequence.wrapping_sub(first);
        for entry in &mut self.rejected {
            if entry.wrapping_sub(first) < moved {
                *entry = entry.wrapping_add(1);
            }
        }
        for sample in self.samples.range_mut(position..) {
            let sample = Arc::make_mut(sample);
            sample.sequence = sample.sequence.wrapping_add(1);
        }
    }

    /// Evict the oldest sample of a full history, then add the one `make` writes, sent at
    /// `sent` (host monotonic time, framework time), in
    /// the evicted sample's buffer when no reader holds it, at the place
    /// [`Self::merge_position`] gives.
    fn push_with(
        &mut self,
        sent: (u64, u64),
        publisher: u64,
        make: impl FnOnce(Option<Arc<HistorySample>>, u64) -> Arc<HistorySample>,
    ) -> u64 {
        // The bound only grows (`ensure_capacity`), so a push evicts at most one sample.
        let mut reused: Option<Arc<HistorySample>> = None;
        if self.samples.len() >= self.max_samples
            && let Some(mut oldest) = self.samples.pop_front()
        {
            let evicted = oldest.sequence;
            if self.rejected.contains(&evicted) {
                self.newest_evicted_rejected = Some(evicted);
            }
            self.rejected.retain(|sequence| *sequence != evicted);
            let evicted_sent = oldest.framework_sent_nanos;
            let newest = self
                .newest_evicted_sent_nanos
                .map_or(evicted_sent, |newest| newest.max(evicted_sent));
            self.newest_evicted_sent_nanos = Some(newest);
            if self
                .samples
                .front()
                .is_some_and(|next| oldest.framework_sent_nanos > next.framework_sent_nanos)
            {
                self.timestamp_inversions = self.timestamp_inversions.saturating_sub(1);
            }
            if Arc::get_mut(&mut oldest).is_some() {
                reused = Some(oldest);
            }
        }

        let framework_sent_nanos = sent.1;
        let position = self.merge_position(sent, publisher);
        let sequence = self.samples.get(position).map_or(self.next_sequence, |next| next.sequence);
        self.open_sequence_at(position);
        let sample = make(reused, sequence);

        let before = position.checked_sub(1).and_then(|at| self.samples.get(at));
        let after = self.samples.get(position);
        let stamp_of = |sample: &Arc<HistorySample>| sample.framework_sent_nanos;
        if let (Some(before), Some(after)) = (before, after)
            && stamp_of(before) > stamp_of(after)
        {
            self.timestamp_inversions = self.timestamp_inversions.saturating_sub(1);
        }
        if before.is_some_and(|before| stamp_of(before) > framework_sent_nanos) {
            self.timestamp_inversions = self.timestamp_inversions.saturating_add(1);
        }
        // In send order, a wall clock that stepped back stamps the later sample below it.
        if after.is_some_and(|after| framework_sent_nanos > stamp_of(after)) {
            self.timestamp_inversions = self.timestamp_inversions.saturating_add(1);
        }
        self.samples.insert(position, sample);
        self.next_sequence = self.next_sequence.wrapping_add(1);
        self.stats.accepted = self.stats.accepted.wrapping_add(1);
        self.batch = self.batch.map(|batch| batch.saturating_add(1));
        sequence
    }

    /// The newest framework send stamp of a sample the history evicted.
    #[must_use]
    pub fn newest_evicted_sent_nanos(&self) -> Option<u64> {
        self.newest_evicted_sent_nanos
    }

    /// Count `count` samples as accepted that the caller did not store, because a newer
    /// sample replaces them for every reader. Only for a history no queued cursor reads:
    /// it leaves a gap in the retained sequences ([`Self::first_unbroken`]).
    pub fn count_unstored(&mut self, count: u64) {
        self.stats.accepted = self.stats.accepted.wrapping_add(count);
        self.next_sequence = self.next_sequence.wrapping_add(count);
    }

    /// Mark the retained sample `sequence` as undecodable: no binding selects it or
    /// judges freshness by it again. The sample stays in the history. Returns false when
    /// no retained sample has that sequence or it was rejected before.
    pub fn reject(&mut self, sequence: u64) -> bool {
        let retained = self.samples.iter().any(|sample| sample.sequence == sequence);
        let known = self.rejected.contains(&sequence);
        let newly_rejected = retained && !known;
        if newly_rejected {
            self.rejected.push(sequence);
            self.stats.rejected = self.stats.rejected.wrapping_add(1);
        }
        newly_rejected
    }

    /// The sequence of the newest evicted sample that was reported as undecodable.
    pub(crate) const fn newest_evicted_rejected(&self) -> Option<u64> {
        self.newest_evicted_rejected
    }

    /// Whether the retained sample `sequence` was reported as undecodable.
    #[must_use]
    pub fn is_rejected(&self, sequence: u64) -> bool {
        self.rejected.contains(&sequence)
    }

    /// Retained samples in sequence order: as they arrived, and merged by stamp in a replay.
    #[must_use]
    pub fn samples(&self) -> &VecDeque<Arc<HistorySample>> {
        &self.samples
    }

    /// The next sequence to assign.
    #[must_use]
    pub const fn high_water_next(&self) -> u64 {
        self.next_sequence
    }

    /// Current cumulative counters.
    #[must_use]
    pub const fn stats(&self) -> HistoryStats {
        self.stats
    }

    /// Where a new binding starts: the oldest retained sample from which on no sequence is
    /// missing and every sample has its bytes. A source that only `Latest` bindings read
    /// leaves gaps ([`Self::count_unstored`]) and gives slots back unread.
    pub(crate) fn first_unbroken(&self) -> u64 {
        self.samples
            .iter()
            .rev()
            .take_while(|sample| !sample.payload.is_released())
            .map(|sample| sample.sequence)
            .try_fold(self.next_sequence, |next, sequence| {
                if sequence.wrapping_add(1) == next { Ok(sequence) } else { Err(next) }
            })
            .unwrap_or_else(|next| next)
    }

    /// Offset of a queued cursor, clamped to the retained window. Counted from the newest
    /// end: no sequence is missing after a cursor, but one may be before it.
    pub(crate) fn cursor_offset(&self, cursor: u64) -> usize {
        let after = self.next_sequence.wrapping_sub(cursor);
        self.samples.len().saturating_sub(usize::try_from(after).unwrap_or(usize::MAX))
    }

    /// The exclusive end of the prefix of samples whose framework send time `admits`, when
    /// timestamps are ordered.
    pub(crate) fn replay_end(&self, admits: impl Fn(u64) -> bool) -> Option<usize> {
        (self.timestamp_inversions == 0)
            .then(|| self.samples.partition_point(|sample| admits(sample.framework_sent_nanos)))
    }

    /// The retained samples stamped more than `bound_nanos` after `cut_nanos`; a high
    /// count says the publisher is on another time base.
    #[must_use]
    pub fn stamped_beyond(&self, cut_nanos: u64, bound_nanos: u64) -> usize {
        let limit = cut_nanos.saturating_add(bound_nanos);
        if self.timestamp_inversions == 0 {
            let end = self.samples.partition_point(|sample| sample.framework_sent_nanos <= limit);
            return self.samples.len().saturating_sub(end);
        }
        self.samples.iter().filter(|sample| sample.framework_sent_nanos > limit).count()
    }
}

fn write_sample(
    reused: Option<Arc<HistorySample>>,
    sequence: u64,
    payload: &[u8],
    transport_sent_nanos: u64,
    framework_sent_nanos: u64,
    origin: SampleOrigin,
) -> Arc<HistorySample> {
    if let Some(mut arc) = reused
        && let Some(sample) = Arc::get_mut(&mut arc)
    {
        sample.sequence = sequence;
        match &mut sample.payload.0 {
            Storage::Owned(bytes) => {
                bytes.clear();
                bytes.extend_from_slice(payload);
            }
            Storage::Pinned(_) => sample.payload = SamplePayload(Storage::Owned(payload.to_vec())),
        }
        sample.transport_sent_nanos = transport_sent_nanos;
        sample.framework_sent_nanos = framework_sent_nanos;
        sample.origin = origin;
        return arc;
    }
    Arc::new(HistorySample {
        sequence,
        payload: SamplePayload(Storage::Owned(payload.to_vec())),
        transport_sent_nanos,
        framework_sent_nanos,
        origin,
    })
}

#[cfg(test)]
mod tests;
