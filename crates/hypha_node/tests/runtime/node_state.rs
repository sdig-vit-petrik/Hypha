//! What a node reports of its inputs in `~/state` when its cycles cannot be read: the `WaitSet`
//! is lent to its owner, or no step has run. The judgement rules are tested in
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
fn a_required_input_whose_cycle_cannot_be_read_never_arrived_until_a_step_judges_it() {
    let bus = Bus::new("state_inputs");
    let (topic, publisher, subscriber) = bus.topic(4);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let input = source(set, Some(subscriber));
    let cycle = cycle(set, 5 * MS);
    cycle.bind(set, &input, Latest, 1).expect("a required input");
    safe::cycle_commit(set, cycle.id).expect("a commit");
    // The `WaitSet` is lent: the node cannot read its cycle, so the input never arrived.
    let unread = safe::node_state(&bus.node);
    assert_eq!(unread.state, NodeState::WAITING);
    assert_eq!(verdicts(&unread), [(topic.as_str(), RequiredInput::NEVER_ARRIVED)]);

    send(&publisher, &[1]);
    assert!(run_until(set, || cycle.steps() > 0 && cycle.binding(0).held.received_total > 0));
    drop(lease);
    // The `WaitSet` is back in the node: the cycle's last step judges the input.
    let judged = safe::node_state(&bus.node);
    assert_eq!(judged.state, NodeState::INPUTS_USABLE);
    assert_eq!(verdicts(&judged), [(topic.as_str(), RequiredInput::USABLE)]);
}
