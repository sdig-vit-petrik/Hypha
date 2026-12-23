//! What a `WaitSet` accepts and refuses, as one table: each call (row) gives the same result
//! idle and inside a work item of its run (the same thread, between a `next` and its `done`).
//! The C boundary keeps its own contract in `hypha_ffi/tests/waitset_claim.rs`: a call that
//! names a `WaitSet` another thread is inside is refused there. A `HyphaWaitSet` is not `Sync`,
//! so no safe call reaches a running one from another thread; the claim that keeps such a call
//! out, and the three calls another thread may make during a run, are the tests below the table.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Duration;

use hypha_node::cycle::HyphaClockDriverOptions;
use hypha_node::cycle::HyphaCycleInputMode::{Latest, Queued};
use hypha_node::safe::{
    self, CallbackAction, CycleId, Error, HyphaInputSource, HyphaSubscriber, HyphaWaitSet,
    HyphaWaitSetRunReport, Next, WaitSetShared,
};

use crate::common::step::{
    Log, attach_subscription_with_set, attach_timer, log, push, try_attach_timer,
};
use crate::common::{
    Bus, HANG_LIMIT, MS, cycle, options, run, run_pulled, send, source, supervise_port,
    trigger_tables, try_cycle,
};

type Outcome = Result<(), Error>;

/// A call prepared on an idle `WaitSet`, which a test makes once or twice: a refused call
/// leaves what it takes with its caller, so the second call is made with the same things.
type Call = Box<dyn FnMut(&HyphaWaitSet) -> Outcome + Send>;

/// A row: the call, how it is prepared, and what it gives idle and inside a work item of the
/// `WaitSet`'s run.
struct Row {
    call: &'static str,
    prepare: fn(&Bus, &HyphaWaitSet) -> Call,
    idle: Outcome,
}

const OK: Outcome = Ok(());
const STATE: Outcome = Err(Error::InvalidState);
const UNKNOWN: Outcome = Err(Error::InvalidArgument);

fn call(call: impl FnMut(&HyphaWaitSet) -> Outcome + Send + 'static) -> Call {
    Box::new(call)
}

fn continues(_: u64) -> CallbackAction {
    CallbackAction::Continue
}

/// A subscriber on a fresh topic.
fn subscriber(bus: &Bus) -> Arc<HyphaSubscriber> {
    bus.topic(4).2
}

/// An uncommitted cycle with a rate.
fn rate_cycle(set: &HyphaWaitSet) -> CycleId {
    cycle(set, 10 * MS).id
}

/// A triggered cycle with one supervised input, and its binding index.
fn with_supervised_input(bus: &Bus, set: &HyphaWaitSet) -> (CycleId, u32) {
    let triggered = cycle(set, 0);
    let input = source(set, Some(subscriber(bus)));
    let index = triggered.bind(set, &input, Queued, 1).expect("an input");
    (triggered.id, index)
}

/// A call that destroys the handle `held` of an input source; a refusal gives it back.
fn destroy_handle(mut held: Option<Box<HyphaInputSource>>) -> Call {
    call(move |_| {
        let source = held.take().ok_or(Error::InvalidArgument)?;
        safe::input_source_destroy(source).map_err(|(error, back)| {
            held = Some(back);
            error
        })
    })
}

const DRIVER: HyphaClockDriverOptions =
    HyphaClockDriverOptions { start_nanos: 0, timeout_nanos: 1_000_000_000, real_time_factor: 0.0 };

#[rustfmt::skip]
const ROWS: [Row; 19] = [
    Row { call: "attach a timer", prepare: |_, _| call(|set| try_attach_timer(set, 10 * MS, continues).map(drop)),
        idle: OK },
    Row { call: "attach a subscription", prepare: |bus, _| {
            let subscriber = subscriber(bus);
            call(move |set| {
                let shared = Arc::clone(&subscriber);
                safe::waitset_attach_subscription(set, shared).map(drop)
            })
        }, idle: OK },
    Row { call: "detach a registration", prepare: |_, set| {
            let id = attach_timer(set, 10 * MS, continues);
            call(move |set| safe::waitset_detach(set, id))
        }, idle: OK },
    Row { call: "detach an unknown registration", prepare: |_, _| call(|set| safe::waitset_detach(set, 9_999)),
        idle: UNKNOWN },
    Row { call: "create a cycle", prepare: |_, _| {
            let name = hypha_testkit::unique_name("late");
            call(move |set| try_cycle(set, &name, 10 * MS, continues).map(drop))
        }, idle: OK },
    Row { call: "create an unwired input source", prepare: |_, _| {
            call(|set| safe::input_source_create(set, None).map(drop).map_err(|(error, _)| error))
        }, idle: OK },
    Row { call: "create an input source of a subscriber", prepare: |bus, _| {
            let subscriber = subscriber(bus);
            call(move |set| {
                let created = safe::input_source_create(set, Some(Arc::clone(&subscriber)));
                created.map(drop).map_err(|(error, _)| error)
            })
        }, idle: OK },
    Row { call: "destroy the last handle of an input source", prepare: |_, set| {
            destroy_handle(safe::input_source_create(set, None).ok())
        }, idle: OK },
    // The cycle is another owner: the handle only gives up its share, and it may go in a run.
    Row { call: "destroy the handle of an input source a cycle binds", prepare: |_, set| {
            let (id, input) = (rate_cycle(set), safe::input_source_create(set, None).ok());
            let input = input.inspect(|input| {
                safe::cycle_bind_input(set, id, input, &options(Latest, 1)).expect("an input");
            });
            destroy_handle(input)
        }, idle: OK },
    Row { call: "bind an input", prepare: |_, set| {
            let (id, input) = (rate_cycle(set), source(set, None));
            call(move |set| safe::cycle_bind_input(set, id, &input, &options(Latest, 1)).map(drop))
        }, idle: OK },
    Row { call: "bind an output", prepare: |bus, set| {
            let (id, mut held) = (rate_cycle(set), Some(Box::new(bus.topic(4).1)));
            call(move |set| {
                let publisher = held.take().ok_or(Error::InvalidArgument)?;
                safe::cycle_bind_output(set, id, publisher, 1).map(drop).map_err(|(error, back)| {
                    held = Some(back);
                    error
                })
            })
        }, idle: OK },
    Row { call: "bind the supervision of an input", prepare: |bus, set| {
            let (id, index) = with_supervised_input(bus, set);
            let node = Arc::clone(&bus.node);
            call(move |set| {
                let bound = supervise_port(&node, set, id, index, "trigger_100", (true, false));
                bound.map(drop).map_err(|(error, _)| error)
            })
        }, idle: OK },
    Row { call: "set a trigger", prepare: |bus, set| {
            let (id, index) = with_supervised_input(bus, set);
            supervise_port(&bus.node, set, id, index, "trigger_100", (true, false)).expect("a limit");
            call(move |set| safe::cycle_set_trigger(set, id, index))
        }, idle: OK },
    Row { call: "set a cycle class-based", prepare: |_, set| {
            let id = rate_cycle(set);
            call(move |set| safe::cycle_set_class_based(set, id, true))
        }, idle: OK },
    Row { call: "set a clock driver", prepare: |_, set| {
            let id = rate_cycle(set);
            call(move |set| safe::cycle_set_clock_driver(set, id, DRIVER))
        }, idle: OK },
    Row { call: "expect a participant", prepare: |_, set| {
            let id = rate_cycle(set);
            safe::cycle_set_clock_driver(set, id, DRIVER).expect("a driver");
            call(move |set| safe::cycle_expect_participant(set, id, "participant"))
        }, idle: OK },
    Row { call: "commit a cycle", prepare: |_, set| {
            let id = rate_cycle(set);
            call(move |set| safe::cycle_commit(set, id))
        }, idle: OK },
    Row { call: "destroy a cycle", prepare: |_, set| {
            let id = rate_cycle(set);
            call(move |set| safe::cycle_destroy(set, id))
        }, idle: OK },
    Row { call: "destroy a cycle the set does not hold", prepare: |_, _| call(|set| safe::cycle_destroy(set, 9_999)),
        idle: UNKNOWN },
];

fn expected(column: fn(&Row) -> Outcome) -> Vec<(&'static str, Outcome)> {
    ROWS.iter().map(|row| (row.call, column(row))).collect()
}

#[test]
fn each_call_gives_the_same_result_idle_and_inside_a_work_item_of_its_run() {
    let bus = Bus::with_parameters("refusals", &trigger_tables(&[100]));
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");

    let idle: Vec<_> = ROWS.iter().map(|row| (row.call, (row.prepare)(&bus, set)(set))).collect();
    assert_eq!(idle, expected(|row| row.idle), "idle");

    // The same calls, prepared now and made inside the one delivery of a running `WaitSet`.
    let calls: Vec<Call> = ROWS.iter().map(|row| (row.prepare)(&bus, set)).collect();
    let calls = Arc::new(Mutex::new(calls));
    let results = Log::default();
    let (_, publisher, delivered) = bus.topic(4);
    // Makes every prepared call inside its one delivery, in the order of the table.
    let (each, kept) = (Arc::clone(&calls), Arc::clone(&results));
    attach_subscription_with_set(set, delivered, move |_, set| {
        let mut calls = each.lock().unwrap_or_else(PoisonError::into_inner);
        for call in calls.iter_mut() {
            push(&kept, call(set));
        }
        CallbackAction::Stop
    });
    send(&publisher, &[1]);
    let report = run_pulled(set, Some(HANG_LIMIT));
    assert_eq!(report.reason, safe::HYPHA_RUN_REASON_STOPPED, "the delivery ran");
    let names = ROWS.iter().map(|row| row.call);
    let in_item: Vec<_> = names.zip(log(&results)).collect();
    assert_eq!(in_item, expected(|row| row.idle), "inside a work item");
}

/// The report of the run `next` ends, which the caller of the test knows ends at once.
fn ended(next: Result<Next, Error>) -> HyphaWaitSetRunReport {
    match next.expect("a call of the run") {
        Next::End(report) => report,
        Next::Work(_) => panic!("an item, where the run ends"),
    }
}

#[test]
fn a_next_with_an_item_open_ends_the_run_as_failed_and_a_stale_done_is_refused() {
    let bus = Bus::new("next_open");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, publisher, subscriber) = bus.topic(4);
    safe::waitset_attach_subscription(set, subscriber).expect("a subscription");
    send(&publisher, &[1]);
    let Next::Work(first) = safe::waitset_next(set, Some(HANG_LIMIT)).expect("an item") else {
        panic!("a run that ends, where a sample is queued");
    };
    let token = first.token();
    // The caller asks for more before it gave the sample back: the run fails.
    let report = ended(safe::waitset_next(set, None));
    assert_eq!(report.reason, safe::HYPHA_RUN_REASON_RUNTIME_FAILED);
    assert_eq!(report.status, hypha_node::status::Error::InvalidState as i32);
    // The item of the ended run is no item of any run: no run is open to take it.
    assert_eq!(safe::waitset_done(set, first, Ok(())), Err(Error::InvalidState));
    assert!(set.shared.claim().is_ok(), "the run released its claim");
    // A new run hands out the next item under another token.
    send(&publisher, &[2]);
    let Next::Work(second) = safe::waitset_next(set, Some(HANG_LIMIT)).expect("an item") else {
        panic!("a run that ends, where a sample is queued");
    };
    assert_ne!(second.token(), token);
    assert_eq!(safe::waitset_done(set, second, Ok(())), Ok(()));
}

/// A step still open when its run ends is a failed step: what it did to its view, here a
/// rejection, does not show in the next step.
#[test]
fn a_step_left_open_at_the_end_of_its_run_leaves_nothing_to_the_next_step() {
    let bus = Bus::new("step_open");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, publisher, subscriber) = bus.topic(4);
    let cycle = cycle(set, MS);
    cycle.bind(set, &source(set, Some(subscriber)), Latest, 1).expect("an input");
    cycle.commit(set);
    let held = |reject: bool| {
        safe::cycle_step_access(set, cycle.id, |image, _| {
            let held = safe::image_held(image, 0).ok()?;
            if reject {
                safe::image_reject_sample(image, 0, held.sequence).expect("a rejection");
            }
            Some(held.payload.to_vec())
        })
        .expect("an open step")
    };
    send(&publisher, &[1]);
    let first = safe::waitset_next(set, Some(HANG_LIMIT)).expect("a step");
    assert_eq!(held(true), Some(vec![1]));
    drop(first);
    let report = ended(safe::waitset_next(set, None));
    assert_eq!(report.reason, safe::HYPHA_RUN_REASON_RUNTIME_FAILED);
    send(&publisher, &[2]);
    let _second = safe::waitset_next(set, Some(HANG_LIMIT)).expect("a step");
    assert_eq!(held(false), Some(vec![2]), "the step reads the new sample");
    assert_eq!(cycle.binding(0).undecodable, 1, "the rejection counts");
}

#[test]
fn a_run_of_one_waitset_refuses_the_run_of_another_on_its_thread() {
    let bus = Bus::new("next_nested");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let peer = Bus::peer("next_nested_peer");
    let peer_lease = peer.lease();
    let other = peer_lease.waitset().expect("the other WaitSet");
    // The first call of a run that ends at once leaves nothing open.
    assert_eq!(ended(safe::waitset_next(other, Some(Duration::ZERO))).status, 0);
    let (_, publisher, subscriber) = bus.topic(4);
    safe::waitset_attach_subscription(set, subscriber).expect("a subscription");
    send(&publisher, &[1]);
    let Next::Work(item) = safe::waitset_next(set, Some(HANG_LIMIT)).expect("an item") else {
        panic!("a run that ends, where a sample is queued");
    };
    assert!(matches!(safe::waitset_next(other, None), Err(Error::InvalidState)));
    assert_eq!(safe::waitset_done(set, item, Err(Error::Backend)), Ok(()));
    let report = ended(safe::waitset_next(set, None));
    assert_eq!(report.status, hypha_node::status::Error::Backend as i32);
}

/// What a claim of `shared` made on another thread gave, and the reason it left there.
fn claimed_elsewhere(shared: &WaitSetShared) -> (Outcome, String) {
    std::thread::scope(|scope| {
        let claiming = scope.spawn(|| (shared.claim().map(drop), safe::last_error()));
        claiming.join().expect("the claiming thread")
    })
}

#[test]
fn a_waitset_is_claimed_by_one_thread_at_a_time_and_a_claim_inside_a_claim_holds_nothing_more() {
    let bus = Bus::new("claim");
    let lease = bus.lease();
    let shared = &lease.waitset().expect("the WaitSet").shared;
    assert_eq!(claimed_elsewhere(shared).0, OK, "a free WaitSet");
    let outer = shared.claim().expect("a claim");
    let (refused, reason) = claimed_elsewhere(shared);
    assert_eq!(refused, STATE, "a claim from another thread inside a call");
    assert!(reason.contains("in use on another thread"), "the refusal names itself: '{reason}'");
    drop(shared.claim().expect("a claim inside a claim"));
    assert_eq!(claimed_elsewhere(shared).0, STATE, "the inner claim released nothing");
    drop(outer);
    assert_eq!(claimed_elsewhere(shared).0, OK, "the call returned");
}

/// Run `set` on this thread, with a timer, while another thread runs `beside` once the timer
/// has been called; the report of the run, which `beside` ends.
fn run_beside(
    set: &HyphaWaitSet,
    beside: impl FnOnce(&WaitSetShared) + Send,
) -> HyphaWaitSetRunReport {
    let (called, wait_for_run) = mpsc::channel();
    attach_timer(set, MS, move |_| {
        called.send(()).unwrap_or_default();
        CallbackAction::Continue
    });
    let shared = Arc::clone(&set.shared);
    std::thread::scope(|scope| {
        scope.spawn(move || {
            wait_for_run.recv().expect("the timer was called");
            beside(&shared);
        });
        run_pulled(set, Some(HANG_LIMIT))
    })
}

#[test]
fn another_thread_reads_a_cycle_and_stops_a_running_waitset_but_may_not_claim_it() {
    let bus = Bus::new("beside_stop");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let stepping = cycle(set, MS);
    stepping.commit(set);
    let report = run_beside(set, |shared| {
        assert!(hypha_testkit::wait_until(HANG_LIMIT, || stepping.steps() >= 2));
        assert!(stepping.health().steps >= 1, "the health of a finished step is visible");
        assert_eq!(stepping.try_binding(0).map(drop), UNKNOWN, "the cycle has no binding");
        let (claim, reason) = (shared.claim().map(drop), safe::last_error());
        assert_eq!(claim, STATE, "a claim during a run");
        assert!(reason.contains("in use on another thread"), "the refusal names itself: {reason}");
        assert_eq!(shared.request_stop(), Ok(true), "a run was in progress");
    });
    assert_eq!((report.reason, report.status), (safe::HYPHA_RUN_REASON_STOPPED, 0));
    assert!(set.shared.claim().is_ok(), "the run released its claim");
}

#[test]
fn another_thread_fails_a_running_waitset_with_application_failed() {
    let bus = Bus::new("beside_failure");
    let lease = bus.lease();
    let report = run_beside(lease.waitset().expect("the WaitSet"), |shared| {
        assert_eq!(shared.request_failure(), Ok(true), "a run was in progress");
    });
    assert_eq!(report.reason, safe::HYPHA_RUN_REASON_RUNTIME_FAILED);
    assert_eq!(report.status, hypha_node::status::Error::ApplicationFailed as i32);
    assert_eq!(report.attachment, 0, "the failure belongs to no registration");
}

#[test]
fn a_stop_requested_before_a_run_ends_that_run_at_once_and_no_other() {
    let bus = Bus::new("stop_before");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let calls = Arc::new(AtomicU64::new(0));
    let counted = Arc::clone(&calls);
    attach_timer(set, 1_000 * MS, move |_| {
        counted.fetch_add(1, Ordering::SeqCst);
        CallbackAction::Continue
    });
    assert_eq!(set.shared.request_stop(), Ok(false), "no run was in progress");
    let report = run_pulled(set, Some(HANG_LIMIT));
    assert_eq!(report.reason, safe::HYPHA_RUN_REASON_STOPPED, "the request is not lost");
    // The run consumed the request.
    assert_eq!(run(set, 30 * MS).reason, safe::HYPHA_RUN_REASON_DEADLINE);
    assert_eq!(calls.load(Ordering::SeqCst), 0, "the timer was never due");
}
