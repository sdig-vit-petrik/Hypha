//! A `WaitSet` the application owns and runs on a thread it created.
//!
//! The framework creates no thread. Creating it starts nothing: call [`WaitSet::run`] or
//! [`WaitSet::run_for`] on the thread that should execute it. One thread runs it at a time.
//! The group borrows its node and cannot outlive it:
//!
//! ```compile_fail
//! use hypha_sdk::{BusNode, WaitSet};
//!
//! let group = {
//!     let bus = BusNode::new("worker")?;
//!     WaitSet::new(&bus)?
//! };
//! let _ = group;
//! # Ok::<(), String>(())
//! ```

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::time::Duration;

use crate::ffi;
use crate::loan::{RawSubscriber, SampleIdentity};
use crate::raw::BusNode;
use crate::status::{named_error, status_error};

/// Why a run returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// The application asked for the stop.
    Requested,
    /// A bounded run reached its time limit. No stop was asked for.
    Deadline,
    /// Building the native attachments failed. No callback ran.
    SetupFailed,
    /// The run failed after it started.
    RuntimeFailed,
}

impl StopReason {
    fn from_reason(reason: u32) -> Self {
        match reason {
            ffi::HYPHA_RUN_REASON_SETUP_FAILED => Self::SetupFailed,
            ffi::HYPHA_RUN_REASON_RUNTIME_FAILED => Self::RuntimeFailed,
            ffi::HYPHA_RUN_REASON_DEADLINE => Self::Deadline,
            _ => Self::Requested,
        }
    }
}

/// The outcome of one blocking run.
///
/// The call itself can be refused, and a call that completed can still report that
/// execution failed.
#[derive(Debug, Clone)]
#[must_use]
pub struct RunResult {
    /// The status of the call itself. `0` means the call was accepted.
    pub call_status: i32,
    /// Why the run returned.
    pub reason: StopReason,
    /// The execution status. Nonzero only when execution failed.
    pub status: i32,
    /// The attachment the failure belongs to. Zero when it belongs to none.
    pub failed_attachment: u64,
    /// Callbacks that ran longer than the configured warning threshold.
    pub slow_callbacks: u64,
    /// The message of the callback whose `Err` failed the run, if one did.
    pub callback_error: Option<String>,
}

impl RunResult {
    /// True only when the call succeeded and the run stopped as requested.
    #[must_use]
    pub fn ok(&self) -> bool {
        let stopped_normally = matches!(self.reason, StopReason::Requested | StopReason::Deadline);
        self.call_status == ffi::HYPHA_STATUS_OK && stopped_normally
    }

    /// The failure as an error message, or `None` when the run went well.
    ///
    /// This is the form to use with `?`: `result.err().map_or(Ok(()), Err)`.
    #[must_use]
    pub fn err(&self) -> Option<String> {
        if self.ok() {
            return None;
        }
        if self.call_status != ffi::HYPHA_STATUS_OK {
            return Some(status_error("the run was refused", self.call_status));
        }
        if let Some(message) = &self.callback_error {
            return Some(format!(
                "the run failed: attachment {}: {message}",
                self.failed_attachment
            ));
        }
        Some(status_error("the run failed", self.status))
    }

    /// What the process does after the run that gave this result: the exit of a clean stop
    /// or of a failed run, or a restart when simulated time went back (#703).
    #[must_use]
    pub fn ended(&self) -> crate::lifecycle::Outcome {
        let failed =
            if self.call_status == ffi::HYPHA_STATUS_OK { self.status } else { self.call_status };
        let status = if self.ok() {
            Ok(())
        } else {
            Err(ffi::Error::from_status_code(failed).unwrap_or(ffi::Error::Backend))
        };
        crate::lifecycle::end(
            crate::lifecycle::Phase::Run,
            crate::lifecycle::Failure::RunEnded,
            status,
            "",
        )
    }

    fn api_failure(status: i32) -> Self {
        Self {
            call_status: status,
            reason: StopReason::SetupFailed,
            status,
            failed_attachment: 0,
            slow_callbacks: 0,
            callback_error: None,
        }
    }

    fn from_report(report: &ffi::HyphaWaitSetRunReport) -> Self {
        Self {
            call_status: ffi::HYPHA_STATUS_OK,
            reason: StopReason::from_reason(report.reason),
            status: report.status,
            failed_attachment: report.attachment,
            slow_callbacks: report.slow_callbacks,
            callback_error: None,
        }
    }
}

/// The node's default `WaitSet`: the one that carries its housekeeping. It borrows the
/// node and cannot outlive it. One handle per node at a time.
pub struct WaitSet<'node> {
    lease: ffi::WaitSetLease<'node>,
    /// The callback of each subscription attachment, by its id.
    handlers: HashMap<u64, Handler>,
}

/// One sample a subscription attachment delivers. It borrows the delivery and is
/// valid only during the callback.
#[derive(Debug)]
pub struct Delivery<'a> {
    /// The message payload, or `None` for a frame that did not parse as a hypha
    /// frame. Its identity still names the topic.
    pub payload: Option<&'a [u8]>,
    /// Topic, schema hash and send times of the frame.
    pub identity: SampleIdentity<'a>,
}

/// One registration of a [`WaitSet`], returned by an attach.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AttachmentId(u64);

impl AttachmentId {
    /// The native id, the one [`RunResult::failed_attachment`] reports.
    #[must_use]
    pub fn get(self) -> u64 {
        self.0
    }
}

type SubscriptionCallback = Box<dyn FnMut(&Delivery<'_>) -> Result<(), String> + Send>;

/// What a subscription attachment owns: its callback.
struct Handler {
    callback: SubscriptionCallback,
    /// Whether each sample the callback took ends the run of its `WaitSet` (a wake).
    ends_run: bool,
}

impl<'node> WaitSet<'node> {
    /// The default `WaitSet` of `node`, created on first use. This starts nothing.
    ///
    /// # Errors
    /// Returns a message when the library refuses the creation, or for a second handle
    /// on the same node while this one lives.
    pub fn new(node: &'node BusNode) -> Result<Self, String> {
        ffi::node_default_waitset(&node.node)
            .map(|lease| Self { lease, handlers: HashMap::new() })
            .map_err(|error| named_error("cannot create the WaitSet", error))
    }

    fn set(&self) -> Result<&ffi::HyphaWaitSet, i32> {
        self.lease.waitset().map_err(ffi::status_code)
    }

    /// Run `callback` for each sample `subscriber` takes, inside a run, at the
    /// moments `trigger` names.
    ///
    /// The attachment owns the subscriber and the callback until
    /// [`WaitSet::detach`] or the end of the node. An `Err` from the callback stops
    /// the run as a failure.
    ///
    /// # Errors
    /// Returns a message when the library refuses the attachment.
    pub fn attach_subscription(
        &mut self,
        subscriber: RawSubscriber,
        callback: impl FnMut(&Delivery<'_>) -> Result<(), String> + Send + 'static,
    ) -> Result<AttachmentId, String> {
        self.attach(subscriber, Box::new(callback), false)
    }

    /// As [`WaitSet::attach_subscription`], but a sample the callback takes ends the
    /// current run as a requested stop once the turn has delivered every queued sample.
    ///
    /// # Errors
    /// Returns a message when the library refuses the attachment.
    pub fn attach_waking_subscription(
        &mut self,
        subscriber: RawSubscriber,
        callback: impl FnMut(&Delivery<'_>) -> Result<(), String> + Send + 'static,
    ) -> Result<AttachmentId, String> {
        self.attach(subscriber, Box::new(callback), true)
    }

    fn attach(
        &mut self,
        subscriber: RawSubscriber,
        callback: SubscriptionCallback,
        ends_run: bool,
    ) -> Result<AttachmentId, String> {
        let attached = self.set().and_then(|set| {
            ffi::waitset_attach_subscription(set, subscriber.subscriber).map_err(ffi::status_code)
        });
        let id =
            attached.map_err(|status| status_error("cannot attach the subscription", status))?;
        self.handlers.insert(id, Handler { callback, ends_run });
        Ok(AttachmentId(id))
    }

    /// End each run of this `WaitSet` when a sample reaches any of `subscribers`, and leave the
    /// sample in the subscriber's queue: the caller reads it with
    /// [`RawSubscriber::try_receive`]. This is how a reader that owns its subscribers (a
    /// [`crate::StreamFollower`]) blocks in [`WaitSet::run_for`] in place of a sleep. One
    /// attachment covers all of `subscribers`. A sample that came since the notification was
    /// last taken ends the next run at once, and one that comes during a run ends it. A wake
    /// may be spurious (a sample the reader already took): read until the subscribers are
    /// empty, then run again.
    ///
    /// # Errors
    /// Returns a message when the library refuses the attachment, as for a subscriber of a
    /// wildcard pattern, which has no event to wait on.
    pub fn attach_wake(&mut self, subscribers: &[&RawSubscriber]) -> Result<AttachmentId, String> {
        let shared: Vec<&ffi::HyphaSubscriber> =
            subscribers.iter().map(|one| &*one.subscriber).collect();
        let attached = self
            .set()
            .and_then(|set| ffi::waitset_attach_data_wake(set, &shared).map_err(ffi::status_code));
        attached.map(AttachmentId).map_err(|status| status_error("cannot attach the wake", status))
    }

    /// Attach a timer of `period` on framework time. Its calls come out of
    /// [`WaitSet::run_timers`] only; another run steps the timer and calls nothing. The first
    /// period ends one period after the attach.
    ///
    /// # Errors
    /// Returns a message when the library refuses the attachment, as for a zero period.
    pub fn attach_timer(&mut self, period: Duration) -> Result<AttachmentId, String> {
        let attached = self
            .set()
            .and_then(|set| ffi::waitset_attach_timer(set, period).map_err(ffi::status_code));
        attached.map(AttachmentId).map_err(|status| status_error("cannot attach the timer", status))
    }

    /// Remove an attachment and release what it owns. Refused for an id it does not hold.
    ///
    /// # Errors
    /// Returns a message when the library refuses the detach.
    pub fn detach(&mut self, id: AttachmentId) -> Result<(), String> {
        self.set()
            .and_then(|set| ffi::waitset_detach(set, id.0).map_err(ffi::status_code))
            .map_err(|status| status_error("cannot detach", status))?;
        self.handlers.remove(&id.0);
        Ok(())
    }

    /// Run on the calling thread until a stop or a failure.
    pub fn run(&mut self) -> RunResult {
        self.run_bounded(None)
    }

    /// Run on the calling thread for at most `limit`, then stop.
    ///
    /// The deadline ends the run the way a requested stop does. Each call sets the wait set up
    /// again, at a cost per registration (`docs/cpp-api/nodes.md` §2.3): a loop of short runs
    /// pays it on every call.
    pub fn run_for(&mut self, limit: Duration) -> RunResult {
        let limit_nanos = u64::try_from(limit.as_nanos()).unwrap_or(u64::MAX);
        // A zero limit would mean no limit; the shortest bounded run is one nanosecond.
        self.run_bounded(Some(Duration::from_nanos(limit_nanos.max(1))))
    }

    /// Run as [`WaitSet::run`] does, or as [`WaitSet::run_for`] with a `limit`, and call
    /// `on_timer` for each due period of a timer of [`WaitSet::attach_timer`]: with the
    /// timer and the periods missed since its previous call (0 on time). The callback
    /// borrows what it needs for this run only. An `Err` from it stops the run as a failure.
    pub fn run_timers(
        &mut self,
        limit: Option<Duration>,
        on_timer: &mut dyn FnMut(AttachmentId, u64) -> Result<(), String>,
    ) -> RunResult {
        let limit = limit.map(|limit| {
            Duration::from_nanos(u64::try_from(limit.as_nanos()).unwrap_or(u64::MAX).max(1))
        });
        self.run_dispatch(limit, Some(on_timer))
    }

    fn run_bounded(&mut self, limit: Option<Duration>) -> RunResult {
        self.run_dispatch(limit, None)
    }

    fn run_dispatch(
        &mut self,
        limit: Option<Duration>,
        mut on_timer: Option<&mut dyn FnMut(AttachmentId, u64) -> Result<(), String>>,
    ) -> RunResult {
        let Self { lease, handlers } = self;
        let set = match lease.waitset() {
            Ok(set) => set,
            Err(error) => return RunResult::api_failure(ffi::status_code(error)),
        };
        // The newest callback `Err` message, and the panic of a callback, which the run
        // ends on before it is raised again.
        let mut callback_error = None;
        let mut panicked = None;
        loop {
            let work = match ffi::waitset_next(set, limit) {
                Ok(ffi::Next::Work(work)) => work,
                Ok(ffi::Next::End(report)) => {
                    if let Some(payload) = panicked {
                        resume_unwind(payload);
                    }
                    let mut result = RunResult::from_report(&report);
                    result.callback_error = callback_error.filter(|_| !result.ok());
                    return result;
                }
                Err(error) => return RunResult::api_failure(ffi::status_code(error)),
            };
            let answer = match (handlers.get_mut(&work.attachment()), work.kind()) {
                (Some(handler), ffi::WorkKind::Sample(sample)) => {
                    let view =
                        Delivery { payload: Some(sample.payload), identity: sample.identity };
                    let called = catch_unwind(AssertUnwindSafe(|| (handler.callback)(&view)));
                    match called {
                        Ok(Ok(())) => {
                            // The batch goes on, so every queued sample is delivered in this
                            // turn; the run then ends as a requested stop.
                            if handler.ends_run {
                                let _requested = ffi::waitset_request_stop(set);
                            }
                            Ok(())
                        }
                        Ok(Err(message)) => {
                            callback_error = Some(message);
                            Err(ffi::Error::Backend)
                        }
                        Err(payload) => {
                            panicked = Some(payload);
                            Err(ffi::Error::Panic)
                        }
                    }
                }
                (None, ffi::WorkKind::Timer { missed_periods }) => match on_timer.as_mut() {
                    Some(call) => {
                        let id = AttachmentId(work.attachment());
                        match catch_unwind(AssertUnwindSafe(|| call(id, missed_periods))) {
                            Ok(Ok(())) => Ok(()),
                            Ok(Err(message)) => {
                                callback_error = Some(message);
                                Err(ffi::Error::Backend)
                            }
                            Err(payload) => {
                                panicked = Some(payload);
                                Err(ffi::Error::Panic)
                            }
                        }
                    }
                    None => Ok(()),
                },
                _ => Ok(()),
            };
            if let Err(error) = ffi::waitset_done(set, work, answer) {
                return RunResult::api_failure(ffi::status_code(error));
            }
        }
    }
}
