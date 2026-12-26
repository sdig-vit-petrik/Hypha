//! Each deadline a dispatcher names is offered to the native wait before the wait ends.
//!
//! The run loop waits `time_until(deadline, now)` nanoseconds (`turn_state.rs`), and
//! `hypha_sys::bell` hands that to `FUTEX_WAIT` unrounded (its unit test). This file checks the
//! step between them: every turn asks the dispatcher for its deadline again, so one that a
//! periodic call moved after a wait is the limit of the next wait. No assertion reads a clock.
#![cfg(test)]
#![expect(clippy::arithmetic_side_effects, reason = "Time and Duration operators saturate")]

mod support;
use support::{Dispatcher, drive};

use core::time::Duration;

use hypha_core::port::dispatch::AttachmentId;
use hypha_shm::Transport;
use hypha_shm::waitset::{EventOutcome, Progression, Trigger};
use hypha_testkit::unique_name;
use hypha_time::{Time, steady_now};

/// Each deadline lies this far after the wake that set it: a whole millisecond and a fraction.
const OFFSET: hypha_time::Duration = hypha_time::Duration::from_nanos(1_300_000);

/// A deadline no run reaches: the dispatcher holds one until a periodic call moves it.
const FAR: hypha_time::Duration = hypha_time::Duration::from_nanos(10_000_000_000);

/// Records each deadline offered to the wait and each one that fired. The next deadline lies
/// `OFFSET` after the wake, or, with a `mover`, `FAR` ahead until the next call of that periodic
/// registration moves it to `OFFSET` after the call.
struct DeadlineDispatcher {
    deadline: Time,
    mover: Option<AttachmentId>,
    wakes: usize,
    offered: Vec<Time>,
    fired: Vec<Time>,
}

impl DeadlineDispatcher {
    fn new(wakes: usize, mover: Option<AttachmentId>) -> Self {
        let deadline = steady_now() + if mover.is_some() { FAR } else { OFFSET };
        Self { deadline, mover, wakes, offered: Vec::new(), fired: Vec::new() }
    }

    /// Run until `wakes` deadlines fired, then check each was offered to a wait first.
    fn run(wakes: usize, has_mover: bool) {
        let transport = Transport::with_name(&unique_name("timed_wake")).expect("transport");
        let mut waitset = transport.waitset(&unique_name("timed_wake_ctl")).expect("waitset");
        waitset.attach(Vec::new(), Trigger::Timed).expect("attach the timer");
        // Each tick ends a wait armed for a deadline far ahead and moves the deadline to
        // 1.3 ms after it: the next wait must be armed for the new one.
        let period = Trigger::Periodic(Duration::from_millis(30));
        let mover = has_mover.then(|| waitset.attach(Vec::new(), period).expect("attach"));
        let mut dispatcher = Self::new(wakes, mover);
        let _report = drive(&waitset, Some(Duration::from_secs(10)), &mut dispatcher);

        assert_eq!(dispatcher.fired.len(), wakes, "the run ended before its last deadline");
        for deadline in &dispatcher.fired {
            assert!(
                dispatcher.offered.contains(deadline),
                "a deadline fired that no wait was armed for"
            );
        }
    }
}

impl Dispatcher for DeadlineDispatcher {
    fn on_event(&mut self, attachment: AttachmentId) -> EventOutcome {
        if self.mover == Some(attachment) {
            self.deadline = steady_now() + OFFSET;
        }
        EventOutcome::Drained
    }

    fn on_timers(&mut self) -> Progression {
        let now = steady_now();
        if now < self.deadline {
            return Progression::Continue;
        }
        self.fired.push(self.deadline);
        self.deadline = now + if self.mover.is_some() { FAR } else { OFFSET };
        if self.fired.len() >= self.wakes { Progression::Stop } else { Progression::Continue }
    }

    fn next_deadline(&mut self, _now: Time) -> Option<Time> {
        self.offered.push(self.deadline);
        Some(self.deadline)
    }
}

#[test]
fn a_timed_deadline_is_offered_to_the_wait_that_ends_at_it() {
    DeadlineDispatcher::run(50, false);
}

#[test]
fn a_deadline_moved_earlier_during_a_wait_is_offered_to_the_next_wait() {
    DeadlineDispatcher::run(20, true);
}
