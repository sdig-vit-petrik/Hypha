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

    /// Building the native attachments failed before any callback ran.
    #[must_use]
    pub const fn setup_failed(error: PortError) -> Self {
        Self { reason: StopReason::SetupFailed, error: Some(error), attachment: None }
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
    /// An attachment is ready. Take one bounded turn of work from it.
    fn on_event(&mut self, attachment: AttachmentId) -> EventOutcome;

    /// A periodic registration is due. `missed` counts skipped periods.
    fn on_interval(&mut self, attachment: AttachmentId, missed: u64) -> Progression;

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
    /// Periodic ticks observed but not yet reported.
    pub due: Vec<u64>,
    /// The registration the next turn looks at first.
    cursor: usize,
}

impl TurnState {
    /// Every attachment starts ready, so data queued at run entry is delivered.
    #[must_use]
    pub fn new(count: usize) -> Self {
        Self { ready: vec![true; count], due: vec![0; count], cursor: 0 }
    }

    /// Start again as [`Self::new`] would, for `count` registrations, keeping the buffers.
    pub fn reset(&mut self, count: usize) {
        self.ready.clear();
        self.ready.resize(count, true);
        self.due.clear();
        self.due.resize(count, 0);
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

    /// Record `ticks` periods of registration `index`: it is ready for one turn.
    pub fn add_ticks(&mut self, index: usize, ticks: u64) {
        if ticks == 0 {
            return;
        }
        if let Some(due) = self.due.get_mut(index) {
            *due = due.saturating_add(ticks);
        }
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
            .map(|id| place(id).and_then(|at| self.ready.get(at)).copied().unwrap_or(true));
        let due =
            new.iter().map(|id| place(id).and_then(|at| self.due.get(at)).copied().unwrap_or(0));
        let (ready, due) = (ready.collect(), due.collect());
        let after = old.get(self.cursor..).unwrap_or_default();
        self.cursor =
            after.iter().find_map(|id| new.iter().position(|held| held == id)).unwrap_or(0);
        (self.ready, self.due) = (ready, due);
        let follow = |walked: Option<(usize, AttachmentId)>| {
            walked.and_then(|(_, id)| new.iter().position(|held| *held == id).map(|at| (at, id)))
        };
        walk.after_interval = follow(walk.after_interval);
        walk.answering = follow(walk.answering);
    }

    /// Deliver one bounded turn of work to the registrations `ids`, rotating over the
    /// ready ones so a busy one cannot starve the others. `Some` ends the run.
    pub fn dispatch_turn(
        &mut self,
        ids: &[AttachmentId],
        budget: u32,
        dispatcher: &mut impl Dispatcher,
    ) -> Option<RunReport> {
        let mut walk = TurnWalk::default();
        while let Some(call) = self.next_call(&mut walk, ids, budget) {
            let report = match call {
                TurnCall::Interval { attachment, missed } => {
                    terminal(dispatcher.on_interval(attachment, missed), attachment)
                }
                TurnCall::Event(attachment) => {
                    self.event_answered(&mut walk, dispatcher.on_event(attachment))
                }
            };
            if report.is_some() {
                return report;
            }
        }
        None
    }

    /// The next call of the bounded turn that `walk` follows, or `None` when the turn is
    /// over. A turn has `budget` calls, and at least one for each registration: a run may end
    /// after one turn, and the next one starts at the first registration again. A due registration gets its [`TurnCall::Interval`] before its
    /// [`TurnCall::Event`]; the answer to an event goes to [`Self::event_answered`], the
    /// answer to an interval to [`terminal`].
    pub fn next_call(
        &mut self,
        walk: &mut TurnWalk,
        ids: &[AttachmentId],
        budget: u32,
    ) -> Option<TurnCall> {
        if let Some((index, attachment)) = walk.after_interval.take() {
            walk.answering = Some((index, attachment));
            return Some(TurnCall::Event(attachment));
        }
        let count = ids.len();
        let budget = u32::try_from(count).map_or(budget, |count| budget.max(count));
        while walk.spent < budget && walk.examined < count {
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
            walk.examined = 0;
            walk.spent = walk.spent.saturating_add(1);
            let missed = self.due.get_mut(index).map_or(0, core::mem::take);
            if missed > 0 {
                walk.after_interval = Some((index, attachment));
                return Some(TurnCall::Interval { attachment, missed: missed.saturating_sub(1) });
            }
            walk.answering = Some((index, attachment));
            return Some(TurnCall::Event(attachment));
        }
        None
    }

    /// Record the answer to the last [`TurnCall::Event`] of `walk`. `Some` ends the run.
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

/// One call of a bounded turn, which [`TurnState::next_call`] hands out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnCall {
    /// A periodic registration is due: see [`Dispatcher::on_interval`].
    Interval {
        /// The registration.
        attachment: AttachmentId,
        /// The periods it skipped.
        missed: u64,
    },
    /// A registration is ready: see [`Dispatcher::on_event`].
    Event(AttachmentId),
}

/// Where one bounded turn stands between its calls.
#[derive(Debug, Default)]
pub struct TurnWalk {
    spent: u32,
    examined: usize,
    /// The registration whose event follows the interval just handed out.
    after_interval: Option<(usize, AttachmentId)>,
    /// The registration whose event answer comes next.
    answering: Option<(usize, AttachmentId)>,
}

impl TurnWalk {
    /// The registration of the [`TurnCall::Interval`] handed out last, whose event comes next.
    #[must_use]
    pub fn interval(&self) -> Option<AttachmentId> {
        self.after_interval.map(|(_, attachment)| attachment)
    }
}

/// Turn a dispatcher answer into a run report, or `None` to keep running.
#[must_use]
pub fn terminal(progression: Progression, attachment: AttachmentId) -> Option<RunReport> {
    match progression {
        Progression::Continue => None,
        Progression::Stop => Some(RunReport::requested()),
        Progression::Fail(cause) => Some(RunReport::runtime_failed(cause, Some(attachment))),
    }
}

/// How a run's wait keeps time. The one place that reads a clock for the wait of a run:
/// [`next_wait_slice`] and the readings of [`Self::instant`] and [`Self::steady`]
/// (`scripts/check-size-and-boundaries.sh`, rule 1b).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pace {
    /// The host's clocks: a wait sleeps until the next deadline or periodic tick, and a
    /// periodic registration ticks from the time that passed.
    #[default]
    Host,
    /// No clock: a wait never sleeps and a run has no deadline. Every periodic registration
    /// ticks once per turn, and a deadline ends the run after its first turn.
    Manual,
}

impl Pace {
    /// The host's monotonic clock as an `Instant`, or `None` under [`Self::Manual`].
    #[must_use]
    pub fn instant(self) -> Option<std::time::Instant> {
        (self == Self::Host).then(std::time::Instant::now)
    }

    /// The host's monotonic clock as framework time, or `None` under [`Self::Manual`].
    #[must_use]
    pub fn steady(self) -> Option<hypha_time::Time> {
        (self == Self::Host).then(hypha_time::steady_now)
    }
}

/// How long the next native wait blocks: `None` when the run's `deadline` elapsed,
/// `Some(None)` for no limit (nothing is due and the run has no deadline), else the limit.
///
/// The first turn always happens without blocking: setup on a loaded host can outlast a
/// short limit.
#[must_use]
pub fn next_wait_slice(
    deadline: Option<std::time::Instant>,
    has_pending_work: bool,
    first_turn: bool,
) -> Option<Option<core::time::Duration>> {
    let slice = has_pending_work.then_some(core::time::Duration::ZERO);
    let Some(deadline) = deadline else {
        return Some(slice);
    };
    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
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
