//! A `WaitSet` that waits with nothing due has no limit on its wait. A stop of the process,
//! which a signal handler records on any thread, ends it by a ring, not by a timeout.
//!
//! One test per file: the process stop is recorded for the life of the process.
#![cfg(target_os = "linux")]
#![expect(clippy::expect_used, reason = "a failed setup stops the test with its message")]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use hypha_core::port::dispatch::{AttachmentId, StopReason};
use hypha_shm::Transport;
use hypha_shm::waitset::{Dispatcher, EventOutcome, Progression, Trigger};
use hypha_testkit::unique_name;

/// Counts its turns and stops once the process has been asked to stop, as a node does.
struct StopsWithTheProcess {
    turns: Arc<AtomicU64>,
}

impl Dispatcher for StopsWithTheProcess {
    fn on_event(&mut self, _attachment: AttachmentId) -> EventOutcome {
        EventOutcome::Drained
    }

    fn on_interval(&mut self, _attachment: AttachmentId, _missed: u64) -> Progression {
        Progression::Continue
    }

    fn on_tick(&mut self) -> Progression {
        self.turns.fetch_add(1, Ordering::SeqCst);
        if hypha_sys::signal::stop_requested() { Progression::Stop } else { Progression::Continue }
    }
}

#[test]
fn a_process_stop_from_another_thread_ends_a_wait_that_has_no_limit() {
    let transport = Transport::with_name(&unique_name("process_stop")).expect("transport");
    let mut waitset = transport.waitset(&unique_name("process_stop_ctl")).expect("waitset");
    // A registration is ready at the run's start, so the first turn runs before any wait; the
    // timed trigger has no period and no deadline, so the wait after it has no limit.
    waitset.attach(Vec::new(), Trigger::Timed).expect("attach");
    let turns = Arc::new(AtomicU64::new(0));
    let mut dispatcher = StopsWithTheProcess { turns: Arc::clone(&turns) };

    let runner = std::thread::spawn(move || waitset.run(8, &mut dispatcher));
    // The first turn ran, so the run goes on to its wait; a stop that comes first is as good.
    while turns.load(Ordering::SeqCst) == 0 {
        std::thread::yield_now();
    }
    assert!(!hypha_sys::signal::request_stop(), "the first stop of this process");

    let report = runner.join().expect("the run thread");
    assert_eq!(report.reason, StopReason::Requested);
    assert!(turns.load(Ordering::SeqCst) >= 1);
}
