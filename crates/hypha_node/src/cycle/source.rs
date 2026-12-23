//! The inputs of a cycle: each a subscriber, and the bounded history its samples go into.

use std::collections::VecDeque;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};

use super::registration::Cycle;
use super::types::{HyphaCycleBindingOptions, HyphaCycleInputMode};
use crate::status::Error;
use crate::subscriber::HyphaSubscriber;
use crate::waitset::HyphaWaitSet;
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

/// What one input of a cycle reads. The cycle owns it, and one binding reads it.
pub(crate) struct CycleInputSource {
    /// The host clocks of the node that owns the cycle.
    pub(super) clock: &'static dyn crate::timeline::HostClock,
    /// The receiver this source alone drains. `None` for an unwired input.
    pub(crate) subscriber: Option<Arc<HyphaSubscriber>>,
    /// The samples a caller feeds this source in process memory, instead of a subscriber.
    #[cfg(feature = "testing")]
    queue: Option<MemoryQueue>,
    pub(crate) history: Option<Arc<Mutex<hypha_cycle::CycleHistory>>>,
    pub(crate) topic: String,
    /// The replay losses of this input, reported under simulated time.
    pub(crate) fidelity: Mutex<ReplayFidelity>,
    /// The most samples a step takes from a queued (`Arrivals`) binding. `None` for a `Latest`
    /// one, of which a host-time drain stores only the newest sample.
    arrivals: Option<usize>,
    /// Whether the node plays open loop: no round holds a frame across drains.
    pub(super) open_loop: bool,
    /// Samples the port could not decode, each counted once.
    pub(crate) undecodable: std::sync::atomic::AtomicU64,
    /// The undecodable line: at most once per 10 s.
    pub(crate) undecodable_logged: hypha_time::Throttle,
    /// The node's round bound (`HyphaNode::visible_before`): in the lockstep a drain puts
    /// into the history only the frames sent before it. Zero is no bound.
    pub(super) visible_before: Arc<std::sync::atomic::AtomicU64>,
    /// The frames a drain took that were sent at or after the round bound, oldest first:
    /// the next round's drain puts them into the history.
    pub(super) held: Mutex<std::collections::VecDeque<HeldFrame>>,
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

/// What ties a source to its node. A source of the step harness has no node, and it reads the
/// operating system's clocks.
pub(super) struct SourceLinks {
    clock: &'static dyn crate::timeline::HostClock,
    open_loop: bool,
    visible_before: Arc<AtomicU64>,
}

impl SourceLinks {
    fn of(set: &HyphaWaitSet) -> Self {
        Self {
            clock: set.node().host_clock(),
            open_loop: set.node().open_loop(),
            visible_before: Arc::clone(&set.node().visible_before),
        }
    }

    /// The links of a source that has no node.
    #[cfg(feature = "testing")]
    pub(super) fn detached() -> Self {
        Self {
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
    /// The input of a cycle of `set` bound with `options`: it claims `subscriber`, or is
    /// unwired for `None`. A refusal leaves the subscriber unclaimed.
    ///
    /// # Errors
    /// `InvalidTopic` for a subscriber of a pattern (`/*/state`): a cycle input reads named
    /// topics. `InvalidArgument` for a subscriber of another node or a queue too deep for a
    /// history; `InvalidOperation` for a subscriber that something else drains.
    pub(super) fn open(
        set: &HyphaWaitSet,
        subscriber: Option<Arc<HyphaSubscriber>>,
        options: &HyphaCycleBindingOptions,
    ) -> Result<Self, Error> {
        let links = SourceLinks::of(set);
        let Some(endpoint) = subscriber.as_deref() else {
            return Ok(Self::new(links, options, None, None, String::new()));
        };
        let topic = endpoint.topic.clone();
        if topic.contains('*') {
            return Err(crate::last_error::refuse(
                Error::InvalidTopic,
                &format!("a cycle input reads named topics, not the pattern '{topic}'"),
            ));
        }
        if endpoint.owner_node != Some(set.node_id()) {
            return Err(Error::InvalidArgument);
        }
        // The queue plus one slot, so a drain of a full queue keeps the newest sample of the
        // drain before it, or plus the samples one step takes, so a queued binding never loses
        // a sample to the history. A topic of several schemas has one queue per stream. In
        // replay every turn drains the queues, which then hold one chunk of each, and a
        // `Latest` history keeps it and the newest sample before it
        // (replay-flow-control.md §6.7). A drain on host time makes room for the queues of
        // more publishers.
        let beside_the_queue = arrivals_of(options).unwrap_or(0).max(1);
        let depth = endpoint.port.topics_buffer_size().saturating_add(beside_the_queue);
        let history = hypha_cycle::CycleHistory::new(depth).ok_or(Error::InvalidArgument)?;
        endpoint.claim_for_input()?;
        let history = Some(Arc::new(Mutex::new(history)));
        Ok(Self::new(links, options, subscriber, history, topic))
    }

    /// A source for a binding of `options` that reads `subscriber` into `history`.
    pub(super) fn new(
        links: SourceLinks,
        options: &HyphaCycleBindingOptions,
        subscriber: Option<Arc<HyphaSubscriber>>,
        history: Option<Arc<Mutex<hypha_cycle::CycleHistory>>>,
        topic: String,
    ) -> Self {
        Self {
            clock: links.clock,
            subscriber,
            #[cfg(feature = "testing")]
            queue: None,
            history,
            topic,
            fidelity: Mutex::new(ReplayFidelity::default()),
            arrivals: arrivals_of(options),
            open_loop: links.open_loop,
            undecodable: AtomicU64::new(0),
            undecodable_logged: hypha_time::Throttle::new(LOG_INTERVAL_NANOS),
            visible_before: links.visible_before,
            held: Mutex::new(VecDeque::new()),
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

    /// Whether the binding is a queued one.
    #[cfg(feature = "testing")]
    pub(super) const fn is_queued(&self) -> bool {
        self.arrivals.is_some()
    }

    /// Drain the subscriber into the history, for `clock`.
    pub(crate) fn drain(&self, clock: DrainClock) -> Result<(), Error> {
        #[cfg(feature = "testing")]
        if let Some(queue) = self.queue.as_ref() {
            return self.drain_queue(queue, clock);
        }
        let Some(subscriber) = self.subscriber.as_deref() else {
            return if self.history.is_none() { Ok(()) } else { Err(Error::InvalidState) };
        };
        let Some(history) = self.history.as_ref() else {
            // COVERAGE: `open` builds the history together with the subscriber and no later
            // code drops either, so a source with a subscriber has a history.
            return Err(Error::InvalidState);
        };
        let sim = clock == DrainClock::Simulated;
        // One call takes everything queued when it starts, in the queue of every publisher:
        // a receive reads them in a fixed order, so the last would else wait behind the
        // others, and the progress reported after a drain covers every sample sent before it
        // (replay-flow-control.md §4.2).
        let queued = subscriber.port.queued();
        let limit = queued.saturating_add(1);
        // In place: the host clock, and an open-loop playback of a queued binding (the cut of a
        // `Latest` one may pick a sample behind the newest, which the ledger gives back). The
        // lockstep copies: it holds frames across rounds.
        let in_place = !sim || (self.open_loop && self.arrivals.is_some());
        if in_place {
            self.release_spent(history);
        }
        // On the host clock a queued binding needs room for the queues and one step. A replay
        // sizes its history by rule instead (replay-flow-control.md §6.7).
        let host_room = match self.arrivals {
            _ if sim => None,
            Some(arrivals) => Some(queued.saturating_add(arrivals)),
            // A replay cut admits older samples, so only a step on the host clock can do with
            // the newest one.
            None => {
                self.drain_newest(subscriber, history, limit);
                return Ok(());
            }
        };
        // A step reads what was sent before the `/clock` sample of its round: a frame sent
        // at or after it is held for the next round, whichever node ran first.
        let bound =
            if sim { self.visible_before.load(std::sync::atomic::Ordering::Acquire) } else { 0 };
        self.release_held(history, bound);
        if let Some(room) = host_room {
            let mut history = crate::locked(history);
            history.ensure_capacity(room);
            history.begin_batch();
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

    /// Give back the slots of the samples the binding does not read again: a queued one took
    /// them, and a `Latest` one neither holds them as its value nor reads them next.
    fn release_spent(&self, history: &Mutex<hypha_cycle::CycleHistory>) {
        let mut pins = crate::locked(&self.pins);
        if pins.is_empty() {
            return;
        }
        if self.arrivals.is_some() {
            pins.release_taken();
            return;
        }
        let newest = crate::locked(history)
            .samples()
            .back()
            .and_then(|sample| sample.payload.as_pinned().cloned());
        pins.release_superseded(newest.as_ref());
    }

    /// Copy the oldest sample read in place out of its slot, for a receive that finds none
    /// free. False when none is in place.
    fn copy_oldest(&self) -> bool {
        let copied = crate::locked(&self.pins).copy_oldest();
        self.pins_copied.fetch_add(u64::from(copied), std::sync::atomic::Ordering::Relaxed);
        copied
    }

    /// Say at most every 10 s that the queued binding reads fewer samples than arrive.
    fn warn_of_copies(&self) {
        let total = self.pins_copied.load(std::sync::atomic::Ordering::Relaxed);
        let now = crate::subscriber::host_now_nanos(self.clock);
        if self.pins_copied_logged.due(now).is_some() {
            log::warn!(target: "hypha/cycle", "hypha: input '{}': a sample read in place was copied, to free a slot of its subscriber for the next (copied {} so far); the step takes fewer samples than arrive", self.topic, total);
        }
    }

    /// A host drain for a `Latest` binding: only the newest frame is pushed. The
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

/// The samples one step takes from a queued binding of `options`; `None` for a `Latest` one.
fn arrivals_of(options: &HyphaCycleBindingOptions) -> Option<usize> {
    (options.mode != HyphaCycleInputMode::Latest).then_some(options.max_samples_per_iteration)
}

/// Drain each input of `cycle` into its history for `clock`, for the dispatcher: before a step
/// it cuts itself, and on every turn under simulated time.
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

/// Drain each of `inputs` into its history.
pub(super) fn drain_sources(inputs: &[CycleInputSource], clock: DrainClock) -> Result<(), Error> {
    inputs.iter().try_for_each(|input| input.drain(clock))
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
