//! Caller-owned execution at the C ABI.
//!
//! The application takes its node's `WaitSet` (`hypha_node_default_waitset`),
//! attaches work to it, and pulls the work with [`waitset_next`] and [`waitset_done`] on a
//! thread it owns. This module starts no thread.

mod cycle_clock;
pub use cycle_clock::StepRunner;
pub mod dispatch;
pub mod triggered;
mod turn;
mod work;
use dispatch::{CallbackDispatcher, DispatchCore};
pub use turn::Turn;
pub mod configuration;
pub use configuration::{
    WaitSetLease, node_default_waitset, waitset_native_waits, waitset_next_wake, waitset_turns,
};
pub(crate) use configuration::{WaitSetSlot, attach_framework_input};
pub mod registrations;
pub(crate) use registrations::{attach_cycle_timer, attach_driver_cycle, attach_triggered_cycle};
pub use registrations::{
    waitset_attach_data_wake, waitset_attach_subscription, waitset_attach_timer, waitset_detach,
};
pub mod run;
pub use run::{
    Next, Work, WorkKind, mint_token, token_was_minted, waitset_done, waitset_next,
    waitset_request_stop, waitset_run_acted,
};

use std::cell::{Ref, RefCell, RefMut};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

pub(crate) use crate::backend::waitset::Progression;
use crate::backend::waitset::{Answer, Call, EventOutcome, Trigger, WaitSet};
use hypha_core::dispatch::{BatchStep, BatchTurn, DispatchLimits};
use hypha_core::port::dispatch::{AttachmentId, StopReason};

use crate::node::HyphaNode;
use crate::status::Error;
use crate::subscriber::{FrameIdentity, HyphaSubscriber, host_now_nanos};
use hypha_cycle::timer_schedule::Wake;

/// Identifies one registration. Never zero, and never the identifier of
/// another live registration.
pub type HyphaAttachmentId = u64;

/// The `WaitSet` of one node, which owns it. Opaque to the caller.
///
/// One thread at a time uses it: between runs any thread, during a run the thread that
/// opened it with its first `hypha_waitset_next`. During a run another thread may call
/// `hypha_waitset_request_stop`, `hypha_waitset_request_failure` and `hypha_cycle_state`; any
/// other call that names this `WaitSet`, one of its cycles or input sources returns
/// `InvalidState` on that thread and changes nothing. On the run's
/// own thread the caller may attach, detach, and create, configure or destroy a cycle or an
/// input source, between two calls of `hypha_waitset_next` and while it holds an item; the
/// change takes effect at the next `hypha_waitset_next`. A second run on the thread returns
/// `InvalidState`. Each call claims the `WaitSet` for the calling thread, and a run holds the
/// claim from its first `hypha_waitset_next` to its end, so a call or a run that another
/// thread starts meanwhile returns `InvalidState` (#83).
pub struct HyphaWaitSet {
    /// The node this `WaitSet` serves and co-owns: its destruction drops the `WaitSet` first.
    node: Arc<HyphaNode>,
    /// The native listeners. An open run follows each change at its next `next`.
    native: RefCell<WaitSet>,
    /// The state another thread may touch during a run, reached by a place projection
    /// of the raw handle (`&(*waitset).shared`) so no call forms a reference to this
    /// `!Sync` `WaitSet` on a thread other than the run's. Not part of the Rust API.
    #[doc(hidden)]
    pub shared: Arc<WaitSetShared>,
    /// Borrowed mutably by each call of a run.
    registrations: RefCell<Vec<Registration>>,
    /// The cycles of this `WaitSet`, which owns them. Registrations and C handles name a
    /// cycle by its id and look it up in this list.
    cycles: RefCell<Cycles>,
    /// The id the next cycle takes. Starts at one and only grows.
    next_cycle: std::cell::Cell<crate::cycle::CycleId>,
    limits: DispatchLimits,
    input_sources: RefCell<Vec<Weak<crate::cycle::CycleInputSource>>>,
    /// The run in progress, between two of its calls (`run::run_next`, `run::run_done`).
    open_run: RefCell<Option<run::OpenRun>>,
    /// The identity of this `WaitSet` in the process.
    id: WaitSetId,
}

/// A `WaitSet`'s identity in this process. Never reused while the process lives, unlike
/// the `WaitSet`'s address.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WaitSetId(u64);

impl WaitSetId {
    /// The identity as a number, unique in the process.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// A new identity, unique in the process.
    pub(crate) fn next() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

/// The cycles a `WaitSet` owns; nothing holds a cycle's address, so it may move in the list.
pub(crate) type Cycles = Vec<crate::cycle::Cycle>;

// `Send` by its fields: the C ABI lets its caller run it, and destroy its node, on any
// thread, one thread at a time. It stays `!Sync`: its configuration lives in `RefCell`s.
const _: () = {
    const fn moves_between_threads<T: Send>() {} // COVERAGE: checked at compile time, never called.
    moves_between_threads::<HyphaWaitSet>();
};

/// The part of a `WaitSet` that another thread may touch while it runs: whether it runs,
/// the native stop, and the failure the application requested.
pub struct WaitSetShared {
    /// Set while a run owns this `WaitSet`, from its first [`run::waitset_next`] to its end.
    running: std::sync::atomic::AtomicBool,
    /// The only native state another thread accesses during a run.
    stop: crate::backend::waitset::StopHandle,
    /// Set by [`WaitSetShared::request_failure`] from any thread: the current or next run
    /// ends as failed with `ApplicationFailed`. The run that reports it clears it.
    failure: std::sync::atomic::AtomicBool,
    /// The claim token of the thread inside a call or a run on this `WaitSet`, 0 when
    /// none is ([`WaitSetShared::claim`]).
    owner: AtomicU64,
    /// How many claims the owner thread holds: one for each call it is inside, and one for
    /// the run. Only the owner thread changes it.
    depth: AtomicU32,
    /// The destroys a thread could not carry out when it asked, left for the next safe point
    /// of the thread that holds this `WaitSet` ([`HyphaWaitSet::run_deferred`]).
    deferred: std::sync::Mutex<Vec<Deferred>>,
}

/// A destroy that waits for the holder of the `WaitSet`: its caller has given the handle up.
pub(crate) enum Deferred {
    /// A cycle that was destroyed while another thread used the `WaitSet`, or while the
    /// caller worked on one of its steps.
    Cycle(crate::cycle::CycleId),
    /// An input source whose last handle was destroyed while another thread used the
    /// `WaitSet`.
    Source(Box<crate::cycle::HyphaInputSource>),
}

// `hypha_waitset_request_stop` and `hypha_waitset_request_failure` reach this from
// another thread.
const _: () = {
    const fn shared_across_threads<T: Send + Sync>() {} // COVERAGE: checked at compile time, never called.
    shared_across_threads::<WaitSetShared>();
};

impl WaitSetShared {
    /// The state of a new `WaitSet` over the native `stop`: not running, no failure.
    pub(crate) fn new(stop: crate::backend::waitset::StopHandle) -> Self {
        Self {
            running: std::sync::atomic::AtomicBool::new(false),
            stop,
            failure: std::sync::atomic::AtomicBool::new(false),
            owner: AtomicU64::new(0),
            depth: AtomicU32::new(0),
            deferred: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// Leave `item` for the next safe point of the thread that holds this `WaitSet`: the
    /// start of a call of `waitset_next`, the end of `waitset_done`, and the end of a run.
    /// Any thread may call it. A `WaitSet` that is dropped first drops the item.
    pub(crate) fn defer(&self, item: Deferred) {
        crate::locked(&self.deferred).push(item);
    }

    /// Leave the destruction of `cycle` for the holder of this `WaitSet`. Any thread may
    /// call it.
    pub fn defer_cycle_destroy(&self, cycle: crate::cycle::CycleId) {
        self.defer(Deferred::Cycle(cycle));
    }

    fn take_deferred(&self) -> Vec<Deferred> {
        std::mem::take(&mut *crate::locked(&self.deferred))
    }

    /// Whether a run owns this `WaitSet`. Any thread may read it.
    pub(crate) fn is_running(&self) -> bool {
        self.running.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether the application asked for the run to fail. Any thread may read it.
    pub(crate) fn failure_requested(&self) -> bool {
        self.failure.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Clear the failure request and return it: the run that reports it consumes it.
    pub(crate) fn take_failure(&self) -> bool {
        self.failure.swap(false, std::sync::atomic::Ordering::AcqRel)
    }

    /// Ask the run to stop. Any thread may call it. Returns whether a run was in progress.
    ///
    /// # Errors
    /// The transport's error when the stop cannot be signalled.
    pub fn request_stop(&self) -> Result<bool, Error> {
        let was_running = self.is_running();
        self.stop.request_stop().map_err(Error::from)?;
        Ok(was_running)
    }

    /// Ask the run to end as failed. Any thread may call it. Returns what
    /// [`WaitSetShared::request_stop`] returns.
    ///
    /// # Errors
    /// The transport's error when the stop cannot be signalled.
    pub fn request_failure(&self) -> Result<bool, Error> {
        self.failure.store(true, std::sync::atomic::Ordering::Release);
        self.request_stop()
    }
}

impl HyphaWaitSet {
    /// Carry out the destroys that another thread, or a step of this thread, left: a cycle
    /// leaves the list, and a source frees its receiver. One that still meets an open step
    /// waits for the next safe point. The caller holds the claim.
    pub(crate) fn run_deferred(&self) {
        for item in self.shared.take_deferred() {
            match item {
                Deferred::Source(source) => drop(source),
                Deferred::Cycle(cycle) => match crate::cycle::cycle_destroy(self, cycle) {
                    Ok(()) | Err(Error::InvalidArgument) => {}
                    // COVERAGE: a destroy refuses with InvalidState only while a step of the
                    // cycle is open at this safe point, and the run's own steps end before it.
                    Err(Error::InvalidState) => self.shared.defer_cycle_destroy(cycle),
                    // COVERAGE: any other error needs a cell borrowed by a faulty run or a detach that
                    // fails; the cycle then stays listed and the line says so.
                    Err(error) => log::error!(
                        target: "hypha",
                        "hypha: a destroyed cycle stays in its WaitSet: {error:?}"
                    ),
                },
            }
        }
    }

    pub(crate) fn failure_requested(&self) -> bool {
        self.shared.failure_requested()
    }

    pub(crate) fn is_running(&self) -> bool {
        self.shared.is_running()
    }

    /// The node the `WaitSet` serves.
    #[must_use]
    pub fn node(&self) -> &HyphaNode {
        &self.node
    }

    /// The identity of the node, as its endpoints record it.
    pub(crate) fn node_id(&self) -> crate::node::NodeId {
        self.node.id
    }

    /// The identity of this `WaitSet` in the process.
    #[must_use]
    pub fn id(&self) -> WaitSetId {
        self.id
    }

    /// The cycles, shared. `InvalidState` while a configuration call holds them.
    pub(crate) fn cycles(&self) -> Result<Ref<'_, Cycles>, Error> {
        self.cycles.try_borrow().map_err(|_| Error::InvalidState)
    }

    /// The cycle `id`, shared. `InvalidState` while a configuration call holds the
    /// cycles; `InvalidArgument` for an id this `WaitSet` does not hold.
    pub(crate) fn cycle(
        &self,
        id: crate::cycle::CycleId,
    ) -> Result<Ref<'_, crate::cycle::Cycle>, Error> {
        Ref::filter_map(self.cycles()?, |cycles| cycles.iter().find(|cycle| cycle.id == id))
            .map_err(|_| Error::InvalidArgument)
    }

    /// A new cycle id. `ResourceLimit` once the ids ran out, which no process reaches.
    pub(crate) fn take_cycle_id(&self) -> Result<crate::cycle::CycleId, Error> {
        let id = self.next_cycle.get();
        let next = id.checked_add(1).ok_or(Error::ResourceLimit)?;
        self.next_cycle.set(next);
        Ok(id)
    }

    /// The cycles, for a configuration call. `InvalidState` inside a call of the run.
    pub(crate) fn cycles_mut(&self) -> Result<RefMut<'_, Cycles>, Error> {
        self.cycles.try_borrow_mut().map_err(|_| Error::InvalidState)
    }

    /// The input sources created on this `WaitSet`, for a configuration call.
    pub(crate) fn input_sources_mut(
        &self,
    ) -> Result<RefMut<'_, Vec<Weak<crate::cycle::CycleInputSource>>>, Error> {
        self.input_sources.try_borrow_mut().map_err(|_| Error::InvalidState)
    }

    /// A new bell of the native set. `InvalidState` inside a call of the run.
    pub(crate) fn native_bell(&self) -> Result<crate::backend::Bell, Error> {
        Ok(self.native.try_borrow().map_err(|_| Error::InvalidState)?.bell())
    }

    /// Attach `listeners` to the native set. `InvalidState` inside a call of the run.
    fn native_attach(
        &self,
        listeners: Vec<crate::backend::Listener>,
        trigger: Trigger,
    ) -> Result<AttachmentId, Error> {
        let mut native = self.native.try_borrow_mut().map_err(|_| Error::InvalidState)?;
        native.attach(listeners, trigger).map_err(Error::from)
    }
}

/// True while this thread has a `WaitSet` run open.
/// A call that would wait for a round trip is refused here: the run's thread is the one
/// that has to deliver that round trip's answer.
pub(crate) fn in_dispatch() -> bool {
    IN_DISPATCH.with(std::cell::Cell::get)
}

thread_local! {
    static IN_DISPATCH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Why a run returned.
pub const HYPHA_RUN_REASON_STOPPED: u32 = 0;
/// Building the native attachments failed. No callback ran.
pub const HYPHA_RUN_REASON_SETUP_FAILED: u32 = 1;
/// The run failed after it started.
pub const HYPHA_RUN_REASON_RUNTIME_FAILED: u32 = 2;
/// A bounded run reached its time limit. The application asked for no stop.
pub const HYPHA_RUN_REASON_DEADLINE: u32 = 3;

/// The outcome of one run.
#[derive(Debug, Clone, Copy)]
pub struct HyphaWaitSetRunReport {
    /// One of the `HYPHA_RUN_REASON_*` values.
    pub reason: u32,
    /// A status code. Zero when the run stopped as requested.
    pub status: i32,
    /// The registration the failure belongs to. Zero when it belongs to none.
    pub attachment: HyphaAttachmentId,
    /// Callbacks that ran longer than 10 ms of host monotonic time. Each is logged at
    /// most once per 1 s warning interval.
    pub slow_callbacks: u64,
}

/// One sample of a subscription: valid until its work item is done.
#[derive(Debug, Clone, Copy)]
pub struct SampleDelivery<'a> {
    /// The message payload.
    pub payload: &'a [u8],
    /// Topic, schema hash and send times of the frame.
    pub identity: FrameIdentity<'a>,
    /// Nanoseconds between the send and this delivery, on the host monotonic clock.
    pub transport_age_nanos: u64,
}

enum Target {
    /// The registration shares the subscriber until the detach or the destruction of the
    /// `WaitSet`.
    Subscription { subscriber: Arc<HyphaSubscriber> },
    /// Replays latched topics to subscribers that joined late.
    LatchReplay,
    /// A timer of the application, due against framework time. On host time `run_anchored`
    /// is false until the first run turn re-anchors the timer, so the time before the first
    /// run is not counted as missed.
    Timer { cadence: hypha_time::Cadence, run_anchored: bool },
    /// A timer cycle, which its clock steps: at its host deadline, on the epoch grid when it
    /// was attached on simulated time (#282), or as it drives `/clock`.
    Cycle { cycle: crate::cycle::CycleId, clock: Box<dyn crate::timeline::CycleClock> },
    /// A triggered cycle. Its wake serves the fallbacks.
    Triggered(Box<triggered::TriggeredCycle>),
    /// A listener that only wakes the `WaitSet`: one on a framework input of the node's
    /// timeline (`/clock`), whose turn drains the input, or on a triggered cycle's trigger
    /// topic.
    WakeOnly,
    /// The listeners of subscribers that the application reads itself: a sample ends the run
    /// and is left in its queue.
    DataWake,
}

impl Target {
    /// The schedule of a registration that has one: a timer, a timer cycle or a triggered
    /// cycle. The wait and the progress report ask every registration through it.
    fn wake(&self) -> Option<&dyn Wake> {
        match *self {
            Self::Timer { ref cadence, .. } => Some(cadence),
            Self::Cycle { ref clock, .. } => Some(&**clock),
            Self::Triggered(ref state) => Some(&**state),
            _ => None,
        }
    }
}

/// The slow-callback diagnostics of one registration, apart from its target.
struct CallbackWarnings {
    slow_callbacks: u64,
    /// The slow-callback line of this registration: once per warning interval.
    lines: hypha_time::Throttle,
}

impl Default for CallbackWarnings {
    fn default() -> Self {
        Self { slow_callbacks: 0, lines: hypha_time::Throttle::new(WARNING_INTERVAL_NANOS) }
    }
}

/// The least time between two slow-callback lines of one registration.
const WARNING_INTERVAL_NANOS: u64 = 1_000_000_000;

struct Registration {
    id: AttachmentId,
    target: Target,
    warnings: CallbackWarnings,
}

impl Registration {
    fn new(id: AttachmentId, target: Target) -> Self {
        Self { id, target, warnings: CallbackWarnings::default() }
    }

    /// Tell a dispatched subscriber that this registration no longer drains it. Runs
    /// before the registration drops, which can free the last owner of the subscriber.
    fn end_dispatch(&self) {
        if let Target::Subscription { ref subscriber } = self.target {
            subscriber.end_dispatch();
        }
    }
}

impl Drop for HyphaWaitSet {
    fn drop(&mut self) {
        let node = self.node();
        node.timeline.leave(node, self.id);
        for registration in self.registrations.get_mut().iter_mut() {
            registration.end_dispatch();
        }
    }
}

/// The source of the claim tokens; each thread takes one, never 0, on its first claim.
static NEXT_CLAIM_TOKEN: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static CLAIM_TOKEN: u64 = NEXT_CLAIM_TOKEN.fetch_add(1, Ordering::Relaxed);
}

/// The calling thread's claim token.
fn claim_token() -> u64 {
    CLAIM_TOKEN.with(|token| *token)
}

/// The claim of a `WaitSet` by the calling thread for one call, released when it drops. A
/// claim inside a claim of the same thread, such as a call between two calls of a run,
/// nests: the `WaitSet` is free when the outermost one is released.
#[must_use = "the claim holds the WaitSet until it drops"]
pub struct WaitSetClaim<'a> {
    shared: &'a WaitSetShared,
}

impl Drop for WaitSetClaim<'_> {
    fn drop(&mut self) {
        self.shared.release_claim();
    }
}

impl WaitSetShared {
    /// Claim the `WaitSet` for the calling thread until the claim drops: one
    /// compare-and-swap of the owner, so of two threads that start a call or a run at once
    /// exactly one gets it. A C call claims before it forms a reference to the `WaitSet`,
    /// and a run claims from its first call to its end. Any thread may call it.
    ///
    /// # Errors
    /// `InvalidState` while another thread is inside a call or a run on this `WaitSet`;
    /// nothing is claimed then.
    pub fn claim(&self) -> Result<WaitSetClaim<'_>, Error> {
        self.take_claim()?;
        Ok(WaitSetClaim { shared: self })
    }

    /// As [`WaitSetShared::claim`], with no reason and no log line for a `WaitSet` that
    /// another thread holds: the caller has a way to go on without it.
    pub fn try_claim(&self) -> Option<WaitSetClaim<'_>> {
        self.take_claim_quietly().then(|| WaitSetClaim { shared: self })
    }

    /// One more claim of the calling thread, released by [`Self::release_claim`].
    fn take_claim(&self) -> Result<(), Error> {
        if self.take_claim_quietly() {
            return Ok(());
        }
        // The refusal names itself, so `hypha_last_error` never shows an older reason.
        Err(crate::last_error::refuse(
            Error::InvalidState,
            "the WaitSet is in use on another thread: one thread at a time calls or runs it",
        ))
    }

    /// Whether the calling thread now holds one more claim.
    fn take_claim_quietly(&self) -> bool {
        let token = claim_token();
        match self.owner.compare_exchange(0, token, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => self.depth.store(1, Ordering::Release),
            Err(held) if held == token => {
                self.depth.fetch_add(1, Ordering::AcqRel);
            }
            Err(_) => return false,
        }
        true
    }

    /// Give back one claim of the calling thread; the last one frees the `WaitSet`.
    fn release_claim(&self) {
        if self.depth.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.owner.store(0, Ordering::Release);
        }
    }

    /// Whether a run is in progress on the calling thread: the run holds a claim for its
    /// whole length, so a call between its calls is the only one that sees it.
    pub(crate) fn runs_on_this_thread(&self) -> bool {
        self.is_running() && self.owner.load(Ordering::Acquire) == claim_token()
    }
}
