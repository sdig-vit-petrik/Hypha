//! What a step reads and stages, and what its answer does to the run: the held sample, the
//! time and stamp of a step, emission errors and answers, lent outputs and the schedule of
//! a rate cycle. The emission budget is tested in `hypha_cycle`, the answers of a C step in
//! `hypha_node` (`waitset/dispatch/answer_tests.rs`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use hypha_node::cycle::{HyphaCycleTime, InputCapture};
use hypha_node::safe::{self, CallbackAction, Error, HyphaWaitSet};

use crate::common::step::{push, sample, value_of};
use crate::common::{
    Bus, Log, MS, Step, cycle, log, receive, run, run_until, send, set_clock, source, stepping,
    tick, trigger_tables,
};

use hypha_node::cycle::HyphaCycleInputMode::{Latest, Queued};

/// What a step does with its emission and what it answers.
type Plan = fn(&mut Step<'_, '_, '_, '_>) -> CallbackAction;

#[test]
fn a_step_answer_and_its_emission_errors_reach_the_run_report() {
    use Error::{InvalidArgument, InvalidState};
    use safe::{HYPHA_RUN_REASON_DEADLINE, HYPHA_RUN_REASON_RUNTIME_FAILED as FAILED};
    // (case, what the step does, the run's reason and status)
    let cases: [(&str, Plan, u32, i32); 4] = [
        (
            "an unknown output, then output 0: the first error latches",
            |step| {
                let _unknown = step.emit(99, &[1]);
                let _latched = step.emit(0, &[1]);
                CallbackAction::Continue
            },
            FAILED,
            InvalidArgument as i32,
        ),
        (
            "a commit with no reservation open",
            |step| {
                let _refused = safe::emission_commit(step.emission);
                CallbackAction::Continue
            },
            FAILED,
            InvalidState as i32,
        ),
        (
            "a second reservation before the commit",
            |step| {
                let _first = safe::emission_reserve(step.emission, 0, 1).map(drop);
                let _second = safe::emission_reserve(step.emission, 0, 1).map(drop);
                CallbackAction::Continue
            },
            FAILED,
            InvalidState as i32,
        ),
        (
            "a reservation left open",
            |step| {
                let _open = safe::emission_reserve(step.emission, 0, 1).map(drop);
                CallbackAction::Continue
            },
            FAILED,
            InvalidState as i32,
        ),
    ];
    for (case, plan, reason, status) in cases {
        let bus = Bus::new("plan");
        let lease = bus.lease();
        let set = lease.waitset().expect("the WaitSet");
        let (_, publisher, _subscriber) = bus.topic(4);
        let cycle = stepping(set, MS, plan);
        cycle.output(set, publisher, 2);
        cycle.commit(set);
        // A failing step ends the run at once; the bound only stops a run whose step never
        // came. A step that goes on runs until the first one ran.
        let report = if reason == HYPHA_RUN_REASON_DEADLINE {
            assert!(run_until(set, || cycle.steps() > 0), "{case}");
            run(set, MS)
        } else {
            run(set, 60_000 * MS)
        };
        assert_eq!((report.reason, report.status), (reason, status), "{case}");
        assert_eq!(cycle.health().output_attempts, 0, "nothing is sent: {case}");
    }
}

/// What one step read of its held sample: its value and origin, or the refusal.
type Held = (Result<(u8, u64, u64), Error>, Option<InputCapture>);

#[test]
fn the_held_sample_and_report_follow_the_newest_usable_sample() {
    let bus = Bus::new("held");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, publisher, subscriber) = bus.topic(4);
    let ticks: Log<Held> = Log::default();
    let kept = Arc::clone(&ticks);
    let cycle = stepping(set, 10 * MS, move |step| {
        let held = safe::image_held(step.image, 0)
            .map(|held| (value_of(&held), held.origin.publisher_id, held.origin.sequence));
        push(&kept, (held, step.binding(0).ok().and_then(|view| view.capture)));
        CallbackAction::Continue
    });
    let input = source(set, Some(subscriber));
    cycle.bind(set, &input, Latest, 1).expect("an input");
    cycle.commit(set);
    assert!(run_until(set, || !log(&ticks).is_empty()));
    for value in [10, 50] {
        send(&publisher, &sample(value));
        let held =
            || log(&ticks).last().is_some_and(|tick| tick.0.is_ok_and(|held| held.0 == value));
        assert!(run_until(set, held), "{value} never became held");
    }
    let ticks = log(&ticks);
    let first = ticks.first().expect("the first step");
    assert_eq!(first.0, Err(Error::NotAvailable));
    assert_eq!(
        first.1.map(|report| (report.held_sequence, report.received_total)),
        Some((None, 0))
    );
    let last = ticks.last().expect("the last step");
    let report = last.1.map(|report| (report.held_sequence, report.received_total));
    assert_eq!(report, Some((Some(1), 2)));
    // The view names the frame's publisher and its send sequence: the second sample of one
    // publisher follows the first by one.
    let earlier = ticks.iter().find_map(|tick| tick.0.ok().filter(|held| held.0 == 10));
    let (_, publisher_id, sequence) = earlier.expect("the first sample was held");
    let (_, last_publisher, last_sequence) = last.0.expect("the second sample");
    assert_eq!((last_publisher, last_sequence), (publisher_id, sequence.wrapping_add(1)));
}

fn unix_nanos() -> i64 {
    let since_epoch = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    i64::try_from(since_epoch).unwrap_or(i64::MAX)
}

/// The `(message stamp, valid)` of the first steps of a 10 ms cycle of `set`; `prepare`
/// runs after the commit.
fn stamps(set: &HyphaWaitSet, prepare: impl FnOnce()) -> Vec<(i64, bool)> {
    let seen: Log<(i64, bool)> = Log::default();
    let kept = Arc::clone(&seen);
    let cycle = stepping(set, 10 * MS, move |step| {
        push(&kept, (step.time.message_stamp_nanos, step.time.message_stamp_valid));
        CallbackAction::Continue
    });
    cycle.commit(set);
    prepare();
    assert!(run_until(set, || !log(&seen).is_empty()));
    log(&seen)
}

#[test]
fn the_message_stamp_is_framework_time_on_simulated_time_and_wall_time_otherwise() {
    let bus = Bus::new("stamp");
    let lease = bus.lease();
    let before = unix_nanos();
    let wall = stamps(lease.waitset().expect("the WaitSet"), || {});
    let after = unix_nanos();
    assert!(
        wall.iter().all(|(stamp, valid)| *valid && (before..=after).contains(stamp)),
        "{wall:?}"
    );
    drop(lease);
    drop(bus);

    let bus = Bus::simulated("stamp_sim", 1_000_000_000);
    let lease = bus.lease();
    let simulated = stamps(lease.waitset().expect("the WaitSet"), || set_clock(1_500_000_000));
    // A step stamps its own deadline, one per 10 ms period, up to the clock the run reached.
    assert!(simulated.windows(2).all(|pair| pair.first() < pair.last()), "{simulated:?}");
    let on_grid =
        |(stamp, valid): &(i64, bool)| *valid && stamp % 10_000_000 == 0 && *stamp <= 1_500_000_000;
    assert!(simulated.iter().all(on_grid), "{simulated:?}");
    assert_eq!(simulated.last().map(|stamp| stamp.0), Some(1_500_000_000));
}

#[test]
fn a_failed_step_sends_nothing_and_gives_its_loans_back() {
    let bus = Bus::new("emit_fail");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let topic = format!("/{}", hypha_testkit::unique_name("emit_fail"));
    let publisher = bus.publisher(&topic, 0, 2);
    let subscriber = bus.subscriber(&topic, 16);
    let fail = Arc::new(AtomicBool::new(true));
    let failing = Arc::clone(&fail);
    let cycle = stepping(set, MS, move |step| {
        step.emit(0, &[1]).expect("a message");
        step.emit(0, &[2]).expect("a message");
        if failing.load(Ordering::SeqCst) {
            CallbackAction::Fail(Error::Timeout)
        } else {
            CallbackAction::Continue
        }
    });
    cycle.output(set, publisher, 2);
    cycle.commit(set);
    assert_eq!(tick(set, cycle.id), CallbackAction::Fail(Error::Timeout));
    let health = cycle.health();
    assert_eq!((health.iterations, health.output_attempts), (0, 0));
    assert!(receive(&subscriber).is_none(), "a failed step sends nothing");
    // Both loans came back: a step that goes on stages two messages on a pool of two.
    fail.store(false, Ordering::SeqCst);
    assert_eq!(tick(set, cycle.id), CallbackAction::Continue);
    assert_eq!(cycle.health().output_successes, 2);
}

/// FM-05: sends are not atomic. A step stages one message on each of two outputs; the second
/// output has no free loan, so its message is dropped at the reserve and refused at the dispatch,
/// after the first was sent. The run fails with that error, the first message reached its
/// subscriber, and the second did not (`docs/execution-model/cycles.md` section 6.3).
#[test]
fn a_send_that_fails_after_an_earlier_output_was_sent_fails_the_run_and_withdraws_nothing() {
    use safe::HYPHA_RUN_REASON_RUNTIME_FAILED as FAILED;
    let bus = Bus::new("emit_partial");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (first_topic, second_topic) = (
        format!("/{}", hypha_testkit::unique_name("emit_first")),
        format!("/{}", hypha_testkit::unique_name("emit_second")),
    );
    let first = bus.publisher(&first_topic, 0, 1);
    let second = bus.publisher(&second_topic, 0, 1);
    let first_reader = bus.subscriber(&first_topic, 16);
    let second_reader = bus.subscriber(&second_topic, 16);
    // The only loan of the second output is held outside the step, so its reserve finds none.
    let held = safe::publisher_loan_frame(&second, 8).expect("the second output's only loan");
    let cycle = stepping(set, MS, |step| {
        step.emit(0, &[1]).expect("the first message");
        step.emit(1, &[2]).expect("the second message is dropped, not refused");
        CallbackAction::Continue
    });
    cycle.output(set, first, 1);
    cycle.output(set, second, 1);
    cycle.commit(set);

    let report = run(set, 60_000 * MS);
    assert_eq!((report.reason, report.status), (FAILED, Error::PoolExhausted as i32));
    let health = cycle.health();
    assert_eq!(
        (
            health.iterations,
            health.output_attempts,
            health.output_successes,
            health.output_failures
        ),
        (1, 2, 1, 1)
    );
    let first_frames: Vec<Vec<u8>> =
        std::iter::from_fn(|| receive(&first_reader)).map(|frame| frame.0).collect();
    assert_eq!(first_frames, [vec![1_u8]], "the first output was sent and is not withdrawn");
    assert!(receive(&second_reader).is_none(), "the second output was not sent");
    drop(held);
}

#[test]
fn staged_bytes_leave_unchanged_in_staging_order_stamped_with_the_step_time() {
    // Empty, one byte and a longer payload, three messages a step on three loans.
    let staged = [b"alpha".to_vec(), Vec::new(), b"gamma-payload-of-some-length".to_vec()];
    let bus = Bus::new("emit_order");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let topic = format!("/{}", hypha_testkit::unique_name("emit_order"));
    let publisher = bus.publisher(&topic, 0, 3);
    let subscriber = bus.subscriber(&topic, 16);
    let times: Log<HyphaCycleTime> = Log::default();
    let (kept, messages) = (Arc::clone(&times), staged.clone());
    let cycle = stepping(set, MS, move |step| {
        push(&kept, *step.time);
        for message in &messages {
            step.emit(0, message).expect("a message");
        }
        CallbackAction::Continue
    });
    cycle.output(set, publisher, 3);
    cycle.commit(set);
    assert_eq!(tick(set, cycle.id), CallbackAction::Continue);
    let frames: Vec<(Vec<u8>, u64, u64)> = std::iter::from_fn(|| receive(&subscriber)).collect();
    let payloads: Vec<Vec<u8>> = frames.iter().map(|frame| frame.0.clone()).collect();
    assert_eq!(payloads, staged, "each message unchanged, in staging order");
    assert_eq!(subscriber.missing_sequences(), 0);
    assert!(frames.windows(2).all(|pair| pair.first().map(|f| f.1) <= pair.last().map(|f| f.1)));
    // One reading gives the step time and the stamp, and every frame carries it.
    let time = *log(&times).last().expect("the step ran");
    assert_eq!(time.message_stamp_nanos, time.callback_start_nanos);
    let at_step =
        |frame: &(Vec<u8>, u64, u64)| i64::try_from(frame.2) == Ok(time.callback_start_nanos);
    assert!(frames.iter().all(at_step), "frames {frames:?}, step {time:?}");
}

/// Lend `capacity` bytes of output 0, check that they hold zeros and fill them with `fill`.
fn lend(step: &mut Step<'_, '_, '_, '_>, capacity: usize, fill: u8) -> Result<u64, Error> {
    let (token, slot) = safe::emission_lend(step.emission, 0, capacity)?;
    assert!(slot.iter().all(|byte| *byte == 0), "a lent slot holds zeros");
    slot.fill(fill);
    Ok(token)
}

#[test]
fn lent_slots_are_sent_shrunk_in_the_order_of_the_sends() {
    let bus = Bus::new("cycle_lend");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let topic = format!("/{}", hypha_testkit::unique_name("cycle_lend"));
    // Three messages a step, so the publisher holds three loans.
    let publisher = bus.publisher(&topic, 0, 3);
    let subscriber = bus.subscriber(&topic, 8);
    let statuses: Arc<Mutex<Vec<Result<(), Error>>>> = Arc::default();
    let kept = Arc::clone(&statuses);
    let cycle = stepping(set, 10 * MS, move |step| {
        if step.number > 1 {
            // Later steps lend and keep a loan unsent: the step's end gives it back.
            lend(step, 8, 0x55).expect("a loan");
            return CallbackAction::Continue;
        }
        let a = lend(step, 100, 0xAA).expect("a loan");
        let b = lend(step, 50, 0xBB).expect("a loan");
        // The output's count is 3: a third lend fits, a fourth is refused and latches nothing.
        let c = lend(step, 10, 0xCC).expect("a loan");
        let fourth = lend(step, 10, 0xDD).map(drop);
        let seen = vec![
            fourth,
            // A returned loan gives its count back: the reserve fits after it.
            safe::emission_return(step.emission, c),
            step.emit(0, b"reserved"),
            // Sent shrunk, in the order of the sends: the reserve went first, then B, then A.
            safe::emission_send(step.emission, b, 5),
            safe::emission_send(step.emission, a, 20),
            // A token sent already is refused.
            safe::emission_send(step.emission, a, 1),
        ];
        kept.lock().expect("statuses").extend(seen);
        CallbackAction::Continue
    });
    cycle.output(set, publisher, 3);
    cycle.commit(set);
    assert!(run_until(set, || cycle.steps() >= 4));
    let statuses = statuses.lock().expect("statuses").clone();
    assert_eq!(
        statuses,
        [Err(Error::ResourceLimit), Ok(()), Ok(()), Ok(()), Ok(()), Err(Error::InvalidArgument)]
    );
    let payloads: Vec<Vec<u8>> =
        std::iter::from_fn(|| receive(&subscriber)).map(|frame| frame.0).collect();
    assert_eq!(
        payloads,
        [b"reserved".to_vec(), vec![0xBB; 5], vec![0xAA; 20]],
        "nothing of a returned loan, nor of a loan left unsent at a step's end"
    );
}

#[test]
fn rate_cycle_deadlines_follow_the_timer_from_the_commit() {
    let bus = Bus::simulated("cycle_schedule", 1_000_000_000);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let times: Log<HyphaCycleTime> = Log::default();
    let kept = Arc::clone(&times);
    let cycle = stepping(set, 50 * MS, move |step| {
        push(&kept, *step.time);
        CallbackAction::Continue
    });
    // Setup may take arbitrarily long; the timer starts at the commit.
    set_clock(2_000_000_000);
    cycle.commit(set);
    let observe = |nanos| {
        set_clock(nanos);
        run(set, 2 * MS);
        log(&times)
    };
    // The deadlines sit on the 50 ms grid, the first one after the commit: 2.05 has expired
    // at 2.075. It runs as its own step, with no missed period.
    let first = *observe(2_075_000_000).first().expect("the first step");
    assert_eq!((first.scheduled_nanos, first.missed_periods), (2_050_000_000, 0));
    // 2.10 expires at 2.11: one step, with an elapsed time since the first.
    let second = *observe(2_110_000_000).last().expect("the second step");
    assert_eq!(
        (second.scheduled_nanos, second.has_elapsed, second.missed_periods),
        (2_100_000_000, true, 0)
    );
    // 2.15, 2.20 and 2.25 have expired at 2.27: three steps, none of them missed.
    let steps = observe(2_270_000_000);
    let last: Vec<(i64, bool, u64)> = steps
        .iter()
        .skip(2)
        .map(|time| (time.scheduled_nanos, time.has_elapsed, time.missed_periods))
        .collect();
    assert_eq!(
        last,
        [(2_150_000_000, true, 0), (2_200_000_000, true, 0), (2_250_000_000, true, 0)]
    );
}

/// What a step does after its node left.
#[derive(Debug, Clone, Copy)]
enum AfterLeaving {
    /// Reserve a message.
    Reserve,
    /// Lend two messages of an output that takes one.
    Lend,
    /// Nothing: the message it staged before the node left is sent.
    Send,
}

#[test]
fn a_node_that_left_refuses_every_loan_and_send_with_invalid_state() {
    use AfterLeaving::{Lend, Reserve, Send};
    use Error::InvalidState;
    // (what the step does, what its calls answered, the tick's answer, the sends attempted)
    let cases = [
        (Reserve, vec![Err(InvalidState)], CallbackAction::Fail(InvalidState), 0),
        // The refusal gives the count back: the second lend finds no loan, not a spent count.
        (Lend, vec![Err(InvalidState); 2], CallbackAction::Continue, 0),
        (Send, vec![], CallbackAction::Fail(InvalidState), 1),
    ];
    for (after, answers, closed, attempts) in cases {
        let bus = Bus::new("node_left");
        let lease = bus.lease();
        let set = lease.waitset().expect("the WaitSet");
        let (_, publisher, subscriber) = bus.topic(4);
        let node = Arc::clone(&bus.node);
        let answered: Log<Result<(), Error>> = Log::default();
        let kept = Arc::clone(&answered);
        let cycle = stepping(set, MS, move |step| {
            if matches!(after, Send) {
                step.emit(0, &[1]).expect("a message staged while the node is there");
            }
            safe::node_destroy(&node);
            match after {
                Reserve => push(&kept, safe::emission_reserve(step.emission, 0, 1).map(drop)),
                Lend => {
                    push(&kept, safe::emission_lend(step.emission, 0, 1).map(drop));
                    push(&kept, safe::emission_lend(step.emission, 0, 1).map(drop));
                }
                Send => {}
            }
            CallbackAction::Continue
        });
        cycle.output(set, publisher, 1);
        cycle.commit(set);
        assert_eq!(tick(set, cycle.id), closed, "{after:?}");
        assert_eq!(log(&answered), answers, "{after:?}");
        let health = cycle.health();
        assert_eq!(health.output_attempts, attempts, "{after:?}");
        assert_eq!(health.output_successes, 0, "{after:?}");
        assert!(receive(&subscriber).is_none(), "{after:?}: nothing reached the topic");
    }
}

/// A step that stops the run, or goes on after a failure, authorizes no publication: what it
/// staged is not sent, and the answer reaches the run as it was given.
#[test]
fn a_step_that_stops_or_goes_on_after_a_failure_sends_nothing() {
    let answers = [
        CallbackAction::Stop,
        CallbackAction::StopAfter(Error::Timeout),
        CallbackAction::ContinueAfter(Error::Timeout),
    ];
    for answer in answers {
        let bus = Bus::new("emit_stop");
        let lease = bus.lease();
        let set = lease.waitset().expect("the WaitSet");
        let topic = format!("/{}", hypha_testkit::unique_name("emit_stop"));
        let publisher = bus.publisher(&topic, 0, 2);
        let subscriber = bus.subscriber(&topic, 16);
        let cycle = stepping(set, MS, move |step| {
            step.emit(0, &[1]).expect("a message");
            answer
        });
        cycle.output(set, publisher, 2);
        cycle.commit(set);
        assert_eq!(tick(set, cycle.id), answer);
        assert!(receive(&subscriber).is_none(), "{answer:?} sends nothing");
    }
}

#[test]
fn a_tick_of_a_cycle_the_set_no_longer_holds_fails_with_invalid_state() {
    let bus = Bus::new("tick_gone");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let gone = cycle(set, MS);
    assert_eq!(tick(set, gone.id), CallbackAction::Continue);
    safe::cycle_destroy(set, gone.id).expect("a destroy");
    assert_eq!(tick(set, gone.id), CallbackAction::Fail(Error::InvalidState));
    // The end of a step of a cycle the set does not hold fails the same way.
    let closed = safe::cycle_step_close(set, gone.id, CallbackAction::Continue);
    assert_eq!(closed, CallbackAction::Fail(Error::InvalidState));
}

#[test]
fn a_host_tick_of_a_triggered_cycle_fails_before_its_step_runs() {
    // A trigger's step is one of its sample or its fallback: a tick as a rate step names
    // neither, so the capture is refused.
    let bus = Bus::with_parameters("host_trigger", &trigger_tables(&[100]));
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, _, subscriber) = bus.topic(4);
    let input = source(set, Some(subscriber));
    let triggered = cycle(set, 0);
    let index = triggered.bind(set, &input, Queued, 1).expect("an input");
    bus.trigger(set, &triggered, index, "trigger_100");
    triggered.commit(set);
    assert_eq!(tick(set, triggered.id), CallbackAction::Fail(Error::InvalidArgument));
    assert_eq!(triggered.steps(), 0, "the step did not run");
    assert_eq!(triggered.health().iterations, 0);
}

#[test]
fn every_rejected_sample_counts_as_undecodable_for_its_input() {
    let bus = Bus::new("undecodable");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, publisher, subscriber) = bus.topic(4);
    let input = source(set, Some(subscriber));
    let rejecting = stepping(set, MS, |step| {
        let held = safe::image_held(step.image, 0).expect("a held sample");
        safe::image_reject_sample(step.image, 0, held.sequence).expect("a rejection");
        CallbackAction::Continue
    });
    rejecting.bind(set, &input, Latest, 1).expect("an input");
    rejecting.commit(set);
    // The first rejection writes the log line; the second, so soon after, only counts.
    for value in [1, 2] {
        send(&publisher, &[value]);
        assert_eq!(tick(set, rejecting.id), CallbackAction::Continue);
    }
    assert_eq!(rejecting.steps(), 2);
    // The node reports its inputs.
    drop(lease);
    let undecodable: Vec<u64> =
        safe::node_state(&bus.node).inputs.iter().map(|input| input.undecodable).collect();
    assert_eq!(undecodable, [2]);
}
