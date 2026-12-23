//! The schedule of a clock driver: a simulator that publishes `/clock` itself and settles
//! each value as `hypha play` does, by the round rules of [`super`].

use std::time::{Duration, Instant};

use super::{
    Activity, CLOCK_RESEND_INTERVAL, MAX_FRUITLESS_ROUNDS, NAMED_START_TIMEOUT, Participants,
    RoundKind, busy_nodes, check_clock_value, first_silent_among, next_value, round_kind,
    unanswered,
};

/// The settings of a clock driver: a simulator that publishes `/clock` itself.
#[derive(Debug, Clone, PartialEq)]
pub struct DriverOptions {
    /// The first `/clock` value, in nanoseconds.
    pub start_nanos: i64,
    /// The clock step, in nanoseconds. Positive.
    pub period_nanos: i64,
    /// A required participant silent this long fails the run. Positive.
    pub timeout: Duration,
    /// Simulated seconds per host second. `None` steps as fast as the participants allow.
    pub real_time_factor: Option<f64>,
    /// Node names that must acknowledge the start value before the first step. In the open
    /// loop they are only named in a log line, and none is allowed.
    pub expected: Vec<String>,
    /// The lockstep switch. Off, the driver steps on its rate schedule and waits for no
    /// participant: [`DriverSchedule::next`] never fails and reads no report.
    pub lockstep: bool,
}

/// What a clock driver does on one turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriverAction {
    /// Run the step at `deadline`, publish `/clock = deadline`, then call
    /// [`DriverSchedule::sent`].
    Step {
        /// The new clock value, in nanoseconds.
        deadline: i64,
    },
    /// Announce `/clock = value` with no step, then call [`DriverSchedule::sent`]: the
    /// start value, or an awaited value again.
    Announce {
        /// The clock value awaited, in nanoseconds.
        value: i64,
        /// The send time of the sample this one repeats, which it carries again; `None` for
        /// a sample with a send time of its own. A step reads what was sent before the
        /// sample of its round, so a repeat must not move that time.
        repeats: Option<u64>,
    },
    /// Nothing to do this turn.
    Wait,
    /// Fail the run: the next clock value is not representable.
    Exhausted,
    /// Fail the run: the awaited value does not settle. These participants sent or held
    /// steps in [`MAX_FRUITLESS_ROUNDS`] rounds in a row, and no clock rose: a loop with
    /// no delay.
    Unsettled {
        /// The participants that sent or held steps in the last round.
        busy: Vec<String>,
    },
    /// Fail the run with `Timeout`.
    Fail {
        /// The silent participant, or the expected names that never reported.
        silent: Vec<String>,
        /// The last clock the silent participant reported, if any.
        last_clock_nanos: Option<u64>,
    },
}

/// The `/clock` value a driver has sent and awaits.
#[derive(Debug, Clone, Copy)]
struct Awaited {
    value: i64,
    /// The floor of the newest round's sample of the value.
    newest_floor: u64,
    /// The next sample of the value opens a new round.
    opens_round: bool,
    /// When the newest round began: its participants are silent from then on.
    sent_at: Instant,
    last_send: Instant,
}

/// The schedule of a clock driver. In the open loop (`lockstep` off) it steps at its rate
/// and waits for no one. In the lockstep: `/clock` advances only once every required
/// participant has acknowledged the previous value. The start value is the start
/// barrier: it goes out with no step, and the first step, at start + period, waits until
/// every expected participant has acknowledged it. Unlike `hypha play`, the barrier does
/// not wait for a connected `/clock_progress` publisher that has not reported, so a
/// participant that is not expected counts only from its first report. The first step's
/// outputs reach the subscribers that existed when each expected node first reported; a
/// node reports once one of its `WaitSet`s offers, so a cycle or subscriber it adds later
/// can miss early steps.
#[derive(Debug, Clone)]
pub struct DriverSchedule {
    options: DriverOptions,
    participants: Participants,
    /// The expected names and the participants, sorted: rebuilt only when a node joins.
    required: Vec<String>,
    /// The number of participants `required` was built for.
    required_for: usize,
    awaited: Option<Awaited>,
    /// When the start value first went out: the start barrier counts from it.
    started: Option<Instant>,
    /// When the start value was acknowledged: the pace counts from it.
    pace_anchor: Option<Instant>,
    /// The value of the driver's own last step; the start value before the first.
    stepped: i64,
    /// The clocks of the participants at the last round, and the rounds in a row that
    /// raised none of them.
    fruitless: (Vec<Option<u64>>, u32),
}

impl DriverSchedule {
    /// A schedule that has sent nothing yet.
    ///
    /// # Errors
    /// A message naming the setting when the start is outside `/clock`, the period, timeout
    /// or factor is not positive, or no non-empty participant name is expected.
    pub fn new(options: DriverOptions, now: Instant) -> Result<Self, String> {
        check_clock_value(options.start_nanos).map_err(|range| range.to_string())?;
        if options.period_nanos <= 0 {
            return Err("the clock period must be positive".to_owned());
        }
        if options.timeout.is_zero() {
            return Err("the participant timeout must be positive".to_owned());
        }
        if options.real_time_factor.is_some_and(|factor| !(factor.is_finite() && factor > 0.0)) {
            return Err("the real-time factor must be positive and finite".to_owned());
        }
        if options.lockstep && options.expected.is_empty() {
            return Err("the clock driver expects no participant: name at least one, or it \
                        steps before any node joins"
                .to_owned());
        }
        if options.expected.iter().any(String::is_empty) {
            return Err("an expected participant name is empty".to_owned());
        }
        let stepped = options.start_nanos;
        let mut schedule = Self {
            required: Vec::new(),
            required_for: usize::MAX,
            options,
            participants: Participants::new(now),
            awaited: None,
            started: None,
            pace_anchor: None,
            stepped,
            fruitless: (Vec::new(), 0),
        };
        schedule.refresh_required();
        Ok(schedule)
    }

    /// Rebuild the required names if a node joined since they were built. A driver's
    /// participants only grow, so a count that is unchanged means the same set.
    fn refresh_required(&mut self) {
        if self.required_for == self.participants.len() {
            return;
        }
        self.required_for = self.participants.len();
        self.required.clear();
        self.required.extend(self.participants.names_iter().map(str::to_owned));
        for name in &self.options.expected {
            if !self.required.contains(name) {
                self.required.push(name.clone());
            }
        }
        self.required.sort();
    }

    /// Record a `/clock_progress` report of `node`.
    pub fn observe(&mut self, node: &str, clock_nanos: u64, sent_nanos: u64, now: Instant) {
        self.participants.observe(node, clock_nanos, sent_nanos, now);
    }

    /// [`Self::observe`], with what the report says of the node's events and sends.
    pub fn observe_activity(
        &mut self,
        node: &str,
        clock_nanos: u64,
        sent_nanos: u64,
        activity: Activity,
        now: Instant,
    ) {
        self.participants.observe_activity(node, clock_nanos, sent_nanos, activity, now);
    }

    /// Record that `/clock = value` went out, with the host monotonic time `floor_nanos`
    /// taken just before it. A resend keeps the floors; the sample of a new round moves
    /// the newest floor.
    pub fn sent(&mut self, value: i64, floor_nanos: u64, now: Instant) {
        self.started.get_or_insert(now);
        match self.awaited.as_mut() {
            Some(awaited) if awaited.value == value => {
                if std::mem::take(&mut awaited.opens_round) {
                    awaited.newest_floor = floor_nanos;
                    awaited.sent_at = now;
                }
                awaited.last_send = now;
            }
            _ => {
                self.participants.begin_round();
                self.fruitless = (Vec::new(), 0);
                self.awaited = Some(Awaited {
                    value,
                    newest_floor: floor_nanos,
                    opens_round: false,
                    sent_at: now,
                    last_send: now,
                });
            }
        }
    }

    /// What to do at `now`. In steady state, with no node joining, it allocates nothing.
    #[must_use]
    pub fn next(&mut self, now: Instant) -> DriverAction {
        self.refresh_required();
        // Taking the vector moves no heap data: it lets the rules borrow it beside `self`.
        let required = std::mem::take(&mut self.required);
        let action = self.next_among(&required, now);
        self.required = required;
        action
    }

    fn next_among(&mut self, required: &[String], now: Instant) -> DriverAction {
        let Some(awaited) = self.awaited else {
            return DriverAction::Announce { value: self.options.start_nanos, repeats: None };
        };
        if !self.options.lockstep {
            return self.open_loop_step(awaited, now);
        }
        let Ok(value) = u64::try_from(awaited.value) else {
            return DriverAction::Exhausted;
        };
        // A value is settled in rounds, as `hypha play` settles it: every participant
        // answered the newest sample at the value, and none sent a sample in the round.
        match round_kind(&self.participants, required, awaited.newest_floor, value) {
            RoundKind::Settled => {
                if awaited.value == self.options.start_nanos && self.pace_anchor.is_none() {
                    let answered = required.iter().filter_map(|node| self.participants.get(node));
                    let last = answered.map(|heard| heard.at).max();
                    self.pace_anchor =
                        Some(last.map_or(awaited.sent_at, |at| at.max(awaited.sent_at)));
                }
                return self.after_settled(value, required, now);
            }
            RoundKind::Again => {
                if self.fruitless_rounds(required) >= MAX_FRUITLESS_ROUNDS {
                    let busy = busy_nodes(&self.participants, required, value).cloned().collect();
                    return DriverAction::Unsettled { busy };
                }
                self.participants.begin_round();
                if let Some(awaited) = self.awaited.as_mut() {
                    awaited.opens_round = true;
                }
                return DriverAction::Announce { value: awaited.value, repeats: None };
            }
            RoundKind::Waiting => {}
        }
        let pending = || unanswered(&self.participants, required, awaited.newest_floor);
        let at_start = awaited.value == self.options.start_nanos;
        let started = self.started.unwrap_or(awaited.sent_at);
        // At the start an expected name that never reported has the longer start timeout.
        let is_unheard = |node: &&String| at_start && self.participants.get(node).is_none();
        if let Some(silent) = first_silent_among(
            &self.participants,
            pending().filter(|node| !is_unheard(node)),
            awaited.sent_at,
            now,
            self.options.timeout,
        ) {
            return DriverAction::Fail {
                silent: vec![silent.node],
                last_clock_nanos: silent.last_clock_nanos,
            };
        }
        if now.saturating_duration_since(started) >= NAMED_START_TIMEOUT
            && pending().any(|node| is_unheard(&node))
        {
            let unheard = pending().filter(is_unheard).cloned().collect();
            return DriverAction::Fail { silent: unheard, last_clock_nanos: None };
        }
        if now.saturating_duration_since(awaited.last_send) >= CLOCK_RESEND_INTERVAL {
            // A node that a backward clock restarted joins on a later sample only, and no step
            // runs at the start value: a name still unheard there gets a send time of its own.
            let joining = pending().any(|node| is_unheard(&node));
            let repeats = (!joining).then_some(awaited.newest_floor);
            return DriverAction::Announce { value: awaited.value, repeats };
        }
        DriverAction::Wait
    }

    /// The open loop: no barrier and no report. The start value is the pace anchor, and
    /// each step is due at start + (step - start) / factor, 1.0 when no factor is set.
    fn open_loop_step(&mut self, awaited: Awaited, now: Instant) -> DriverAction {
        self.pace_anchor.get_or_insert(awaited.sent_at);
        let action = self.step_after(self.stepped, now);
        if let DriverAction::Step { deadline } = action {
            self.stepped = deadline;
        }
        action
    }

    /// What follows the settled `value`: the earliest event a participant knows of before
    /// the driver's next step, announced with no step, so that no participant runs two
    /// event times at once; else the driver's own step.
    fn after_settled(&mut self, value: u64, required: &[String], now: Instant) -> DriverAction {
        let Some(step) = self.stepped.checked_add(self.options.period_nanos) else {
            return DriverAction::Exhausted;
        };
        let end = u64::try_from(step).unwrap_or(u64::MAX);
        let next = next_value(&self.participants, required, value, end);
        if next < end && next > value {
            return i64::try_from(next).map_or(DriverAction::Exhausted, |value| {
                DriverAction::Announce { value, repeats: None }
            });
        }
        let action = self.step_after(self.stepped, now);
        if let DriverAction::Step { deadline } = action {
            self.stepped = deadline;
        }
        action
    }

    /// Count the round that just ended for `required`, and return the rounds in a row that
    /// raised no participant's clock.
    fn fruitless_rounds(&mut self, required: &[String]) -> u32 {
        let (before, rounds) = &mut self.fruitless;
        let clocks =
            || required.iter().map(|node| self.participants.get(node).map(|h| h.clock_nanos));
        let rose = clocks().count() != before.len()
            || clocks().zip(before.iter()).any(|(now, b)| now > *b);
        *rounds = if rose { 0 } else { rounds.saturating_add(1) };
        before.clear();
        before.extend(clocks());
        *rounds
    }

    /// The step after `value` once it is acknowledged, if the pace allows it at `now`.
    fn step_after(&self, value: i64, now: Instant) -> DriverAction {
        let Some(deadline) = value
            .checked_add(self.options.period_nanos)
            .filter(|&deadline| check_clock_value(deadline).is_ok())
        else {
            return DriverAction::Exhausted;
        };
        let factor = self.options.real_time_factor.or(Some(1.0).filter(|_| !self.options.lockstep));
        let (Some(factor), Some(anchor)) = (factor, self.pace_anchor) else {
            return DriverAction::Step { deadline };
        };
        let simulated = deadline.saturating_sub(self.options.start_nanos);
        #[expect(clippy::cast_precision_loss, reason = "a pace needs no nanosecond precision")]
        let host_seconds = simulated as f64 / 1e9 / factor;
        let due = Duration::try_from_secs_f64(host_seconds)
            .ok()
            .and_then(|wait| anchor.checked_add(wait));
        match due {
            Some(due) if now < due => DriverAction::Wait,
            Some(_) => DriverAction::Step { deadline },
            None => DriverAction::Exhausted,
        }
    }
}
