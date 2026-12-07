//! What a callback may do to the `WaitSet` that runs it, how a run drains a queue deeper than
//! one batch and a wildcard subscription, a slow callback of a node that asks for no warning,
//! and who may borrow the node's default `WaitSet`. The run's answer rules are tested in
//! `waitset/dispatch/answer_tests.rs`.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use hypha_node::safe::{
    self, CallbackAction, Error, HyphaSubscriber, HyphaWaitSet, HyphaWaitSetRunReport,
    SampleDelivery, SubscriptionHandler,
};
use hypha_node::waitset::HyphaAttachmentId;

use crate::common::step::{Log, attach_subscription, push, try_attach_timer};
use crate::common::{Bus, HANG_LIMIT, MS, log, run, run_until, send};

/// A subscription callback that is a closure over the `WaitSet` that runs it.
struct WithSet<F>(F);

impl<F: FnMut(&HyphaWaitSet) -> CallbackAction + Send> SubscriptionHandler for WithSet<F> {
    fn deliver(&mut self, _: &SampleDelivery<'_>, set: &HyphaWaitSet) -> CallbackAction {
        (self.0)(set)
    }
}

fn attach_with_set(
    set: &HyphaWaitSet,
    subscriber: Arc<HyphaSubscriber>,
    callback: impl FnMut(&HyphaWaitSet) -> CallbackAction + Send + 'static,
) -> HyphaAttachmentId {
    safe::waitset_attach_subscription(set, subscriber, Box::new(WithSet(callback)))
        .expect("a subscription")
}

fn until_stopped(set: &HyphaWaitSet) -> HyphaWaitSetRunReport {
    safe::waitset_run(set, Some(HANG_LIMIT)).expect("a run")
}

#[test]
fn a_callback_may_attach_timers_up_to_the_limit_and_is_refused_the_rest() {
    let bus = Bus::new("callback_attaches");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, publisher, subscriber) = bus.topic(8);
    let seen: Log<(u64, Error)> = Log::default();
    let kept = Arc::clone(&seen);
    attach_with_set(set, subscriber, move |set| {
        let mut attached = 0;
        let refusal = loop {
            match try_attach_timer(set, 10 * MS, |_| CallbackAction::Continue) {
                Ok(_) => attached += 1,
                Err(refusal) => break refusal,
            }
        };
        push(&kept, (attached, refusal));
        CallbackAction::Stop
    });
    send(&publisher, &[1]);
    assert_eq!(until_stopped(set).reason, safe::HYPHA_RUN_REASON_STOPPED);
    let (attached, refusal) = log(&seen).pop().expect("one delivery");
    assert_eq!(refusal, Error::ResourceLimit);
    // The limit is 128 registrations, and the default `WaitSet` holds a few of its own.
    assert!((100..128).contains(&attached), "{attached} timers attached");
}

#[test]
fn a_callback_cannot_attach_a_timer_while_another_party_drives_the_process_clock() {
    let bus = Bus::new("callback_attaches_sim");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, publisher, subscriber) = bus.topic(8);
    let refused: Log<Result<HyphaAttachmentId, Error>> = Log::default();
    let kept = Arc::clone(&refused);
    attach_with_set(set, subscriber, move |set| {
        push(&kept, try_attach_timer(set, 10 * MS, |_| CallbackAction::Continue));
        CallbackAction::Stop
    });
    // The node reads no `/clock`: the application put the process on simulated time.
    safe::clock_enable_sim_time(1_000_000_000).expect("simulated time");
    send(&publisher, &[1]);
    let report = until_stopped(set);
    safe::clock_disable_sim_time();
    assert_eq!(report.reason, safe::HYPHA_RUN_REASON_STOPPED);
    assert_eq!(log(&refused), [Err(Error::InvalidState)]);
}

#[test]
fn a_queue_deeper_than_one_batch_is_drained_over_several_turns_in_order() {
    const QUEUED: u8 = 20;
    let bus = Bus::new("deep_queue");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, publisher, subscriber) = bus.topic(32);
    let delivered: Log<u8> = Log::default();
    let kept = Arc::clone(&delivered);
    attach_subscription(set, subscriber, move |delivery| {
        let value = delivery.payload.first().copied().expect("a one-byte payload");
        push(&kept, value);
        if value == QUEUED { CallbackAction::Stop } else { CallbackAction::Continue }
    });
    for value in 1..=QUEUED {
        send(&publisher, &[value]);
    }
    assert_eq!(until_stopped(set).reason, safe::HYPHA_RUN_REASON_STOPPED);
    assert_eq!(log(&delivered), (1..=QUEUED).collect::<Vec<_>>());
}

/// Run a wildcard subscription whose callback answers `answer` to its one sample.
fn wildcard_run(label: &str, answer: CallbackAction) -> HyphaWaitSetRunReport {
    let bus = Bus::new(label);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let prefix = hypha_testkit::unique_name("wild");
    // A pattern is polled: it has no listener, and the run reads its queue on every wake.
    let publisher = bus.publisher(&format!("/{prefix}/a"), 0, 0);
    let subscriber = bus.subscriber(&format!("/{prefix}/**"), 8);
    attach_subscription(set, subscriber, move |_| answer);
    send(&publisher, &[1]);
    until_stopped(set)
}

#[test]
fn a_wildcard_subscription_ends_the_run_with_the_answer_of_its_callback() {
    let stopped = wildcard_run("wildcard_stop", CallbackAction::Stop);
    assert_eq!(stopped.reason, safe::HYPHA_RUN_REASON_STOPPED);
    let failed = wildcard_run("wildcard_fail", CallbackAction::Fail(Error::Backend));
    assert_eq!(failed.reason, safe::HYPHA_RUN_REASON_RUNTIME_FAILED);
    assert_eq!(failed.status, hypha_node::HyphaStatus::Backend as i32);
}

#[test]
fn a_node_that_asks_for_no_slow_callback_line_still_counts_the_slow_callback() {
    let bus = Bus::with_parameters("slow_no_line", "[log]\nslow_callback_ms = 0\n");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, publisher, subscriber) = bus.topic(8);
    attach_subscription(set, subscriber, |_| {
        // Busy past the 10 ms a subscription callback has by default.
        let began = Instant::now();
        while began.elapsed() < Duration::from_millis(15) {
            std::hint::spin_loop();
        }
        CallbackAction::Stop
    });
    send(&publisher, &[1]);
    assert_eq!(until_stopped(set).slow_callbacks, 1);
}

#[test]
fn the_default_waitset_is_lent_to_one_owner_and_a_lease_outliving_its_node_frees_it() {
    let bus = Bus::new("lease");
    let lease = bus.lease();
    assert!(matches!(safe::node_default_waitset(&bus.node), Err(Error::InvalidState)));
    safe::node_destroy(&bus.node);
    // A lease that comes back to a destroyed node releases its WaitSet.
    drop(lease);
    assert!(matches!(safe::node_default_waitset(&bus.node), Err(Error::InvalidState)));
}

#[test]
fn a_subscription_that_answers_with_a_failure_and_goes_on_keeps_its_run() {
    let bus = Bus::new("continue_after");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, publisher, subscriber) = bus.topic(8);
    let delivered = Arc::new(AtomicU64::new(0));
    let counted = Arc::clone(&delivered);
    attach_subscription(set, subscriber, move |_| {
        counted.fetch_add(1, Ordering::SeqCst);
        CallbackAction::ContinueAfter(Error::Panic)
    });
    send(&publisher, &[1]);
    assert!(run_until(set, || delivered.load(Ordering::SeqCst) == 1));
    assert_eq!(bus.metric("node.callback_failures"), 1);
    // The run goes on: the next sample is delivered too.
    send(&publisher, &[2]);
    assert!(run_until(set, || delivered.load(Ordering::SeqCst) == 2));
    assert_eq!(bus.metric("node.callback_failures"), 2);
}

/// What a self-detaching callback saw: its detach, its nested run, and the drops so far.
type Seen = (Result<(), Error>, Result<(), Error>, u64);

/// Counts its drops: a registration releases its context by dropping its callback.
struct Released(Arc<AtomicU64>);

impl Drop for Released {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn a_subscription_that_detaches_itself_is_not_called_again_and_is_released_once_after_the_run() {
    let bus = Bus::new("detach_self");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, publisher, subscriber) = bus.topic(8);
    let dropped = Arc::new(AtomicU64::new(0));
    let guard = Released(Arc::clone(&dropped));
    let own = Arc::new(AtomicU64::new(0));
    let seen: Log<Seen> = Log::default();
    let (id, kept, so_far) = (Arc::clone(&own), Arc::clone(&seen), Arc::clone(&dropped));
    let attached = attach_with_set(set, subscriber, move |set| {
        let _context = &guard;
        let detached = safe::waitset_detach(set, id.load(Ordering::SeqCst));
        let nested = safe::waitset_run(set, Some(Duration::ZERO)).map(drop);
        push(&kept, (detached, nested, so_far.load(Ordering::SeqCst)));
        CallbackAction::Continue
    });
    own.store(attached, Ordering::SeqCst);
    for value in 1..=3 {
        send(&publisher, &[value]);
    }
    assert!(run_until(set, || !log(&seen).is_empty()));
    // The two samples still queued are not delivered to it, and nothing releases it again.
    run(set, 20 * MS);
    assert_eq!(log(&seen), [(Ok(()), Err(Error::InvalidState), 0)]);
    assert_eq!(dropped.load(Ordering::SeqCst), 1, "released once, when the run returned");
    assert_eq!(safe::waitset_detach(set, attached), Err(Error::InvalidArgument));
}

#[test]
fn a_hundred_and_fifty_runs_of_attach_and_self_detach_never_reach_the_registration_limit() {
    let bus = Bus::new("detach_many");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (topic, publisher, _) = bus.topic(8);
    for _ in 0..150 {
        let own = Arc::new(AtomicU64::new(0));
        let id = Arc::clone(&own);
        let attached = attach_with_set(set, bus.subscriber(&topic, 8), move |set| {
            safe::waitset_detach(set, id.load(Ordering::SeqCst)).expect("a detach of its own");
            CallbackAction::Stop
        });
        own.store(attached, Ordering::SeqCst);
        send(&publisher, &[1]);
        assert_eq!(until_stopped(set).reason, safe::HYPHA_RUN_REASON_STOPPED);
    }
}
