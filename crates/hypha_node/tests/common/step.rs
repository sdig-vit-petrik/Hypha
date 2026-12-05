//! What a test step gets and the helpers it reads its image with, the record a recording
//! step keeps, and a timer and a subscription whose callback is a closure. A test value
//! travels as a one-byte payload: [`sample`] builds it and [`value_of`] reads it back.

use std::cell::RefCell;
use std::sync::{Arc, Mutex, PoisonError};

use hypha_cycle::HistorySample;
use hypha_node::cycle::{HyphaCycleBindingView, HyphaCycleTime};
use hypha_node::safe::{
    self, CallbackAction, DeliveryHandler, EmissionView, Error, ForeignCallbacks, HyphaPublisher,
    HyphaSubscriber, HyphaWaitSet, ImageView, IntervalHandler, SampleDelivery, SubscriptionHandler,
};
use hypha_node::waitset::{
    HYPHA_ATTACH_TIMER, HyphaAttachment, HyphaAttachmentId, HyphaCallbackResult, HyphaDelivery,
};

use super::Cycle;

/// One step of a test cycle: its number from 1, its image, its time and its emission.
pub(crate) struct Step<'s, 'i, 'e, 'b> {
    pub(crate) number: u64,
    pub(crate) image: &'s ImageView<'i>,
    pub(crate) time: &'s HyphaCycleTime,
    pub(crate) emission: &'s mut EmissionView<'e, 'b>,
}

impl Step<'_, '_, '_, '_> {
    /// Binding `index` as this step sees it.
    pub(crate) fn binding(&self, index: u32) -> Result<HyphaCycleBindingView, Error> {
        safe::image_binding(self.image, index)
    }

    /// The samples binding `index` holds in this step; none past the last binding.
    pub(crate) fn samples(&self, index: u32) -> Vec<&HistorySample> {
        let count = self.binding(index).map_or(0, |view| view.health.capture.sample_count);
        (0..count).map(|at| safe::image_sample(self.image, index, at).expect("a sample")).collect()
    }

    /// The values of the samples binding `index` holds, oldest first.
    pub(crate) fn values(&self, index: u32) -> Vec<u8> {
        self.samples(index).into_iter().map(value_of).collect()
    }

    /// Stage `bytes` on output `output`: reserve, copy and commit. A reserve that finds no
    /// free loan stages a dropped message.
    pub(crate) fn emit(&mut self, output: u32, bytes: &[u8]) -> Result<(), Error> {
        if let Some(slot) = safe::emission_reserve(self.emission, output, bytes.len())? {
            slot.copy_from_slice(bytes);
        }
        safe::emission_commit(self.emission)
    }
}

/// The payload of the test value `value`.
pub(crate) fn sample(value: u8) -> Vec<u8> {
    vec![value]
}

/// The test value a sample carries: its first byte.
pub(crate) fn value_of(sample: &HistorySample) -> u8 {
    sample.payload.with_bytes(|bytes| bytes.first().copied()).expect("a test value")
}

/// Send the test value `value` stamped with framework time `stamp_nanos`.
pub(crate) fn send_value(publisher: &HyphaPublisher, value: u8, stamp_nanos: i64) {
    super::send_at(publisher, &sample(value), stamp_nanos);
}

/// What a recording step saw of its first binding at its time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Seen {
    pub(crate) scheduled: i64,
    pub(crate) missed: u64,
    pub(crate) samples: usize,
    pub(crate) verdict: u32,
    /// The value of the newest sample the step took; `None` when it took none.
    pub(crate) newest: Option<u8>,
}

impl Seen {
    /// What `step` sees of its first binding; a cycle without an input sees none.
    pub(crate) fn of(step: &Step<'_, '_, '_, '_>) -> Self {
        let report = step.binding(0).map(|view| view.health.capture).unwrap_or_default();
        Self {
            scheduled: step.time.scheduled_nanos,
            missed: step.time.missed_periods,
            samples: report.sample_count,
            verdict: report.verdict,
            newest: step.values(0).last().copied(),
        }
    }
}

/// A list that a step appends to and the test reads.
pub(crate) type Log<T> = Arc<Mutex<Vec<T>>>;

/// A copy of what `log` holds.
pub(crate) fn log<T: Clone>(log: &Log<T>) -> Vec<T> {
    log.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Append `item` to `log`.
pub(crate) fn push<T>(log: &Log<T>, item: T) {
    log.lock().unwrap_or_else(PoisonError::into_inner).push(item);
}

/// A cycle of `period_nanos` that records what each step saw ([`Seen`]).
pub(crate) fn recording(set: &HyphaWaitSet, period_nanos: u64) -> (Cycle, Log<Seen>) {
    let seen = Log::default();
    let kept = Arc::clone(&seen);
    let cycle = super::stepping(set, period_nanos, move |step| {
        push(&kept, Seen::of(step));
        CallbackAction::Continue
    });
    (cycle, seen)
}

/// A subscription callback that is a closure.
struct Deliver<F>(F);

impl<F: FnMut(&SampleDelivery<'_>) -> CallbackAction + Send> SubscriptionHandler for Deliver<F> {
    fn deliver(&mut self, delivery: &SampleDelivery<'_>, _: &HyphaWaitSet) -> CallbackAction {
        (self.0)(delivery)
    }
}

/// A subscription handler whose callback is `deliver`.
pub(crate) fn handler(
    deliver: impl FnMut(&SampleDelivery<'_>) -> CallbackAction + Send + 'static,
) -> Box<dyn SubscriptionHandler> {
    Box::new(Deliver(deliver))
}

/// Attach `subscriber` to `set` with the callback `deliver`.
pub(crate) fn attach_subscription(
    set: &HyphaWaitSet,
    subscriber: Arc<HyphaSubscriber>,
    deliver: impl FnMut(&SampleDelivery<'_>) -> CallbackAction + Send + 'static,
) -> HyphaAttachmentId {
    safe::waitset_attach_subscription(set, subscriber, handler(deliver)).expect("a subscription")
}

/// The timer callback of the attach below: it takes the handler [`attach_timer`] left.
struct TestTimer;

thread_local! {
    static TIMER: RefCell<Option<Box<dyn IntervalHandler>>> = RefCell::new(None);
}

/// A timer handler that is a closure.
struct Tick<F>(F);

impl<F: FnMut(u64) -> CallbackAction + Send> IntervalHandler for Tick<F> {
    fn tick(&mut self, missed_periods: u64) -> CallbackAction {
        (self.0)(missed_periods)
    }
}

/// A subscription callback this fixture never attaches.
struct NoDelivery;

impl DeliveryHandler for NoDelivery {
    fn deliver(&mut self, _: &HyphaDelivery) -> CallbackAction {
        CallbackAction::Continue
    }
}

impl ForeignCallbacks for TestTimer {
    fn subscription(_: &HyphaAttachment) -> Box<dyn DeliveryHandler> {
        Box::new(NoDelivery)
    }

    fn timer(_: &HyphaAttachment) -> Box<dyn IntervalHandler> {
        TIMER.with(|slot| slot.borrow_mut().take()).expect("the handler of the attach")
    }
}

/// The C callback the timer record names; the attach replaces it with the closure.
extern "C" fn unused_tick(_: u64, _: *mut std::ffi::c_void) -> HyphaCallbackResult {
    HyphaCallbackResult { action: 0, status: 0 }
}

/// Attach a timer of `period_nanos` to `set` whose callback is `tick(missed periods)`. The
/// safe API attaches a timer only as a C record, so the closure goes through
/// [`ForeignCallbacks`].
pub(crate) fn attach_timer(
    set: &HyphaWaitSet,
    period_nanos: u64,
    tick: impl FnMut(u64) -> CallbackAction + Send + 'static,
) -> HyphaAttachmentId {
    try_attach_timer(set, period_nanos, tick).expect("a timer")
}

/// [`attach_timer`], or the refusal of the attach.
pub(crate) fn try_attach_timer(
    set: &HyphaWaitSet,
    period_nanos: u64,
    tick: impl FnMut(u64) -> CallbackAction + Send + 'static,
) -> Result<HyphaAttachmentId, Error> {
    TIMER.with(|slot| *slot.borrow_mut() = Some(Box::new(Tick(tick))));
    let record = HyphaAttachment {
        kind: HYPHA_ATTACH_TIMER,
        context: std::ptr::null_mut(),
        release: None,
        subscriber: std::ptr::null_mut(),
        subscription_callback: None,
        period_nanos,
        periodic_callback: Some(unused_tick),
    };
    let no_subscriber = |_| Vec::new().pop().expect("a timer shares no subscriber");
    safe::waitset_attach_foreign::<TestTimer, _>(|| Ok(set), &record, no_subscriber)
}
