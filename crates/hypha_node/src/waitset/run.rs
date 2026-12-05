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

use hypha_core::port::dispatch::RunReport;

use super::{
    AttachmentId, CallbackDispatcher, Duration, Error, HYPHA_RUN_REASON_DEADLINE,
    HYPHA_RUN_REASON_RUNTIME_FAILED, HYPHA_RUN_REASON_SETUP_FAILED, HYPHA_RUN_REASON_STOPPED,
    HyphaStatus, HyphaWaitSet, HyphaWaitSetRunReport, IN_DISPATCH, StopReason, in_dispatch,
};

/// What one dispatch of the native wait set reports: the transport's report, the slow
/// callbacks and the first callback failure.
struct Dispatched {
    report: RunReport,
    slow_callbacks: u64,
    callback_failure: Option<(AttachmentId, HyphaStatus)>,
}

/// Clears the running flag of a `WaitSet` when the run ends, also by a panic.
struct RunningGuard<'a>(&'a AtomicBool);

impl Drop for RunningGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Run the native wait set of `set` with `budget` callbacks a wake, for at most `limit`.
fn dispatch(set: &HyphaWaitSet, budget: u32, limit: Option<Duration>) -> Dispatched {
    // The run claimed `running`: a live borrow here is a caller that runs and
    // configures one `WaitSet` at once.
    let (Ok(mut registrations), Ok(cycles), Ok(mut native)) =
        (set.registrations.try_borrow_mut(), set.cycles.try_borrow(), set.native.try_borrow_mut())
    else {
        // COVERAGE: `running` is claimed above, so no caller holds these cells; a held borrow
        // would end the run with SetupFailed and InvalidState.
        let report = RunReport {
            reason: StopReason::SetupFailed,
            error: Some(hypha_core::port::PortError::InvalidState),
            attachment: None,
        };
        return Dispatched { report, slow_callbacks: 0, callback_failure: None };
    };
    IN_DISPATCH.with(|active| active.set(true));
    if let Ok(mut attaches) = set.run_attaches.try_borrow_mut() {
        attaches.held = registrations.len();
    }
    let due = Vec::with_capacity(registrations.len());
    let mut dispatcher = CallbackDispatcher {
        due_index: 0,
        registrations: &mut registrations,
        cycles: &cycles,
        waitset: std::ptr::from_ref(set) as usize,
        set,
        node: set.node(),
        batch_size: set.limits.batch_size(),
        framework_backlog: false,
        warn_interval_nanos: set.warn_interval_nanos,
        slow_callbacks: 0,
        failure: None,
        health: &set.health,
        due,
        detached: &set.pending_detach,
    };
    let report = match limit {
        Some(limit) => native.run_for(budget, limit, &mut dispatcher),
        None => native.run(budget, &mut dispatcher),
    };
    let slow_callbacks = dispatcher.slow_callbacks;
    let callback_failure = dispatcher.failure;
    drop(dispatcher);
    // A timer a callback attached after the last wait joins for the next run, before
    // the deferred detaches, which may name it.
    if let Ok(mut attaches) = set.run_attaches.try_borrow_mut() {
        registrations.append(&mut attaches.pending);
    }
    drop(registrations);
    drop(cycles);
    drop(native);
    // Still inside the run, so a release that tries to run it again is refused as a
    // nested run.
    super::registrations::finish_deferred_detaches(set);
    IN_DISPATCH.with(|active| active.set(false));
    Dispatched { report, slow_callbacks, callback_failure }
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
    let Dispatched { report, slow_callbacks, callback_failure } = dispatched;

    // The application's failure request wins over whatever ended the loop.
    let failure_requested = set.shared.take_failure();
    let (reason, status, attachment) = match report.reason {
        _ if failure_requested => {
            (HYPHA_RUN_REASON_RUNTIME_FAILED, HyphaStatus::ApplicationFailed, 0)
        }
        StopReason::Requested => (HYPHA_RUN_REASON_STOPPED, HyphaStatus::Ok, 0),
        StopReason::Deadline => (HYPHA_RUN_REASON_DEADLINE, HyphaStatus::Ok, 0),
        StopReason::RuntimeFailed => match callback_failure {
            Some((attachment, status)) => (HYPHA_RUN_REASON_RUNTIME_FAILED, status, attachment),
            // COVERAGE: a run fails without a callback failure only when the native wait itself
            // fails, which only a faulty transport does; the report then names its status.
            None => (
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
        node.timeline.leave(node, std::ptr::from_ref(set) as usize);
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
