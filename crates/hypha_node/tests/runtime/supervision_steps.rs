//! The supervision a step reads of its input on simulated time: silence, stagnation, the
//! fault a step ignores, a sample it rejects, and the log line of each transition. The
//! supervision rules are tested in `hypha_cycle` (`tests/input_supervision.rs`), the port
//! tables in `hypha_cycle` (`tests/port_limits.rs`).
#![expect(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    reason = "a test asserts on known values and fails loudly"
)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use hypha_node::cycle::{HYPHA_FAULT_STAGNANT, HYPHA_FAULT_STALE, HyphaSupervisionReport};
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
    report: HyphaSupervisionReport,
}

/// What the step applies before it reports, set by the test between slices.
#[derive(Default)]
struct Flags {
    alive: Mutex<Option<u64>>,
    /// Applied once, then cleared.
    ignore: AtomicBool,
    /// Applied once, then cleared.
    restore: AtomicBool,
    /// Rejects the held sample once, then cleared.
    reject: AtomicBool,
}

/// A node on simulated time with one supervised `Latest` input `speed` whose table holds
/// `limits`, read by a 10 ms cycle.
#[cfg_attr(
    not(feature = "log-engine"),
    expect(dead_code, reason = "the log case alone reads the name and the topic")
)]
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
            for (flag, ignored) in [(&applied.ignore, true), (&applied.restore, false)] {
                if flag.swap(false, Ordering::SeqCst) {
                    safe::image_set_ignored(step.image, 0, ignored).expect("an override");
                }
            }
            if applied.reject.swap(false, Ordering::SeqCst) {
                let held = safe::image_held(step.image, 0).expect("a held sample");
                safe::image_reject_sample(step.image, 0, held.sequence).expect("a rejection");
            }
            // An unknown binding is refused by every image call.
            let refused = [
                step.binding(99).map(drop),
                safe::image_alive(step.image, 99, 0),
                safe::image_set_ignored(step.image, 99, true),
            ];
            assert_eq!(refused, [Err(Error::InvalidArgument); 3]);
            let view = step.binding(0).expect("the input");
            let start = step.time.callback_start_nanos;
            push(
                &kept,
                Tick { start, received: view.held.received_total, report: view.supervision },
            );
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

    /// `(faults, ignored)` of the cycle's own report of its input, read between steps.
    fn binding(&self) -> (u32, u8) {
        let report = self.cycle.binding(0).supervision;
        (report.faults, report.ignored)
    }

    /// `(silence, stagnation, ignored)` of the node introspection's row of the input.
    fn introspected(&self) -> (u64, u64, bool) {
        let rows = safe::node_introspect(&self.bus.node).input_bindings;
        let row = rows.into_iter().find(|row| row.index == 0).expect("the input's row");
        (row.silence_nanos, row.stagnation_nanos, row.ignored)
    }
}

fn last_has(fault: u32) -> impl Fn(&[Tick]) -> bool {
    move |ticks| ticks.last().is_some_and(|tick| tick.report.faults & fault != 0)
}

#[test]
fn the_image_report_follows_silence_stagnation_and_the_ignored_flag() {
    let mut rig = Rig::new("sup_report", "silence_ms = 100\nstagnation_ms = 300\n");
    assert_eq!(rig.introspected(), (100_000_000, 300_000_000, false));
    // Staleness: no sample has arrived, so the report turns stale past the limit.
    assert!(rig.slices_until(|_| {}, last_has(HYPHA_FAULT_STALE)), "never silent");
    assert_eq!(rig.binding(), (HYPHA_FAULT_STALE, 0), "the cycle answers with the same report");
    let ticks = log(&rig.ticks);
    let silent_at = ticks.iter().position(|tick| tick.report.faults & HYPHA_FAULT_STALE != 0);
    let silent_at = silent_at.expect("a silent tick");
    assert!(ticks[silent_at].start - ticks[0].start > SILENCE_NANOS);
    assert!(ticks[silent_at - 1].start - ticks[0].start <= SILENCE_NANOS);

    // A sample clears silence in the same iteration that accepts it.
    rig.send();
    assert!(rig.slices_until(|_| {}, |ticks| ticks.iter().any(|tick| tick.received > 0)));
    let ticks = log(&rig.ticks);
    let accepted = ticks.iter().position(|tick| tick.received > 0).expect("an accepting tick");
    assert_eq!(ticks[accepted].report.faults & HYPHA_FAULT_STALE, 0, "accepting clears silence");
    assert_ne!(ticks[accepted - 1].report.faults & HYPHA_FAULT_STALE, 0);

    // Stagnation: samples keep arriving, but the alive counter does not change.
    let alive_from = ticks.last().map_or(0, |tick| tick.start);
    *rig.flags.alive.lock().expect("alive") = Some(7);
    assert!(rig.slices_until(Rig::send, last_has(HYPHA_FAULT_STAGNANT)), "never stagnant");
    let last = *log(&rig.ticks).last().expect("a stagnant tick");
    assert_eq!(last.report.faults & HYPHA_FAULT_STALE, 0, "samples keep the input from silence");
    assert!(last.start - alive_from >= STAGNATION_NANOS);

    // Ignoring sets the flag and keeps the fault bits; the runtime keeps the override after
    // the step that set it.
    rig.flags.ignore.store(true, Ordering::SeqCst);
    let ignored = |ticks: &[Tick]| ticks.last().is_some_and(|tick| tick.report.ignored == 1);
    assert!(rig.slices_until(Rig::send, ignored), "the flag never reached the report");
    assert_eq!(rig.introspected(), (100_000_000, 300_000_000, true));
    for _ in 0..3 {
        rig.send();
        rig.slice();
    }
    let later = *log(&rig.ticks).last().expect("a later tick");
    assert_eq!(later.report.ignored, 1, "the runtime keeps the override after the step");
    assert_ne!(later.report.faults & HYPHA_FAULT_STAGNANT, 0, "ignoring keeps the fault bits");
    assert_eq!(rig.binding(), (later.report.faults, 1));

    rig.flags.restore.store(true, Ordering::SeqCst);
    let restored = |ticks: &[Tick]| ticks.last().is_some_and(|tick| tick.report.ignored == 0);
    assert!(rig.slices_until(Rig::send, restored));
    assert_eq!(rig.introspected(), (100_000_000, 300_000_000, false));
    let faults = log(&rig.ticks).last().map_or(0, |tick| tick.report.faults);
    assert_eq!(rig.binding(), (faults, 0));
}

#[test]
fn stagnation_waits_for_its_limit_and_restarts_on_a_changed_alive_value() {
    // The silence limit is long: a sample reaches every slice.
    let mut rig = Rig::new("sup_restart", "silence_ms = 1000\nstagnation_ms = 300\n");
    // The first step sets alive 7, and the stagnation limit counts from it.
    *rig.flags.alive.lock().expect("alive") = Some(7);
    assert!(rig.slices_until(Rig::send, last_has(HYPHA_FAULT_STAGNANT)), "never stagnant");
    let ticks = log(&rig.ticks);
    let stagnant = ticks.iter().position(|tick| tick.report.faults & HYPHA_FAULT_STAGNANT != 0);
    let stagnant = stagnant.expect("a stagnant tick");
    assert!(ticks[stagnant].start - ticks[0].start >= STAGNATION_NANOS);
    assert_eq!(ticks[stagnant - 1].report.faults & HYPHA_FAULT_STAGNANT, 0, "one tick before");
    assert!(ticks[stagnant - 1].start - ticks[0].start < STAGNATION_NANOS);
    // A changed alive value clears stagnation at once and restarts its limit.
    let changed_at = ticks.len();
    *rig.flags.alive.lock().expect("alive") = Some(8);
    assert!(rig.slices_until(Rig::send, |ticks| ticks.len() > changed_at));
    let changed = log(&rig.ticks)[changed_at];
    assert_eq!(changed.report.faults & HYPHA_FAULT_STAGNANT, 0, "a changed value clears it");
    assert!(rig.slices_until(Rig::send, last_has(HYPHA_FAULT_STAGNANT)), "never stagnant again");
    let last = *log(&rig.ticks).last().expect("a stagnant tick");
    assert!(last.start - changed.start >= STAGNATION_NANOS);
}

/// One supervised input through every fault transition: the log holds one line each. A
/// process takes one `[log]` table, and no other case of this binary declares one.
#[cfg(feature = "log-engine")]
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
    let silent = last_has(HYPHA_FAULT_STALE);
    let ignored = |ticks: &[Tick]| ticks.last().is_some_and(|tick| tick.report.ignored != 0);
    let recovered = |ticks: &[Tick]| ticks.last().is_some_and(|tick| tick.report.faults == 0);
    assert!(rig.slices_until(|_| {}, &silent), "silence never started");
    rig.flags.ignore.store(true, Ordering::SeqCst);
    assert!(rig.slices_until(|_| {}, ignored), "the override never applied");
    assert!(rig.slices_until(Rig::send, recovered), "a sample never recovered it");
    assert!(rig.slices_until(|_| {}, &silent), "silence never started again");
    rig.flags.restore.store(true, Ordering::SeqCst);
    assert!(rig.slices_until(|_| {}, |ticks| !ignored(ticks)), "the override never left");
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
    let lines = [
        ("WARN", "fault is ignored"),
        ("INFO", "is usable"),
        ("WARN", "fault counts again"),
        ("INFO", "is usable again"),
    ];
    for (level, message) in lines {
        let message = format!("hypha: {subject} {message}");
        assert_eq!(
            count(level, &|line: &str| line.ends_with(&message)),
            1,
            "`{message}` in {text}"
        );
    }
    // Every supervision line names the subject. No other line may.
    assert_eq!(text.lines().filter(|line| line.contains(&subject)).count(), 6, "{text}");
}

#[test]
fn a_rejection_reaches_the_cycle_report_and_steps_that_call_nothing_keep_it() {
    let mut rig = Rig::new("sup_reject", "silence_ms = 1000\n");
    rig.send();
    assert!(rig.slices_until(|_| {}, |ticks| ticks.iter().any(|tick| tick.received > 0)));
    assert_eq!(rig.cycle.binding(0).held.has_held, 1, "the step holds the sample");
    let flags = Arc::clone(&rig.flags);
    flags.reject.store(true, Ordering::SeqCst);
    let rejected = |_: &[Tick]| !flags.reject.load(Ordering::SeqCst);
    assert!(rig.slices_until(|_| {}, rejected), "the step never ran");
    assert_eq!(rig.cycle.binding(0).held.has_held, 0, "the runtime applies the rejection");
    for _ in 0..3 {
        rig.slice();
    }
    assert_eq!(rig.cycle.binding(0).held.has_held, 0, "a step that calls nothing keeps it");
}
