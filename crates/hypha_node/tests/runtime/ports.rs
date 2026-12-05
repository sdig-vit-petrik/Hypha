//! The topic of a port from the node's port tables (`param_topic`): which table a direction
//! reads, what a required and an optional port make of an absent topic, and which entries
//! are refused. The C buffer rule stays in `hypha_ffi/tests/param_topic_boundary.rs`.

use hypha_node::safe::{self, Error};
use hypha_node::{
    HYPHA_PORT_INPUT as INPUT, HYPHA_PORT_OUTPUT as OUTPUT, HYPHA_PORT_TOPIC_OPTIONAL as OPTIONAL,
    HYPHA_PORT_TOPIC_REQUIRED as REQUIRED,
};

use crate::common::Bus;

const PARAMETERS: &str = r#"[ports.inputs]
legacy = "/odom_speed"

[ports.inputs.speed]
topic = "/odom_speed"

[ports.inputs.count]
topic = 5

[ports.inputs.flag]
topic = true

[ports.inputs.spaced]
topic = "/has space"

[ports.inputs.own]
topic = "~/state_in"

[ports.inputs.switched_off]
topic = ""

[ports.inputs.bare]
silence_ms = 250

[ports.inputs.every_state]
topic = "/*/state"

[ports.inputs.half_star]
topic = "/robot*/state"

[ports.outputs]
legacy = "/odom_out"

[ports.outputs.command]
topic = "/speed_command"

[ports.outputs.speed]
topic = "/odom_out"

[ports.outputs.every_state]
topic = "/*/state"
"#;

#[test]
fn a_port_reads_the_topic_of_its_own_table_and_refuses_an_entry_it_cannot_use() {
    use Error::{InvalidArgument, InvalidTopic, NotAvailable};
    let bus = Bus::with_parameters("param_topic", PARAMETERS);
    let topic = |text: &str| Ok(text.to_owned());
    let cases = [
        (INPUT, "speed", REQUIRED, topic("/odom_speed"), "an input reads the inputs table"),
        (OUTPUT, "speed", REQUIRED, topic("/odom_out"), "an output reads the outputs table"),
        (INPUT, "command", REQUIRED, Err(NotAvailable), "a name of the other table"),
        (OUTPUT, "own", REQUIRED, Err(NotAvailable), "a name of the other table"),
        (INPUT, "switched_off", REQUIRED, Err(InvalidArgument), "a required port set empty"),
        (INPUT, "bare", REQUIRED, Err(NotAvailable), "a required port without a topic"),
        (INPUT, "bare", OPTIONAL, topic(""), "an optional port without a topic is off"),
        (INPUT, "legacy", REQUIRED, Err(InvalidArgument), "an entry that is not a table"),
        (INPUT, "count", REQUIRED, Err(InvalidArgument), "a number"),
        (INPUT, "flag", OPTIONAL, Err(InvalidArgument), "a bool"),
        (INPUT, "spaced", REQUIRED, Err(InvalidTopic), "an invalid topic name"),
        (INPUT, "own", REQUIRED, topic("~/state_in"), "a node-scoped name as written"),
        (INPUT, "every_state", REQUIRED, Err(InvalidTopic), "an input names one topic"),
        (INPUT, "half_star", REQUIRED, Err(InvalidTopic), "an invalid topic name"),
        (OUTPUT, "every_state", REQUIRED, Err(InvalidTopic), "an output names one topic"),
        (INPUT, "speed", 2, Err(InvalidArgument), "an unknown rule"),
        (INPUT, "speed", u32::MAX, Err(InvalidArgument), "an unknown rule"),
        (7, "speed", REQUIRED, Err(InvalidArgument), "an unknown direction"),
        (INPUT, "", REQUIRED, Err(InvalidArgument), "an empty name"),
    ];
    for (direction, name, rule, expected, case) in cases {
        assert_eq!(safe::param_topic(&bus.node, direction, name, rule), expected, "{case}");
    }
}

#[test]
fn a_topic_longer_than_the_bound_is_refused_with_its_length_limit_named() {
    let limit = hypha_core::port::MAX_TOPIC_NAME_BYTES;
    let long = format!("/{}", "a".repeat(limit + 1));
    let bus = Bus::with_parameters(
        "param_topic_long",
        &format!("[ports.inputs.long]\ntopic = \"{long}\"\n"),
    );
    assert_eq!(safe::param_topic(&bus.node, INPUT, "long", REQUIRED), Err(Error::InvalidTopic));
    let reason = safe::last_error();
    assert!(reason.contains(&format!("longer than {limit} bytes after its '/'")), "{reason}");
}
