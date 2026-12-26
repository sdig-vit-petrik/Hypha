//! A cycle that drives `/clock` for a simulator: it publishes the start value with no
//! step; once the participants settled the current value, it announces the earliest event
//! any of them knows of before its next step, or steps at the next value and only then
//! publishes `/clock` for it. It settles a value in rounds, as `hypha play` does.

use std::time::Duration;

use crate::rules::clock_barrier::{
    Activity, CLOCK_DEFINITION, DriverAction, DriverOptions, DriverSchedule, clock_payload,
    clock_send_time,
};
use hypha_core::message::DecodeOwned as _;
use hypha_msgs::hypha_msgs::ReplayProgress;

use hypha_cycle::timer_schedule::Wake;
use hypha_node::cycle::{Cycle, DriverSetup};
use hypha_node::node::HyphaNode;
use hypha_node::status::Error;
use hypha_node::timeline::{
    ClockTurn, CycleClock, FrameworkInput, FrameworkOutput, FrameworkTopic, HostClock, Progression,
    Received, StepRequest, StepRunner, topic_has_live_publisher,
};
use hypha_node::waitset::HyphaWaitSet;

/// How often the driver looks at its timeouts and its pace. An acknowledgement wakes it at
/// once ([`CycleClock::wake_input`]), so in the lockstep no step waits for this interval.
pub(crate) const ACK_POLL_INTERVAL: Duration = Duration::from_millis(1);

/// The identity of the `/clock` frames the driver sends.
const CLOCK: FrameworkTopic<'static> = FrameworkTopic {
    topic: "/clock",
    data_type: "rosgraph_msgs/Clock",
    md5: hypha_node::clock::CLOCK_MD5,
};

/// The clock of one driver cycle. Dropping it turns simulated time off.
pub(crate) struct DriverClock {
    schedule: DriverSchedule,
    lockstep: bool,
    clock: FrameworkOutput,
    progress: FrameworkInput,
    /// The value `/clock` takes once the step the turn asked for has run.
    announce: Option<i64>,
    /// The turn's step has run: the turn ends.
    stepped: bool,
}

impl Drop for DriverClock {
    fn drop(&mut self) {
        hypha_node::clock::clock_disable_sim_time();
    }
}

impl DriverClock {
    /// Enable simulated time at the driver's start value, and open its `/clock` output and
    /// `/clock_progress` input. On failure simulated time is off again; the caller
    /// attaches the clock with a wake of [`ACK_POLL_INTERVAL`].
    ///
    /// # Errors
    /// `InvalidArgument` for an invalid setting, `InvalidState` when another process
    /// publishes `/clock`, and the status of an endpoint that does not open.
    pub(crate) fn open(
        set: &HyphaWaitSet,
        cycle: &Cycle,
        setup: &DriverSetup,
    ) -> Result<Self, Error> {
        let registration = cycle;
        let factor = setup.options.real_time_factor;
        let lockstep = crate::rules::clock_barrier::lockstep_from_env().map_err(|reason| {
        log::error!(target: "hypha", "hypha: clock driver '{}' is refused: {reason}", registration.name());
        Error::InvalidArgument
    })?;
        if !lockstep && !setup.expected.is_empty() {
            log::debug!(target: "hypha", "hypha: clock driver '{}' runs open loop and does not wait for '{}'", registration.name(), setup.expected.join("', '"));
        }
        let options = DriverOptions {
            start_nanos: setup.options.start_nanos,
            period_nanos: registration.period_nanos(),
            timeout: Duration::from_nanos(setup.options.timeout_nanos),
            real_time_factor: (factor > 0.0).then_some(factor),
            expected: setup.expected.clone(),
            lockstep,
        };
        let schedule = match DriverSchedule::new(options, set.node().host_clock().instant()) {
            Ok(schedule) => schedule,
            Err(reason) => {
                log::error!(target: "hypha", "hypha: clock driver '{}' is refused: {reason}", registration.name());
                return Err(Error::InvalidArgument);
            }
        };
        let node = set.node();
        // One clock per bus: another process that publishes `/clock` would fight this one,
        // whatever schema it sends it with, as `hypha play` judges it; a dead node's port is
        // no publisher.
        if topic_has_live_publisher(node, CLOCK.topic)? {
            log::error!(target: "hypha", "hypha: clock driver '{}' is refused: another process already publishes /clock in this domain", registration.name());
            return Err(Error::InvalidState);
        }
        let capacity = hypha_core::port::PayloadCapacity::Growable;
        let clock = FrameworkOutput::open(node, CLOCK, CLOCK_DEFINITION, capacity)?;
        // Each publisher has its own queue, so one node's reports never evict another's.
        let depth = crate::rules::clock_barrier::PROGRESS_DEPTH;
        let progress = FrameworkInput::open(node, crate::progress::PROGRESS, depth)?;
        hypha_node::clock::clock_enable_sim_time(setup.options.start_nanos)?;
        // From here a failure drops the driver, which turns simulated time off again.
        Ok(Self { schedule, lockstep, clock, progress, announce: None, stepped: false })
    }
}

/// A driver is woken by the `/clock` listener, not by a deadline of its own.
impl Wake for DriverClock {
    fn next_wake(&self) -> Option<i64> {
        None
    }
}

impl CycleClock for DriverClock {
    /// The acknowledgements of the participants; an open-loop driver reads none.
    fn wake_input(&self) -> Option<&FrameworkInput> {
        self.lockstep.then_some(&self.progress)
    }

    /// A driver decides its own steps: it is due on every turn.
    fn observe(
        &mut self,
        _now: hypha_time::Time,
        _node: &HyphaNode,
        _cycle: &Cycle,
    ) -> Result<bool, Error> {
        Ok(true)
    }

    /// One turn of the driver: read the reports, then step, announce, wait or fail as its
    /// schedule says. A step is the whole turn; `/clock` is published after it.
    fn next_step(&mut self, steps: &mut StepRunner<'_, '_>) -> ClockTurn {
        if std::mem::take(&mut self.stepped) {
            return ClockTurn::End(Progression::Continue);
        }
        self.turn(steps).unwrap_or_else(|status| ClockTurn::End(steps.fail(status)))
    }

    /// Publish `/clock` for the step that ran, unless its answer ends the run.
    fn after_step(&mut self, steps: &mut StepRunner<'_, '_>, decision: Progression) -> Progression {
        let Some(deadline) = self.announce.take() else {
            return decision;
        };
        if decision != Progression::Continue {
            return decision;
        }
        self.stepped = true;
        match publish_clock(steps.node().host_clock(), self, deadline, None) {
            Ok(()) => Progression::Continue,
            Err(status) => steps.fail(status),
        }
    }
}

impl DriverClock {
    fn turn(&mut self, steps: &mut StepRunner<'_, '_>) -> Result<ClockTurn, Error> {
        let cycle = steps.cycle();
        let clock = steps.node().host_clock();
        let own = hypha_node::node::node_name(steps.node());
        let state = self;
        let limit = state.progress.depth().saturating_add(1);
        // Open loop: no report is read.
        let limit = if state.lockstep { limit } else { 0 };
        for _ in 0..limit {
            let received = state.progress.receive(|sample| {
                ReplayProgress::decode_from(sample.payload()).map_err(|_| Error::CorruptPayload)
            });
            let report = match received {
                Received::Sample(report) => report?,
                Received::Refused => continue,
                Received::Empty => break,
            };
            if report.node != own {
                let activity = Activity { next_nanos: report.next_nanos, sent: report.sent };
                state.schedule.observe_activity(
                    &report.node,
                    report.clock_nanos,
                    report.clock_sent_nanos,
                    activity,
                    clock.instant(),
                );
            }
        }
        match state.schedule.next(clock.instant()) {
            DriverAction::Wait => Ok(ClockTurn::End(Progression::Continue)),
            DriverAction::Exhausted => {
                log::error!(target: "hypha", "hypha: clock driver '{}': the next clock value is not representable", cycle.name());
                Err(Error::InvalidState)
            }
            DriverAction::Announce { value, repeats } => {
                publish_clock(clock, state, value, repeats)?;
                Ok(ClockTurn::End(Progression::Continue))
            }
            DriverAction::Unsettled { busy } => {
                log::error!(target: "hypha", "hypha: clock driver '{}': a /clock value does not settle: '{}' still send or hold steps at it after {} rounds, and no clock rises: a loop with no delay, such as triggered cycles that trigger each other or a triggered cycle that triggers on its own output", cycle.name(), busy.join("', '"), crate::rules::clock_barrier::MAX_FRUITLESS_ROUNDS);
                Err(Error::Timeout)
            }
            DriverAction::Fail { silent, last_clock_nanos } => {
                let last = last_clock_nanos.map_or_else(
                    || "it never reported".to_owned(),
                    |nanos| format!("its last clock was {nanos} ns"),
                );
                log::error!(target: "hypha", "hypha: clock driver '{}': participant '{}' did not acknowledge: {last}", cycle.name(), silent.join("', '"));
                Err(Error::Timeout)
            }
            DriverAction::Step { deadline } => {
                hypha_node::clock::clock_set_sim_time(deadline)?;
                steps.drain_inputs()?;
                state.announce = Some(deadline);
                Ok(ClockTurn::Step(StepRequest::Replay { deadline_nanos: deadline }))
            }
        }
    }
}

/// Publish `/clock = nanos` and tell the schedule. The sample carries the send time
/// `repeats` of the sample it repeats, or [`clock_send_time`] now.
fn publish_clock(
    clock: &dyn HostClock,
    state: &mut DriverClock,
    nanos: i64,
    repeats: Option<u64>,
) -> Result<(), Error> {
    let payload = clock_payload(nanos).ok_or(Error::InvalidState)?;
    let sent = match repeats {
        Some(sent) => sent,
        None => clock_send_time(clock.steady().nanos()).ok_or(Error::InvalidState)?,
    };
    state.clock.send_with(payload.len(), Some(sent), |buffer| {
        buffer.copy_from_slice(&payload);
        Ok(())
    })?;
    state.schedule.sent(nanos, sent, clock.instant());
    Ok(())
}
