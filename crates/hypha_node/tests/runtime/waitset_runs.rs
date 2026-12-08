//! A `WaitSet` run with timers and subscriptions: how it ends and why, when a timer fires
//! and what it missed, what wakes it, the age of a delivery, and a failure the run
//! survives. The schedules are tested in `hypha_core` (`timer`) and `hypha_cycle`
//! (`timer_schedule`), the answer rules in `hypha_node`'s `waitset/dispatch/answer_tests.rs`.
//! The slow-callback counts need a callback that takes host time: they stay in
//! `hypha_ffi/tests/slow_callback_budget.rs`.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use hypha_node::HyphaStatus;
use hypha_node::safe::{self, CallbackAction, Error, HyphaWaitSet, HyphaWaitSetRunReport};

use crate::common::step::{Log, attach_subscription, attach_timer, push};
use crate::common::{Bus, HANG_LIMIT, MS, log, run, send, set_clock};

/// Run `set` until a callback stops it; only a hang reaches the limit.
fn until_stopped(set: &HyphaWaitSet) -> HyphaWaitSetRunReport {
    safe::waitset_run(set, Some(HANG_LIMIT)).expect("a run")
}

/// A callback that counts its calls in `calls` and answers `answer`.
fn counting(
    calls: &Arc<AtomicU64>,
    answer: CallbackAction,
) -> impl FnMut(u64) -> CallbackAction + Send + 'static {
    let calls = Arc::clone(calls);
    move |_| {
        calls.fetch_add(1, Ordering::SeqCst);
        answer
    }
}

#[test]
fn a_run_ends_at_its_deadline_or_when_a_callback_stops_it() {
    let bus = Bus::new("run_reason");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    assert_eq!(run(set, 30 * MS).reason, safe::HYPHA_RUN_REASON_DEADLINE);
    let calls = Arc::new(AtomicU64::new(0));
    attach_timer(set, 10 * MS, counting(&calls, CallbackAction::Stop));
    let report = until_stopped(set);
    assert_eq!(report.reason, safe::HYPHA_RUN_REASON_STOPPED);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn a_stop_requested_by_a_callback_that_overruns_the_limit_is_not_lost() {
    let bus = Bus::new("run_reason_overrun");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let shared = Arc::clone(&set.shared);
    let ran = Arc::new(AtomicU64::new(0));
    let kept = Arc::clone(&ran);
    attach_timer(set, MS / 2, move |_| {
        // Busy past the 1 ms limit of the run, then ask for the stop.
        let began = std::time::Instant::now();
        while began.elapsed() < Duration::from_millis(3) {
            std::hint::spin_loop();
        }
        shared.request_stop().expect("a stop request");
        kept.fetch_add(1, Ordering::SeqCst);
        CallbackAction::Continue
    });
    // A loaded host can end a 1 ms run before the timer is first due; the next one is tried.
    let stopped = hypha_testkit::wait_until(HANG_LIMIT, || {
        let reason = run(set, MS).reason;
        if ran.load(Ordering::SeqCst) == 0 {
            assert_eq!(reason, safe::HYPHA_RUN_REASON_DEADLINE);
            return false;
        }
        assert_eq!(reason, safe::HYPHA_RUN_REASON_STOPPED, "the stop request was lost");
        true
    });
    assert!(stopped, "the timer never ran");
}

#[test]
fn a_timer_follows_a_forward_jump_on_the_next_turn_and_a_rewind_ends_the_run() {
    const START: i64 = 1_000_000_000_000;
    let bus = Bus::simulated("timer_rewind", START);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let calls = Arc::new(AtomicU64::new(0));
    let timer = attach_timer(set, 100 * MS, counting(&calls, CallbackAction::Continue));
    set_clock(START + 350_000_000);
    assert_eq!(calls.load(Ordering::SeqCst), 0, "a clock change fires nothing by itself");
    assert_eq!(run(set, 0).status, 0);
    assert_eq!(calls.swap(0, Ordering::SeqCst), 1, "the timer follows a forward jump");
    set_clock(5_000_000_000);
    let report = run(set, 150 * MS);
    assert_eq!(report.status, HyphaStatus::ClockRewound as i32, "nothing rewinds in place");
    assert_eq!(report.attachment, timer, "the timer that saw it is named");
    assert_eq!(calls.load(Ordering::SeqCst), 0, "the rewind fires nothing");
}

#[test]
fn a_timer_reports_missed_as_a_per_call_delta() {
    const START: i64 = 1_000_000_000;
    let bus = Bus::simulated("missed_delta", START);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let missed: Log<u64> = Log::default();
    let kept = Arc::clone(&missed);
    attach_timer(set, 10 * MS, move |periods| {
        push(&kept, periods);
        CallbackAction::Continue
    });
    run(set, MS);
    for offset_ms in [10, 20, 75, 80] {
        set_clock(START + offset_ms * 1_000_000);
        run(set, MS);
    }
    assert_eq!(log(&missed), [0, 0, 4, 0]);
}

#[test]
fn an_event_driven_subscription_wakes_its_run_for_its_data_alone() {
    let bus = Bus::new("prompt_event");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, publisher, subscriber) = bus.topic(8);
    let deliveries = Arc::new(AtomicU64::new(0));
    let counted = Arc::clone(&deliveries);
    attach_subscription(set, subscriber, move |_| {
        counted.fetch_add(1, Ordering::SeqCst);
        CallbackAction::Stop
    });
    let before = bus.sweeps();
    assert_eq!(run(set, 1_000 * MS).reason, safe::HYPHA_RUN_REASON_DEADLINE);
    let turns = bus.sweeps() - before;
    assert!(turns <= 3, "an idle notified subscription took {turns} turns in a run");
    assert_eq!(deliveries.load(Ordering::SeqCst), 0);
    // The sample goes out once the run waits; only its notification can end the run.
    let waiting = bus.sweeps();
    let report = std::thread::scope(|scope| {
        scope.spawn(|| {
            assert!(hypha_testkit::wait_until(HANG_LIMIT, || bus.sweeps() > waiting));
            send(&publisher, &[7]);
        });
        until_stopped(set)
    });
    assert_eq!(report.reason, safe::HYPHA_RUN_REASON_STOPPED);
    assert_eq!(deliveries.load(Ordering::SeqCst), 1);
}

#[test]
fn a_delivery_reports_the_age_of_its_frame() {
    let bus = Bus::new("delivery_age");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, publisher, subscriber) = bus.topic(8);
    let delivered: Log<(u64, u64)> = Log::default();
    let kept = Arc::clone(&delivered);
    attach_subscription(set, subscriber, move |delivery| {
        push(&kept, (delivery.transport_age_nanos, delivery.identity.transport_sent_nanos));
        CallbackAction::Stop
    });
    send(&publisher, &[1]);
    let steady = || u64::try_from(safe::clock_steady_now_nanos()).expect("monotonic time");
    let queued_until = steady();
    until_stopped(set);
    let now = steady();
    let (age, sent_at) = log(&delivered).first().copied().expect("one delivery");
    // The frame waited in the queue from its send at least until the run began.
    assert!(sent_at + age >= queued_until, "the age covers the time in the queue: {age} ns");
    assert!(sent_at + age <= now, "send time plus age is not later than the host clock");
}

/// Run a timer whose answers are `answers`, one a call, in `runs` runs of up to 500 ms; why
/// each run ended.
fn reasons_after(answers: Vec<CallbackAction>, runs: usize) -> Vec<u32> {
    let bus = Bus::new("health");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let mut answers = answers.into_iter();
    attach_timer(set, 5 * MS, move |_| answers.next().unwrap_or(CallbackAction::Stop));
    (0..runs).map(|_| run(set, 500 * MS).reason).collect()
}

#[test]
fn a_failure_the_run_survives_goes_on_and_a_failure_ends_each_run() {
    let failed = CallbackAction::ContinueAfter(Error::Panic);
    let reasons = reasons_after(vec![failed, CallbackAction::Continue], 1);
    assert_eq!(reasons, [safe::HYPHA_RUN_REASON_STOPPED], "a failure the run survives");
    let fail = CallbackAction::Fail(Error::Backend);
    let ended = safe::HYPHA_RUN_REASON_RUNTIME_FAILED;
    assert_eq!(reasons_after(vec![fail, fail], 2), [ended, ended], "a failure ends each run");
}

/// A run that waits with nothing due (one subscription, no timer, no deadline) has no limit
/// on its wait: only a ring ends it. Another thread's `node_shutdown` rings it.
#[test]
fn another_thread_shuts_the_node_down_under_an_idle_run() {
    let bus = Bus::new("idle_shutdown");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, _publisher, subscriber) = bus.topic(8);
    attach_subscription(set, subscriber, |_| CallbackAction::Continue);
    let waiting = bus.sweeps();
    let report = std::thread::scope(|scope| {
        scope.spawn(|| {
            assert!(hypha_testkit::wait_until(HANG_LIMIT, || bus.sweeps() > waiting));
            safe::node_shutdown(&bus.node);
        });
        safe::waitset_run(set, None).expect("a run")
    });
    assert_eq!(report.reason, safe::HYPHA_RUN_REASON_STOPPED);
}
