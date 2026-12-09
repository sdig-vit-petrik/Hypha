//! `WaitSet` run ownership and C ABI implementation.

//!
//! `hypha_waitset_request_stop` is idempotent and always records the stop, even before
//! the run starts; the run consumes it, so a stop never carries into a later run. It
//! returns [`HyphaStatus::InvalidState`] when no run was in progress, which is not a refusal.
//!
//! `hypha_waitset_request_failure` records the failure, then requests the stop. The run that
//! ends while it is recorded reports `HYPHA_RUN_REASON_RUNTIME_FAILED` with status
//! `ApplicationFailed`, and clears it. A cycle step that returns while it is recorded sends
//! none of its staged messages.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use hypha_core::port::PortError;
use hypha_core::port::dispatch::RunReport;

use super::dispatch::OpenCall;
use super::work::WorkItem;
use super::{
    CallbackDispatcher, DispatchCore, Duration, Error, HYPHA_RUN_REASON_DEADLINE,
    HYPHA_RUN_REASON_RUNTIME_FAILED, HYPHA_RUN_REASON_SETUP_FAILED, HYPHA_RUN_REASON_STOPPED,
    HyphaStatus, HyphaWaitSet, HyphaWaitSetRunReport, IN_DISPATCH, Progression, StopReason,
    in_dispatch,
};
use crate::backend::waitset::{Next, RunLoop, WaitSet};

/// What one dispatch of the native wait set reports: the transport's report, the slow
/// callbacks and the first callback failure.
struct Dispatched {
    report: RunReport,
    slow_callbacks: u64,
}

/// Clears the running flag of a `WaitSet` when the run ends, also by a panic.
struct RunningGuard<'a>(&'a AtomicBool);

impl Drop for RunningGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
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

impl OpenRun {
    /// Whether a run is in progress.
    pub(super) const fn is_active(&self) -> bool {
        self.active
    }
}

/// Where the run stands: the native run loop, the call whose items are open, and the
/// end that a finished item brought.
struct Cursor {
    native: RunLoop,
    call: Option<OpenCall>,
    ended: Option<RunReport>,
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
pub(super) enum RunStep {
    /// The next work item: run it, then give it to [`run_done`].
    Item(WorkItem),
    /// The run is over, with the native report.
    End(RunReport),
}

/// Ends the open run of a `WaitSet` when its run ends, also by a panic.
struct OpenRunGuard<'a>(&'a HyphaWaitSet);

impl Drop for OpenRunGuard<'_> {
    fn drop(&mut self) {
        end_open_run(self.0);
    }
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
        detached: &set.pending_detach,
    };
    Ok(call(&mut dispatcher, cursor, &native))
}

/// The next work item of the open run of `set`, or its end. Waits as the run needs.
///
/// # Errors
/// `InvalidState` when no run is open, or inside another call of it.
pub(super) fn run_next(set: &HyphaWaitSet) -> Result<RunStep, Error> {
    with_run(set, |dispatcher, cursor, native| {
        loop {
            if let Some(report) = cursor.ended.take() {
                return RunStep::End(report);
            }
            if let Some(open) = cursor.call {
                let decision = match dispatcher.advance() {
                    Ok(Some(item)) => return RunStep::Item(item),
                    Ok(None) => Progression::Continue,
                    Err(decision) => decision,
                };
                cursor.close(dispatcher, open, decision);
                continue;
            }
            match cursor.native.next(native, |now| dispatcher.next_deadline(now)) {
                Next::End(report) => return RunStep::End(report),
                Next::Call(call) => match dispatcher.begin_call(call) {
                    Ok(open) => cursor.call = Some(open),
                    Err(answer) => cursor.ended = cursor.native.answer(answer),
                },
            }
        }
    })
}

/// Finish `item` of the open run of `set`, whose handler answered `answer`. An answer
/// that stops or fails the run ends the call the item belongs to.
///
/// # Errors
/// As [`run_next`].
pub(super) fn run_done(
    set: &HyphaWaitSet,
    item: WorkItem,
    answer: crate::status::CallbackAction,
) -> Result<(), Error> {
    with_run(set, |dispatcher, cursor, _| {
        let decision = dispatcher.finish(item, answer);
        if decision != Progression::Continue
            && let Some(open) = cursor.call
        {
            cursor.close(dispatcher, open, decision);
        }
    })
}

/// Run `item` of the open run of `set` on this thread, then finish it with [`run_done`].
///
/// # Errors
/// As [`run_next`].
fn run_item(set: &HyphaWaitSet, mut item: WorkItem) -> Result<(), Error> {
    let answer = with_run(set, |dispatcher, _, _| dispatcher.run(&mut item))?;
    run_done(set, item, answer)
}

/// Open a run of `set` with `budget` calls a turn, for at most `limit`.
///
/// # Errors
/// `InvalidState` when a cell is borrowed.
fn open_run(set: &HyphaWaitSet, budget: u32, limit: Option<Duration>) -> Result<(), Error> {
    let deadline = limit.and_then(|limit| Instant::now().checked_add(limit));
    let (Ok(native), Ok(registrations), Ok(mut open)) =
        (set.native.try_borrow(), set.registrations.try_borrow(), set.open_run.try_borrow_mut())
    else {
        return Err(Error::InvalidState);
    };
    if let Ok(mut attaches) = set.run_attaches.try_borrow_mut() {
        attaches.held = registrations.len();
    }
    let batch_size = set.limits.batch_size();
    if let Some(open) = open.as_mut() {
        open.core.reset(batch_size);
        native.restart_run(&mut open.cursor.native, budget, deadline);
        open.cursor.call = None;
        open.cursor.ended = None;
        open.active = true;
        return Ok(());
    }
    let core = DispatchCore {
        batch_size,
        due: Vec::with_capacity(registrations.len()),
        ..DispatchCore::default()
    };
    let cursor = Cursor { native: native.start_run(budget, deadline), call: None, ended: None };
    *open = Some(OpenRun { active: true, core, cursor });
    Ok(())
}

/// Run the native wait set of `set` with `budget` callbacks a wake, for at most `limit`:
/// a loop over [`run_next`] and the items it hands out.
fn dispatch(set: &HyphaWaitSet, budget: u32, limit: Option<Duration>) -> Dispatched {
    let _clear = OpenRunGuard(set);
    if open_run(set, budget, limit).is_err() {
        // COVERAGE: `running` is claimed by the caller, so no caller holds these cells; a held
        // borrow would end the run with SetupFailed and InvalidState.
        let report = RunReport {
            reason: StopReason::SetupFailed,
            error: Some(PortError::InvalidState),
            attachment: None,
        };
        return Dispatched { report, slow_callbacks: 0 };
    }
    IN_DISPATCH.with(|active| active.set(true));
    let report = loop {
        let step = run_next(set).and_then(|step| match step {
            RunStep::Item(item) => run_item(set, item).map(|()| None),
            RunStep::End(report) => Ok(Some(report)),
        });
        match step {
            Ok(None) => {}
            Ok(Some(report)) => break report,
            // COVERAGE: the run's own calls hold the cells one at a time, and a callback's
            // nested run is refused before it reaches them; a held cell ends the run.
            Err(_) => break RunReport::runtime_failed(PortError::InvalidState, None),
        }
    };
    let slow_callbacks = end_open_run(set);
    let report = set.native.try_borrow().map_or(report, |native| native.end_run(report));
    // A timer a callback attached after the last wait joins for the next run, before
    // the deferred detaches, which may name it.
    if let (Ok(mut attaches), Ok(mut registrations)) =
        (set.run_attaches.try_borrow_mut(), set.registrations.try_borrow_mut())
    {
        registrations.append(&mut attaches.pending);
    }
    // Still inside the run, so a release that tries to run it again is refused as a
    // nested run.
    super::registrations::finish_deferred_detaches(set);
    IN_DISPATCH.with(|active| active.set(false));
    Dispatched { report, slow_callbacks }
}

/// Run `set` on the calling thread until a stop or a failure, or for at most `limit` of
/// host time. A completed run returns its report, even when the run itself failed.
///
/// # Errors
/// `InvalidState` for a run inside a run, or while another thread is inside a call or a
/// run on `set`.
pub fn waitset_run(
    set: &HyphaWaitSet,
    limit: Option<Duration>,
) -> Result<HyphaWaitSetRunReport, Error> {
    if in_dispatch() {
        return Err(Error::InvalidState);
    }
    // Held for the whole run: a call or a run another thread starts meanwhile is refused.
    let _claim = set.shared.claim()?;
    let running = &set.shared.running;
    running
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .map_err(|_| Error::InvalidState)?;
    let dispatched = {
        let _running = RunningGuard(running);
        dispatch(set, set.limits.dispatch_budget(), limit)
    };
    let Dispatched { report, slow_callbacks } = dispatched;

    // The application's failure request wins over whatever ended the loop.
    let failure_requested = set.shared.take_failure();
    let (reason, status, attachment) = match report.reason {
        _ if failure_requested => {
            (HYPHA_RUN_REASON_RUNTIME_FAILED, HyphaStatus::ApplicationFailed, 0)
        }
        StopReason::Requested => (HYPHA_RUN_REASON_STOPPED, HyphaStatus::Ok, 0),
        StopReason::Deadline => (HYPHA_RUN_REASON_DEADLINE, HyphaStatus::Ok, 0),
        StopReason::RuntimeFailed => match report.error {
            Some(PortError::Callback { attachment, status }) => {
                (HYPHA_RUN_REASON_RUNTIME_FAILED, HyphaStatus::from_i32(status), attachment)
            }
            // COVERAGE: a run fails without a callback failure only when the native wait itself
            // fails, which only a faulty transport does; the report then names its status.
            _ => (
                HYPHA_RUN_REASON_RUNTIME_FAILED,
                report.error.map_or(HyphaStatus::Backend, HyphaStatus::from),
                report.attachment.unwrap_or(0),
            ),
        },
        // COVERAGE: the dispatch reports SetupFailed only for a borrowed cell or a native wait
        // that fails to start, which only a faulty transport does; the report then names the status.
        StopReason::SetupFailed => (
            HYPHA_RUN_REASON_SETUP_FAILED,
            report.error.map_or(HyphaStatus::Backend, HyphaStatus::from),
            report.attachment.unwrap_or(0),
        ),
    };

    // Only a deadline pauses the run; any other end leaves the replay.
    if reason != HYPHA_RUN_REASON_DEADLINE {
        let node = set.node();
        node.timeline.leave(node, set.id());
    }

    Ok(HyphaWaitSetRunReport { reason, status: status as i32, attachment, slow_callbacks })
}

/// Ask `set` to stop; see [`WaitSetShared::request_stop`].
///
/// # Errors
/// The transport's error when the stop cannot be signalled.
pub fn waitset_request_stop(set: &HyphaWaitSet) -> Result<bool, Error> {
    set.shared.request_stop()
}
