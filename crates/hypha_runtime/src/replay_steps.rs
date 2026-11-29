//! The steps of a replay window: the deadlines one admitted window runs.

use crate::upstream_hold::{HoldError, Window, nth_deadline};

/// One step of an admitted window: the deadline it runs at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    /// The deadline of the step, in nanoseconds.
    pub deadline: i64,
}

/// The steps of an admitted window, in order. See [`window_steps`].
#[derive(Debug, Clone)]
pub struct Steps {
    first_nanos: i64,
    period_nanos: i64,
    /// The index of the next deadline to step.
    next: u64,
    /// One past the index of the last deadline to step.
    end: u64,
}

/// The steps that an admitted window runs: one step at each of its deadlines. Each item
/// fails when its deadline is not representable.
#[must_use]
pub fn window_steps(window: Window, period_nanos: i64) -> Steps {
    Steps { first_nanos: window.first_nanos, period_nanos, next: 0, end: window.periods }
}

impl Iterator for Steps {
    type Item = Result<Step, HoldError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.next >= self.end {
            return None;
        }
        let index = self.next;
        self.next = self.next.saturating_add(1);
        let deadline = nth_deadline(self.first_nanos, self.period_nanos, index);
        Some(deadline.map(|deadline| Step { deadline }).ok_or(HoldError::Overflow))
    }
}

/// The flow control of a cycle's outputs between nodes.
///
/// A cycle sends on each output at most what the smallest subscriber queue of that output
/// holds. It then runs no step until the other nodes on `/clock_progress` have answered a
/// `/clock` sample sent after its last send: a node drains its inputs before it answers,
/// so the queues are empty again. Without it a cycle runs every deadline of a chunk in one
/// turn and overflows the queue of the node that reads it.
#[derive(Debug, Default)]
pub struct OutputCredit {
    /// The samples sent on each output and not answered yet.
    unanswered: Vec<u64>,
    /// The most samples one step has sent on each output.
    largest: Vec<u64>,
    /// The host time of the newest unanswered send, zero for none.
    last_sent_nanos: u64,
}

impl OutputCredit {
    /// Record the samples one step sent on each output, at host time `now_nanos`.
    pub fn record(&mut self, sent: &[u64], now_nanos: u64) {
        if self.unanswered.len() < sent.len() {
            self.unanswered.resize(sent.len(), 0);
            self.largest.resize(sent.len(), 0);
        }
        let slots = self.unanswered.iter_mut().zip(self.largest.iter_mut());
        for ((unanswered, largest), &count) in slots.zip(sent) {
            *unanswered = unanswered.saturating_add(count);
            *largest = (*largest).max(count);
        }
        if sent.iter().any(|&count| count > 0) {
            self.last_sent_nanos = now_nanos.max(1);
        }
    }

    /// The host time of the newest send that is not answered yet, if any.
    #[must_use]
    pub fn last_sent_nanos(&self) -> Option<u64> {
        (self.last_sent_nanos != 0).then_some(self.last_sent_nanos)
    }

    /// The other nodes answered a `/clock` sample sent after the newest send.
    pub fn answered(&mut self) {
        self.unanswered.iter_mut().for_each(|count| *count = 0);
        self.last_sent_nanos = 0;
    }

    /// The steps the cycle may run now. `capacity` is the smallest subscriber queue of each
    /// output, `None` for an output nobody reads. An output with nothing unanswered always
    /// allows one step, also when that step sends more than the queue holds.
    #[must_use]
    pub fn steps_left(&self, capacity: &[Option<usize>]) -> u64 {
        let outputs = capacity.iter().enumerate().filter_map(|(output, queue)| {
            let queue = u64::try_from((*queue)?).unwrap_or(u64::MAX).max(1);
            let unanswered = self.unanswered.get(output).copied().unwrap_or(0);
            let per_step = self.largest.get(output).copied().unwrap_or(0).max(1);
            let room = queue.saturating_sub(unanswered).checked_div(per_step).unwrap_or(0);
            Some(if unanswered == 0 { room.max(1) } else { room })
        });
        outputs.min().unwrap_or(u64::MAX)
    }
}

#[cfg(test)]
#[expect(clippy::expect_used, reason = "a failing test stops with its message")]
mod tests {
    use super::*;

    const PERIOD: i64 = 10;

    fn window(first_nanos: i64, periods: u64) -> Window {
        Window { first_nanos, periods }
    }

    #[test]
    fn a_cycle_sends_one_queue_per_output_and_then_waits_for_the_answers() {
        let mut credit = OutputCredit::default();
        let queues = [Some(8), None];
        assert_eq!(credit.steps_left(&queues), 8, "nothing sent yet");
        assert_eq!(credit.steps_left(&[None, None]), u64::MAX, "nobody reads the outputs");
        for step in 0..8 {
            assert!(credit.steps_left(&queues) > 0, "step {step} may run");
            credit.record(&[1, 3], 100 + step);
        }
        assert_eq!(credit.steps_left(&queues), 0, "the queue of the first output is full");
        assert_eq!(credit.last_sent_nanos(), Some(107));
        credit.answered();
        assert_eq!(credit.last_sent_nanos(), None);
        assert_eq!(credit.steps_left(&queues), 8, "the queues are empty again");
    }

    #[test]
    fn a_step_that_sends_several_samples_leaves_room_for_all_of_them() {
        let mut credit = OutputCredit::default();
        credit.record(&[3], 1);
        assert_eq!(credit.steps_left(&[Some(8)]), 1, "3 sent, 3 more fit, 3 after that do not");
        credit.record(&[3], 2);
        assert_eq!(credit.steps_left(&[Some(8)]), 0);
        credit.answered();
        assert_eq!(credit.steps_left(&[Some(2)]), 1, "one step runs even past a small queue");
        credit.record(&[0], 3);
        assert_eq!(credit.last_sent_nanos(), None, "a step that sent nothing waits for no answer");
    }

    #[test]
    fn a_window_steps_at_each_of_its_deadlines() {
        let steps: Vec<Step> =
            window_steps(window(100, 3), PERIOD).map(|step| step.expect("representable")).collect();
        assert_eq!(steps, [Step { deadline: 100 }, Step { deadline: 110 }, Step { deadline: 120 }]);
        assert_eq!(window_steps(window(100, 0), PERIOD).count(), 0);
    }

    #[test]
    fn a_jump_of_many_periods_steps_at_each_of_the_periods_it_covers() {
        let steps: Vec<Step> =
            window_steps(window(100, 4), PERIOD).map(|step| step.expect("representable")).collect();
        assert_eq!(
            steps,
            [
                Step { deadline: 100 },
                Step { deadline: 110 },
                Step { deadline: 120 },
                Step { deadline: 130 },
            ]
        );
    }

    #[test]
    fn a_step_past_the_representable_clock_fails_the_window() {
        let mut steps = window_steps(window(i64::MAX - 5, 2), PERIOD);
        assert_eq!(steps.next(), Some(Ok(Step { deadline: i64::MAX - 5 })));
        assert_eq!(steps.next(), Some(Err(HoldError::Overflow)));
        assert_eq!(steps.next(), None);
    }
}
