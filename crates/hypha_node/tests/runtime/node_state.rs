//! What a node reports of its inputs in `~/state` while its `WaitSet` is lent to its owner, or
//! before a step has judged them. The judgement rules are tested in
//! `src/node_state.rs`.

use hypha_node::cycle::HyphaCycleInputMode::Latest;
use hypha_node::safe::{
    self,
    msgs::hypha_msgs::{NodeState, RequiredInput},
};

use crate::common::{Bus, MS, cycle, run_until, send, source};

/// The verdicts of the node's input rows, by topic.
fn verdicts(state: &NodeState) -> Vec<(&str, u8)> {
    state.inputs.iter().map(|input| (input.topic.as_str(), input.verdict)).collect()
}

#[test]
fn a_required_input_never_arrived_until_a_step_judges_it() {
    let bus = Bus::new("state_inputs");
    let (topic, publisher, subscriber) = bus.topic(4);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let input = source(set, Some(subscriber));
    let cycle = cycle(set, 5 * MS);
    cycle.bind(set, &input, Latest, 1).expect("a required input");
    safe::cycle_commit(set, cycle.id).expect("a commit");
    // No step has judged the input yet, though the `WaitSet` is lent: it never arrived.
    let unread = safe::node_state(&bus.node).expect("a readable state");
    assert_eq!(unread.state, NodeState::WAITING);
    assert_eq!(verdicts(&unread), [(topic.as_str(), RequiredInput::NEVER_ARRIVED)]);

    send(&publisher, &[1]);
    assert!(run_until(set, || cycle.steps() > 0 && cycle.binding(0).held.received_total > 0));
    drop(lease);
    // The `WaitSet` is back in the node: the cycle's last step judges the input.
    let judged = safe::node_state(&bus.node).expect("a readable state");
    assert_eq!(judged.state, NodeState::INPUTS_USABLE);
    assert_eq!(verdicts(&judged), [(topic.as_str(), RequiredInput::USABLE)]);
}

#[test]
fn an_input_that_arrived_is_not_waiting_while_the_waitset_is_lent() {
    let bus = Bus::new("state_lent");
    let (topic, publisher, subscriber) = bus.topic(4);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let input = source(set, Some(subscriber));
    let cycle = cycle(set, 5 * MS);
    cycle.bind(set, &input, Latest, 1).expect("a required input");
    safe::cycle_commit(set, cycle.id).expect("a commit");
    send(&publisher, &[1]);
    assert!(run_until(set, || cycle.steps() > 0 && cycle.binding(0).held.received_total > 0));
    // The lease is still held: the owner of the `WaitSet` reads the node's state.
    let state = safe::node_state(&bus.node).expect("a readable state");
    assert_eq!(state.state, NodeState::INPUTS_USABLE);
    assert_eq!(verdicts(&state), [(topic.as_str(), RequiredInput::USABLE)]);
}
