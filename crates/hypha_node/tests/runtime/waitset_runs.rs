//! A `WaitSet` run with timers and subscriptions: how it ends and why, when a timer fires
//! and what it missed, what wakes it, the age of a delivery, and a failure the run
//! survives. The schedules are tested in `hypha_core` (`timer`) and `hypha_cycle`
//! (`timer_schedule`), the answer rules in `hypha_node`'s `waitset/dispatch/answer_tests.rs`.
//! The slow-callback counts need a callback that takes host time: they stay in
//! `hypha_ffi/tests/slow_callback_budget.rs`.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use hypha_node::safe::{
    self, CallbackAction, Error, HyphaWaitSet, HyphaWaitSetRunReport, Next, WorkKind,
};

use crate::common::step::{Log, attach_subscription, attach_timer, push, recording};
use crate::common::{Bus, HANG_LIMIT, MS, log, run, run_pulled, send, set_clock};

/// Run `set` until a callback stops it; only a hang reaches the limit.
fn until_stopped(set: &HyphaWaitSet) -> HyphaWaitSetRunReport {
    run_pulled(set, Some(HANG_LIMIT))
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
    assert_eq!(report.status, Error::ClockRewound as i32, "nothing rewinds in place");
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
fn a_failure_ends_each_run() {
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
        run_pulled(set, None)
    });
    assert_eq!(report.reason, safe::HYPHA_RUN_REASON_STOPPED);
}

/// The sample payload of the next item of the run of `set`, and its registration.
fn next_sample(set: &HyphaWaitSet) -> (safe::Work, u8) {
    let Next::Work(work) = safe::waitset_next(set, Some(HANG_LIMIT)).expect("an item") else {
        panic!("a run that ends, where a sample is queued");
    };
    let WorkKind::Sample(delivery) = work.kind() else { panic!("an item that is no sample") };
    let value = delivery.payload.first().copied().expect("a one-byte payload");
    (work, value)
}

/// The report of the run of `set`, which a stop request ends.
fn stopped(set: &HyphaWaitSet) -> HyphaWaitSetRunReport {
    safe::waitset_request_stop(set).expect("a stop");
    match safe::waitset_next(set, Some(HANG_LIMIT)).expect("the end") {
        Next::End(report) => report,
        Next::Work(_) => panic!("an item, where the run ends"),
    }
}

#[test]
fn a_subscription_attached_between_two_items_delivers_in_the_same_run() {
    let bus = Bus::new("attach_between_items");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let ((_, first_out, first), (_, second_out, second)) = (bus.topic(4), bus.topic(4));
    safe::waitset_attach_subscription(set, first).expect("a subscription");
    send(&first_out, &[1]);
    let (item, value) = next_sample(set);
    assert_eq!(value, 1);
    safe::waitset_done(set, item, Ok(())).expect("done");
    // Between the two items of one run: the next `next` takes the new registration in.
    let attached = safe::waitset_attach_subscription(set, second).expect("a late subscription");
    send(&second_out, &[2]);
    let (item, value) = next_sample(set);
    assert_eq!((item.attachment(), value), (attached, 2));
    safe::waitset_done(set, item, Ok(())).expect("done");
    assert_eq!(stopped(set).reason, safe::HYPHA_RUN_REASON_STOPPED);
}

#[test]
fn a_timer_attached_between_two_items_fires_in_the_same_run() {
    let bus = Bus::new("attach_timer_between_items");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, out, subscriber) = bus.topic(4);
    safe::waitset_attach_subscription(set, subscriber).expect("a subscription");
    send(&out, &[1]);
    let (item, _) = next_sample(set);
    let timer = safe::waitset_attach_timer(set, Duration::from_millis(5)).expect("a timer");
    safe::waitset_done(set, item, Ok(())).expect("done");
    let Next::Work(item) = safe::waitset_next(set, Some(HANG_LIMIT)).expect("an item") else {
        panic!("a run that ends, where a timer is due");
    };
    assert_eq!(item.attachment(), timer);
    assert!(matches!(item.kind(), WorkKind::Timer { .. }));
    safe::waitset_done(set, item, Ok(())).expect("done");
    assert_eq!(stopped(set).reason, safe::HYPHA_RUN_REASON_STOPPED);
}

#[test]
fn a_subscription_detached_during_its_drain_hands_out_no_more_of_its_samples() {
    let bus = Bus::new("detach_in_drain");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, out, subscriber) = bus.topic(4);
    let id = safe::waitset_attach_subscription(set, subscriber).expect("a subscription");
    send(&out, &[1]);
    send(&out, &[2]);
    let (item, value) = next_sample(set);
    assert_eq!(value, 1);
    safe::waitset_detach(set, id).expect("detached");
    safe::waitset_done(set, item, Ok(())).expect("done");
    // The second sample is still queued, but its registration is gone: nothing is handed out.
    assert_eq!(stopped(set).reason, safe::HYPHA_RUN_REASON_STOPPED);
}

/// As above, with the item done before the detach: the drain finds its registration gone
/// when it looks for the next sample.
#[test]
fn a_subscription_detached_between_two_items_of_its_drain_hands_out_no_more() {
    let bus = Bus::new("detach_between_items");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, out, subscriber) = bus.topic(4);
    let id = safe::waitset_attach_subscription(set, subscriber).expect("a subscription");
    send(&out, &[1]);
    send(&out, &[2]);
    let (item, value) = next_sample(set);
    assert_eq!(value, 1);
    safe::waitset_done(set, item, Ok(())).expect("done");
    safe::waitset_detach(set, id).expect("detached");
    assert_eq!(stopped(set).reason, safe::HYPHA_RUN_REASON_STOPPED);
}

#[test]
fn a_registration_detached_while_an_item_is_out_is_handed_out_no_more_and_the_item_stays_valid() {
    let bus = Bus::new("detach_with_item");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let ((_, first_out, first), (_, second_out, second)) = (bus.topic(4), bus.topic(4));
    let ids = [first, second].map(|subscriber| {
        safe::waitset_attach_subscription(set, subscriber).expect("a subscription")
    });
    send(&first_out, &[1]);
    send(&second_out, &[2]);
    let (item, _) = next_sample(set);
    // Both registrations are detached while the item is out, its own one too.
    for id in ids {
        safe::waitset_detach(set, id).expect("detached");
    }
    assert!(matches!(item.kind(), WorkKind::Sample(_)), "the item is still a sample");
    safe::waitset_done(set, item, Ok(())).expect("done");
    // Nothing is attached, so nothing is handed out: the run waits for the stop.
    assert_eq!(stopped(set).reason, safe::HYPHA_RUN_REASON_STOPPED);
}

/// The host clocks of the system, which do not sleep: a source that supplies them runs its
/// nodes at the manual pace.
struct NoSleep;

impl hypha_node::timeline::HostClock for NoSleep {
    fn steady(&self) -> hypha_time::Time {
        hypha_time::steady_now()
    }

    fn try_wall(&self) -> Option<hypha_time::Time> {
        hypha_time::try_wall_now()
    }

    fn instant(&self) -> std::time::Instant {
        std::time::Instant::now()
    }

    fn sleeps(&self) -> bool {
        false
    }
}

/// The replay source with a host clock that does not sleep.
struct Manual;

impl hypha_node::timeline::TimelineSource for Manual {
    fn mode(&self) -> Result<hypha_node::timeline::TimeMode, Error> {
        hypha_replay::source().mode()
    }

    fn open(
        &self,
        mode: hypha_node::timeline::TimeMode,
        setup: &hypha_node::timeline::NodeSetup<'_>,
    ) -> Result<Box<dyn hypha_node::timeline::Timeline>, Error> {
        hypha_replay::source().open(mode, setup)
    }

    fn host_clock(&self) -> &dyn hypha_node::timeline::HostClock {
        &NoSleep
    }

    fn grid_clock(
        &self,
        cadence: hypha_time::Cadence,
    ) -> Result<Box<dyn hypha_node::timeline::CycleClock>, Error> {
        hypha_replay::source().grid_clock(cadence)
    }

    fn driver_clock(
        &self,
        set: &HyphaWaitSet,
        cycle: &hypha_node::cycle::Cycle,
        setup: &hypha_node::cycle::DriverSetup,
    ) -> Result<(Box<dyn hypha_node::timeline::CycleClock>, Duration), Error> {
        hypha_replay::source().driver_clock(set, cycle, setup)
    }
}

/// A node whose host clock does not sleep runs its `WaitSet` at the manual pace: its turns
/// spin on the host clock, and no native wait is ever entered.
#[test]
fn a_node_whose_clock_does_not_sleep_never_enters_the_native_wait() {
    let bus = Bus::on_source("manual_pace", &Manual);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let calls = Arc::new(AtomicU64::new(0));
    let seen = Arc::clone(&calls);
    attach_timer(set, MS, move |_| {
        let count = seen.fetch_add(1, Ordering::SeqCst) + 1;
        if count == 3 { CallbackAction::Stop } else { CallbackAction::Continue }
    });
    let report = run_pulled(set, None);
    assert_eq!(report.reason, safe::HYPHA_RUN_REASON_STOPPED);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert_eq!(safe::waitset_native_waits(&bus.node), 0);
}

/// The steady time of [`Stepped`], in nanoseconds: the test moves it.
static STEPPED_NANOS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// A host clock that reads [`STEPPED_NANOS`] and never sleeps.
struct SteppedClock;

impl hypha_node::timeline::HostClock for SteppedClock {
    fn steady(&self) -> hypha_time::Time {
        hypha_time::Time::from_nanos(STEPPED_NANOS.load(Ordering::Acquire))
    }

    fn try_wall(&self) -> Option<hypha_time::Time> {
        Some(self.steady())
    }

    fn instant(&self) -> std::time::Instant {
        std::time::Instant::now()
    }

    fn sleeps(&self) -> bool {
        false
    }
}

/// The replay source with the stepped host clock: its node's transport reads steady time
/// from [`STEPPED_NANOS`], and its `WaitSet` runs at the manual pace.
struct Stepped;

impl hypha_node::timeline::TimelineSource for Stepped {
    fn mode(&self) -> Result<hypha_node::timeline::TimeMode, Error> {
        Manual.mode()
    }

    fn open(
        &self,
        mode: hypha_node::timeline::TimeMode,
        setup: &hypha_node::timeline::NodeSetup<'_>,
    ) -> Result<Box<dyn hypha_node::timeline::Timeline>, Error> {
        Manual.open(mode, setup)
    }

    fn host_clock(&self) -> &dyn hypha_node::timeline::HostClock {
        &SteppedClock
    }

    fn grid_clock(
        &self,
        cadence: hypha_time::Cadence,
    ) -> Result<Box<dyn hypha_node::timeline::CycleClock>, Error> {
        Manual.grid_clock(cadence)
    }

    fn driver_clock(
        &self,
        set: &HyphaWaitSet,
        cycle: &hypha_node::cycle::Cycle,
        setup: &hypha_node::cycle::DriverSetup,
    ) -> Result<(Box<dyn hypha_node::timeline::CycleClock>, Duration), Error> {
        Manual.driver_clock(set, cycle, setup)
    }
}

/// The slot chunk files of every stream of the domain.
fn slot_chunk_files() -> usize {
    let streams = hypha_shm::domain::directory().expect("the domain").join("streams");
    std::fs::read_dir(streams)
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|stream| std::fs::read_dir(stream.path()).into_iter().flatten().flatten())
        .filter(|file| file.file_name().to_string_lossy().contains(".s"))
        .count()
}

/// shm-transport §6.5 When each runs: a publisher that sends nothing, in a node whose
/// `WaitSet` runs, admits a subscriber that joins and, once it left, releases its unit at the
/// next housekeeping of the run. Each turn moves the node's steady clock one second; nothing
/// is sent and nothing times.
#[test]
fn an_idle_publisher_admits_a_join_and_releases_its_unit_with_its_waitset_running() {
    STEPPED_NANOS.store(1_000_000_000, Ordering::Release);
    let bus = Bus::on_source("idle_housekeeping", &Stepped);
    let peer = Bus::peer("idle_reader");
    let topic = format!("/{}", hypha_testkit::unique_name("idle"));
    let _publisher = bus.publisher(&topic, 8, 0);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let base = slot_chunk_files();
    let mut reader = Some(peer.subscriber(&topic, 4));
    let turns = Arc::new(std::sync::Mutex::new(Vec::new()));
    let record = Arc::clone(&turns);
    let mut left = None;
    let mut turn = 0_u64;
    attach_timer(set, MS, move |_| {
        turn += 1;
        let waiting =
            reader.as_ref().map(|reader| safe::subscriber_counters(reader).waiting_publishers);
        let files = slot_chunk_files();
        let now = u64::try_from(STEPPED_NANOS.load(Ordering::Acquire)).expect("a time");
        hypha_core::locked(&record).push((turn, files, now, waiting));
        if waiting == Some(0) && left.is_none() {
            reader = None;
            left = Some(now);
        }
        STEPPED_NANOS.fetch_add(1_000_000_000, Ordering::AcqRel);
        if files == base && left.is_some() || turn > 60 {
            CallbackAction::Stop
        } else {
            CallbackAction::Continue
        }
    });
    // The manual pace has no deadline: a turn count stops a run that never releases.
    let report = run_pulled(set, None);
    assert_eq!(report.reason, safe::HYPHA_RUN_REASON_STOPPED);
    let turns = hypha_core::locked(&turns).clone();
    // A row: the turn, the slot chunk files, the steady time, the reader's waiting publishers.
    let admitted = turns.iter().position(|row| row.3 == Some(0)).expect("admitted in the run");
    let gone = turns.iter().position(|row| row.1 == base && row.3.is_none()).expect("released");
    assert!(turns[admitted].1 > base, "its unit chunk existed: {turns:?}");
    // The tick of the next turn sees the leave and releases the unit.
    let kept = turns[gone].2 - turns[admitted].2;
    assert_eq!(kept, 1_000_000_000, "released at the next tick: {turns:?}");
}

/// FM-60: a check with a silence limit is judged on the node's monotonic clock on host time,
/// so a step of the wall clock neither hides a dead device nor makes a live one stale.
#[test]
fn a_silence_check_is_judged_on_the_monotonic_clock_of_its_node() {
    STEPPED_NANOS.store(1_000_000_000, Ordering::Release);
    let bus = Bus::on_source("silence_check", &Stepped);
    let declaration = hypha_node::node_checks::CheckDeclaration {
        name: "gnss/port".to_owned(),
        description: "receiver answers".to_owned(),
        freshness: hypha_cycle::check_freshness::Freshness::Silence { nanos: 2_000_000_000 },
        cycle: String::new(),
    };
    let check = safe::node_check_declare(&bus.node, declaration).expect("a check");
    safe::node_check_set(&bus.node, check, hypha_cycle::check_freshness::SetLevel::Ok, "")
        .expect("set");
    let level = || safe::node_state(&bus.node).checks[0].level;
    STEPPED_NANOS.fetch_add(2_000_000_000, Ordering::AcqRel);
    assert_eq!(level(), hypha_msgs::hypha_msgs::NodeCheck::OK, "at the limit");
    STEPPED_NANOS.fetch_add(1, Ordering::AcqRel);
    assert_eq!(level(), hypha_msgs::hypha_msgs::NodeCheck::STALE, "past the limit");
}

/// execution-model §4.2: what was due when another callback failed the run is not forgotten. In
/// the next run a timer counts the period as missed, and a cycle on simulated time takes the
/// step of each deadline.
#[test]
fn what_was_due_when_a_callback_failed_the_run_counts_in_the_next_run() {
    let start = 1_000_000_000;
    let bus = Bus::simulated("run_end_due", start);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let mut first = true;
    attach_timer(set, 10 * MS, move |_| {
        if std::mem::take(&mut first) {
            CallbackAction::Fail(Error::ApplicationFailed)
        } else {
            CallbackAction::Continue
        }
    });
    let missed = Log::default();
    let kept = Arc::clone(&missed);
    attach_timer(set, 10 * MS, move |skipped| {
        push(&kept, skipped);
        CallbackAction::Continue
    });
    let (cycle, steps) = recording(set, 10 * MS);
    cycle.commit(set);
    run(set, MS);
    set_clock(start + 10_000_000);
    assert_eq!(run(set, MS).status, Error::ApplicationFailed as i32);
    assert!(log(&missed).is_empty() && log(&steps).is_empty(), "the first timer ended the run");
    set_clock(start + 20_000_000);
    run(set, MS);
    assert_eq!(log(&missed), [1]);
    let deadlines: Vec<i64> = log(&steps).iter().map(|step| step.scheduled - start).collect();
    assert_eq!(deadlines, [10_000_000, 20_000_000]);
}
