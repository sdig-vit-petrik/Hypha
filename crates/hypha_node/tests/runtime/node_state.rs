//! What a node reports in `~/state`: the state its steps return, and its inputs while its
//! `WaitSet` is lent to its owner or before a step has judged them. The rules over several
//! cycles and the input rows are tested in `src/node_state/tests.rs`.

use hypha_node::cycle::HyphaCycleInputMode::{Latest, Queued};
use hypha_node::cycle::{InputState, InputVerdict};
use hypha_node::safe::{
    self, CallbackAction, Error, StateLevel,
    msgs::hypha_msgs::{NodeState, RequiredInput},
};

use crate::common::step::tick;
use crate::common::{Bus, MS, cycle, run, run_until, send, set_clock, stepping};

/// The verdicts of the node's input rows, by topic.
fn verdicts(state: &NodeState) -> Vec<(&str, u8)> {
    state.inputs.iter().map(|input| (input.topic.as_str(), input.verdict)).collect()
}

/// The state and the reason of the node.
fn stated(bus: &Bus) -> (u8, String) {
    let state = safe::node_state(&bus.node);
    (state.state, state.reason)
}

/// The step decides alone (#964): an input that never arrived and a failed check stand beside
/// a `READY` node and do not change it, and a step that fails leaves the state before it.
#[test]
fn the_state_is_what_the_last_completed_step_returned() {
    let bus = Bus::new("state_returned");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, _publisher, subscriber) = bus.topic(4);
    let declaration = safe::CheckDeclaration {
        name: "gnss/fix".to_owned(),
        description: "receiver holds a fix".to_owned(),
        freshness: safe::Freshness::Holds,
        cycle: String::new(),
    };
    let check = safe::node_check_declare(&bus.node, declaration).expect("a check");
    safe::node_check_set(&bus.node, check, safe::SetLevel::Error, "no fix").expect("set");
    let own = |state, reason: &str| (state, reason.to_owned());
    assert_eq!(stated(&bus), own(NodeState::WAITING, "no state set yet"), "no cycle yet");

    let cycle = stepping(set, 5 * MS, |step| {
        match step.number {
            1 => {}
            2 => safe::emission_set_state(step.emission, StateLevel::Degraded, "3 satellites"),
            3 => {
                safe::emission_set_state(step.emission, StateLevel::Waiting, "replaced");
                safe::emission_set_state(step.emission, StateLevel::Ready, "");
            }
            _ => {
                safe::emission_set_state(step.emission, StateLevel::Degraded, "never stored");
                return CallbackAction::Fail(Error::ApplicationFailed);
            }
        }
        CallbackAction::Continue
    });
    cycle.bind(set, Some(subscriber), Latest, 1).expect("a required input");
    cycle.commit(set);
    assert_eq!(stated(&bus), own(NodeState::WAITING, "not stepped yet"));
    tick(set, cycle.id);
    assert_eq!(stated(&bus), own(NodeState::WAITING, "the step set no state"));
    tick(set, cycle.id);
    assert_eq!(stated(&bus), own(NodeState::DEGRADED, "3 satellites"));
    tick(set, cycle.id);
    assert_eq!(stated(&bus), own(NodeState::READY, ""), "the last call of a step counts");
    tick(set, cycle.id);
    let after = safe::node_state(&bus.node);
    assert_eq!((after.state, after.reason.as_str()), (NodeState::READY, ""), "a failed step");
    assert_eq!(after.cycles[0].state, NodeState::READY);
    assert_eq!(after.inputs[0].verdict, RequiredInput::NEVER_ARRIVED, "still reported");
    assert_eq!(after.checks[0].message, "no fix", "still reported");
}

/// A node without a cycle has no step, so its application sets the state; one with a cycle is
/// refused, since the step returns it.
#[test]
fn only_a_node_without_a_cycle_sets_its_state() {
    let bus = Bus::new("state_set");
    safe::node_set_state(&bus.node, StateLevel::Degraded, "no link").expect("no cycle");
    assert_eq!(stated(&bus), (NodeState::DEGRADED, "no link".to_owned()));
    let lease = bus.lease();
    let _cycle = cycle(lease.waitset().expect("the WaitSet"), 5 * MS);
    let refused = safe::node_set_state(&bus.node, StateLevel::Ready, "");
    assert_eq!(refused, Err(Error::InvalidState));
    assert_eq!(stated(&bus), (NodeState::WAITING, "not stepped yet".to_owned()));
}

/// The age of a cycle runs on the node's clock, and the longest gap a cycle may have is its
/// period or the shortest silence limit of its triggers; an untimed trigger has none.
#[test]
fn a_cycle_row_says_how_old_its_last_step_is_and_when_one_is_due() {
    let start = 1_000_000_000;
    let table = "[ports.inputs.speed]\ntopic = \"/speed\"\nsilence_ms = 100\n";
    let bus = Bus::simulated_with("state_age", start, table);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let rate = cycle(set, 10 * MS);
    rate.commit(set);
    let triggered = |timed: bool| {
        let (_, _publisher, subscriber) = bus.topic(4);
        let cycle = cycle(set, 0);
        let index = cycle.bind(set, Some(subscriber), Queued, 1).expect("a trigger input");
        if timed {
            bus.supervise(set, &cycle, 0, "speed", (true, false)).expect("the silence limit");
        }
        safe::cycle_set_trigger(set, cycle.id, index).expect("a trigger");
        cycle.commit(set);
    };
    triggered(true);
    triggered(false);
    let rows = || -> Vec<(u64, u64)> {
        let state = safe::node_state(&bus.node);
        state.cycles.iter().map(|cycle| (cycle.age_nanos, cycle.due_nanos)).collect()
    };
    set_clock(start + 10_000_000);
    run(set, MS);
    assert_eq!(rows(), [(0, 10_000_000), (0, 100_000_000), (0, 0)], "stepped at the clock");
    set_clock(start + 17_000_000);
    assert_eq!(rows()[0].0, 7_000_000, "no step since");
}

#[test]
fn a_required_input_never_arrived_until_a_step_judges_it() {
    let bus = Bus::new("state_inputs");
    let (topic, publisher, subscriber) = bus.topic(4);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let cycle = cycle(set, 5 * MS);
    cycle.bind(set, Some(subscriber), Latest, 1).expect("a required input");
    safe::cycle_commit(set, cycle.id).expect("a commit");
    // No step has judged the input yet, though the `WaitSet` is lent: it never arrived.
    let unread = safe::node_state(&bus.node);
    assert_eq!(verdicts(&unread), [(topic.as_str(), RequiredInput::NEVER_ARRIVED)]);

    send(&publisher, &[1]);
    assert!(run_until(set, || cycle.steps() > 0
        && cycle.binding(0).capture.is_some_and(|capture| capture.received_total > 0)));
    drop(lease);
    // The `WaitSet` is back in the node: the cycle's last step judges the input.
    let judged = safe::node_state(&bus.node);
    assert_eq!(verdicts(&judged), [(topic.as_str(), RequiredInput::USABLE)]);
}

#[test]
fn an_input_that_arrived_is_not_waiting_while_the_waitset_is_lent() {
    let bus = Bus::new("state_lent");
    let (topic, publisher, subscriber) = bus.topic(4);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let cycle = cycle(set, 5 * MS);
    cycle.bind(set, Some(subscriber), Latest, 1).expect("a required input");
    safe::cycle_commit(set, cycle.id).expect("a commit");
    send(&publisher, &[1]);
    assert!(run_until(set, || cycle.steps() > 0
        && cycle.binding(0).capture.is_some_and(|capture| capture.received_total > 0)));
    // The lease is still held: the owner of the `WaitSet` reads the node's state.
    let state = safe::node_state(&bus.node);
    assert_eq!(verdicts(&state), [(topic.as_str(), RequiredInput::USABLE)]);
}

#[test]
fn the_record_and_the_state_agree_on_a_gap_a_drop_and_a_stale_input() {
    let table = "[ports.inputs.speed]\ntopic = \"/speed\"\nsilence_ms = 100\n";
    let mut now = 1_000_000_000;
    let bus = Bus::simulated_with("record_state", now, table);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, speed, speed_subscriber) = bus.topic(4);
    let (_, queue, queue_subscriber) = bus.topic(4);
    let cycle = cycle(set, 10 * MS);
    cycle.bind(set, Some(speed_subscriber), Latest, 1).expect("the supervised input");
    cycle.bind(set, Some(queue_subscriber), Queued, 2).expect("the queued input");
    bus.supervise(set, &cycle, 0, "speed", (true, false)).expect("the silence limit");
    cycle.commit(set);
    // Slices of 10 ms of simulated time until `done` holds, at most 300.
    let mut until = |done: &dyn Fn() -> bool| {
        for _ in 0..300 {
            if done() {
                return true;
            }
            now += 10_000_000;
            set_clock(now);
            run(set, 10 * MS);
        }
        done()
    };
    let received = |index| cycle.binding(index).capture.map_or(0, |capture| capture.received_total);

    // One sample each sets the sequence of its stream, then a burst beyond the depth of the
    // transport: its oldest samples are lost, and the queue takes two of those that arrived.
    send(&speed, &[0]);
    send(&queue, &[0]);
    assert!(until(&|| received(0) >= 1 && received(1) >= 1), "the first samples never arrived");
    (1..=10).for_each(|value| send(&queue, &[value]));
    assert!(until(&|| cycle.binding(1).loss.work_limit > 0), "the queue never dropped");
    // The speed input goes silent beyond its limit while the clock runs on.
    let went_stale =
        || cycle.binding(0).capture.map(|capture| capture.verdict) == Some(InputVerdict::Stale);
    assert!(until(&went_stale), "the speed input never went stale");
    let record = safe::node_record(&bus.node);
    let state = safe::node_state(&bus.node);

    let inputs: Vec<&InputState> = record
        .cycles
        .iter()
        .flat_map(|cycle| &cycle.inputs)
        .filter(|input| input.required)
        .collect();
    assert_eq!(inputs.len(), 2, "both inputs count");
    assert_eq!(state.inputs.len(), inputs.len());
    for (input, row) in inputs.iter().zip(&state.inputs) {
        let capture = input.capture.expect("the cycle stepped");
        assert_eq!(row.topic, input.topic);
        assert_eq!(row.verdict, capture.verdict.code(), "{}", row.topic);
        assert_eq!(row.stagnant, capture.stagnant, "{}", row.topic);
        assert_eq!(row.dropped, input.loss.total(), "{}", row.topic);
        assert_eq!(row.rejected, input.transport.rejected(), "{}", row.topic);
        assert_eq!(row.undecodable, input.undecodable, "{}", row.topic);
    }
    let (speed_row, queue_row) = (&state.inputs[0], &state.inputs[1]);
    assert_eq!(speed_row.verdict, RequiredInput::STALE);
    assert_eq!(speed_row.dropped, 0, "a silent input lost nothing");
    assert!(inputs[1].loss.sequence > 0, "the transport lost samples: {:?}", inputs[1].loss);
    assert!(inputs[1].loss.work_limit > 0, "the queue dropped samples: {:?}", inputs[1].loss);
    assert_eq!(queue_row.dropped, inputs[1].loss.total());
    assert_eq!(record.name, state.node);
}
