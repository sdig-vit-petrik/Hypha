//! The time of a triggered step, the send stamp of its outputs (#239), the wake-up a step
//! asks for (#465) and a newest-only input (#210). On host time a step is stamped with the
//! wall time at its start; on simulated time it runs at the trigger sample's send time T and
//! its outputs carry T. Which sample steps is decided in `hypha_runtime::trigger_schedule`,
//! the count of the passed samples in `hypha_cycle`. Every bound below holds by construction.
#![expect(
    clippy::indexing_slicing,
    clippy::panic,
    reason = "a test asserts on known values and fails loudly"
)]

use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use hypha_node::cycle::HYPHA_CYCLE_VERDICT_STALE;
use hypha_node::cycle::HyphaCycleInputMode::{self, Newest, Queued};
use hypha_node::safe::{self, CallbackAction, HyphaInputSource, HyphaPublisher, HyphaSubscriber};

use crate::common::step::{push, sample, value_of};
use crate::common::{
    Bus, Cycle, Log, MS, log, receive, run, run_until, send, send_at, set_clock, source, stepping,
};

const SECOND: i64 = 1_000_000_000;
const NANOS: i64 = 1_000_000;
/// The trigger's silence limit where a sample must not go stale: ten seconds.
const LONG_LIMIT_MS: u64 = 10_000;

/// The wall clock in nanoseconds since the Unix epoch.
fn wall_now() -> i64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).expect("UTC");
    i64::try_from(elapsed.as_nanos()).expect("wall time fits i64")
}

/// What one step saw of its time.
#[derive(Debug, Clone, Copy)]
struct StepTime {
    scheduled: i64,
    now: i64,
    stamp: i64,
    /// Samples the trigger port held: 1 for a step of a sample, 0 for a fallback.
    samples: usize,
    /// Whether the step ran at the instant it asked for.
    at_deadline: bool,
    /// Whether the trigger judged its newest sample stale in this step.
    stale: bool,
}

/// A step's request for its wake-up.
#[derive(Clone, Copy)]
enum Ask {
    At(i64),
    Clear,
}

/// A triggered cycle with one trigger port and one output; the trigger's topic and the
/// output's are read by subscribers of their own, which see each frame's send stamp.
struct Rig {
    _cycle: Cycle,
    _source: HyphaInputSource,
    trigger: HyphaPublisher,
    seen_trigger: Arc<HyphaSubscriber>,
    seen_output: Arc<HyphaSubscriber>,
    steps: Log<StepTime>,
    /// What the next step asks of its wake-up.
    ask: Arc<Mutex<Option<Ask>>>,
    bus: Bus,
}

/// The parameter table of the port `trigger` with a silence limit of `limit_ms`.
fn table(limit_ms: u64) -> String {
    format!("[ports.inputs.trigger]\nsilence_ms = {limit_ms}\n")
}

impl Rig {
    fn new(bus: Bus) -> Self {
        let lease = bus.lease();
        let set = lease.waitset().expect("the WaitSet");
        let (trigger_topic, trigger, seen_trigger) = bus.topic(16);
        let (_, output, seen_output) = bus.topic(16);
        let input = source(set, Some(bus.subscriber(&trigger_topic, 16)));
        let steps = Log::default();
        let ask: Arc<Mutex<Option<Ask>>> = Arc::default();
        let (kept, asked) = (Arc::clone(&steps), Arc::clone(&ask));
        let cycle = stepping(set, 0, move |step| {
            let report = step.binding(0).expect("the trigger").health.capture;
            let time = step.time;
            push(
                &kept,
                StepTime {
                    scheduled: time.scheduled_nanos,
                    now: time.callback_start_nanos,
                    stamp: time.message_stamp_nanos,
                    samples: report.sample_count,
                    at_deadline: time.at_deadline != 0,
                    stale: report.verdict == HYPHA_CYCLE_VERDICT_STALE,
                },
            );
            if let Some(ask) = asked.lock().expect("ask").take() {
                let at = match ask {
                    Ask::At(at) => Some(at),
                    Ask::Clear => None,
                };
                safe::emission_set_deadline(step.emission, at).expect("a wake-up");
            }
            step.emit(0, &[7]).expect("a message");
            CallbackAction::Continue
        });
        let index = cycle.bind(set, &input, Queued, 1).expect("an input");
        bus.trigger(set, &cycle, index, "trigger");
        cycle.output(set, output, 1);
        cycle.commit(set);
        drop(lease);
        Self { _cycle: cycle, _source: input, trigger, seen_trigger, seen_output, steps, ask, bus }
    }

    fn host(label: &str, limit_ms: u64) -> Self {
        Self::new(Bus::with_parameters(label, &table(limit_ms)))
    }

    fn simulated(label: &str, limit_ms: u64) -> Self {
        Self::new(Bus::simulated_with(label, SECOND, &table(limit_ms)))
    }

    /// Run the `WaitSet` until `count` steps ran.
    fn run_until_steps(&self, count: usize) -> Vec<StepTime> {
        let lease = self.bus.lease();
        let ran =
            run_until(lease.waitset().expect("the WaitSet"), || log(&self.steps).len() >= count);
        assert!(ran, "{count} steps did not run: {:?}", log(&self.steps));
        log(&self.steps)
    }

    /// [`Rig::run_until_steps`], then a little longer, so that a step beyond `count` shows.
    fn settle_at(&self, count: usize) -> Vec<StepTime> {
        let steps = self.run_until_steps(count);
        run(self.bus.lease().waitset().expect("the WaitSet"), 20 * MS);
        assert_eq!(log(&self.steps).len(), steps.len(), "no step beyond {count}");
        steps
    }

    /// The next step asks for a wake-up at `at`, or drops its ask for `None`.
    fn ask_for(&self, at: Option<i64>) {
        *self.ask.lock().expect("ask") = Some(at.map_or(Ask::Clear, Ask::At));
    }

    /// Send a trigger sample stamped `stamp`.
    fn fire(&self, stamp: i64) {
        send_at(&self.trigger, &[1], stamp);
    }

    /// The framework send stamp of the next frame `reader` holds.
    fn stamp_of(reader: &HyphaSubscriber) -> i64 {
        let (_, _, sent) = receive(reader).expect("a frame");
        i64::try_from(sent).expect("the stamp fits i64")
    }

    fn output_stamp(&self) -> i64 {
        Self::stamp_of(&self.seen_output)
    }

    fn trigger_stamp(&self) -> i64 {
        Self::stamp_of(&self.seen_trigger)
    }
}

#[test]
fn on_host_time_a_triggered_step_and_its_output_carry_the_wall_time_of_the_step() {
    let rig = Rig::host("step_stamp_host", LONG_LIMIT_MS);
    let before = wall_now();
    send(&rig.trigger, &[1]);
    let steps = rig.run_until_steps(1);
    let after = wall_now();
    let (trigger_sent, output_sent) = (rig.trigger_stamp(), rig.output_stamp());
    let [step] = steps[..] else { panic!("one step: {steps:?}") };
    assert_eq!(step.samples, 1, "a step of the sample: {step:?}");
    // The sample was sent after `before`, and the step read its wall time after the sample
    // was sent and before `after`.
    assert!(before <= trigger_sent && trigger_sent <= output_sent && output_sent <= after);
    // One reading: the step's `now`, its header stamp and the stamp of its frame agree.
    assert_eq!((step.now, step.stamp), (output_sent, output_sent), "{step:?}");
}

#[test]
fn on_host_time_an_output_does_not_carry_the_stamp_of_the_trigger_sample() {
    let rig = Rig::host("step_stamp_old", LONG_LIMIT_MS);
    // A sample stamped two seconds before it is sent, as a relay or a driver may stamp it.
    let before = wall_now();
    let stamped = before - 2 * SECOND;
    rig.fire(stamped);
    let steps = rig.run_until_steps(1);
    let after = wall_now();
    assert_eq!(rig.trigger_stamp(), stamped, "the sample keeps the stamp it was sent with");
    let output_sent = rig.output_stamp();
    assert!(before <= output_sent && output_sent <= after, "{before} {output_sent} {after}");
    let [step] = steps[..] else { panic!("one step: {steps:?}") };
    assert_eq!(step.now, output_sent, "{step:?}");
}

#[test]
fn on_host_time_the_scheduled_time_of_a_triggered_step_is_the_sample_on_the_monotonic_clock() {
    let rig = Rig::host("step_stamp_sched", LONG_LIMIT_MS);
    // The sample's wall age is taken back from the monotonic reading of the turn, so a sample
    // stamped two seconds ago is scheduled at least a second before now.
    let steady_before = safe::clock_steady_now_nanos();
    rig.fire(wall_now() - 2 * SECOND);
    let steps = rig.run_until_steps(1);
    let [step] = steps[..] else { panic!("one step: {steps:?}") };
    assert!(step.scheduled < steady_before - SECOND, "{step:?} before {steady_before}");
    // The step's time is the wall clock, not the schedule.
    assert_ne!(step.scheduled, step.now, "{step:?}");
}

#[test]
fn on_host_time_a_fallback_step_and_its_output_carry_the_wall_time_of_the_step() {
    let rig = Rig::host("step_stamp_fallback", 50);
    let before = wall_now();
    let steps = rig.run_until_steps(1);
    let after = wall_now();
    let output_sent = rig.output_stamp();
    let step = steps[0];
    assert_eq!(step.samples, 0, "a fallback holds no sample: {step:?}");
    assert!(before <= output_sent && output_sent <= after, "{before} {output_sent} {after}");
    assert_eq!(step.now, output_sent, "{step:?}");
}

#[test]
fn on_simulated_time_a_triggered_step_and_its_output_carry_the_trigger_send_time() {
    // The sample is sent at T = 1.005 s, then the clock is set past T: a stamp that read the
    // clock would differ from T.
    let sent_at = SECOND + 5 * NANOS;
    let rig = Rig::simulated("step_stamp_sim", LONG_LIMIT_MS);
    rig.fire(sent_at);
    set_clock(SECOND + 40 * NANOS);
    let steps = rig.run_until_steps(1);
    let [step] = steps[..] else { panic!("one step: {steps:?}") };
    assert_eq!(
        (step.samples, step.scheduled, step.now, step.stamp),
        (1, sent_at, sent_at, sent_at)
    );
    assert_eq!(rig.trigger_stamp(), sent_at);
    assert_eq!(rig.output_stamp(), sent_at, "the output carries T");
}

#[test]
fn on_simulated_time_a_fallback_step_and_its_output_carry_the_fallback_time() {
    let sent_at = SECOND + 5 * NANOS;
    let limit_ms = 100;
    let rig = Rig::simulated("step_stamp_sim_fallback", limit_ms);
    // The limit counts from the last step or the first evaluation, whichever is later, so the
    // clock is at T when the cycle is first evaluated.
    rig.fire(sent_at);
    set_clock(sent_at);
    rig.run_until_steps(1);
    assert_eq!(rig.output_stamp(), sent_at);
    // The fallback is due one limit after the last step, and runs at that time.
    let due = sent_at + i64::try_from(limit_ms).expect("ms") * NANOS;
    set_clock(due + 3 * NANOS);
    let step = rig.run_until_steps(2)[1];
    assert_eq!((step.samples, step.scheduled, step.now), (0, due, due), "{step:?}");
    assert_eq!(rig.output_stamp(), due, "the output carries the fallback time");
}

#[test]
fn on_simulated_time_a_step_asks_for_a_wake_up_and_runs_at_that_instant_with_no_sample() {
    let sent_at = SECOND + 5 * NANOS;
    let wake = sent_at + 300 * NANOS;
    let rig = Rig::simulated("step_deadline_sim", LONG_LIMIT_MS);
    rig.ask_for(Some(wake));
    rig.fire(sent_at);
    set_clock(sent_at);
    rig.settle_at(1);
    // Just before the instant nothing runs, with the limit far off.
    set_clock(wake - NANOS);
    rig.settle_at(1);
    set_clock(wake + 3 * NANOS);
    let steps = rig.settle_at(2);
    let step = steps[1];
    assert_eq!(step.samples, 0, "no sample: {step:?}");
    assert!(step.at_deadline && !step.stale, "{step:?}");
    assert_eq!((step.scheduled, step.now), (wake, wake), "{step:?}");
    assert!(!steps[0].at_deadline, "{:?}", steps[0]);
    // The request is spent: the clock far on runs no third step.
    set_clock(wake + 5 * SECOND);
    rig.settle_at(2);
}

#[test]
fn on_simulated_time_a_sample_before_the_deadline_steps_and_the_deadline_stays() {
    let first = SECOND + 5 * NANOS;
    let second = first + 100 * NANOS;
    let wake = first + 300 * NANOS;
    let rig = Rig::simulated("step_deadline_keeps", LONG_LIMIT_MS);
    rig.ask_for(Some(wake));
    rig.fire(first);
    set_clock(first);
    rig.settle_at(1);
    rig.fire(second);
    set_clock(second);
    rig.settle_at(2);
    set_clock(wake);
    let steps = rig.settle_at(3);
    assert_eq!((steps[1].samples, steps[1].at_deadline), (1, false), "{:?}", steps[1]);
    assert_eq!((steps[2].samples, steps[2].at_deadline, steps[2].now), (0, true, wake));
}

#[test]
fn on_simulated_time_a_new_request_replaces_the_old_and_a_clear_drops_it() {
    let first = SECOND + 5 * NANOS;
    let rig = Rig::simulated("step_deadline_replace", LONG_LIMIT_MS);
    // (the ask of the step, the sample's stamp and clock, the steps after it)
    let rounds = [
        (Some(Ask::At(first + 100 * NANOS)), Some(first), 1),
        // The second step moves the instant out to 400 ms after the first sample.
        (Some(Ask::At(first + 400 * NANOS)), Some(first + 50 * NANOS), 2),
        (None, None, 2),
        (None, None, 3),
        // A step that clears its request leaves none: a later sample steps, a jump does not.
        (Some(Ask::At(first + 600 * NANOS)), Some(first + 450 * NANOS), 4),
        (Some(Ask::Clear), Some(first + 500 * NANOS), 5),
        (None, None, 5),
    ];
    let clocks = [first + 300 * NANOS, first + 400 * NANOS, first + 2 * SECOND];
    let mut jumps = clocks.iter();
    for (ask, sample, count) in rounds {
        if let Some(ask) = ask {
            *rig.ask.lock().expect("ask") = Some(ask);
        }
        let clock = match sample {
            Some(stamp) => {
                rig.fire(stamp);
                stamp
            }
            None => *jumps.next().expect("a clock jump"),
        };
        set_clock(clock);
        let steps = rig.settle_at(count);
        if count == 3 {
            assert!(steps[2].at_deadline && steps[2].now == first + 400 * NANOS, "{:?}", steps[2]);
        }
    }
}

#[test]
fn on_host_time_a_step_asks_for_a_wake_up_and_runs_at_it_with_no_sample() {
    let rig = Rig::host("step_deadline_host", LONG_LIMIT_MS);
    let wake = wall_now() + 50 * NANOS;
    rig.ask_for(Some(wake));
    send(&rig.trigger, &[1]);
    let step = rig.run_until_steps(2)[1];
    assert_eq!(step.samples, 0, "{step:?}");
    assert!(step.at_deadline && !step.stale, "{step:?}");
    assert!(step.now >= wake, "the step never runs before its instant: {step:?} {wake}");
}

#[test]
fn on_simulated_time_a_deadline_in_the_past_runs_at_the_next_turn_at_the_time_of_the_step() {
    let sent_at = SECOND + 5 * NANOS;
    let rig = Rig::simulated("step_deadline_past", LONG_LIMIT_MS);
    rig.ask_for(Some(SECOND));
    rig.fire(sent_at);
    set_clock(sent_at);
    let step = rig.settle_at(2)[1];
    assert!(step.at_deadline && step.samples == 0, "{step:?}");
    assert_eq!(step.now, sent_at, "a step time never goes back: {step:?}");
}

/// What one step of a newest-only input saw: its newest value, its samples, and the
/// samples the input passed on purpose in the step and in total.
type NewestSeen = (Option<u8>, usize, u64, u64);

/// A cycle of `period_nanos` (zero: triggered) with one input bound in `mode` on a topic
/// faster than its step: the first step sends `backlog` before it returns. The samples
/// queue 8 deep, as an `Arrivals` port's `perStep()` does.
fn newest_only(
    label: &str,
    mode: HyphaCycleInputMode,
    period_nanos: u64,
    backlog: Vec<u8>,
    first: Option<u8>,
) -> Vec<NewestSeen> {
    let bus = Bus::with_parameters(label, &table(LONG_LIMIT_MS));
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, publisher, subscriber) = bus.topic(8);
    let publisher = Arc::new(publisher);
    let input = source(set, Some(subscriber));
    let steps: Log<NewestSeen> = Log::default();
    let (kept, sender) = (Arc::clone(&steps), Arc::clone(&publisher));
    let mut backlog = Some(backlog);
    let cycle = stepping(set, period_nanos, move |step| {
        let view = step.binding(0).expect("the input");
        let report = view.health.capture;
        let newest = step.samples(0).last().map(|newest| value_of(newest));
        push(
            &kept,
            (
                newest,
                report.sample_count,
                report.work_limit_drops,
                view.health.work_limit_drops_total,
            ),
        );
        for value in backlog.take().unwrap_or_default() {
            send(&sender, &sample(value));
        }
        CallbackAction::Continue
    });
    let index = cycle.bind(set, &input, mode, 8).expect("an input");
    if period_nanos == 0 {
        bus.trigger(set, &cycle, index, "trigger");
    }
    cycle.commit(set);
    if let Some(value) = first {
        send(&publisher, &sample(value));
    }
    assert!(run_until(set, || log(&steps).len() >= 2));
    // A little longer, so that a step too many would show.
    run(set, 30 * MS);
    log(&steps)
}

#[test]
fn a_newest_only_input_steps_on_the_newest_sample_a_slow_step_left_behind() {
    // A trigger: the step of 1 sends 2..5, and the next step holds only 5. The three samples
    // passed for the newest are counted, on the step that passed them and in the input's
    // cumulative count, which ~/state adds to its `dropped`.
    let steps = newest_only("newest_trigger", Newest, 0, vec![2, 3, 4, 5], Some(1));
    assert_eq!(steps, [(Some(1), 1, 0, 0), (Some(5), 1, 3, 3)]);
    // An input of a 20 ms cycle: the first step runs on an empty input and sends the
    // backlog; a later one finds it.
    let steps = newest_only("newest_rate", Newest, 20 * MS, vec![2, 3, 4, 5], None);
    let found = steps.iter().find(|step| step.1 > 0).expect("a step found the backlog");
    assert_eq!(*found, (Some(5), 1, 3, 3), "{steps:?}");
    assert!(steps.iter().all(|step| step.1 <= 1), "{steps:?}");
}
