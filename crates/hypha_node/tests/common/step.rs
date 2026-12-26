//! What a test step gets and the helpers it reads its image with, the record a recording
//! step keeps, and a timer and a subscription whose callback is a closure. A test value
//! travels as a one-byte payload: [`sample`] builds it and [`value_of`] reads it back.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use hypha_cycle::HistorySample;
use hypha_node::cycle::{HyphaCycleTime, InputState, InputVerdict};
use hypha_node::safe::{
    self, CallbackAction, CycleId, EmissionView, Error, HyphaPublisher, HyphaSubscriber,
    HyphaWaitSet, HyphaWaitSetRunReport, ImageView, Next, SampleDelivery, WaitSetId,
};
use hypha_node::waitset::HyphaAttachmentId;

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
    pub(crate) fn binding(&self, index: u32) -> Result<InputState, Error> {
        safe::image_binding(self.image, index)
    }

    /// The samples binding `index` holds in this step; none past the last binding.
    pub(crate) fn samples(&self, index: u32) -> Vec<&HistorySample> {
        let count =
            self.binding(index).map_or(0, |view| view.capture.unwrap_or_default().sample_count);
        (0..count).map(|at| safe::image_sample(self.image, index, at).expect("a sample")).collect()
    }

    /// The values of the samples binding `index` holds, oldest first.
    pub(crate) fn values(&self, index: u32) -> Vec<u8> {
        self.samples(index).into_iter().map(value_of).collect()
    }

    /// Stage `bytes` on output `output`: reserve, copy and commit. A reserve that finds no
    /// free loan stages a dropped message.
    pub(crate) fn emit(&mut self, output: u32, bytes: &[u8]) -> Result<(), Error> {
        // No slot: the message is staged as dropped, and no reservation is open to commit.
        let Some(slot) = safe::emission_reserve(self.emission, output, bytes.len())? else {
            return Ok(());
        };
        slot.copy_from_slice(bytes);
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
    pub(crate) verdict: InputVerdict,
    /// The value of the newest sample the step took; `None` when it took none.
    pub(crate) newest: Option<u8>,
}

impl Seen {
    /// What `step` sees of its first binding; a cycle without an input sees none.
    pub(crate) fn of(step: &Step<'_, '_, '_, '_>) -> Self {
        let report = step.binding(0).ok().and_then(|view| view.capture).unwrap_or_default();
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

/// The callback of one attachment, which the fixture keeps by its id: the safe API hands the
/// run its work, and [`run_pulled`] calls the closure the attach named.
enum Handler {
    Sample(SampleHandler),
    Timer(Box<dyn FnMut(u64) -> CallbackAction + Send>),
}

type SampleHandler = Box<dyn FnMut(&SampleDelivery<'_>, &HyphaWaitSet) -> CallbackAction + Send>;

type Registry = HashMap<(WaitSetId, HyphaAttachmentId), Handler>;

/// The handlers of every attachment of the test binary. A set is never reused, so an entry
/// of a destroyed one is dead weight, not a hazard.
static HANDLERS: LazyLock<Mutex<Registry>> = LazyLock::new(Mutex::default);

/// The step of a test cycle and its counter of steps.
struct StepHandler {
    steps: Arc<AtomicU64>,
    run: Box<dyn FnMut(&mut Step<'_, '_, '_, '_>) -> CallbackAction + Send>,
}

/// The steps of the test cycles, by their `WaitSet` and id.
static STEPS: LazyLock<Mutex<HashMap<(WaitSetId, CycleId), StepHandler>>> =
    LazyLock::new(Mutex::default);

fn step_handlers() -> MutexGuard<'static, HashMap<(WaitSetId, CycleId), StepHandler>> {
    STEPS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Make `run` the step of the cycle `id` of `set`, counting each step in `steps`.
pub(crate) fn register_step(
    set: &HyphaWaitSet,
    id: CycleId,
    steps: Arc<AtomicU64>,
    run: impl FnMut(&mut Step<'_, '_, '_, '_>) -> CallbackAction + Send + 'static,
) {
    step_handlers().insert((set.id(), id), StepHandler { steps, run: Box::new(run) });
}

/// Run the step of the cycle `id` on the open step's views and `time`; what it answers.
/// A cycle with no registered step answers `InvalidState`.
fn serve_step(
    set: &HyphaWaitSet,
    id: CycleId,
    time: &HyphaCycleTime,
    image: &ImageView<'_>,
    emission: &mut EmissionView<'_, '_>,
) -> CallbackAction {
    let key = (set.id(), id);
    let Some(mut handler) = step_handlers().remove(&key) else {
        return CallbackAction::Fail(Error::InvalidState);
    };
    let number = handler.steps.fetch_add(1, Ordering::SeqCst).saturating_add(1);
    let answer = (handler.run)(&mut Step { number, image, time, emission });
    step_handlers().insert(key, handler);
    answer
}

/// One step of the committed cycle `id` outside a run, as its timer asks: what it answers the
/// run. The step reads its views as a step of a run does.
pub(crate) fn tick(set: &HyphaWaitSet, id: CycleId) -> CallbackAction {
    safe::cycle_tick(set, id, 0, |image, time, emission| serve_step(set, id, time, image, emission))
}

fn handlers() -> MutexGuard<'static, Registry> {
    HANDLERS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Attach `subscriber` to `set` with the callback `deliver`.
pub(crate) fn attach_subscription(
    set: &HyphaWaitSet,
    subscriber: Arc<HyphaSubscriber>,
    deliver: impl FnMut(&SampleDelivery<'_>) -> CallbackAction + Send + 'static,
) -> HyphaAttachmentId {
    let mut deliver = deliver;
    attach_subscription_with_set(set, subscriber, move |sample, _| deliver(sample))
}

/// [`attach_subscription`], with a callback that also gets the `WaitSet`.
pub(crate) fn attach_subscription_with_set(
    set: &HyphaWaitSet,
    subscriber: Arc<HyphaSubscriber>,
    deliver: impl FnMut(&SampleDelivery<'_>, &HyphaWaitSet) -> CallbackAction + Send + 'static,
) -> HyphaAttachmentId {
    let id = safe::waitset_attach_subscription(set, subscriber).expect("a subscription");
    handlers().insert((set.id(), id), Handler::Sample(Box::new(deliver)));
    id
}

/// Attach a timer of `period_nanos` to `set` whose callback is `tick(missed periods)`.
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
    let id = safe::waitset_attach_timer(set, Duration::from_nanos(period_nanos))?;
    handlers().insert((set.id(), id), Handler::Timer(Box::new(tick)));
    Ok(id)
}

/// What a handler's answer asks of the run, as the pull API takes it: a failure ends the run
/// with its error and a continue goes on.
fn answered(answer: CallbackAction) -> Result<(), Error> {
    match answer {
        CallbackAction::Continue => Ok(()),
        CallbackAction::Fail(error) => Err(error),
    }
}

/// A handler's way to stop the run of `set`: ask for the stop, as a shutdown does, and go on.
pub(crate) fn stopper(set: &HyphaWaitSet) -> impl Fn() -> CallbackAction + Send + 'static {
    let shared = Arc::clone(&set.shared);
    move || {
        shared.request_stop().expect("a stop request");
        CallbackAction::Continue
    }
}

/// Serve one item of work of `set`: call the handler its attach named, or run the step of its
/// cycle, and return what the item gives back to the run.
pub(crate) fn serve(set: &HyphaWaitSet, work: &safe::Work) -> Result<(), Error> {
    if let safe::WorkKind::Step { cycle, time } = work.kind() {
        let answer = safe::cycle_step_access(set, cycle, |image, emission| {
            serve_step(set, cycle, &time, image, emission)
        })
        .unwrap_or_else(CallbackAction::Fail);
        return answered(answer);
    }
    let key = (set.id(), work.attachment());
    let Some(mut handler) = handlers().remove(&key) else {
        return Ok(());
    };
    let answer = match (&mut handler, work.kind()) {
        (Handler::Sample(deliver), safe::WorkKind::Sample(sample)) => deliver(&sample, set),
        (Handler::Timer(tick), safe::WorkKind::Timer { missed_periods }) => tick(missed_periods),
        _ => CallbackAction::Fail(Error::InvalidState),
    };
    handlers().insert(key, handler);
    answered(answer)
}

/// Run `set` for at most `limit` (`None`: until a stop or a failure), serving each item
/// ([`serve`]), and return the report of the run.
pub(crate) fn run_pulled(set: &HyphaWaitSet, limit: Option<Duration>) -> HyphaWaitSetRunReport {
    loop {
        match safe::waitset_next(set, limit).expect("a run") {
            Next::End(report) => return report,
            Next::Work(work) => {
                let answer = serve(set, &work);
                safe::waitset_done(set, work, answer).expect("done");
            }
        }
    }
}
