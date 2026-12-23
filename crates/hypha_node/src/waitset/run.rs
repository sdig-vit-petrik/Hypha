//! `WaitSet` run ownership: the caller pulls the work of a run with [`waitset_next`] and
//! gives each item back with [`waitset_done`].
//!
//! The first `waitset_next` opens a run and claims the `WaitSet` for the calling thread until
//! the run ends. A step of a cycle runs inside `waitset_next`; a sample or a timer period is
//! handed out as a [`Work`] item, which the caller works on and gives to `waitset_done`.
//!
//! `hypha_waitset_request_stop` is idempotent and always records the stop, even before
//! the run starts; the run consumes it, so a stop never carries into a later run. It
//! returns `InvalidState` when no run was in progress, which is not a refusal.
//!
//! `hypha_waitset_request_failure` records the failure, then requests the stop. The run that
//! ends while it is recorded reports `HYPHA_RUN_REASON_RUNTIME_FAILED` with status
//! `ApplicationFailed`, and clears it. A cycle step that returns while it is recorded sends
//! none of its staged messages.

use std::sync::atomic::{AtomicU64, Ordering};

use hypha_core::port::PortError;
use hypha_core::port::dispatch::RunReport;

use super::dispatch::OpenCall;
use super::work::WorkItem;
use super::{
    CallbackDispatcher, DispatchCore, Duration, Error, HYPHA_RUN_REASON_DEADLINE,
    HYPHA_RUN_REASON_RUNTIME_FAILED, HYPHA_RUN_REASON_SETUP_FAILED, HYPHA_RUN_REASON_STOPPED,
    HyphaAttachmentId, HyphaWaitSet, HyphaWaitSetRunReport, IN_DISPATCH, Progression,
    SampleDelivery, StopReason, in_dispatch,
};
use crate::backend::waitset::{Next as NativeNext, RunLoop, WaitSet};
use crate::status::CallbackAction;

/// The source of work tokens: a token names one item of one run of one `WaitSet`, or one
/// step of the step harness, never 0.
static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

/// A new token, which no other item or step has had in this process.
#[must_use]
pub fn mint_token() -> u64 {
    NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)
}

/// Whether `token` was ever minted: false for zero and for a number no item or step has had.
#[must_use]
pub fn token_was_minted(token: u64) -> bool {
    token != 0 && token < NEXT_TOKEN.load(Ordering::Relaxed)
}

/// One item of work a run hands out: a sample to take, a timer period to serve or a cycle step
/// to run. It owns what it holds, so a sample stays valid until the item is given to
/// [`waitset_done`].
pub struct Work {
    token: u64,
    /// The host clocks of the node, which the delivery's transport age reads.
    clock: &'static dyn crate::timeline::HostClock,
    /// A sample, a timer or a step the caller works on; a step with no work stays in the run.
    item: WorkItem,
    /// Holds the framework time of a step on the thread until the step is done.
    #[expect(dead_code, reason = "held for its drop, which restores the thread's time")]
    step_time: Option<hypha_time::StepTimeGuard>,
}

/// What a [`Work`] item is, borrowed from it.
#[derive(Debug, Clone, Copy)]
pub enum WorkKind<'a> {
    /// One validated sample of a subscription.
    Sample(SampleDelivery<'a>),
    /// One call of a timer, with the periods missed since its previous call (0 on time).
    Timer {
        /// The periods missed since the previous call; not a running total.
        missed_periods: u64,
    },
    /// One step of a cycle. The caller reads its image and stages its messages with
    /// [`cycle_step_access`](crate::cycle::cycle_step_access), then gives the item back.
    Step {
        /// The cycle the step belongs to.
        cycle: crate::cycle::CycleId,
        /// The time of the step.
        time: crate::cycle::HyphaCycleTime,
    },
}

impl Work {
    /// The token of this item, which names it for the run.
    #[must_use]
    pub const fn token(&self) -> u64 {
        self.token
    }

    /// The registration the item belongs to.
    #[must_use]
    pub fn attachment(&self) -> HyphaAttachmentId {
        self.item.attachment()
    }

    /// What the item is.
    #[must_use]
    pub fn kind(&self) -> WorkKind<'_> {
        if let Some((cycle, time, _)) = self.item.step() {
            return WorkKind::Step { cycle, time };
        }
        self.item.sample().map_or_else(
            || WorkKind::Timer { missed_periods: self.item.missed() },
            |sample| WorkKind::Sample(super::work::sample_delivery(sample, self.clock)),
        )
    }
}

/// What [`waitset_next`] returns.
pub enum Next {
    /// An item to work on, then give to [`waitset_done`].
    Work(Work),
    /// The run is over, with its report.
    End(HyphaWaitSetRunReport),
}

/// A run of a `WaitSet` between two of its calls. It borrows nothing: each call builds
/// the dispatcher over it, and the registrations and cycles stay free between calls. It
/// stays in the `WaitSet` after its run, so the next run reuses its buffers.
pub(crate) struct OpenRun {
    /// Whether a run is in progress.
    active: bool,
    /// What the dispatcher keeps between calls.
    core: DispatchCore,
    cursor: Cursor,
}

/// Where the run stands: the native run loop, the call whose items are open, the end that a
/// finished item brought, and the item the caller works on: its token, and the cycle when it
/// is a step.
struct Cursor {
    native: RunLoop,
    call: Option<OpenCall>,
    ended: Option<RunReport>,
    item: Option<(u64, Option<crate::cycle::CycleId>)>,
}

impl Cursor {
    /// End the open call `open`, whose items came to `decision`, and give the native
    /// run loop its answer.
    fn close(
        &mut self,
        dispatcher: &mut CallbackDispatcher<'_>,
        open: OpenCall,
        decision: Progression,
    ) {
        self.call = None;
        let answer = dispatcher.end_call(open, decision);
        self.ended = self.native.answer(answer);
    }
}

/// What [`run_next`] hands out.
enum RunStep {
    /// A step with no work for the caller (its capture failed): finish it here.
    Step(WorkItem),
    /// A sample, a timer period or a step, for the caller.
    Work(Work),
    /// The run is over, with the native report.
    End(RunReport),
}

/// End the open run of `set`, if one is open: what its callbacks counted as slow.
fn end_open_run(set: &HyphaWaitSet) -> u64 {
    let Ok(mut open) = set.open_run.try_borrow_mut() else {
        // COVERAGE: no call of the run holds the cell when the run ends.
        return 0;
    };
    open.as_mut().filter(|open| open.active).map_or(0, |open| {
        open.active = false;
        open.core.slow_callbacks
    })
}

/// Run `call` with the dispatcher of `set` built over its open run, for this call only.
///
/// # Errors
/// `InvalidState` when no run is open or a cell is borrowed: a call inside a call.
fn with_run<R>(
    set: &HyphaWaitSet,
    call: impl FnOnce(&mut CallbackDispatcher<'_>, &mut Cursor, &WaitSet) -> R,
) -> Result<R, Error> {
    let (Ok(mut open), Ok(mut registrations), Ok(cycles), Ok(native)) = (
        set.open_run.try_borrow_mut(),
        set.registrations.try_borrow_mut(),
        set.cycles.try_borrow(),
        set.native.try_borrow(),
    ) else {
        // COVERAGE: the run's own calls take these cells one at a time and a call inside a call
        // is refused earlier; a held cell here is a callback that borrows them, which no test
        // writes.
        return Err(Error::InvalidState);
    };
    let OpenRun { core, cursor, .. } =
        open.as_mut().filter(|open| open.active).ok_or(Error::InvalidState)?;
    let mut dispatcher = CallbackDispatcher {
        core,
        registrations: &mut registrations,
        cycles: &cycles,
        waitset: set.id(),
        set,
        node: set.node(),
    };
    Ok(call(&mut dispatcher, cursor, &native))
}

/// The next work item of the open run of `set`, or its end. Waits as the run needs. An item
/// still open ends the run as failed with `InvalidState`.
///
/// # Errors
/// `InvalidState` when no run is open, or inside another call of it.
fn run_next(set: &HyphaWaitSet) -> Result<RunStep, Error> {
    with_run(set, |dispatcher, cursor, native| {
        if let Some((_, step)) = cursor.item.take() {
            // A step is ended as a failed one, or the next step would read what it left.
            if let Some(cycle) = step.and_then(|cycle| set.cycle(cycle).ok()) {
                let failed = CallbackAction::Fail(Error::InvalidState);
                let _ = crate::cycle::step_end(&cycle, set, Some(failed));
            }
            return RunStep::End(RunReport::runtime_failed(PortError::InvalidState, None));
        }
        loop {
            if let Some(report) = cursor.ended.take() {
                return RunStep::End(report);
            }
            if let Some(open) = cursor.call {
                let advanced = dispatcher.advance();
                // Any item, also a step that ends here, is something the turn did.
                dispatcher.core.acted |= matches!(advanced, Ok(Some(_)));
                let decision = match advanced {
                    Ok(Some(item @ WorkItem::Step(_))) if item.step().is_none() => {
                        // COVERAGE: a step comes without work only when its capture failed, and
                        // a capture fails only for a host step of a triggered cycle (`cycle_tick`)
                        // or a negative steady reading, which a run makes neither.
                        return RunStep::Step(item);
                    }
                    Ok(Some(item)) => {
                        let token = mint_token();
                        let step = item.step();
                        cursor.item = Some((token, step.map(|(cycle, ..)| cycle)));
                        let step_time = step
                            .map(|(_, _, step_nanos)| hypha_time::StepTimeGuard::hold(step_nanos));
                        return RunStep::Work(Work {
                            token,
                            clock: dispatcher.node.host_clock(),
                            item,
                            step_time,
                        });
                    }
                    Ok(None) => Progression::Continue,
                    Err(decision) => decision,
                };
                cursor.close(dispatcher, open, decision);
                continue;
            }
            match cursor.native.next(native, |now| dispatcher.next_deadline(now)) {
                NativeNext::End(report) => return RunStep::End(report),
                NativeNext::Call(call) => match dispatcher.begin_call(call) {
                    Ok(open) => cursor.call = Some(open),
                    Err(answer) => cursor.ended = cursor.native.answer(answer),
                },
            }
        }
    })
}

/// Whether the caller works on an open step of `cycle` in a run of `set`, or a call of the
/// run is in progress, which a cycle's destruction must not meet.
pub(crate) fn step_is_out(set: &HyphaWaitSet, cycle: crate::cycle::CycleId) -> bool {
    set.open_run.try_borrow().map_or(true, |run| {
        run.as_ref().is_some_and(|run| {
            run.active && run.cursor.item.is_some_and(|(_, step)| step == Some(cycle))
        })
    })
}

/// Finish `item` of the open run of `set`, whose handler answered `answer`. An answer
/// that stops or fails the run ends the call the item belongs to.
///
/// # Errors
/// As [`run_next`].
fn run_done(set: &HyphaWaitSet, item: WorkItem, answer: CallbackAction) -> Result<(), Error> {
    // COVERAGE: reached only through `run_step`, for a step that came without work.
    with_run(set, |dispatcher, cursor, _| finish_item(dispatcher, cursor, item, answer))
} // COVERAGE: see the first line of the function

/// See [`run_done`], inside a call of the run.
fn finish_item(
    dispatcher: &mut CallbackDispatcher<'_>,
    cursor: &mut Cursor,
    item: WorkItem,
    answer: CallbackAction,
) {
    let decision = dispatcher.finish(item, answer);
    if decision != Progression::Continue
        && let Some(open) = cursor.call
    {
        cursor.close(dispatcher, open, decision);
    }
}

/// Finish the step `item` of the open run of `set`, which has no work for the caller.
///
/// # Errors
/// As [`run_next`].
fn run_step(set: &HyphaWaitSet, item: WorkItem) -> Result<(), Error> {
    // COVERAGE: reached only for a step that came without work (see `run_next`).
    run_done(set, item, CallbackAction::Continue)
} // COVERAGE: see the first line of the function

/// Open a run of `set` with `budget` calls a turn, for at most `limit`.
///
/// # Errors
/// `InvalidState` when a cell is borrowed.
fn open_run(set: &HyphaWaitSet, budget: u32, limit: Option<Duration>) -> Result<(), Error> {
    let deadline = limit.and_then(|limit| set.node().host_clock().instant().checked_add(limit));
    let (Ok(native), Ok(registrations), Ok(mut open)) =
        (set.native.try_borrow(), set.registrations.try_borrow(), set.open_run.try_borrow_mut())
    else {
        // COVERAGE: a call of this WaitSet holds no cell while a run starts: the claim admits
        // one caller, and a callback that borrows a cell is a bug no test writes.
        return Err(Error::InvalidState);
    };
    let batch_size = set.limits.batch_size();
    if let Some(open) = open.as_mut() {
        open.core.reset(batch_size);
        native.restart_run(&mut open.cursor.native, budget, deadline);
        open.cursor.call = None;
        open.cursor.ended = None;
        open.cursor.item = None;
        open.active = true;
        return Ok(());
    }
    let core = DispatchCore {
        batch_size,
        due: Vec::with_capacity(registrations.len()),
        ..DispatchCore::default()
    };
    let cursor =
        Cursor { native: native.start_run(budget, deadline), call: None, ended: None, item: None };
    *open = Some(OpenRun { active: true, core, cursor });
    Ok(())
}

/// Open a run of `set` for at most `limit`, claiming the `WaitSet` for the calling thread
/// until the run ends. `Some` is the report of a run that could not start and is over.
///
/// # Errors
/// `InvalidState` for a run inside a run, or while another thread is inside a call or a run
/// on `set`.
fn start(
    set: &HyphaWaitSet,
    limit: Option<Duration>,
) -> Result<Option<HyphaWaitSetRunReport>, Error> {
    if in_dispatch() {
        return Err(Error::InvalidState);
    }
    // Held to the run's end: a call or a run another thread starts meanwhile is refused.
    set.shared.take_claim()?;
    let running = &set.shared.running;
    if running.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        // COVERAGE: `take_claim` admits one thread at a time, and `running` is set only under
        // it, so it is false here; the flag is a second guard.
        set.shared.release_claim();
        return Err(Error::InvalidState);
    }
    if open_run(set, set.limits.dispatch_budget(), limit).is_err() {
        // COVERAGE: `running` is claimed above, so no caller holds these cells; a held
        // borrow would end the run with SetupFailed and InvalidState.
        let report = RunReport {
            reason: StopReason::SetupFailed,
            error: Some(PortError::InvalidState),
            attachment: None,
        };
        return Ok(Some(end_run(set, report)));
    }
    IN_DISPATCH.with(|active| active.set(true));
    Ok(None)
}

/// End the run of `set` with the native `report`: the work after its last item, and the
/// report as the caller reads it.
fn end_run(set: &HyphaWaitSet, report: RunReport) -> HyphaWaitSetRunReport {
    let slow_callbacks = end_open_run(set);
    let report = set.native.try_borrow().map_or(report, |native| native.end_run(report));
    IN_DISPATCH.with(|active| active.set(false));
    set.shared.running.store(false, Ordering::SeqCst);

    // The application's failure request wins over whatever ended the loop.
    let failure_requested = set.shared.take_failure();
    let (reason, status, attachment) = match report.reason {
        _ if failure_requested => {
            (HYPHA_RUN_REASON_RUNTIME_FAILED, Error::ApplicationFailed as i32, 0)
        }
        StopReason::Requested => (HYPHA_RUN_REASON_STOPPED, 0, 0),
        StopReason::Deadline => (HYPHA_RUN_REASON_DEADLINE, 0, 0),
        StopReason::RuntimeFailed => match report.error {
            Some(PortError::Callback { attachment, status }) => (
                HYPHA_RUN_REASON_RUNTIME_FAILED,
                Error::from_status_code(status).map_or(0, |error| error as i32),
                attachment,
            ),
            // A run fails without a callback failure only when the native wait itself
            // fails, which only a faulty transport does; the report then names its status.
            _ => (
                HYPHA_RUN_REASON_RUNTIME_FAILED,
                report.error.map_or(Error::Backend, Error::from) as i32,
                report.attachment.unwrap_or(0),
            ),
        },
        // COVERAGE: the dispatch reports SetupFailed only for a borrowed cell or a native wait
        // that fails to start, which only a faulty transport does; the report then names the status.
        StopReason::SetupFailed => (
            HYPHA_RUN_REASON_SETUP_FAILED,
            report.error.map_or(Error::Backend, Error::from) as i32,
            report.attachment.unwrap_or(0),
        ),
    };

    // Only a deadline pauses the run; any other end leaves the replay.
    if reason != HYPHA_RUN_REASON_DEADLINE {
        let node = set.node();
        node.timeline.leave(node, set.id());
    }
    set.run_deferred();
    set.shared.release_claim();
    HyphaWaitSetRunReport { reason, status, attachment, slow_callbacks }
}

/// The next item of the run of `set`, or its end. The first call of a run opens it, with
/// `limit` of host time at most (`None`: until a stop or a failure); a later call reads no
/// `limit`. A step of a cycle runs inside this call. A sample or a timer period comes as a
/// [`Work`], which the caller works on on this thread and gives to [`waitset_done`] before
/// it calls again; a call with an item still open ends the run as failed with
/// `InvalidState`. A run that ends, also by failure, returns its report as [`Next::End`];
/// the next call opens a new run.
///
/// # Errors
/// `InvalidState` for a run inside a run, while another thread is inside a call or a run on
/// `set`, and inside a step of this run; the run goes on in the last case.
pub fn waitset_next(set: &HyphaWaitSet, limit: Option<Duration>) -> Result<Next, Error> {
    if !set.shared.runs_on_this_thread()
        && let Some(report) = start(set, limit)?
    {
        // COVERAGE: `start` gives a report only when `open_run` fails, which it does not (see
        // there).
        return Ok(Next::End(report));
    }
    set.run_deferred();
    loop {
        match run_next(set)? {
            RunStep::Work(work) => return Ok(Next::Work(work)),
            RunStep::Step(item) => {
                // COVERAGE: a step without work: see `run_next`; it ends here and the run goes on.
                if run_step(set, item).is_err() {
                    // COVERAGE: the run's own calls hold the cells one at a time; a held cell
                    // ends the run.
                    let report = RunReport::runtime_failed(PortError::InvalidState, None);
                    return Ok(Next::End(end_run(set, report)));
                }
            }
            RunStep::End(report) => return Ok(Next::End(end_run(set, report))),
        }
    }
}

/// Give back `work`, which the caller worked on: `Ok` goes on with the run, and `Err` ends
/// it as failed with that error, reported against the item's registration. The sample of
/// `work` is released.
///
/// # Errors
/// `InvalidState` when no run is open or inside a step of it, and `InvalidArgument` when
/// `work` is not the item the run has open.
pub fn waitset_done(
    set: &HyphaWaitSet,
    work: Work,
    result: Result<(), Error>,
) -> Result<(), Error> {
    let answer = result.map_or_else(CallbackAction::Fail, |()| CallbackAction::Continue);
    with_run(set, |dispatcher, cursor, _| {
        if cursor.item.map(|(token, _)| token) != Some(work.token) {
            // COVERAGE: a `Work` is handed out with the token the cursor keeps, and it is given
            // back once (`done` takes it by value), so the tokens agree.
            return Err(Error::InvalidArgument);
        }
        cursor.item = None;
        finish_item(dispatcher, cursor, work.item, answer);
        Ok(())
    })??;
    set.run_deferred();
    Ok(())
}

/// Whether the last run of `set` did anything: it handed out an item of work, ran a step
/// that has no work for the caller, took a sample from a queue (also a refused frame), or
/// handled a graph event that may have replayed a latched sample. A run that did none of
/// these changed nothing another `WaitSet` could see. A caller that serves several sets
/// until none has anything to do reads it after each run ends.
///
/// What a run does only to its own state does not count: the drain of a cycle's inputs into
/// its history, a timer's anchor, the wake-up that finds no new graph event. `false` before
/// the first run. The next run of `set` starts a new answer.
///
/// # Errors
/// `InvalidState` inside a call of the run of `set`.
pub fn waitset_run_acted(set: &HyphaWaitSet) -> Result<bool, Error> {
    let open = set.open_run.try_borrow().map_err(|_| Error::InvalidState)?;
    Ok(open.as_ref().is_some_and(|open| open.core.acted))
}

/// Ask `set` to stop; see [`WaitSetShared::request_stop`].
///
/// # Errors
/// The transport's error when the stop cannot be signalled.
pub fn waitset_request_stop(set: &HyphaWaitSet) -> Result<bool, Error> {
    set.shared.request_stop()
}
