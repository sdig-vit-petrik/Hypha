//! The supervision a step reads of its input on simulated time: silence, stagnation, a
//! sample it rejects, and the log line of each transition. The
//! supervision rules are tested in `hypha_cycle` (`tests/input_supervision.rs`), the port
//! tables in `hypha_cycle` (`tests/port_limits.rs`).
#![expect(
    clippy::arithmetic_side_effects,
    reason = "test step counts and timestamps are small known constants"
)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use hypha_node::cycle::InputCapture;
use hypha_node::safe::{self, CallbackAction, Error, HyphaInputSource, HyphaPublisher};

use crate::common::step::push;
use crate::common::{Bus, Cycle, Log, MS, log, run, send, set_clock, source, try_stepping};

use hypha_node::cycle::HyphaCycleInputMode::Latest;

const SILENCE_NANOS: i64 = 100_000_000;
const STAGNATION_NANOS: i64 = 300_000_000;

/// One step's image report of its input.
#[derive(Debug, Clone, Copy)]
struct Tick {
    start: i64,
    received: u64,
    faults: u32,
}

/// What the step applies before it reports, set by the test between slices.
#[derive(Default)]
struct Flags {
    alive: Mutex<Option<u64>>,
    /// Rejects the held sample once, then cleared.
    reject: AtomicBool,
}

/// A node on simulated time with one supervised `Latest` input `speed` whose table holds
/// `limits`, read by a 10 ms cycle.
struct Rig {
    publisher: HyphaPublisher,
    cycle: Cycle,
    /// The cycle's name and the input's topic, as the log lines name them.
    name: String,
    topic: String,
    _source: HyphaInputSource,
    ticks: Log<Tick>,
    flags: Arc<Flags>,
    now: i64,
    bus: Bus,
}

impl Rig {
    fn new(label: &str, limits: &str) -> Self {
        let table = format!("[ports.inputs.speed]\ntopic = \"/speed\"\n{limits}");
        let bus = Bus::simulated_with(label, 1_000_000_000, &table);
        let lease = bus.lease();
        let set = lease.waitset().expect("the WaitSet");
        let (topic, publisher, subscriber) = bus.topic(4);
        let input = source(set, Some(subscriber));
        let (ticks, flags) = (Log::default(), Arc::new(Flags::default()));
        let (kept, applied) = (Arc::clone(&ticks), Arc::clone(&flags));
        let name = hypha_testkit::unique_name("sup_cycle");
        let cycle = try_stepping(set, &name, 10 * MS, move |step| {
            if let Some(value) = *applied.alive.lock().expect("alive") {
                safe::image_alive(step.image, 0, value).expect("an alive value");
            }
            if applied.reject.swap(false, Ordering::SeqCst) {
                let held = safe::image_held(step.image, 0).expect("a held sample");
                safe::image_reject_sample(step.image, 0, held.sequence).expect("a rejection");
            }
            // An unknown binding is refused by every image call.
            let refused = [step.binding(99).map(drop), safe::image_alive(step.image, 99, 0)];
            assert_eq!(refused, [Err(Error::InvalidArgument); 2]);
            let capture = step.binding(0).expect("the input").capture.unwrap_or_default();
            let start = step.time.callback_start_nanos;
            push(&kept, Tick { start, received: capture.received_total, faults: faults(&capture) });
            CallbackAction::Continue
        })
        .expect("a cycle");
        cycle.bind(set, &input, Latest, 1).expect("an input");
        let stagnation = limits.contains("stagnation_ms");
        bus.supervise(set, &cycle, 0, "speed", (true, stagnation)).expect("the limits");
        cycle.commit(set);
        drop(lease);
        let now = 1_000_000_000;
        Self { publisher, cycle, name, topic, _source: input, ticks, flags, now, bus }
    }

    /// Run slices of 10 ms of simulated time until `done` holds, at most 300; `before` runs
    /// before each slice.
    fn slices_until(
        &mut self,
        mut before: impl FnMut(&Self),
        done: impl Fn(&[Tick]) -> bool,
    ) -> bool {
        for _ in 0..300 {
            if done(&log(&self.ticks)) {
                return true;
            }
            before(self);
            self.slice();
        }
        done(&log(&self.ticks))
    }

    /// Move simulated time on by 10 ms and run the `WaitSet` for it.
    fn slice(&mut self) {
        self.now += 10_000_000;
        set_clock(self.now);
        run(self.bus.lease().waitset().expect("the WaitSet"), 10 * MS);
    }

    fn send(&self) {
        send(&self.publisher, &[1]);
    }

    /// The faults of the cycle's own report of its input, read between steps.
    fn binding(&self) -> u32 {
        faults(&self.cycle.binding(0).capture.unwrap_or_default())
    }
}

/// The test's own bit mask of a capture: late and stagnant, as one number to compare.
const FAULT_STALE: u32 = 1;
const FAULT_STAGNANT: u32 = 2;

fn faults(capture: &InputCapture) -> u32 {
    (if capture.late { FAULT_STALE } else { 0 })
        | (if capture.stagnant { FAULT_STAGNANT } else { 0 })
}

fn last_has(fault: u32) -> impl Fn(&[Tick]) -> bool {
    move |ticks| ticks.last().is_some_and(|tick| tick.faults & fault != 0)
}

#[test]
fn the_image_report_follows_silence_and_stagnation() {
    let mut rig = Rig::new("sup_report", "silence_ms = 100\nstagnation_ms = 300\n");
    // Staleness: no sample has arrived, so the report turns stale past the limit.
    assert!(rig.slices_until(|_| {}, last_has(FAULT_STALE)), "never silent");
    assert_eq!(rig.binding(), FAULT_STALE, "the cycle answers with the same report");
    let ticks = log(&rig.ticks);
    let silent_at = ticks.iter().position(|tick| tick.faults & FAULT_STALE != 0);
    let silent_at = silent_at.expect("a silent tick");
    assert!(ticks[silent_at].start - ticks[0].start > SILENCE_NANOS);
    assert!(ticks[silent_at - 1].start - ticks[0].start <= SILENCE_NANOS);

    // A sample clears silence in the same iteration that accepts it.
    rig.send();
    assert!(rig.slices_until(|_| {}, |ticks| ticks.iter().any(|tick| tick.received > 0)));
    let ticks = log(&rig.ticks);
    let accepted = ticks.iter().position(|tick| tick.received > 0).expect("an accepting tick");
    assert_eq!(ticks[accepted].faults & FAULT_STALE, 0, "accepting clears silence");
    assert_ne!(ticks[accepted - 1].faults & FAULT_STALE, 0);

    // Stagnation: samples keep arriving, but the alive counter does not change.
    let alive_from = ticks.last().map_or(0, |tick| tick.start);
    *rig.flags.alive.lock().expect("alive") = Some(7);
    assert!(rig.slices_until(Rig::send, last_has(FAULT_STAGNANT)), "never stagnant");
    let last = *log(&rig.ticks).last().expect("a stagnant tick");
    assert_eq!(last.faults & FAULT_STALE, 0, "samples keep the input from silence");
    assert!(last.start - alive_from > STAGNATION_NANOS);
    assert_eq!(rig.binding(), last.faults);
}

#[test]
fn stagnation_waits_for_its_limit_and_restarts_on_a_changed_alive_value() {
    // The silence limit is long: a sample reaches every slice.
    let mut rig = Rig::new("sup_restart", "silence_ms = 1000\nstagnation_ms = 300\n");
    // The first step sets alive 7, and the stagnation limit counts from it.
    *rig.flags.alive.lock().expect("alive") = Some(7);
    assert!(rig.slices_until(Rig::send, last_has(FAULT_STAGNANT)), "never stagnant");
    let ticks = log(&rig.ticks);
    let stagnant = ticks.iter().position(|tick| tick.faults & FAULT_STAGNANT != 0);
    let stagnant = stagnant.expect("a stagnant tick");
    assert!(ticks[stagnant].start - ticks[0].start > STAGNATION_NANOS);
    assert_eq!(ticks[stagnant - 1].faults & FAULT_STAGNANT, 0, "one tick before");
    assert!(ticks[stagnant - 1].start - ticks[0].start <= STAGNATION_NANOS);
    // A changed alive value clears stagnation at once and restarts its limit.
    let changed_at = ticks.len();
    *rig.flags.alive.lock().expect("alive") = Some(8);
    assert!(rig.slices_until(Rig::send, |ticks| ticks.len() > changed_at));
    let changed = log(&rig.ticks)[changed_at];
    assert_eq!(changed.faults & FAULT_STAGNANT, 0, "a changed value clears it");
    assert!(rig.slices_until(Rig::send, last_has(FAULT_STAGNANT)), "never stagnant again");
    let last = *log(&rig.ticks).last().expect("a stagnant tick");
    assert!(last.start - changed.start > STAGNATION_NANOS);
}

/// One supervised input through every fault transition: the log holds one line each. A
/// process takes one `[log]` table, and no other case of this binary declares one.
#[test]
fn the_log_records_each_supervision_transition_once() {
    let dir = std::env::temp_dir().join(hypha_testkit::unique_name("sup_log"));
    std::fs::create_dir_all(&dir).expect("the log directory");
    let file = dir.join("supervision.log");
    let sink = format!(
        "[log]\nconsole = false\n[log.sink.main]\npath = \"{}\"\nlevel = \"info\"\n\n",
        file.display()
    );
    let mut rig = Rig::new("sup_log", &format!("silence_ms = 100\n{sink}"));
    let silent = last_has(FAULT_STALE);
    let recovered = |ticks: &[Tick]| ticks.last().is_some_and(|tick| tick.faults == 0);
    assert!(rig.slices_until(|_| {}, &silent), "silence never started");
    assert!(rig.slices_until(Rig::send, recovered), "a sample never recovered it");
    assert!(rig.slices_until(|_| {}, &silent), "silence never started again");
    assert!(rig.slices_until(Rig::send, recovered), "a sample never recovered it");
    let (cycle, topic) = (rig.name.clone(), rig.topic.clone());
    drop(rig);

    let text = std::fs::read_to_string(&file).expect("the sink file");
    let subject = format!("cycle '{cycle}' input 'speed' ({topic})");
    let count = |level: &str, matches: &dyn Fn(&str) -> bool| {
        let tag = format!("[{level}]");
        text.lines().filter(|line| line.contains(&tag) && matches(line.trim_end())).count()
    };
    // The lines that carry an age match by their start; the others whole.
    for start in ["never arrived: no sample for ", "is stale: newest sample is "] {
        let start = format!("hypha: {subject} {start}");
        let aged = |line: &str| {
            line.contains(&start)
                && (line.ends_with(" ms old, silence_ms = 100")
                    || line.ends_with(" ms, silence_ms = 100"))
        };
        assert_eq!(count("WARN", &aged), 1, "`{start}` in {text}");
    }
    let lines = [("INFO", "is usable"), ("INFO", "is usable again")];
    for (level, message) in lines {
        let message = format!("hypha: {subject} {message}");
        assert_eq!(
            count(level, &|line: &str| line.ends_with(&message)),
            1,
            "`{message}` in {text}"
        );
    }
    // Every supervision line names the subject. No other line may.
    assert_eq!(text.lines().filter(|line| line.contains(&subject)).count(), 4, "{text}");
}

#[test]
fn a_rejection_reaches_the_cycle_report_and_steps_that_call_nothing_keep_it() {
    let mut rig = Rig::new("sup_reject", "silence_ms = 1000\n");
    rig.send();
    assert!(rig.slices_until(|_| {}, |ticks| ticks.iter().any(|tick| tick.received > 0)));
    assert!(
        rig.cycle.binding(0).capture.unwrap_or_default().held_sequence.is_some(),
        "the step holds the sample"
    );
    let flags = Arc::clone(&rig.flags);
    flags.reject.store(true, Ordering::SeqCst);
    let rejected = |_: &[Tick]| !flags.reject.load(Ordering::SeqCst);
    assert!(rig.slices_until(|_| {}, rejected), "the step never ran");
    assert!(
        rig.cycle.binding(0).capture.unwrap_or_default().held_sequence.is_none(),
        "the runtime applies the rejection"
    );
    for _ in 0..3 {
        rig.slice();
    }
    assert!(
        rig.cycle.binding(0).capture.unwrap_or_default().held_sequence.is_none(),
        "a step that calls nothing keeps it"
    );
}
