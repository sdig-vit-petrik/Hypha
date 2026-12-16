//! The schedule of a data-triggered cycle, as pure rules.
//!
//! A triggered cycle runs one step per sample of its trigger ports, in merge order: by
//! send stamp, then by port, each port in its own order. Each time no event ran for the
//! shortest silence limit of the ports, it runs one fallback step. A port with no limit
//! (zero) counts for no fallback and is never late; a schedule whose ports have none runs
//! only on its triggers. A newest-only port steps on the newest of its due samples and
//! passes the older ones ([`TriggerSchedule::newest_only`]). The node passes the clocks and
//! the pending stamps of each port here as plain values. A port is named by its position in
//! the cycle's trigger list, which is in binding order.
//!
//! A cycle's bell is one more trigger. A ring runs one step with no sample, at the clock's
//! reading when the turn took it, after every sample stamped at or before it; rings that come
//! before a step merge into one. The bell has a silence limit like a port's, and zero is none.

use crate::TriggerPorts;
use hypha_time::Time;

use crate::timer_schedule::{ScheduleError, Wake};

/// One step of a triggered cycle, at a framework time in nanoseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerEvent {
    /// A step on the oldest pending sample of `port`.
    Trigger {
        /// Under simulated time the sample's send stamp; on host time its monotonic time,
        /// raised to the time of the event before it, so step times never go back.
        time: i64,
        /// The port of the sample.
        port: usize,
    },
    /// A step without a trigger sample, after the shortest silence limit without an event.
    Fallback {
        /// The time of the step.
        time: i64,
        /// The ports whose own silence limit has passed at `time`.
        due: TriggerPorts,
    },
    /// A step without a trigger sample at the instant the cycle asked for
    /// ([`TriggerSchedule::set_deadline`]). No port is due: the wake-up was designed.
    Deadline {
        /// The time of the step: the deadline, or the time of the event before it when
        /// that is later.
        time: i64,
    },
    /// A step without a trigger sample that the cycle's bell asked for ([`TriggerSchedule::ring`]).
    /// No port is due: a ring is a wake-up, not a silence.
    Bell {
        /// The time of the step: the reading of the turn that took the ring, or the time of
        /// the event before it when that is later.
        time: i64,
    },
    /// The oldest pending sample of newest-only `port` runs no step: a newer sample of the
    /// port is due with it ([`TriggerSchedule::newest_only`]).
    Superseded {
        /// The sample's send stamp: on the wall clock on host time, else framework time.
        stamp: i64,
        /// The port of the sample.
        port: usize,
    },
    /// The oldest pending sample of `port` runs no step. On host time it is older than the
    /// port's silence limit, or stamped before the port's last step; in an open-loop
    /// playback it is stamped before the port's last step.
    Late {
        /// The sample's send stamp: on the wall clock on host time, else framework time.
        stamp: i64,
        /// The port of the sample.
        port: usize,
    },
}

/// The clock a triggered cycle runs on.
#[derive(Debug, Clone, Copy)]
pub enum TriggerClock {
    /// Host time: triggers run at once; a fallback at `F` needs `steady >= F`.
    ///
    /// The schedule runs on `steady`, so a system clock step never moves a fallback; a
    /// trigger stamp's age is counted on `wall`.
    Host {
        /// The wall clock now, in nanoseconds since the Unix epoch. Ages stamps.
        wall: Time,
        /// The monotonic reading now, in nanoseconds. Times the fallbacks.
        steady: Time,
    },
    /// Simulated time in the replay lockstep: an event at `t` needs `t <= now`. The
    /// scheduler settles each `/clock` value before the next, and a step reads what was
    /// sent before the `/clock` sample of its round, so every trigger stamped at or before
    /// `now` that the cycle may take is pending. A trigger stamped before the event that
    /// ran before it is [`TriggerAdmit::OutOfOrder`].
    Sim {
        /// The node's simulated clock, in nanoseconds.
        now: Time,
    },
    /// Simulated time outside the replay lockstep (`HYPHA_OPEN_LOOP=1`): an event at
    /// `t` needs `t <= now`. Two publishers' samples arrive in any order (#412): a sample
    /// stamped before the last event runs the next step, at that event's time, as on host
    /// time; one stamped before its own port's last step is [`TriggerEvent::Late`].
    OpenLoop {
        /// The node's simulated clock, in nanoseconds.
        now: Time,
    },
}

impl TriggerClock {
    /// The reading the schedule runs on.
    const fn now(self) -> i64 {
        match self {
            Self::Host { steady, .. } => steady.nanos(),
            Self::Sim { now } | Self::OpenLoop { now } => now.nanos(),
        }
    }

    /// Whether the clock reached `time` for a step with no sample: on host time the
    /// monotonic reading, under simulated time as [`Self::admits`].
    fn reached(self, time: i64) -> bool {
        match self {
            Self::Host { steady, .. } => time <= steady.nanos(),
            Self::Sim { .. } | Self::OpenLoop { .. } => self.admits(time),
        }
    }

    /// Whether an event at `time` may run: always on host time; under simulated time
    /// once the clock reached it.
    fn admits(self, time: i64) -> bool {
        match self {
            Self::Host { .. } => true,
            Self::Sim { now } | Self::OpenLoop { now } => time <= now.nanos(),
        }
    }
}

/// What a turn of a triggered cycle does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TriggerAdmit {
    /// Run the events written to `out`, possibly none.
    Run,
    /// Under simulated time, a pending trigger is stamped before the event that runs
    /// before it. Nothing runs.
    OutOfOrder {
        /// The trigger stamp, in nanoseconds.
        stamp: i64,
        /// The time of the event before it, in nanoseconds.
        before: i64,
    },
}

/// One trigger port of a schedule.
#[derive(Debug)]
struct Port {
    /// The silence limit in nanoseconds; positive, or zero for no limit.
    silence: i64,
    /// The time of the port's last trigger step, before it was raised to keep step
    /// times ascending.
    last_step: Option<i64>,
    /// Whether the port steps on the newest of its due samples only.
    newest: bool,
}

impl Port {
    /// The time at which the port has been silent for its limit: its last step, or `first`
    /// before one, plus the limit. `None` without a limit, or when no clock reaches it.
    fn silent_at(&self, first: i64) -> Option<i64> {
        let timed = self.silence > 0;
        timed.then(|| self.last_step.unwrap_or(first).checked_add(self.silence)).flatten()
    }

    /// Host time: whether its sample of wall age `age`, at schedule time `time`, runs no
    /// step: it is older than the limit, or sent before the sample of the port's last step.
    fn is_late(&self, age: i64, time: i64) -> bool {
        let too_old = self.silence > 0 && age > self.silence;
        let before_its_step = self.last_step.is_some_and(|step| time < step);
        too_old || before_its_step
    }
}

/// The step without a sample that is due first, as [`TriggerSchedule::requested`] names it.
#[derive(Debug, Clone, Copy)]
enum Request {
    /// A ring of the bell.
    Ring,
    /// The deadline a step asked for.
    Deadline,
}

/// The ports, fallback anchor and stall state of one triggered cycle.
#[derive(Debug)]
pub struct TriggerSchedule {
    ports: Vec<Port>,
    /// Whether the cycle has a bell; its silence limit is part of `shortest`.
    bell: bool,
    /// The shortest silence limit of the ports and the bell: the fallback interval. `None`
    /// when none has a limit: no fallback runs.
    shortest: Option<i64>,
    /// The clock of the first evaluation.
    first: Option<i64>,
    /// The time of the last event run, which no later event precedes.
    ran: Option<i64>,
    /// Whether the last admission stopped at [`MAX_EVENTS_PER_ADMIT`] with events left.
    capped: bool,
    /// The instant a step asked to run at, on the schedule's clock; consumed by its step.
    deadline: Option<i64>,
    /// The reading of the first ring no step has taken yet.
    rung: Option<i64>,
}

/// The most events one simulated-time admission writes; a long clock jump runs over
/// several calls.
pub const MAX_EVENTS_PER_ADMIT: usize = 1024;

impl TriggerSchedule {
    /// A schedule for one port per silence limit of `silences`, in nanoseconds; zero is a
    /// port with no limit. `None` unless there are between one and
    /// [`TriggerPorts::CAPACITY`] limits, none negative.
    #[must_use]
    pub fn new(silences: &[i64]) -> Option<Self> {
        if silences.is_empty() {
            return None;
        }
        Self::build(silences, None)
    }

    /// A schedule with a bell of silence limit `bell` (zero: none) and one port per limit of
    /// `silences`, which may be none. `None` unless there are at most
    /// [`TriggerPorts::CAPACITY`] limits, none negative.
    #[must_use]
    pub fn with_bell(silences: &[i64], bell: i64) -> Option<Self> {
        Self::build(silences, Some(bell))
    }

    fn build(silences: &[i64], bell: Option<i64>) -> Option<Self> {
        let counted = silences.len() <= TriggerPorts::CAPACITY;
        let negative = silences.iter().chain(&bell).any(|silence| *silence < 0);
        if !counted || negative {
            return None;
        }
        let shortest = silences.iter().chain(&bell).copied().filter(|silence| *silence > 0).min();
        Some(Self {
            ports: silences
                .iter()
                .map(|&silence| Port { silence, last_step: None, newest: false })
                .collect(),
            bell: bell.is_some(),
            shortest,
            first: None,
            ran: None,
            capped: false,
            deadline: None,
            rung: None,
        })
    }

    /// This schedule with `ports` newest-only: a sample of such a port that a newer sample
    /// of the port is due with runs no step, and is [`TriggerEvent::Superseded`]; the
    /// newest steps. This is ROS's subscriber queue of one, decided by the reader alone.
    ///
    /// Due means: on host time, pending in this admission, so a backlog that a slow step
    /// left behind steps once, on its newest sample. Under simulated time a step at `T`
    /// sees the samples stamped up to `T`, and a later stamp is its own step, so only a
    /// sample of the same stamp passes the older one; the upstream hold has then brought
    /// every sample stamped `T`, so which sample steps depends on the recording alone, not
    /// on when the node got its turn. A port past [`TriggerPorts::CAPACITY`] is not one.
    #[must_use]
    pub fn newest_only(mut self, ports: TriggerPorts) -> Self {
        for (index, port) in self.ports.iter_mut().enumerate() {
            port.newest = ports.contains(index);
        }
        self
    }

    /// Ask for a step at `at` on the schedule's clock, or with `None` for none. It replaces
    /// the earlier request and is independent of the silence limits. The step runs with no
    /// sample and no port due, after every trigger stamped at or before `at`; an instant
    /// not after the last event runs at that event's time, on the next admission. A later
    /// sample does not move it; the step at it clears it.
    pub const fn set_deadline(&mut self, at: Option<i64>) {
        self.deadline = at;
    }

    /// Take a ring of the bell at the reading of `clock`, the clock of the turn that found
    /// it. A ring that no step has taken yet absorbs this one: they run one step, at the
    /// earlier reading.
    ///
    /// # Errors
    /// [`ScheduleError::Ports`] for a schedule with no bell.
    pub fn ring(&mut self, clock: TriggerClock) -> Result<(), ScheduleError> {
        if !self.bell {
            return Err(ScheduleError::Ports);
        }
        self.rung.get_or_insert(clock.now());
        Ok(())
    }

    /// The shortest silence limit of the ports and the bell, in nanoseconds: the fallback
    /// interval. `None` when none has a limit.
    #[must_use]
    pub fn shortest(&self) -> Option<i64> {
        self.shortest
    }

    /// Write to `out` the events that run now, in order: the pending samples of every
    /// port in merge order, `pending` holding one list per port, with the fallbacks due
    /// before each, which a trigger at the fallback time preempts.
    ///
    /// Host time coalesces the fallbacks due before the next trigger into one, and a late
    /// sample is [`TriggerEvent::Late`]. Simulated time runs each fallback once no
    /// upstream can still send a trigger at its time; a trigger stamped before the event
    /// that runs before it is `OutOfOrder`.
    ///
    /// # Errors
    /// [`ScheduleError::Ports`] when `pending` does not hold one list per port,
    /// [`ScheduleError::Overflow`] for an unrepresentable time.
    pub fn admit(
        &mut self,
        pending: &[Vec<i64>],
        clock: TriggerClock,
        out: &mut Vec<TriggerEvent>,
    ) -> Result<TriggerAdmit, ScheduleError> {
        out.clear();
        self.capped = false;
        if pending.len() != self.ports.len() {
            return Err(ScheduleError::Ports);
        }
        let first = *self.first.get_or_insert(clock.now());
        if let TriggerClock::Sim { .. } = clock
            && let Some(order) = self.out_of_order(pending)
        {
            return Ok(order);
        }
        let mut merge = Merge::new(pending);
        loop {
            if !matches!(clock, TriggerClock::Host { .. }) && out.len() >= MAX_EVENTS_PER_ADMIT {
                self.capped = true;
                break;
            }
            match clock {
                TriggerClock::Host { wall, steady } => {
                    self.take_late(&mut merge, wall, steady, out)?;
                }
                TriggerClock::OpenLoop { .. } => self.take_disordered(&mut merge, out)?,
                TriggerClock::Sim { .. } => {}
            }
            let anchor = self.anchor(first);
            let fallback = self
                .shortest
                .map(|shortest| anchor.checked_add(shortest).ok_or(ScheduleError::Overflow))
                .transpose()?;
            let head = merge
                .peek()
                .map(|(stamp, port)| trigger_time(stamp, clock).map(|time| (time, stamp, port)))
                .transpose()?;
            if let Some((time, request)) = self.requested() {
                let before_head = head.is_none_or(|(head, _, _)| head > time);
                let before_fallback = fallback.is_none_or(|fallback| time <= fallback);
                if before_head && before_fallback {
                    if !clock.reached(time) {
                        break;
                    }
                    out.push(self.run_requested(time, request));
                    continue;
                }
            }
            match (head, fallback) {
                (Some((time, stamp, port)), _)
                    if fallback.is_none_or(|fallback| time <= fallback) =>
                {
                    if !clock.admits(time) {
                        break;
                    }
                    merge.advance(port);
                    let event = if self.superseded(&merge, stamp, port, clock)? {
                        TriggerEvent::Superseded { stamp, port }
                    } else {
                        self.run_trigger(time, port)?
                    };
                    out.push(event);
                }
                (_, Some(fallback)) => {
                    let head = head.map(|(time, _, _)| time);
                    let Some(time) = self.fallback_time(fallback, anchor, head, clock)? else {
                        break;
                    };
                    out.push(self.run_fallback(time, first)?);
                }
                (_, None) => break,
            }
        }
        Ok(TriggerAdmit::Run)
    }

    /// Simulated time: the first pending stamp, in merge order, below the event that
    /// runs before it.
    fn out_of_order(&self, pending: &[Vec<i64>]) -> Option<TriggerAdmit> {
        let mut before = self.ran;
        for (stamp, _) in Merge::new(pending) {
            if let Some(before) = before.filter(|before| stamp < *before) {
                return Some(TriggerAdmit::OutOfOrder { stamp, before });
            }
            before = Some(stamp);
        }
        None
    }

    /// Whether the sample stamped `stamp` of `port`, just passed in `merge`, is superseded:
    /// the port is newest-only and its next pending sample is due with it, on host time
    /// any, under simulated time one of the same stamp.
    fn superseded(
        &self,
        merge: &Merge<'_>,
        stamp: i64,
        port: usize,
        clock: TriggerClock,
    ) -> Result<bool, ScheduleError> {
        if !self.ports.get(port).ok_or(ScheduleError::Ports)?.newest {
            return Ok(false);
        }
        Ok(merge.next_of(port).is_some_and(|next| match clock {
            TriggerClock::Host { .. } => true,
            TriggerClock::Sim { .. } | TriggerClock::OpenLoop { .. } => next == stamp,
        }))
    }

    /// Host time: consume the late samples at the head of the merge.
    fn take_late(
        &self,
        merge: &mut Merge<'_>,
        wall: Time,
        steady: Time,
        out: &mut Vec<TriggerEvent>,
    ) -> Result<(), ScheduleError> {
        while let Some((stamp, port)) = merge.peek() {
            let age = wall.nanos().checked_sub(stamp).ok_or(ScheduleError::Overflow)?;
            let time = monotonic_of_stamp(steady.nanos(), wall.nanos(), stamp)
                .ok_or(ScheduleError::Overflow)?;
            if !self.ports.get(port).ok_or(ScheduleError::Ports)?.is_late(age, time) {
                break;
            }
            merge.advance(port);
            out.push(TriggerEvent::Late { stamp, port });
        }
        Ok(())
    }

    /// Open loop: consume the samples at the head of the merge that are stamped before
    /// their own port's last step; a publisher's stamps went back.
    fn take_disordered(
        &self,
        merge: &mut Merge<'_>,
        out: &mut Vec<TriggerEvent>,
    ) -> Result<(), ScheduleError> {
        while let Some((stamp, port)) = merge.peek() {
            let last = self.ports.get(port).ok_or(ScheduleError::Ports)?.last_step;
            if last.is_none_or(|step| stamp >= step) {
                break;
            }
            merge.advance(port);
            out.push(TriggerEvent::Late { stamp, port });
        }
        Ok(())
    }

    /// Record the step on the sample of `port` at schedule time `time`.
    fn run_trigger(&mut self, time: i64, port: usize) -> Result<TriggerEvent, ScheduleError> {
        self.ports.get_mut(port).ok_or(ScheduleError::Ports)?.last_step = Some(time);
        let time = self.ran.map_or(time, |ran| ran.max(time));
        self.ran = Some(time);
        Ok(TriggerEvent::Trigger { time, port })
    }

    /// Record the step of `request` at `time`; the request is spent.
    fn run_requested(&mut self, time: i64, request: Request) -> TriggerEvent {
        self.ran = Some(time);
        match request {
            Request::Ring => {
                self.rung = None;
                TriggerEvent::Bell { time }
            }
            Request::Deadline => {
                self.deadline = None;
                TriggerEvent::Deadline { time }
            }
        }
    }

    /// The step without a sample that runs first, with its time: the instant asked for, or
    /// the last event's time when that is later, so step times never go back. A ring wins a
    /// tie.
    fn requested(&self) -> Option<(i64, Request)> {
        let raised = |at: i64| self.ran.map_or(at, |ran| ran.max(at));
        match (self.rung.map(raised), self.deadline.map(raised)) {
            (Some(ring), Some(deadline)) if deadline < ring => Some((deadline, Request::Deadline)),
            (Some(ring), _) => Some((ring, Request::Ring)),
            (None, deadline) => deadline.map(|time| (time, Request::Deadline)),
        }
    }

    /// Record the fallback step at `time`; its due ports are those silent for their limit.
    fn run_fallback(&mut self, time: i64, first: i64) -> Result<TriggerEvent, ScheduleError> {
        let silent = |port: &Port| port.silent_at(first).is_some_and(|silent| silent <= time);
        let due = self.ports.iter().enumerate().filter(|(_, port)| silent(port));
        let due = TriggerPorts::of(due.map(|(port, _)| port)).ok_or(ScheduleError::Ports)?;
        self.ran = Some(time);
        Ok(TriggerEvent::Fallback { time, due })
    }

    /// The time the fallback due at `fallback` runs at, or `None` while it may not run.
    /// Every trigger at or before `fallback` ran first, so `head`, the time of the next
    /// one, is after it.
    ///
    /// Host time runs the fallbacks a late turn missed as one, at the latest due time
    /// before the next trigger. Simulated time runs each at its own time.
    fn fallback_time(
        &self,
        fallback: i64,
        anchor: i64,
        head: Option<i64>,
        clock: TriggerClock,
    ) -> Result<Option<i64>, ScheduleError> {
        let TriggerClock::Host { steady, .. } = clock else {
            return Ok(clock.admits(fallback).then_some(fallback));
        };
        let steady = steady.nanos();
        let before_head = head.map_or(Some(steady), |head| head.checked_sub(1));
        let bound = steady.min(before_head.ok_or(ScheduleError::Overflow)?);
        let Some(shortest) = self.shortest.filter(|_| fallback <= bound) else {
            return Ok(None);
        };
        latest_multiple(anchor, shortest, bound).map(Some)
    }

    /// What the next fallback counts from: the last event run, or the first evaluation
    /// when that is later. It never moves back.
    fn anchor(&self, first: i64) -> i64 {
        self.ran.map_or(first, |ran| ran.max(first))
    }

    /// Whether the last admission stopped at [`MAX_EVENTS_PER_ADMIT`] with events due.
    #[must_use]
    pub fn capped(&self) -> bool {
        self.capped
    }

    /// The next fallback deadline on the schedule's clock, `None` before the first
    /// evaluation and for a schedule with no limit.
    #[must_use]
    pub fn next_fallback(&self) -> Option<i64> {
        let first = self.first?;
        self.anchor(first).checked_add(self.shortest?)
    }

    /// The next instant a step may run without a sample: the next fallback, a ring or the
    /// requested deadline, whichever is first.
    #[must_use]
    pub fn next_wake(&self) -> Option<i64> {
        let asked = self.requested().map(|(time, _)| time);
        [self.next_fallback(), asked].into_iter().flatten().min()
    }

    /// The earliest event this cycle knows of and has not run: the lowest of its first
    /// pending trigger and its next wake-up. `None` when it knows of none.
    #[must_use]
    pub fn frontier(&self, pending: &[Vec<i64>]) -> Option<i64> {
        let head = pending.iter().filter_map(|stamps| stamps.first().copied()).min();
        [head, self.next_wake()].into_iter().flatten().min()
    }
}

/// The schedule alone knows no pending sample, so its earliest step is its next wake;
/// [`TriggerSchedule::frontier`] adds the pending triggers, which the node holds.
impl Wake for TriggerSchedule {
    fn next_wake(&self) -> Option<i64> {
        Self::next_wake(self)
    }

    fn sliced(&self) -> bool {
        self.capped
    }
}

/// The k-way merge of the ports' pending stamps: the head with the lowest stamp comes
/// first, a tie goes to the lower port, and each port keeps its own order. It merges at
/// most [`TriggerPorts::CAPACITY`] ports, as many as a schedule has.
struct Merge<'a> {
    pending: &'a [Vec<i64>],
    /// The position of each port's next stamp in its list.
    next: [usize; TriggerPorts::CAPACITY],
}

impl<'a> Merge<'a> {
    fn new(pending: &'a [Vec<i64>]) -> Self {
        Self { pending, next: [0; TriggerPorts::CAPACITY] }
    }

    /// The next stamp with its port.
    fn peek(&self) -> Option<(i64, usize)> {
        self.pending
            .iter()
            .zip(self.next.iter())
            .enumerate()
            .filter_map(|(port, (stamps, &next))| stamps.get(next).map(|&stamp| (stamp, port)))
            .min()
    }

    /// The next stamp of `port`.
    fn next_of(&self, port: usize) -> Option<i64> {
        let next = *self.next.get(port)?;
        self.pending.get(port)?.get(next).copied()
    }

    /// Pass the next stamp of `port`.
    fn advance(&mut self, port: usize) {
        if let Some(next) = self.next.get_mut(port) {
            *next = next.saturating_add(1);
        }
    }
}

impl Iterator for Merge<'_> {
    type Item = (i64, usize);

    fn next(&mut self) -> Option<Self::Item> {
        let head = self.peek()?;
        self.advance(head.1);
        Some(head)
    }
}

/// The schedule time of a pending trigger stamp on `clock`.
fn trigger_time(stamp: i64, clock: TriggerClock) -> Result<i64, ScheduleError> {
    let TriggerClock::Host { wall, steady } = clock else {
        return Ok(stamp);
    };
    monotonic_of_stamp(steady.nanos(), wall.nanos(), stamp).ok_or(ScheduleError::Overflow)
}

/// A framework send `stamp` on the monotonic clock, from a `steady` and a `wall` reading
/// taken together: `steady - max(wall - stamp, 0)`. A stamp ahead of `wall` maps to
/// `steady`. `None` on overflow.
fn monotonic_of_stamp(steady: i64, wall: i64, stamp: i64) -> Option<i64> {
    let age = wall.checked_sub(stamp)?;
    steady.checked_sub(age.max(0))
}

/// The latest `last + k * silence`, `k >= 1`, at or before `bound`.
fn latest_multiple(last: i64, silence: i64, bound: i64) -> Result<i64, ScheduleError> {
    let span = i128::from(bound).checked_sub(i128::from(last)).ok_or(ScheduleError::Overflow)?;
    let periods = span.checked_div(i128::from(silence)).ok_or(ScheduleError::Overflow)?;
    let advance = periods.checked_mul(i128::from(silence)).ok_or(ScheduleError::Overflow)?;
    let time = i128::from(last).checked_add(advance).ok_or(ScheduleError::Overflow)?;
    i64::try_from(time).map_err(|_| ScheduleError::Overflow)
}

#[cfg(test)]
#[expect(
    clippy::arithmetic_side_effects,
    reason = "test timestamps and counters are small known constants"
)]
mod tests;
