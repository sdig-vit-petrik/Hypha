//! What a node reports of its inputs in `~/state` while its `WaitSet` is lent to its owner, or
//! before a step has judged them. The judgement rules are tested in
//! `src/node_state.rs`.

use hypha_core::message::MessageIdentity;
use hypha_node::cycle::HyphaCycleInputMode::{Latest, Queued};
use hypha_node::cycle::{InputState, InputVerdict};
use hypha_node::safe::{
    self, Error, SubscriberIdentity, SubscriberSettings,
    msgs::hypha_msgs::{NodeState, RequiredInput},
};
use hypha_node::timeline::sent_samples;

use crate::common::{Bus, MS, cycle, run, run_until, send, set_clock, source};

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
    let unread = safe::node_state(&bus.node);
    assert_eq!(unread.state, NodeState::WAITING);
    assert_eq!(verdicts(&unread), [(topic.as_str(), RequiredInput::NEVER_ARRIVED)]);

    send(&publisher, &[1]);
    assert!(run_until(set, || cycle.steps() > 0
        && cycle.binding(0).capture.is_some_and(|capture| capture.received_total > 0)));
    drop(lease);
    // The `WaitSet` is back in the node: the cycle's last step judges the input.
    let judged = safe::node_state(&bus.node);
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
    assert!(run_until(set, || cycle.steps() > 0
        && cycle.binding(0).capture.is_some_and(|capture| capture.received_total > 0)));
    // The lease is still held: the owner of the `WaitSet` reads the node's state.
    let state = safe::node_state(&bus.node);
    assert_eq!(state.state, NodeState::INPUTS_USABLE);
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
    let (speed_input, queue_input) =
        (source(set, Some(speed_subscriber)), source(set, Some(queue_subscriber)));
    let cycle = cycle(set, 10 * MS);
    cycle.bind(set, &speed_input, Latest, 1).expect("the supervised input");
    cycle.bind(set, &queue_input, Queued, 2).expect("the queued input");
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
    assert_eq!(state.state, NodeState::DEGRADED);
    assert_eq!(record.name, state.node);
}

#[test]
fn the_state_report_is_built_and_sent_only_while_somebody_reads_it() {
    let bus = Bus::new("state_report");
    assert_eq!(safe::node_report_publish(&bus.node), Err(Error::InvalidState), "not open yet");
    safe::node_report_open(&bus.node).expect("the report opens");
    safe::node_report_open(&bus.node).expect("a second open keeps the report");

    // Nobody reads it: the call is `Ok` and sends nothing.
    safe::node_report_publish(&bus.node).expect("a report nobody reads");
    assert_eq!(sent_samples(&bus.node), 0, "nothing is sent while nobody reads");

    // A reader on another node: the report is sent, and it is the state of the node.
    let reader = Bus::peer("state_reader");
    let identity = SubscriberIdentity {
        data_type: <NodeState as MessageIdentity>::TYPE_NAME,
        expected_md5: Some(<NodeState as MessageIdentity>::SCHEMA_HASH),
        definition: "",
    };
    let settings = SubscriberSettings { depth: 4, no_publisher_warning_after_nanos: 0 };
    let subscriber =
        safe::subscribe_typed(&reader.node, &format!("/{}/state", bus.name), &identity, settings)
            .expect("a reader of the report");
    safe::node_report_publish(&bus.node).expect("a report somebody reads");
    assert_eq!(sent_samples(&bus.node), 1, "one report went out");
    let (payload, ..) = crate::common::receive(&subscriber).expect("the report arrived");
    let state = safe::node_state(&bus.node);
    assert_eq!(payload.len(), hypha_core::message::EncodeInto::encoded_len(&state));
    assert!(
        payload.windows(bus.name.len()).any(|bytes| bytes == bus.name.as_bytes()),
        "the report names the node"
    );
}
