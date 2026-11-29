//! Replay cycles on simulated time: the steps of one timer turn.
//!
//! A replay cycle runs one step per expired deadline. The dispatcher drains its inputs
//! once, then cuts each step at its deadline.

use std::time::Instant;

use super::dispatch::CallbackDispatcher;
use super::local_edges::Others;
use super::upstream::UpstreamHold;
use super::{AttachmentId, HyphaStatus, Progression, invoke_cycle};
use crate::cycle::{Cycle, CycleId, DrainClock, TIME_BASE_BOUND_PERIODS};
use crate::status::Error;
use hypha_runtime::replay_steps::{Step, window_steps};
use hypha_runtime::upstream_hold::{Admit, Limit, Window, nth_deadline};

/// The cycle that a timer registration steps, and the upstream hold of its replay steps.
///
/// The registration owns the hold: no C call on the cycle reaches it during a step.
pub(super) struct CycleTimer {
    pub(super) cycle: CycleId,
    pub(super) upstream: UpstreamHold,
    /// Admitted deadlines a turn's slice did not reach, run first on the next turn.
    pub(super) deferred: Option<Window>,
    /// The flow control of the cycle's outputs.
    pub(super) outflow: super::upstream::Outflow,
}

impl CycleTimer {
    /// The timer of `cycle`, which holds no deadline yet.
    pub(super) fn new(cycle: CycleId) -> Box<Self> {
        Box::new(Self {
            cycle,
            upstream: UpstreamHold::default(),
            deferred: None,
            outflow: super::upstream::Outflow::default(),
        })
    }
}

/// The most steps a replay cycle runs in one `WaitSet` turn.
pub(super) const MAX_STEPS_PER_TURN: u64 = 1024;

/// The steady time after which a turn starts no further step of a replay cycle. At
/// least one step runs per turn.
pub(super) const STEP_SLICE_BUDGET: std::time::Duration = std::time::Duration::from_millis(50);

/// The expired deadlines of one replay cycle: `periods` of them, from `first_nanos`
/// in steps of `period_nanos`.
#[derive(Clone, Copy)]
pub(super) struct ReplayDue {
    pub(super) attachment: AttachmentId,
    pub(super) cycle: CycleId,
    pub(super) first_nanos: i64,
    pub(super) period_nanos: i64,
    pub(super) periods: u64,
}

impl CallbackDispatcher<'_> {
    /// Run a replay cycle's expired deadlines, one step each.
    ///
    /// The inputs are drained once, and every step then captures the samples
    /// stamped before its own deadline. `timer` is the state of its registration, and
    /// `others` the other registrations of the `WaitSet` (#282).
    pub(super) fn run_replay(
        &mut self,
        timer: &mut CycleTimer,
        others: Others<'_>,
        due: ReplayDue,
    ) -> Progression {
        let ReplayDue { attachment, cycle, first_nanos, period_nanos, periods } = due;
        let cycle = match self.cycle(cycle) {
            Ok(cycle) => cycle,
            Err(status) => return self.fail(attachment, HyphaStatus::from(status)),
        };
        // The limit is read before the drain, so the drain takes every output it covers.
        let limit = match self.upstream_limit(&mut timer.upstream, others, cycle) {
            Ok(limit) => limit,
            Err(status) => return self.fail(attachment, HyphaStatus::from(status)),
        };
        if let Err(status) = crate::cycle::drain_inputs(cycle, DrainClock::Simulated) {
            return self.fail(attachment, HyphaStatus::from(status));
        }
        let new = (periods > 0).then_some(Window { first_nanos, periods });
        let long_jump = periods > MAX_STEPS_PER_TURN;
        if long_jump {
            let last_nanos = nth_deadline(first_nanos, period_nanos, periods.saturating_sub(1));
            log::info!(target: "hypha", "hypha: cycle '{}' steps {periods} periods for a forward jump of /clock from {first_nanos} ns to {} ns", cycle.name(), last_nanos.unwrap_or(i64::MAX));
        }
        let hold = &mut timer.upstream.hold;
        let admitted = hold
            .admit(new, period_nanos, &limit, Instant::now())
            .map(|admit| (admit, hold.counted_last()))
            .map_err(Error::from);
        if hold.stall_notice_due(Instant::now()) {
            report_stall(cycle, hold.backlog_first(), &limit);
        }
        let fresh = match admitted {
            Ok((Admit::Run(window), counted)) => {
                report_counted(cycle, counted, period_nanos);
                (window.periods > 0).then_some(window)
            }
            Ok((Admit::Hold, counted)) => {
                report_counted(cycle, counted, period_nanos);
                None
            }
            Err(status) => return self.fail(attachment, HyphaStatus::from(status)),
        };
        let window = match join_windows(timer.deferred.take(), fresh, period_nanos) {
            Ok(Some(window)) => window,
            Ok(None) => return Progression::Continue,
            Err(status) => return self.fail(attachment, HyphaStatus::from(status)),
        };
        let started = Instant::now();
        let mut ran: u64 = 0;
        for step in window_steps(window, period_nanos) {
            let Ok(Step { deadline }) = step else {
                return self.fail(attachment, HyphaStatus::InvalidState);
            };
            // A step may detach its own cycle's registration: no further step then.
            if self.is_detached(attachment) {
                return Progression::Continue;
            }
            let slice_is_over = ran >= MAX_STEPS_PER_TURN || started.elapsed() >= STEP_SLICE_BUDGET;
            // The queues that read the outputs are full until the other nodes answer.
            let outputs_full = match timer.outflow.steps_left(self.node, cycle) {
                Ok(left) => left == 0,
                Err(status) => return self.fail(attachment, HyphaStatus::from(status)),
            };
            if (ran > 0 && slice_is_over) || outputs_full {
                return self.defer_rest(&mut timer.deferred, attachment, window, ran, period_nanos);
            }
            if let Err(status) = timer.outflow.before_step(cycle) {
                return self.fail(attachment, HyphaStatus::from(status));
            }
            let decision = self.run_replay_step(attachment, cycle, deadline);
            if let Err(status) = timer.outflow.after_step(cycle) {
                return self.fail(attachment, HyphaStatus::from(status));
            }
            if decision != Progression::Continue {
                return decision;
            }
            ran = ran.saturating_add(1);
        }
        Progression::Continue
    }

    /// Keep the deadlines of `window` after its first `ran` in `deferred`, for the next turn.
    fn defer_rest(
        &mut self,
        deferred: &mut Option<Window>,
        attachment: AttachmentId,
        window: Window,
        ran: u64,
        period_nanos: i64,
    ) -> Progression {
        let Some(first_nanos) = nth_deadline(window.first_nanos, period_nanos, ran) else {
            return self.fail(attachment, HyphaStatus::InvalidState);
        };
        *deferred = Some(Window { first_nanos, periods: window.periods.saturating_sub(ran) });
        Progression::Continue
    }

    fn fail(&mut self, attachment: AttachmentId, status: HyphaStatus) -> Progression {
        super::dispatch::fail_with(&mut self.failure, attachment, status)
    }

    /// Resolve the upstream names of `cycle`, and return the limit they give now: of its
    /// topic edges, of its request and response edges (a deadline `D` needs those
    /// upstreams at `D - 1 ns`, as a topic's), and of the cycles of this `WaitSet` that
    /// send what it reads or are its service peers, which hold it in the same way.
    fn upstream_limit(
        &self,
        upstream: &mut UpstreamHold,
        others: Others<'_>,
        cycle: &Cycle,
    ) -> Result<Limit, Error> {
        let local = self.local_limits(others, cycle)?;
        let node = self.node;
        let step = cycle.step_ref()?;
        let limits = upstream.settle(&step.inputs, &step.services, node)?;
        drop(step);
        upstream.warn_of_own_publisher(node, cycle.name(), local.sends_topic);
        cycle.step_mut()?.services.set_reporters(limits.reporters);
        Ok(limits.topic.min(limits.service).min(local.topic).min(local.service))
    }

    /// Run one replay step at `deadline`, with the inputs cut at that deadline.
    fn run_replay_step(
        &mut self,
        attachment: AttachmentId,
        cycle: &Cycle,
        deadline: i64,
    ) -> Progression {
        let call = crate::cycle::StepCall::Replay { deadline_nanos: deadline };
        let result = invoke_cycle(self.health, cycle, self.set, call);
        self.steps_run = self.steps_run.wrapping_add(1);
        self.act(attachment, result)
    }
}

/// Say what `cycle` waits for: it has held the deadline `first` for the notice time. The
/// player's `--timeout` ends such a wait; this line says, on the node, why it lasts.
fn report_stall(cycle: &Cycle, first: Option<i64>, limit: &Limit) {
    let Some(first) = first else {
        return;
    };
    let waits_for = match limit.blocking {
        Some((ref name, Some(clock))) => format!("{name}, which last reported {clock} ns"),
        Some((ref name, None)) => format!("{name}, which has not reported yet"),
        None => "no upstream".to_owned(),
    };
    log::warn!(target: "hypha", "hypha: cycle '{}' has run no step for {:?}: its deadline {first} ns waits for {waits_for}", cycle.name(), hypha_runtime::upstream_hold::STALL_NOTICE);
}

/// Report the time base up to `counted`, the newest deadline the timer has counted, held
/// or run.
fn report_counted(cycle: &Cycle, counted: Option<i64>, period_nanos: i64) {
    let Some(last) = counted else {
        return;
    };
    let period = u64::try_from(period_nanos).unwrap_or(0);
    crate::cycle::report_time_base(cycle, last, TIME_BASE_BOUND_PERIODS.saturating_mul(period));
}

/// The deferred deadlines followed by the fresh ones.
fn join_windows(
    deferred: Option<Window>,
    fresh: Option<Window>,
    period_nanos: i64,
) -> Result<Option<Window>, Error> {
    let (Some(deferred), Some(fresh)) = (deferred, fresh) else {
        return Ok(deferred.or(fresh));
    };
    let contiguous = nth_deadline(deferred.first_nanos, period_nanos, deferred.periods)
        == Some(fresh.first_nanos);
    if !contiguous {
        return Err(Error::InvalidState);
    }
    let periods = deferred.periods.checked_add(fresh.periods).ok_or(Error::InvalidState)?;
    Ok(Some(Window { first_nanos: deferred.first_nanos, periods }))
}
