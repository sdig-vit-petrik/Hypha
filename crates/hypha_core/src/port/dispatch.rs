//! The plain values that a run loop reports: registration identifiers, the
//! outcome of a run and the reason it stopped.

use crate::port::error::PortError;

/// Identifies one registration. Never zero, and never that of another live registration.
pub type AttachmentId = u64;

/// The highest identifier [`next_free_identifier`] hands out.
pub const LAST_NATIVE_IDENTIFIER: AttachmentId = 0x7FFF_FFFF_FFFF_FFFF;

/// The identifier after `previous` that is neither zero nor in use.
///
/// Identifiers wrap from [`LAST_NATIVE_IDENTIFIER`] to one, and a live identifier is never
/// handed out twice. Zero means "no identifier" at the C ABI. `None` means `in_use` reported more identifiers than
/// `in_use_count`.
#[must_use]
pub fn next_free_identifier(
    previous: u64,
    in_use_count: usize,
    in_use: impl Fn(u64) -> bool,
) -> Option<u64> {
    let mut candidate = previous;
    for _ in 0..=in_use_count.saturating_add(1) {
        candidate =
            candidate.checked_add(1).filter(|next| *next <= LAST_NATIVE_IDENTIFIER).unwrap_or(1);
        if !in_use(candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Why a run returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// The application asked for the stop.
    Requested,
    /// A bounded run reached its time limit. No stop was asked.
    Deadline,
    /// Building the native attachments failed. No callback ran.
    SetupFailed,
    /// The run failed after it started.
    RuntimeFailed,
}

/// The outcome of one run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunReport {
    /// Why the run returned.
    pub reason: StopReason,
    /// The failure, when the reason is not a requested stop.
    pub error: Option<PortError>,
    /// The registration the failure belongs to. `None` when it belongs to none.
    pub attachment: Option<AttachmentId>,
}

impl RunReport {
    /// The run stopped because the application asked it to.
    #[must_use]
    pub const fn requested() -> Self {
        Self { reason: StopReason::Requested, error: None, attachment: None }
    }

    /// A bounded run reached its time limit.
    #[must_use]
    pub const fn deadline() -> Self {
        Self { reason: StopReason::Deadline, error: None, attachment: None }
    }

    /// The run failed after it started.
    #[must_use]
    pub const fn runtime_failed(error: PortError, attachment: Option<AttachmentId>) -> Self {
        Self { reason: StopReason::RuntimeFailed, error: Some(error), attachment }
    }
}

/// When a registration of a `WaitSet` runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// Run when one of its listeners is notified.
    Event,
    /// As [`Trigger::Event`], but not at the start of a run: only a notification, one that
    /// came before the run included, makes it ready. A registration that ends the run when
    /// data arrives needs this, for the call every other registration gets at the start
    /// would end every run.
    Wake,
    /// Run on a fixed period, whatever the publisher does.
    Periodic(core::time::Duration),
    /// Run when the dispatcher's own deadline is due, with no native guard (see
    /// [`Dispatcher::next_deadline`]).
    Timed,
}

/// What the dispatcher asks the run loop to do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progression {
    /// Keep running.
    Continue,
    /// Stop this run and report a requested stop.
    Stop,
    /// Stop this run and report a failure.
    Fail(PortError),
}

/// What one event turn achieved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventOutcome {
    /// The attachment has nothing left. It waits for the next event.
    Drained,
    /// Work remains. Run this attachment again without another event.
    MoreWork,
    /// Stop this run and report a requested stop.
    Stop,
    /// Stop this run and report a failure.
    Fail(PortError),
}

/// What the run loop reports to the application; borrowed for the whole run.
pub trait Dispatcher {
    /// An attachment is ready, or its period came. Take one bounded turn of work from it.
    fn on_event(&mut self, attachment: AttachmentId) -> EventOutcome;

    /// Runs before every bounded dispatch turn, so work it publishes goes out the same turn.
    fn on_timers(&mut self) -> Progression {
        Progression::Continue
    }

    /// Runs after every bounded dispatch turn, whatever else happened.
    fn on_tick(&mut self) -> Progression {
        Progression::Continue
    }

    /// The earliest [`Trigger::Timed`] deadline on the host's monotonic clock
    /// ([`hypha_time::steady_now`]), or `None`. A deadline that has passed is due now.
    /// `now` is the run loop's reading of that clock before this wait.
    fn next_deadline(&mut self, _now: hypha_time::Time) -> Option<hypha_time::Time> {
        None
    }
}

/// How many registrations one `WaitSet` accepts, including internal ones.
pub const MAX_REGISTRATIONS: usize = 128;

/// The per-registration state one run carries between its turns, index-aligned with the
/// run's registrations.
#[derive(Debug)]
pub struct TurnState {
    /// The registration has work waiting for its next turn.
    pub ready: Vec<bool>,
    /// The registration the next turn looks at first.
    cursor: usize,
    /// The registration had its event in the turn in progress.
    called: Vec<bool>,
}

impl TurnState {
    /// Every attachment starts ready, so data queued at run entry is delivered.
    #[must_use]
    pub fn new(count: usize) -> Self {
        Self { ready: vec![true; count], cursor: 0, called: Vec::with_capacity(count) }
    }

    /// Start again as [`Self::new`] would, for `count` registrations, keeping the buffers.
    pub fn reset(&mut self, count: usize) {
        self.ready.clear();
        self.ready.resize(count, true);
        self.cursor = 0;
    }

    /// True when a registration has work waiting.
    #[must_use]
    pub fn has_pending_work(&self) -> bool {
        self.ready.iter().any(|slot| *slot)
    }

    /// Makes registration `index` wait for a notification: it is not ready at the start of
    /// the run. See [`Trigger::Wake`].
    pub fn start_idle(&mut self, index: usize) {
        if let Some(ready) = self.ready.get_mut(index) {
            *ready = false;
        }
    }

    /// Makes registration `index` ready for one turn: it was notified, or its period came.
    pub fn make_ready(&mut self, index: usize) {
        if let Some(ready) = self.ready.get_mut(index) {
            *ready = true;
        }
    }

    /// Follow the registrations from `old` to `new` after attaches and detaches, which keep
    /// the order of the survivors and append the new ones. A survivor keeps its state; a new
    /// one is ready, as at the start of a run. `walk` moves with its registrations; one that
    /// is gone leaves the walk.
    pub fn realign(&mut self, old: &[AttachmentId], new: &[AttachmentId], walk: &mut TurnWalk) {
        let place = |id: &AttachmentId| old.iter().position(|held| held == id);
        let ready = new
            .iter()
            .map(|id| place(id).and_then(|at| self.ready.get(at)).copied().unwrap_or(true))
            .collect();
        let after = old.get(self.cursor..).unwrap_or_default();
        self.cursor =
            after.iter().find_map(|id| new.iter().position(|held| held == id)).unwrap_or(0);
        self.called = new
            .iter()
            .map(|id| place(id).and_then(|at| self.called.get(at)) == Some(&true))
            .collect();
        self.ready = ready;
        walk.answering = walk
            .answering
            .and_then(|(_, id)| new.iter().position(|held| *held == id).map(|at| (at, id)));
    }

    /// Deliver one bounded turn of work to the registrations `ids`: one event for each
    /// ready one, so a busy one cannot starve the others, a timer or a stop. `Some` ends
    /// the run.
    pub fn dispatch_turn(
        &mut self,
        ids: &[AttachmentId],
        dispatcher: &mut impl Dispatcher,
    ) -> Option<RunReport> {
        let mut walk = TurnWalk::default();
        while let Some(attachment) = self.next_event(&mut walk, ids) {
            let report = self.event_answered(&mut walk, dispatcher.on_event(attachment));
            if report.is_some() {
                return report;
            }
        }
        None
    }

    /// The registration whose event the bounded turn that `walk` follows calls next, or `None`
    /// when the turn is over. A turn calls each ready registration once, from where the last
    /// turn stopped: one that has more work waits for the next turn. The answer goes to [`Self::event_answered`].
    pub fn next_event(
        &mut self,
        walk: &mut TurnWalk,
        ids: &[AttachmentId],
    ) -> Option<AttachmentId> {
        let count = ids.len();
        if !walk.started {
            walk.started = true;
            self.called.clear();
            self.called.resize(count, false);
        }
        while walk.examined < count {
            let index = self.cursor.checked_rem(count)?;
            self.cursor = index.wrapping_add(1).checked_rem(count)?;
            walk.examined = walk.examined.saturating_add(1);
            let Some(&attachment) = ids.get(index) else {
                // COVERAGE: `index` is a remainder of `ids.len()`, so `get` always finds an
                // id; the lint rules forbid indexing, and a miss would skip that slot.
                continue;
            };
            if !self.ready.get(index).copied().unwrap_or(false) {
                continue;
            }
            if let Some(called) = self.called.get_mut(index)
                && core::mem::replace(called, true)
            {
                continue;
            }
            walk.examined = 0;
            walk.answering = Some((index, attachment));
            return Some(attachment);
        }
        None
    }

    /// Record the answer to the last event [`Self::next_event`] gave `walk`. `Some` ends the run.
    pub fn event_answered(
        &mut self,
        walk: &mut TurnWalk,
        outcome: EventOutcome,
    ) -> Option<RunReport> {
        let (index, attachment) = walk.answering.take()?;
        match outcome {
            EventOutcome::Drained => {
                if let Some(slot) = self.ready.get_mut(index) {
                    *slot = false;
                }
                None
            }
            EventOutcome::MoreWork => None,
            EventOutcome::Stop => Some(RunReport::requested()),
            EventOutcome::Fail(cause) => Some(RunReport::runtime_failed(cause, Some(attachment))),
        }
    }
}

/// Where one bounded turn stands between its calls.
#[derive(Debug, Default)]
pub struct TurnWalk {
    /// The turn has begun: its registrations are marked as not called yet.
    started: bool,
    /// The positions looked at since the last call.
    examined: usize,
    /// The registration whose event answer comes next.
    answering: Option<(usize, AttachmentId)>,
}

/// Turn a dispatcher answer into a run report, or `None` to keep running.
#[must_use]
pub fn terminal(progression: Progression) -> Option<RunReport> {
    match progression {
        Progression::Continue => None,
        Progression::Stop => Some(RunReport::requested()),
        Progression::Fail(cause) => Some(RunReport::runtime_failed(cause, None)),
    }
}

/// How long the next native wait of a run blocks at `now`: `None` when the run's `deadline`
/// passed, `Some(None)` for no limit (nothing is due and the run has no deadline), else the
/// limit.
///
/// The first turn always happens without blocking: setup on a loaded host can outlast a
/// short limit.
#[must_use]
pub fn next_wait_slice(
    deadline: Option<hypha_time::Time>,
    now: hypha_time::Time,
    has_pending_work: bool,
    first_turn: bool,
) -> Option<Option<core::time::Duration>> {
    let slice = has_pending_work.then_some(core::time::Duration::ZERO);
    let Some(deadline) = deadline else {
        return Some(slice);
    };
    let remaining = time_until(deadline, now);
    if remaining.is_zero() {
        return first_turn.then_some(Some(core::time::Duration::ZERO));
    }
    Some(Some(slice.map_or(remaining, |slice| slice.min(remaining))))
}

/// How long from `now` until `deadline` on the host's monotonic clock; zero once it passed.
#[must_use]
pub fn time_until(deadline: hypha_time::Time, now: hypha_time::Time) -> core::time::Duration {
    let remaining = deadline.nanos().saturating_sub(now.nanos());
    core::time::Duration::from_nanos(u64::try_from(remaining).unwrap_or(0))
}
