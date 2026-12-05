//! One `WaitSet` turn as a [`Timeline`](crate::timeline::Timeline) sees it: the bounded
//! drain of a framework input, and what the `WaitSet` holds for the replay progress.

use super::dispatch::{fail_with, is_detached_in};
use super::{BatchStep, BatchTurn, CallbackDispatcher, Progression, ReceiveFailure, Target};
use crate::cycle::DrainClock;
use crate::node::HyphaNode;
use crate::status::Error;
use crate::subscriber::{BackendSample, HyphaSubscriber};
use crate::timeline::{FrameworkInput, FrameworkSample};

/// The turn of one `WaitSet` run, lent to the node's timeline before and after its timers.
pub struct Turn<'t, 'a> {
    dispatcher: &'t mut CallbackDispatcher<'a>,
}

impl<'t, 'a> Turn<'t, 'a> {
    pub(super) const fn new(dispatcher: &'t mut CallbackDispatcher<'a>) -> Self {
        Self { dispatcher }
    }

    /// The node the `WaitSet` serves.
    #[must_use]
    pub const fn node(&self) -> &'a HyphaNode {
        self.dispatcher.node
    }

    /// The key of this `WaitSet` among the node's progress offers: its address.
    #[must_use]
    pub const fn waitset(&self) -> usize {
        self.dispatcher.waitset
    }

    /// Apply the samples queued on `input` in one bounded batch, each through `apply`. A
    /// batch that fills leaves a backlog, and the next turn starts at once.
    ///
    /// # Errors
    /// The decision that ends the run: `apply` refused a sample.
    pub fn drain(
        &mut self,
        input: &FrameworkInput,
        mut apply: impl FnMut(FrameworkSample<'_>) -> Result<(), Error>,
    ) -> Result<(), Progression> {
        self.dispatcher.framework_backlog = false;
        let apply = |sample: &BackendSample| apply(FrameworkSample::new(sample));
        self.dispatcher.drain_topic(input.subscriber(), apply).map(drop)
    }

    /// True when this `WaitSet` has steps the progress reports: a replay cycle or a
    /// triggered cycle. Plain callbacks take no part in the replay.
    #[must_use]
    pub fn reports_progress(&self) -> bool {
        self.dispatcher.reports_progress()
    }

    /// The earliest event this `WaitSet` knows of and has not run; see
    /// [`CallbackDispatcher::next_event`].
    #[must_use]
    pub fn next_event(&self) -> Option<i64> {
        self.dispatcher.next_event()
    }
}

impl CallbackDispatcher<'_> {
    /// Apply the samples queued on one framework input, in one bounded batch. A batch that
    /// fills leaves a backlog for the next turn. A sample that cannot be applied fails the run.
    pub(super) fn drain_topic<T>(
        &mut self,
        subscriber_mutex: &std::sync::Mutex<Box<HyphaSubscriber>>,
        mut apply: impl FnMut(&BackendSample) -> Result<T, Error>,
    ) -> Result<Option<T>, Progression> {
        let Ok(subscriber) = subscriber_mutex.try_lock() else {
            // COVERAGE: the dispatcher is the only locker of a framework input's subscriber
            // while it drains; a held lock would drain nothing this turn.
            return Ok(None);
        };
        let mut turn = BatchTurn::new(self.batch_size);
        let mut last = None;
        loop {
            let step = match subscriber.receive_validated() {
                Ok(Some(sample)) => match apply(&sample) {
                    Ok(value) => {
                        last = Some(value);
                        BatchStep::Accepted
                    }
                    Err(status) => return Err(fail_with(&mut self.failure, 0, status)),
                },
                Ok(None) | Err(ReceiveFailure::Transport(_)) => BatchStep::Exhausted,
                // COVERAGE: a framework input carries frames of the node's own peers, which
                // pass validation; a corrupt frame is skipped and counted.
                Err(ReceiveFailure::Refused(_)) => BatchStep::Refused,
            };
            if !turn.record(step) {
                break;
            }
        }
        if turn.is_full() {
            self.framework_backlog = true;
        }
        Ok(last)
    }

    /// Drain the inputs of every replay cycle of this `WaitSet`, after the turn's steps and
    /// other callbacks, which may have published into them; a triggered cycle drains on
    /// each of its turns. The progress offered next then answers no sample whose data still
    /// waits in a transport queue: each queue holds only what was sent since, and a loss
    /// shows as a history eviction, which the capture judges (replay-flow-control.md §4.2).
    pub(super) fn drain_replay_inputs(&mut self) -> Progression {
        let detached = self.detached;
        let replay =
            self.registrations.iter().filter_map(|registration| match registration.target {
                Target::Cycle { cycle, ref clock }
                    if clock.replays() && !is_detached_in(detached, registration.id) =>
                {
                    Some((registration.id, cycle))
                }
                _ => None,
            });
        for (attachment, id) in replay {
            let drained = self
                .cycle(id)
                .and_then(|cycle| crate::cycle::drain_inputs(cycle, DrainClock::Simulated));
            if let Err(status) = drained {
                // COVERAGE: the drain fails only when a source's receive fails on a corrupt
                // segment, or inside a step; the run then fails with that status.
                return fail_with(&mut self.failure, attachment, status);
            }
        }
        Progression::Continue
    }

    /// True when this `WaitSet` has steps the progress reports: a replay cycle or a
    /// triggered cycle. Plain callbacks take no part in the replay.
    pub(super) fn reports_progress(&self) -> bool {
        self.registrations.iter().any(|registration| match registration.target {
            Target::Cycle { ref clock, .. } => clock.replays(),
            Target::Triggered(_) => true,
            _ => false,
        })
    }

    /// The earliest event this `WaitSet` knows of and has not run: the next deadline of a
    /// replay cycle (the first one a sliced turn did not reach), the oldest pending trigger
    /// or the next fallback of a triggered cycle. `None` when it knows of none; a cycle
    /// that has not seen the clock yet knows of none. A node reports its clock up to it,
    /// exclusive, and reports it as its next event.
    pub(super) fn next_event(&self) -> Option<i64> {
        self.registrations
            .iter()
            .filter_map(|registration| match registration.target {
                Target::Cycle { ref clock, .. } => clock.next_event(),
                Target::Triggered(ref state) => state.schedule.frontier(&state.pending),
                _ => None,
            })
            .min()
    }
}
