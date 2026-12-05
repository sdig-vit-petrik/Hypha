//! What the node refuses when a cycle is created, bound, configured and committed, and while
//! its `WaitSet` runs. The trigger rules of one capture are tested in `hypha_cycle`
//! (`tests/trigger_capture.rs`) and the port tables in `hypha_cycle` (`tests/port_limits.rs`).

use std::sync::{Arc, Mutex};

use hypha_node::cycle::{HyphaCycleBindingOptions, HyphaCycleInputMode};
use hypha_node::safe::{
    self, CallbackAction, Error, HyphaWaitSet, SampleDelivery, SubscriptionHandler,
};

use crate::common::{Bus, Cycle, MS, cycle, run, send, source, try_cycle};

use HyphaCycleInputMode::{Latest, Newest, Queued};

/// What a row does on a fresh node whose parameter file is its table.
type Act = fn(&Bus, &HyphaWaitSet) -> Result<(), Error>;

fn continues(_: u64) -> CallbackAction {
    CallbackAction::Continue
}

/// A cycle with one queued input on a fresh topic, its binding index, and its period.
fn with_input(
    bus: &Bus,
    set: &HyphaWaitSet,
    period: u64,
    mode: HyphaCycleInputMode,
) -> (Cycle, u32) {
    let (_, _, subscriber) = bus.topic(4);
    let input = source(set, Some(subscriber));
    let cycle = cycle(set, period);
    let index = cycle.bind(set, &input, mode, 1).expect("an input");
    (cycle, index)
}

/// A triggered cycle whose one input is a trigger with the port `trigger`'s table.
fn triggered(bus: &Bus, set: &HyphaWaitSet, period: u64) -> Result<Cycle, Error> {
    let (cycle, index) = with_input(bus, set, period, Queued);
    bus.supervise(set, &cycle, index, "trigger", (true, false)).map_err(|(error, _)| error)?;
    safe::cycle_set_trigger(set, cycle.id, index)?;
    Ok(cycle)
}

/// A class-based cycle committed against its `[cycle]` table.
fn class_based(set: &HyphaWaitSet, class: bool) -> Result<(), Error> {
    let cycle = cycle(set, 10 * MS);
    safe::cycle_set_class_based(set, cycle.id, class)?;
    safe::cycle_commit(set, cycle.id)
}

const TRIGGER: &str = "[ports.inputs.trigger]\nsilence_ms = 100\n";

/// A row: its name, the node's parameter table, what it does, and what that gives.
type Case = (&'static str, &'static str, Act, Result<(), Error>);

/// Run each case on a fresh node whose parameter file is its table.
fn check(cases: &[Case]) {
    for (case, table, act, expected) in cases {
        let bus = Bus::with_parameters("rules", table);
        let lease = bus.lease();
        let set = lease.waitset().expect("the WaitSet");
        assert_eq!(act(&bus, set), *expected, "{case}");
    }
}

#[test]
fn a_cycle_is_created_with_a_unique_name_and_a_period_in_range() {
    use Error::{InvalidArgument, InvalidState};
    let cases: [Case; 6] = [
        (
            "a period past i64::MAX",
            "",
            |_, set| try_cycle(set, "c", u64::MAX, continues).map(drop),
            Err(InvalidArgument),
        ),
        (
            "an empty name",
            "",
            |_, set| try_cycle(set, "", 10 * MS, continues).map(drop),
            Err(InvalidArgument),
        ),
        (
            "a name another cycle holds",
            "",
            |_, set| {
                try_cycle(set, "c", 10 * MS, continues)?;
                try_cycle(set, "c", 10 * MS, continues).map(drop)
            },
            Err(InvalidArgument),
        ),
        (
            "a destroyed cycle frees its name",
            "",
            |_, set| {
                let first = try_cycle(set, "c", 10 * MS, continues)?;
                safe::cycle_destroy(set, first.id)?;
                try_cycle(set, "c", 10 * MS, continues).map(drop)
            },
            Ok(()),
        ),
        (
            "a second commit",
            "",
            |_, set| {
                let cycle = cycle(set, 10 * MS);
                safe::cycle_commit(set, cycle.id)?;
                safe::cycle_commit(set, cycle.id)
            },
            Err(InvalidState),
        ),
        (
            "a period of zero is a triggered cycle",
            "",
            |_, set| try_cycle(set, "c", 0, continues).map(drop),
            Ok(()),
        ),
    ];
    check(&cases);
}

#[test]
fn an_input_or_output_binding_refuses_what_the_cycle_cannot_run() {
    use Error::{InvalidArgument, InvalidState, ResourceLimit};
    let cases: [Case; 7] = [
        (
            "an unknown input mode",
            "",
            |_, set| {
                let cycle = cycle(set, 10 * MS);
                let mode = HyphaCycleBindingOptions {
                    mode: u32::MAX,
                    max_samples_per_iteration: 1,
                    optional: 0,
                };
                safe::cycle_bind_input(set, cycle.id, &source(set, None), &mode).map(drop)
            },
            Err(InvalidArgument),
        ),
        (
            "a newest input that keeps no sample",
            "",
            |_, set| cycle(set, 0).bind(set, &source(set, None), Newest, 0).map(drop),
            Err(InvalidArgument),
        ),
        (
            "an input bound after the commit",
            "",
            |_, set| {
                let cycle = cycle(set, 10 * MS);
                safe::cycle_commit(set, cycle.id)?;
                cycle.bind(set, &source(set, None), Latest, 1).map(drop)
            },
            Err(InvalidState),
        ),
        (
            "a source of another node's WaitSet",
            "",
            |_, set| {
                let peer = Bus::peer("peer");
                let lease = peer.lease();
                let (_, _, subscriber) = peer.topic(4);
                let foreign = source(lease.waitset()?, Some(subscriber));
                cycle(set, 10 * MS).bind(set, &foreign, Latest, 1).map(drop)
            },
            Err(InvalidArgument),
        ),
        (
            "an output of no message a step",
            "",
            |bus, set| {
                let (_, publisher, _) = bus.topic(4);
                let cycle = cycle(set, 10 * MS);
                safe::cycle_bind_output(set, cycle.id, Box::new(publisher), 0)
                    .map(drop)
                    .map_err(|(error, _)| error)
            },
            Err(InvalidArgument),
        ),
        (
            "an output whose publisher lends fewer loans than its messages",
            "",
            |bus, set| {
                let publisher = bus.publisher("/short", 0, 2);
                let cycle = cycle(set, 10 * MS);
                safe::cycle_bind_output(set, cycle.id, Box::new(publisher), 3)
                    .map(drop)
                    .map_err(|(error, _)| error)
            },
            Err(ResourceLimit),
        ),
        (
            "a binding view of an unknown binding",
            "",
            |_, set| {
                let cycle = cycle(set, 10 * MS);
                safe::cycle_commit(set, cycle.id)?;
                cycle.try_binding(99).map(drop)
            },
            Err(InvalidArgument),
        ),
    ];
    check(&cases);
}

#[test]
fn an_output_binds_only_to_a_cycle_the_set_holds_and_a_publisher_of_its_node() {
    use Error::InvalidArgument;
    let cases: [Case; 2] = [
        (
            "an output of a cycle the WaitSet no longer holds",
            "",
            |bus, set| {
                let (_, publisher, _) = bus.topic(4);
                let gone = cycle(set, 10 * MS);
                safe::cycle_destroy(set, gone.id)?;
                safe::cycle_bind_output(set, gone.id, Box::new(publisher), 1)
                    .map(drop)
                    .map_err(|(error, _)| error)
            },
            Err(InvalidArgument),
        ),
        (
            "an output whose publisher belongs to another node",
            "",
            |_, set| {
                let peer = Bus::peer("peer");
                let (_, foreign, _) = peer.topic(4);
                let cycle = cycle(set, 10 * MS);
                safe::cycle_bind_output(set, cycle.id, Box::new(foreign), 1)
                    .map(drop)
                    .map_err(|(error, _)| error)
            },
            Err(InvalidArgument),
        ),
    ];
    check(&cases);
}

#[test]
fn a_trigger_needs_a_queued_binding_and_a_cycle_without_a_rate() {
    use Error::{InvalidArgument, InvalidState};
    let cases: [Case; 7] = [
        (
            "a triggered cycle without a trigger",
            "",
            |bus, set| {
                let (cycle, _) = with_input(bus, set, 0, Queued);
                safe::cycle_commit(set, cycle.id)
            },
            Err(InvalidArgument),
        ),
        (
            "a trigger on an unknown binding",
            "",
            |bus, set| {
                let (cycle, _) = with_input(bus, set, 0, Queued);
                safe::cycle_set_trigger(set, cycle.id, 5)
            },
            Err(InvalidArgument),
        ),
        (
            "a trigger on a latest binding",
            "",
            |bus, set| {
                let (cycle, index) = with_input(bus, set, 0, Latest);
                safe::cycle_set_trigger(set, cycle.id, index)
            },
            Err(InvalidArgument),
        ),
        (
            "a trigger set after the commit",
            "",
            |bus, set| {
                let (cycle, index) = with_input(bus, set, 10 * MS, Queued);
                safe::cycle_commit(set, cycle.id)?;
                safe::cycle_set_trigger(set, cycle.id, index)
            },
            Err(InvalidState),
        ),
        (
            "a trigger without a silence limit",
            "",
            |bus, set| {
                let (cycle, index) = with_input(bus, set, 0, Queued);
                safe::cycle_set_trigger(set, cycle.id, index)?;
                safe::cycle_commit(set, cycle.id)
            },
            Ok(()),
        ),
        (
            "a trigger with a silence limit",
            TRIGGER,
            |bus, set| safe::cycle_commit(set, triggered(bus, set, 0)?.id),
            Ok(()),
        ),
        (
            "a trigger on a cycle with a rate",
            TRIGGER,
            |bus, set| {
                let refused = safe::cycle_commit(set, triggered(bus, set, 10 * MS)?.id);
                let reason = safe::last_error();
                assert!(reason.contains("a rate and a trigger exclude each other"), "{reason}");
                refused
            },
            Err(InvalidArgument),
        ),
    ];
    check(&cases);
}

#[test]
fn a_class_based_cycle_reads_its_rate_from_the_cycle_table() {
    use Error::{InvalidArgument, InvalidState};
    let cases: [Case; 6] = [
        (
            "a class rate of 10 Hz",
            "[cycle]\nrate_hz = 10\n",
            |_, set| class_based(set, true),
            Ok(()),
        ),
        (
            "a class rate of 2.5 Hz",
            "[cycle]\nrate_hz = 2.5\n",
            |_, set| class_based(set, true),
            Ok(()),
        ),
        (
            "a class rate of zero",
            "[cycle]\nrate_hz = 0\n",
            |_, set| class_based(set, true),
            Err(InvalidArgument),
        ),
        (
            "an unknown key of the cycle table",
            "[cycle]\narrival_budget = 3\n",
            |_, set| class_based(set, true),
            Err(InvalidArgument),
        ),
        (
            "a cycle that is not class-based reads no table",
            "[cycle]\nrate_hz = 0\n",
            |_, set| class_based(set, false),
            Ok(()),
        ),
        (
            "a class change after the commit",
            "",
            |_, set| {
                let cycle = cycle(set, 10 * MS);
                safe::cycle_commit(set, cycle.id)?;
                safe::cycle_set_class_based(set, cycle.id, true)
            },
            Err(InvalidState),
        ),
    ];
    check(&cases);
}

#[test]
fn a_class_rate_must_be_a_positive_number() {
    for value in ["-1.0", "\"fast\""] {
        let bus = Bus::with_parameters("class_rate", &format!("[cycle]\nrate_hz = {value}\n"));
        let lease = bus.lease();
        let set = lease.waitset().expect("the WaitSet");
        assert_eq!(class_based(set, true), Err(Error::InvalidArgument), "{value}");
    }
}

/// What a supervision bind gave: the attached flag, or the refusal and a part of its reason.
type Bound = Result<Option<u8>, (Error, &'static str)>;

/// A case of the supervision bind: its name, the `speed` table, the port name, the checks
/// it declares (silence, stagnation), whether the input is wired, and what the bind gives.
type BindCase = (&'static str, &'static str, &'static str, (bool, bool), bool, Bound);

/// A port table with a key the port does not know: the refusal names it.
const UNKNOWN_KEY: BindCase = (
    "an unknown key, named",
    "silence_ms = 250\ncolour = \"red\"",
    "speed",
    (true, false),
    true,
    Err((Error::InvalidArgument, "unknown key 'colour'")),
);

#[test]
fn a_supervision_bind_attaches_the_limits_its_port_table_gives() {
    use Error::{InvalidArgument, InvalidState, NotAvailable};
    let untagged =
        "an input without a table has no time limit and needs the tag hypha::unsupervised";
    let cases: [BindCase; 8] = [
        UNKNOWN_KEY,
        ("a declared silence limit", "silence_ms = 250", "speed", (true, false), true, Ok(Some(1))),
        (
            "a silence limit on a port tagged unsupervised",
            "silence_ms = 250",
            "speed",
            (false, false),
            true,
            Err((InvalidArgument, "silence_ms")),
        ),
        ("an unsupervised port with no limit", "", "speed", (false, false), true, Ok(None)),
        (
            "a declared limit that is missing",
            "",
            "speed",
            (true, false),
            true,
            Err((NotAvailable, "silence_ms")),
        ),
        (
            "an unwired input",
            "silence_ms = 250\nstagnation_ms = 300",
            "speed",
            (true, true),
            false,
            Ok(None),
        ),
        (
            "an unnamed port with a stagnation check",
            "",
            "",
            (true, true),
            true,
            Err((InvalidArgument, "supervision needs a named port")),
        ),
        (
            "an unnamed port without the tag",
            "",
            "",
            (true, false),
            true,
            Err((InvalidArgument, untagged)),
        ),
    ];
    for (case, table, port, checks, wired, expected) in cases {
        let bus = Bus::with_parameters(
            "bind",
            &format!("[ports.inputs.speed]\ntopic = \"/speed\"\n{table}\n"),
        );
        let lease = bus.lease();
        let set = lease.waitset().expect("the WaitSet");
        let input = source(set, wired.then(|| bus.topic(4).2));
        let cycle = cycle(set, 10 * MS);
        let index = cycle.bind(set, &input, Latest, 1).expect("an input");
        let bound = bus.supervise(set, &cycle, index, port, checks);
        let part = expected.as_ref().err().map_or("", |(_, part)| *part);
        let bound = bound.map(|result| result.map(|attached| attached.attached));
        let named = |reason: String| if reason.contains(part) { part } else { "another reason" };
        assert_eq!(bound.map_err(|(error, reason)| (error, named(reason))), expected, "{case}");
    }
    // An unknown binding, and a bind after the commit.
    let bus = Bus::with_parameters("bind", "[ports.inputs.speed]\nsilence_ms = 250\n");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let input = source(set, Some(bus.topic(4).2));
    let cycle = cycle(set, 10 * MS);
    let index = cycle.bind(set, &input, Latest, 1).expect("an input");
    let refusal = |index| {
        bus.supervise(set, &cycle, index, "speed", (true, false))
            .map(drop)
            .map_err(|(error, _)| error)
    };
    assert_eq!(refusal(7), Err(InvalidArgument), "an unknown binding");
    safe::cycle_commit(set, cycle.id).expect("a commit");
    assert_eq!(refusal(index), Err(InvalidState), "a bind after the commit");
}

/// Inside a delivery of a running `WaitSet`: every registration call on another cycle and
/// source, and what each returned.
struct Registers {
    pending: u64,
    statuses: Arc<Mutex<Vec<Result<(), Error>>>>,
    subscriber: Arc<safe::HyphaSubscriber>,
}

impl SubscriptionHandler for Registers {
    fn deliver(&mut self, _: &SampleDelivery<'_>, set: &HyphaWaitSet) -> CallbackAction {
        let unwired = safe::input_source_create(set, None).map(drop).map_err(|(error, _)| error);
        let wired = safe::input_source_create(set, Some(Arc::clone(&self.subscriber)));
        let statuses = [
            try_cycle(set, "inside", 10 * MS, continues).map(drop),
            unwired,
            wired.map(drop).map_err(|(error, _)| error),
            safe::cycle_commit(set, self.pending),
            safe::cycle_set_class_based(set, self.pending, true),
            safe::cycle_destroy(set, self.pending),
        ];
        if let Ok(mut all) = self.statuses.lock() {
            all.extend(statuses);
        }
        CallbackAction::Stop
    }
}

#[test]
fn a_running_waitset_refuses_every_registration_and_keeps_the_caller_its_ports() {
    let bus = Bus::new("running");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let pending = cycle(set, 10 * MS);
    let (_, publisher, delivered) = bus.topic(4);
    let (_, _, spare) = bus.topic(4);
    let statuses = Arc::new(Mutex::new(Vec::new()));
    let handler = Registers {
        pending: pending.id,
        statuses: Arc::clone(&statuses),
        subscriber: Arc::clone(&spare),
    };
    safe::waitset_attach_subscription(set, delivered, Box::new(handler)).expect("a subscription");
    send(&publisher, &[1]);
    let report = run(set, 10_000 * MS);
    assert_eq!(report.reason, safe::HYPHA_RUN_REASON_STOPPED, "the delivery ran");
    let statuses = statuses.lock().map(|all| all.clone()).expect("the statuses");
    assert_eq!(statuses, [Err(Error::InvalidState); 6]);
    // Nothing changed owner: after the run the same calls are accepted.
    let input = source(set, Some(spare));
    pending.bind(set, &input, Latest, 1).expect("an input");
    safe::cycle_commit(set, pending.id).expect("a commit");
    safe::cycle_destroy(set, pending.id).expect("a destroy");
}
