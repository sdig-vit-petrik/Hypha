//! The input sources of cycles: a subscriber, and the bounded history its samples go into.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};
use std::sync::{Arc, Mutex, Weak};

use super::registration::Cycle;
use crate::status::Error;
use crate::subscriber::HyphaSubscriber;
use crate::waitset::{HyphaWaitSet, WaitSetShared};
use hypha_cycle::ReplayFidelity;

/// The clock a drain serves, which decides how much it takes and what it keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DrainClock {
    /// A step on the host clock.
    Host,
    /// A step or a turn under simulated time.
    Simulated,
    /// A step of a caller that moves time itself (the step harness), at this framework
    /// time: an in-memory queue releases the samples stamped up to it.
    #[cfg(feature = "testing")]
    Step(u64),
}

/// What one receive of a bounded drain did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DrainStep {
    /// A frame was taken from the queue, accepted or refused.
    Taken,
    /// The queue was empty, or its transport failed ([`HyphaSubscriber::receive_validated`]).
    Empty,
}

/// Call `receive` until it finds the queue empty, at most `limit` times. A frame left
/// when the limit is reached stays queued for the next call.
pub(crate) fn drain_at_most(limit: usize, mut receive: impl FnMut() -> DrainStep) {
    for _ in 0..limit {
        if receive() == DrainStep::Empty {
            return;
        }
    }
}

/// An owned managed input source. Opaque to callers.
pub struct HyphaInputSource {
    pub(crate) inner: Arc<CycleInputSource>,
}

/// State shared by a source handle and the cycles bound to it.
pub(crate) struct CycleInputSource {
    /// The shared state of the `WaitSet` that created this source; it does not keep the
    /// `WaitSet` alive.
    pub(crate) waitset: Weak<WaitSetShared>,
    /// The `WaitSet` that created this source.
    pub(crate) created_on: crate::waitset::WaitSetId,
    /// The host clocks of the node that owns the `WaitSet`.
    pub(super) clock: &'static dyn crate::timeline::HostClock,
    /// The receiver this source drains, owned here. `None` for an unwired input.
    pub(crate) subscriber: Option<Arc<HyphaSubscriber>>,
    /// The samples a caller feeds this source in process memory, instead of a subscriber.
    #[cfg(feature = "testing")]
    queue: Option<MemoryQueue>,
    pub(crate) history: Option<Arc<Mutex<hypha_cycle::CycleHistory>>>,
    pub(crate) topic: String,
    /// The replay losses of this input, reported under simulated time.
    pub(crate) fidelity: Mutex<ReplayFidelity>,
    /// Queued (`Arrivals`) bindings ever made on this source. While there is none, a
    /// host-time drain stores only the newest sample. Never decremented.
    pub(crate) queued_bindings: std::sync::atomic::AtomicUsize,
    /// Whether a cycle committed on simulated time reads this source: its replay cuts
    /// admit older samples, so every drain keeps every sample, whoever drains it. Never
    /// cleared.
    pub(crate) replayed: std::sync::atomic::AtomicBool,
    /// Whether a binding of this source is not advisory. Never cleared.
    pub(crate) required: std::sync::atomic::AtomicBool,
    /// Whether the node plays open loop: no round holds a frame across drains.
    pub(super) open_loop: bool,
    /// Samples a port of this source could not decode, each counted once.
    pub(crate) undecodable: std::sync::atomic::AtomicU64,
    /// The undecodable line: at most once per 10 s.
    pub(crate) undecodable_logged: hypha_time::Throttle,
    /// The node's round bound (`HyphaNode::visible_before`): in the lockstep a drain puts
    /// into the history only the frames sent before it. Zero is no bound.
    pub(super) visible_before: Arc<std::sync::atomic::AtomicU64>,
    /// The frames a drain took that were sent at or after the round bound, oldest first:
    /// the next round's drain puts them into the history.
    pub(super) held: Mutex<std::collections::VecDeque<HeldFrame>>,
    /// `Latest` bindings ever made on this source. Never decremented.
    pub(crate) latest_bindings: std::sync::atomic::AtomicUsize,
    /// The most samples a step takes from a queued binding of this source.
    arrivals: std::sync::atomic::AtomicUsize,
    /// The samples of this source whose bytes the history reads in place, oldest first.
    pub(super) pins: Mutex<hypha_cycle::PinLedger>,
    /// Samples read in place whose bytes a drain copied out, to free a slot for the next.
    pub(crate) pins_copied: std::sync::atomic::AtomicU64,
    /// The copied line: at most once per 10 s.
    pub(super) pins_copied_logged: hypha_time::Throttle,
}

/// Samples a caller feeds an input in process memory (the step harness): each waits until
/// the time of a step reaches its send stamp, then a drain puts it into the history.
#[cfg(feature = "testing")]
#[derive(Default)]
pub(crate) struct MemoryQueue(Mutex<VecDeque<QueuedSample>>);

#[cfg(feature = "testing")]
struct QueuedSample {
    payload: Vec<u8>,
    sent_nanos: u64,
}

#[cfg(feature = "testing")]
impl MemoryQueue {
    /// Drop every sample no step has taken yet.
    pub(crate) fn clear(&self) {
        crate::locked(&self.0).clear();
    }

    /// Queue a copy of `payload`, sent at `sent_nanos`.
    pub(crate) fn push(&self, payload: &[u8], sent_nanos: u64) {
        crate::locked(&self.0).push_back(QueuedSample { payload: payload.to_vec(), sent_nanos });
    }
}

/// What ties a source to its node. A source of the step harness has no node: no `WaitSet`
/// owns it, and it reads the operating system's clocks.
pub(super) struct SourceLinks {
    waitset: Weak<WaitSetShared>,
    created_on: crate::waitset::WaitSetId,
    clock: &'static dyn crate::timeline::HostClock,
    open_loop: bool,
    visible_before: Arc<AtomicU64>,
}

impl SourceLinks {
    fn of(set: &HyphaWaitSet) -> Self {
        Self {
            waitset: Arc::downgrade(&set.shared),
            created_on: set.id(),
            clock: set.node().host_clock(),
            open_loop: set.node().open_loop(),
            visible_before: Arc::clone(&set.node().visible_before),
        }
    }

    /// The links of a source that has no node: a fresh identity.
    #[cfg(feature = "testing")]
    pub(super) fn detached() -> Self {
        Self {
            waitset: Weak::new(),
            created_on: crate::waitset::WaitSetId::next(),
            clock: &crate::timeline::SystemClock,
            open_loop: false,
            visible_before: Arc::new(AtomicU64::new(0)),
        }
    }
}

/// The least time between two lines of one input about its samples, in nanoseconds.
pub(crate) const LOG_INTERVAL_NANOS: u64 = 10_000_000_000;

/// The smallest message a drain reads in place rather than copies: below it a
/// copy costs less than a slot of the subscriber's borrow budget.
pub(crate) const PIN_MIN_BYTES: usize = 64 * 1024;

/// A received sample whose bytes the history reads where they arrived.
struct InPlace(crate::subscriber::BackendSample);

impl hypha_cycle::PinnedBytes for InPlace {
    fn bytes(&self) -> &[u8] {
        self.0.payload()
    }
}

/// What a drain keeps of a frame besides its bytes.
#[derive(Clone, Copy)]
struct FrameStamps {
    transport_sent_nanos: u64,
    framework_sent_nanos: u64,
    origin: hypha_cycle::SampleOrigin,
}

impl FrameStamps {
    fn of(frame: &hypha_wire::frame::ParsedFrame<'_>) -> Self {
        Self {
            transport_sent_nanos: frame.transport_sent_nanos(),
            framework_sent_nanos: frame.framework_sent_nanos(),
            origin: origin_of(frame),
        }
    }
}

/// A frame a drain took from its subscriber and keeps for a later round.
pub(super) struct HeldFrame {
    payload: Vec<u8>,
    stamps: FrameStamps,
}

fn origin_of(frame: &hypha_wire::frame::ParsedFrame<'_>) -> hypha_cycle::SampleOrigin {
    hypha_cycle::SampleOrigin { publisher_id: frame.publisher_id(), sequence: frame.sequence() }
}

impl CycleInputSource {
    /// A source that reads `subscriber` into `history`.
    pub(super) fn new(
        links: SourceLinks,
        subscriber: Option<Arc<HyphaSubscriber>>,
        history: Option<Arc<Mutex<hypha_cycle::CycleHistory>>>,
        topic: String,
    ) -> Self {
        Self {
            waitset: links.waitset,
            created_on: links.created_on,
            clock: links.clock,
            subscriber,
            #[cfg(feature = "testing")]
            queue: None,
            history,
            topic,
            fidelity: Mutex::new(ReplayFidelity::default()),
            queued_bindings: AtomicUsize::new(0),
            replayed: AtomicBool::new(false),
            required: AtomicBool::new(false),
            open_loop: links.open_loop,
            undecodable: AtomicU64::new(0),
            undecodable_logged: hypha_time::Throttle::new(LOG_INTERVAL_NANOS),
            visible_before: links.visible_before,
            held: Mutex::new(VecDeque::new()),
            latest_bindings: AtomicUsize::new(0),
            arrivals: AtomicUsize::new(0),
            pins: Mutex::new(hypha_cycle::PinLedger::default()),
            pins_copied: AtomicU64::new(0),
            pins_copied_logged: hypha_time::Throttle::new(LOG_INTERVAL_NANOS),
        }
    }

    /// This source, read from `queue` in process memory.
    #[cfg(feature = "testing")]
    pub(super) fn with_queue(mut self, queue: MemoryQueue) -> Self {
        self.queue = Some(queue);
        self
    }

    /// The in-memory queue of this source, if a caller feeds it.
    #[cfg(feature = "testing")]
    pub(crate) fn queue(&self) -> Option<&MemoryQueue> {
        self.queue.as_ref()
    }

    /// Whether this source was created on `set`.
    pub(crate) fn created_on(&self, set: &HyphaWaitSet) -> bool {
        self.created_on == set.id()
    }

    /// Keep room in the history for a full queue of one publisher plus `arrivals` samples
    /// that one step takes. A drain on host time makes room for the queues of more publishers.
    pub(crate) fn reserve_arrivals(&self, arrivals: usize) {
        self.arrivals.fetch_max(arrivals, std::sync::atomic::Ordering::AcqRel);
        let queue = self.subscriber.as_deref().map_or(0, |s| s.port.topics_buffer_size());
        if let Some(history) = self.history.as_ref() {
            self.reserve(history, queue);
        }
    }

    /// Keep room in `history` for `queued` samples plus those one step takes, so a queued
    /// binding never loses a sample to the history.
    fn reserve(&self, history: &Mutex<hypha_cycle::CycleHistory>, queued: usize) {
        let arrivals = self.arrivals.load(std::sync::atomic::Ordering::Acquire);
        crate::locked(history).ensure_capacity(queued.saturating_add(arrivals));
    }

    /// Drain this physical subscriber into its shared history, for `clock`.
    pub(crate) fn drain(&self, clock: DrainClock) -> Result<(), Error> {
        #[cfg(feature = "testing")]
        if let Some(queue) = self.queue.as_ref() {
            return self.drain_queue(queue, clock);
        }
        let Some(subscriber) = self.subscriber.as_deref() else {
            return if self.history.is_none() { Ok(()) } else { Err(Error::InvalidState) };
        };
        let Some(history) = self.history.as_ref() else {
            // COVERAGE: `check_input_source` builds the history together with the subscriber
            // and no later code drops either, so a source with a subscriber has a history.
            return Err(Error::InvalidState);
        };
        let sim = clock == DrainClock::Simulated;
        // One call takes everything queued when it starts, in the queue of every publisher:
        // a receive reads them in a fixed order, so the last would else wait behind the
        // others, and the progress reported after a drain covers every sample sent before it
        // (replay-flow-control.md §4.2).
        let queued = subscriber.port.queued();
        let limit = queued.saturating_add(1);
        let only_latest_bindings =
            self.queued_bindings.load(std::sync::atomic::Ordering::Acquire) == 0;
        // A replay cut admits older samples: a source that a replay cycle reads keeps
        // every one, also when a host-clock step drains it.
        let replayed = self.replayed.load(std::sync::atomic::Ordering::Acquire);
        let keep_newest = only_latest_bindings && !sim && !replayed;
        // In place: the host clock outside a replay, and an open-loop playback with no
        // `Latest` binding (its cut may pick a sample behind the newest, which the ledger
        // gives back). The lockstep copies: it holds frames across rounds.
        let latest = self.latest_bindings.load(std::sync::atomic::Ordering::Acquire) > 0;
        let in_place = if sim { self.open_loop && !latest } else { !replayed };
        if in_place {
            self.release_spent(history);
        }
        if keep_newest {
            self.drain_newest(subscriber, history, limit);
            return Ok(());
        }
        // A step reads what was sent before the `/clock` sample of its round: a frame sent
        // at or after it is held for the next round, whichever node ran first.
        let bound =
            if sim { self.visible_before.load(std::sync::atomic::Ordering::Acquire) } else { 0 };
        self.release_held(history, bound);
        if !sim {
            // A replay sizes its history by rule instead (replay-flow-control.md §6.7).
            self.reserve(history, queued);
            crate::locked(history).begin_batch();
        }
        drain_at_most(limit, || {
            let consume = |frame: hypha_wire::frame::ParsedFrame<'_>| {
                let stamps = FrameStamps::of(&frame);
                let pin = in_place && frame.payload().len() >= PIN_MIN_BYTES;
                if bound != 0 && stamps.transport_sent_nanos >= bound {
                    let payload = frame.payload().to_vec();
                    crate::locked(&self.held).push_back(HeldFrame { payload, stamps });
                    return (stamps, false);
                }
                if !pin {
                    crate::locked(history).push_from(
                        frame.payload(),
                        stamps.transport_sent_nanos,
                        stamps.framework_sent_nanos,
                        stamps.origin,
                    );
                }
                (stamps, pin)
            };
            let received = subscriber.receive_validated_with(consume, || {
                let copied = self.copy_oldest();
                if copied {
                    self.warn_of_copies();
                }
                copied
            });
            match received {
                Ok(Some((sample, (stamps, true)))) => {
                    self.push_in_place(history, sample, stamps);
                    DrainStep::Taken
                }
                Ok(Some(_)) | Err(_) => DrainStep::Taken,
                Ok(None) => DrainStep::Empty,
            }
        });
        Ok(())
    }

    /// Put into the history the queued samples stamped up to the time of the step `clock`
    /// names, oldest first, as a subscriber's frames are; a later one stays queued.
    ///
    /// # Errors
    /// `InvalidState` for a clock that is no step of the caller that feeds the queue.
    #[cfg(feature = "testing")]
    fn drain_queue(&self, queue: &MemoryQueue, clock: DrainClock) -> Result<(), Error> {
        let (DrainClock::Step(now), Some(history)) = (clock, self.history.as_ref()) else {
            // COVERAGE: only the step harness feeds a memory queue, with a `Step` clock, and its
            // input always has a history; any other pair is a caller bug.
            return Err(Error::InvalidState);
        };
        let mut queued = crate::locked(&queue.0);
        let mut history = crate::locked(history);
        let mut waiting = VecDeque::with_capacity(queued.len());
        for sample in queued.drain(..) {
            if sample.sent_nanos > now {
                waiting.push_back(sample);
                continue;
            }
            history.push_from(
                &sample.payload,
                sample.sent_nanos,
                sample.sent_nanos,
                hypha_cycle::SampleOrigin::default(),
            );
        }
        *queued = waiting;
        Ok(())
    }

    /// Put into `history` the held frames that were sent before `bound`, oldest first; with
    /// no bound, all of them. A frame sent at or after it stays held, with those behind it.
    fn release_held(&self, history: &Mutex<hypha_cycle::CycleHistory>, bound: u64) {
        let mut held = crate::locked(&self.held);
        if held.is_empty() {
            return;
        }
        let mut history = crate::locked(history);
        let mut kept = std::collections::VecDeque::with_capacity(held.len());
        for frame in held.drain(..) {
            if bound != 0 && frame.stamps.transport_sent_nanos >= bound {
                kept.push_back(frame);
                continue;
            }
            history.push_from(
                &frame.payload,
                frame.stamps.transport_sent_nanos,
                frame.stamps.framework_sent_nanos,
                frame.stamps.origin,
            );
        }
        *held = kept;
    }

    /// Push `sample` into `history` with its bytes in place.
    fn push_in_place(
        &self,
        history: &Mutex<hypha_cycle::CycleHistory>,
        sample: crate::subscriber::BackendSample,
        stamps: FrameStamps,
    ) {
        let payload = hypha_cycle::PinnedPayload::new(Box::new(InPlace(sample)));
        crate::locked(&self.pins).track(&payload);
        crate::locked(history).push_pinned(
            payload,
            stamps.transport_sent_nanos,
            stamps.framework_sent_nanos,
            stamps.origin,
        );
    }

    /// Give back the slots of the samples no binding reads again: every queued binding took
    /// them, and none is the value of a `Latest` binding or the newest one, which it reads next.
    fn release_spent(&self, history: &Mutex<hypha_cycle::CycleHistory>) {
        let mut pins = crate::locked(&self.pins);
        if pins.is_empty() {
            return;
        }
        let latest = self.latest_bindings.load(std::sync::atomic::Ordering::Acquire) > 0;
        let newest = crate::locked(history)
            .samples()
            .back()
            .filter(|_| latest)
            .and_then(|sample| sample.payload.as_pinned().cloned());
        let queued = self.queued_bindings.load(std::sync::atomic::Ordering::Acquire);
        pins.release_spent(newest.as_ref(), u32::try_from(queued).unwrap_or(u32::MAX));
    }

    /// Copy the oldest sample read in place out of its slot, for a receive that finds none
    /// free. False when none is in place.
    fn copy_oldest(&self) -> bool {
        let copied = crate::locked(&self.pins).copy_oldest();
        self.pins_copied.fetch_add(u64::from(copied), std::sync::atomic::Ordering::Relaxed);
        copied
    }

    /// Say at most every 10 s that a queued binding reads fewer samples than arrive.
    fn warn_of_copies(&self) {
        let total = self.pins_copied.load(std::sync::atomic::Ordering::Relaxed);
        let now = crate::subscriber::host_now_nanos(self.clock);
        if self.pins_copied_logged.due(now).is_some() {
            log::warn!(target: "hypha/cycle", "hypha: input '{}': a sample read in place was copied, to free a slot of its subscriber for the next (copied {} so far); the step takes fewer samples than arrive", self.topic, total);
        }
    }

    /// A host drain for `Latest` bindings only: only the newest frame is pushed. The
    /// frames it replaced count as accepted. The newest frame is kept in hand, and a frame
    /// that replaces it gives its slot back uncopied; at the end a large one is pushed in
    /// place and a smaller one is copied once into the history.
    fn drain_newest(
        &self,
        subscriber: &HyphaSubscriber,
        history: &Mutex<hypha_cycle::CycleHistory>,
        limit: usize,
    ) {
        let mut frames = 0_u64;
        let mut in_hand: Option<(crate::subscriber::BackendSample, FrameStamps)> = None;
        drain_at_most(limit, || {
            // The value of a binding is copied only while a frame waits behind the one in
            // hand: the newer ones may not decode, and the binding then keeps it.
            let received = subscriber
                .receive_validated_with(|frame| FrameStamps::of(&frame), || self.copy_oldest());
            match received {
                Ok(Some((sample, stamps))) => {
                    // The queue of one publisher is read after the other's: the frame sent
                    // last stays, and the slot of the one it replaces goes back.
                    let sent = |of: &FrameStamps| of.transport_sent_nanos;
                    if in_hand.as_ref().is_none_or(|(_, held)| sent(held) <= sent(&stamps)) {
                        in_hand = Some((sample, stamps));
                    }
                    frames = frames.saturating_add(1);
                    DrainStep::Taken
                }
                Err(_) => DrainStep::Taken,
                Ok(None) => DrainStep::Empty,
            }
        });
        let Some((sample, stamps)) = in_hand else {
            return;
        };
        crate::locked(history).count_unstored(frames.saturating_sub(1));
        if sample.payload().len() >= PIN_MIN_BYTES {
            self.push_in_place(history, sample, stamps);
            return;
        }
        crate::locked(history).push_from(
            sample.payload(),
            stamps.transport_sent_nanos,
            stamps.framework_sent_nanos,
            stamps.origin,
        );
    }

    /// Cumulative missing forward sequence values accepted by this source's
    /// validator, or zero for a disabled source.
    pub(crate) fn missing_sequences(&self) -> u64 {
        self.subscriber.as_deref().map_or(0, HyphaSubscriber::missing_sequences)
    }
}

/// The samples of `source` whose bytes its history reads in place now, and those a drain
/// copied out to free a slot. Not part of the C ABI: for the tests of `hypha_ffi`.
#[doc(hidden)]
#[must_use]
pub fn input_source_in_place(source: &HyphaInputSource) -> (usize, u64) {
    let in_place = crate::locked(&source.inner.pins).in_place();
    (in_place, source.inner.pins_copied.load(std::sync::atomic::Ordering::Acquire))
}

/// Creates an input source of `set` that drains `subscriber` alone, or an unwired
/// input for `None`. The source owns the subscriber from then on; a refusal gives it
/// back with the error.
///
/// # Errors
/// `InvalidTopic` for a subscriber of a pattern (`/*/state`): a cycle input reads named
/// topics. `InvalidArgument` for a subscriber of another node or a queue too deep for a
/// history; `InvalidOperation` for a subscriber that is already a source;
/// `ResourceLimit` when the source list cannot grow; an error of the subscriber's claim.
pub fn input_source_create(
    set: &HyphaWaitSet,
    subscriber: Option<Arc<HyphaSubscriber>>,
) -> Result<Box<HyphaInputSource>, (Error, Option<Arc<HyphaSubscriber>>)> {
    match check_input_source(set, subscriber.as_deref()) {
        Ok(checked) => Ok(Box::new(add_input_source(set, subscriber, checked))),
        Err(error) => Err((error, subscriber)),
    }
}

struct CheckedSource<'set> {
    history: Option<Arc<Mutex<hypha_cycle::CycleHistory>>>,
    topic: String,
    input_sources: std::cell::RefMut<'set, Vec<std::sync::Weak<CycleInputSource>>>,
}

fn check_input_source<'set>(
    set: &'set HyphaWaitSet,
    endpoint: Option<&HyphaSubscriber>,
) -> Result<CheckedSource<'set>, Error> {
    if let Some(endpoint) = endpoint.filter(|endpoint| endpoint.topic.contains('*')) {
        return Err(crate::last_error::refuse(
            Error::InvalidTopic,
            &format!("a cycle input reads named topics, not the pattern '{}'", endpoint.topic),
        ));
    }
    let history = match endpoint {
        None => None,
        Some(endpoint) => {
            // The queue plus one slot, so a drain of a full queue keeps the newest sample of
            // the drain before it; a topic of several schemas has one queue per stream. In
            // replay every turn drains the queues, which then hold one chunk of each, and a
            // `Latest` history keeps it and the newest sample before it
            // (replay-flow-control.md §6.7). A queued binding adds its `perStep`
            // (`reserve_arrivals`).
            let depth = endpoint.port.topics_buffer_size().saturating_add(1);
            let history = hypha_cycle::CycleHistory::new(depth).ok_or(Error::InvalidArgument)?;
            Some(Arc::new(Mutex::new(history)))
        }
    };
    let mut input_sources = set.input_sources_mut()?;
    input_sources.retain(|source| source.strong_count() > 0);
    if input_sources.try_reserve(1).is_err() {
        // COVERAGE: growing the list by one fails only when the allocator is out of memory;
        // the create is then refused with ResourceLimit.
        return Err(Error::ResourceLimit);
    }
    let node = Some(set.node_id());
    if endpoint.is_some_and(|endpoint| endpoint.owner_node != node) {
        return Err(Error::InvalidArgument);
    }
    let topic = endpoint.map(|endpoint| endpoint.topic.clone()).unwrap_or_default();
    // The source drains the subscriber alone.
    if let Some(endpoint) = endpoint {
        let previous = endpoint.claim(crate::subscriber::MODE_SOURCE)?;
        let already_a_source = previous == crate::subscriber::MODE_SOURCE;
        if already_a_source {
            return Err(Error::InvalidOperation);
        }
    }
    Ok(CheckedSource { history, topic, input_sources })
}

/// The source owns the subscriber from here. Cycle ticks drain it before capture, so
/// it needs no `WaitSet` registration.
fn add_input_source(
    set: &HyphaWaitSet,
    subscriber: Option<Arc<HyphaSubscriber>>,
    checked: CheckedSource<'_>,
) -> HyphaInputSource {
    let CheckedSource { history, topic, mut input_sources } = checked;
    let inner = Arc::new(CycleInputSource::new(SourceLinks::of(set), subscriber, history, topic));
    input_sources.push(Arc::downgrade(&inner));
    HyphaInputSource { inner }
}

/// Gives up the caller's handle of an input source; a cycle that binds it keeps it. The
/// last handle of a source whose `WaitSet` another thread uses is freed at the next safe
/// point of the holder of that `WaitSet`. It never fails.
pub fn input_source_release(source: Box<HyphaInputSource>) {
    let last_owner = Arc::strong_count(&source.inner) == 1;
    let Some(shared) = source.inner.waitset.upgrade().filter(|_| last_owner) else {
        drop(source);
        return;
    };
    if let Some(claim) = shared.try_claim() {
        drop(source);
        drop(claim);
    } else {
        shared.defer(crate::waitset::Deferred::Source(source));
    }
}

/// Drops the caller's handle of an input source; a cycle that binds it keeps it.
///
/// # Errors
/// `InvalidState` while another thread uses its `WaitSet` and no cycle binds the source;
/// the handle comes back with the error.
pub fn input_source_destroy(
    source: Box<HyphaInputSource>,
) -> Result<(), (Error, Box<HyphaInputSource>)> {
    // A handle that is the last owner frees the receiver and the history. A bound cycle is
    // another owner, so the handle of a bound source only gives up its share.
    let last_owner = Arc::strong_count(&source.inner) == 1;
    if !last_owner {
        drop(source);
        return Ok(());
    }
    let Some(shared) = source.inner.waitset.upgrade() else {
        // COVERAGE: the WaitSet is gone only after its node is destroyed, which no test of this
        // call stages; the C boundary frees such a handle through `input_source_release`.
        drop(source);
        return Ok(());
    };
    // Claimed, so no other thread uses the `WaitSet` while the receiver and the history are
    // freed.
    let Ok(claimed) = shared.claim() else {
        // COVERAGE: the claim fails only while another thread runs the WaitSet, and a handle
        // of a `HyphaWaitSet` that is not `Sync` is not given to that thread in a test.
        return Err((Error::InvalidState, source));
    };
    drop(source);
    drop(claimed);
    Ok(())
}

/// Drain each physical source of `cycle` once into its history for `clock`, for the
/// dispatcher: before a step it cuts itself, and on every turn under simulated time.
/// `InvalidState` inside a step.
pub(crate) fn drain_inputs(cycle: &Cycle, clock: DrainClock) -> Result<(), Error> {
    drain_sources(&cycle.step_ref()?.inputs, clock)
}

/// Check the stream of each input of `cycle` that has a subscriber, at host time
/// `now_nanos`, from the housekeeping of a turn: never inside its step. A cycle whose step
/// runs is skipped.
pub(crate) fn check_input_publishers(cycle: &Cycle, now_nanos: u64) {
    let Ok(step) = cycle.step_ref() else { return };
    for source in &step.inputs {
        if let Some(subscriber) = source.subscriber.as_deref() {
            subscriber.check_no_publisher_warning(now_nanos);
        }
    }
}

/// Drain each physical source once into its history.
///
/// Several bindings and cycles can share a source, whose history is their common snapshot.
pub(super) fn drain_sources(
    inputs: &[Arc<CycleInputSource>],
    clock: DrainClock,
) -> Result<(), Error> {
    for (index, source) in inputs.iter().enumerate() {
        let already_drained = inputs
            .get(..index)
            .is_some_and(|previous| previous.iter().any(|item| Arc::ptr_eq(item, source)));
        if !already_drained {
            source.drain(clock)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{DrainStep, drain_at_most};

    #[test]
    fn a_drain_takes_at_most_its_history_depth_per_call() {
        let mut calls = 0_usize;
        drain_at_most(5, || {
            calls += 1;
            DrainStep::Taken
        });
        assert_eq!(calls, 5, "a queue that never empties stops the call at the limit");
    }

    #[test]
    fn a_sample_left_by_a_bounded_drain_is_taken_by_the_next_call() {
        let queued = std::cell::Cell::new(7_usize);
        let take = || {
            let left = queued.get();
            if left == 0 {
                return DrainStep::Empty;
            }
            queued.set(left - 1);
            DrainStep::Taken
        };
        drain_at_most(5, take);
        assert_eq!(queued.get(), 2, "two samples stay queued");
        drain_at_most(5, take);
        assert_eq!(queued.get(), 0, "the next call takes them");
    }
}
