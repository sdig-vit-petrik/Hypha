//! Each deadline a dispatcher names is offered to the native wait before the wait ends.
//!
//! The run loop waits `time_until(deadline, now)` nanoseconds (`turn_state.rs`), and
//! `hypha_sys::bell` hands that to `FUTEX_WAIT` unrounded (its unit test). This file checks the
//! step between them: every turn asks the dispatcher for its deadline again, so one that an
//! interval moved during a wait is the limit of the next wait. No assertion reads a clock.
#![cfg(target_os = "linux")]
#![expect(
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    reason = "a failed setup stops the test with its message; Time and Duration operators saturate"
)]

use core::time::Duration;

use hypha_core::port::dispatch::AttachmentId;
use hypha_shm::Transport;
use hypha_shm::waitset::{Dispatcher, EventOutcome, Progression, Trigger};
use hypha_testkit::unique_name;
use hypha_time::{Time, steady_now};

const BUDGET: u32 = 64;

/// Each deadline lies this far after the wake that set it: a whole millisecond and a fraction.
const OFFSET: hypha_time::Duration = hypha_time::Duration::from_nanos(1_300_000);

/// A deadline no run reaches: the dispatcher holds one until an interval moves it.
const FAR: hypha_time::Duration = hypha_time::Duration::from_nanos(10_000_000_000);

/// Records each deadline offered to the wait and each one that fired. The next deadline lies
/// `OFFSET` after the wake, or, with `moved_by_interval`, `FAR` ahead until the next interval
/// moves it to `OFFSET` after that interval's turn.
struct DeadlineDispatcher {
    deadline: Time,
    moved_by_interval: bool,
    wakes: usize,
    offered: Vec<Time>,
    fired: Vec<Time>,
}

impl DeadlineDispatcher {
    fn new(wakes: usize, moved_by_interval: bool) -> Self {
        let ahead = if moved_by_interval { FAR } else { OFFSET };
        Self {
            deadline: steady_now() + ahead,
            moved_by_interval,
            wakes,
            offered: Vec::new(),
            fired: Vec::new(),
        }
    }

    /// Run until `wakes` deadlines fired, then check each was offered to a wait first.
    fn run(wakes: usize, moved_by_interval: bool) {
        let transport = Transport::with_name(&unique_name("timed_wake")).expect("transport");
        let mut waitset = transport.waitset(&unique_name("timed_wake_ctl")).expect("waitset");
        waitset.attach(Vec::new(), Trigger::Timed).expect("attach the timer");
        if moved_by_interval {
            // Each tick ends a wait armed for a deadline far ahead and moves the deadline to
            // 1.3 ms after it: the next wait must be armed for the new one.
            waitset
                .attach(Vec::new(), Trigger::Periodic(Duration::from_millis(30)))
                .expect("attach the interval");
        }
        let mut dispatcher = Self::new(wakes, moved_by_interval);
        let _report = waitset.run_for(BUDGET, Duration::from_secs(10), &mut dispatcher);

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
    fn on_event(&mut self, _attachment: AttachmentId) -> EventOutcome {
        EventOutcome::Drained
    }

    fn on_interval(&mut self, _attachment: AttachmentId, _missed: u64) -> Progression {
        self.deadline = steady_now() + OFFSET;
        Progression::Continue
    }

    fn on_timers(&mut self) -> Progression {
        let now = steady_now();
        if now < self.deadline {
            return Progression::Continue;
        }
        self.fired.push(self.deadline);
        self.deadline = now + if self.moved_by_interval { FAR } else { OFFSET };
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
