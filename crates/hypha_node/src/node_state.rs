//! What a node reports about itself: its state.
//!
//! A required input that is wired to a topic counts. The node is `WAITING` while a
//! counted binding that never arrived is not ok, else `DEGRADED` while any counted
//! binding is not ok, else `INPUTS_USABLE`. Bindings of one stream (one topic, type and
//! MD5) give one input with the worst verdict; two schemas of one topic are two inputs.
//! A check the application reports (`node_checks`) at `ERROR` or `STALE` counts as a
//! counted binding that is not ok: the node is `DEGRADED`, or `WAITING` when an input never
//! arrived. A `WARN` check shows in the state and changes nothing else. Reading the state
//! has no side effect, and needs neither the `WaitSet` slot (it may be lent to a Rust owner)
//! nor a step: the node lists the snapshots of its cycles.

use hypha_core::message::{EncodeInto, MessageIdentity};
use hypha_core::port::PayloadCapacity;
use hypha_cycle::InputVerdict;
use hypha_msgs::hypha_msgs::{NodeCheck, NodeState, RequiredInput};

use crate::cycle::{CycleState, InputState, cycle_state};
use crate::node::HyphaNode;
use crate::publisher::{PublisherSettings, publish, publisher_subscriber_count, send_frame_with};
use crate::status::Error;

// The `RequiredInput` verdict codes are the codes of `InputVerdict`.
const _: () = {
    assert!(RequiredInput::USABLE == InputVerdict::Usable.code());
    assert!(RequiredInput::NEVER_ARRIVED == InputVerdict::NeverArrived.code());
    assert!(RequiredInput::STALE == InputVerdict::Stale.code());
};

/// Everything a node reports about itself, as one record: `~/state` is a projection of it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NodeRecord {
    /// The node's name.
    pub name: String,
    /// The state of each cycle, in creation order.
    pub cycles: Vec<CycleState>,
    /// The checks the application reports.
    pub checks: Vec<NodeCheck>,
    /// Console log lines the log engine dropped.
    pub log_lines_dropped: u64,
    /// Log writes that failed.
    pub log_write_failures: u64,
}

/// Whether a check says the node cannot do its work: `ERROR`, and `STALE` (a check that
/// cannot say is not one that passed). A level this code does not know is a fault too.
fn blocks_readiness(check: &NodeCheck) -> bool {
    !matches!(check.level, NodeCheck::OK | NodeCheck::WARN)
}

/// The state that the counted inputs and the application's checks imply for `node`. A
/// stream's row takes the verdict and age of its worst input.
fn state_of<'a>(
    node: &str,
    inputs: impl IntoIterator<Item = &'a InputState>,
    checks: Vec<NodeCheck>,
) -> NodeState {
    // One row per stream, with the worst verdict that its row's code stands for.
    let mut rows: Vec<(InputVerdict, RequiredInput)> = Vec::new();
    let mut waiting = false;
    let mut degraded = checks.iter().any(blocks_readiness);
    for input in inputs {
        let capture = input.capture.unwrap_or_default();
        let (verdict, dropped, rejected) =
            (capture.verdict, input.loss.total(), input.transport.rejected());
        if !capture.ok {
            degraded = true;
            waiting |= verdict == InputVerdict::NeverArrived;
        }
        let row_of_stream = |(_, row): &&mut (InputVerdict, RequiredInput)| {
            row.topic == input.topic && row.data_type == input.data_type && row.md5 == input.md5
        };
        match rows.iter_mut().find(row_of_stream) {
            Some((worst, known)) => {
                if verdict.severity() > worst.severity() {
                    *worst = verdict;
                    known.verdict = verdict.code();
                    known.age_nanos = capture.age_nanos;
                }
                known.stagnant |= capture.stagnant;
                known.dropped = known.dropped.wrapping_add(dropped);
                known.rejected = known.rejected.max(rejected);
                known.undecodable = known.undecodable.max(input.undecodable);
            }
            None => {
                rows.push((
                    verdict,
                    RequiredInput {
                        topic: input.topic.clone(),
                        data_type: input.data_type.clone(),
                        md5: input.md5.clone(),
                        verdict: verdict.code(),
                        age_nanos: capture.age_nanos,
                        stagnant: capture.stagnant,
                        dropped,
                        rejected,
                        undecodable: input.undecodable,
                    },
                ));
            }
        }
    }
    let inputs = rows.into_iter().map(|(_, input)| input).collect();
    let state = if waiting {
        NodeState::WAITING
    } else if degraded {
        NodeState::DEGRADED
    } else {
        NodeState::INPUTS_USABLE
    };
    NodeState { node: node.to_owned(), state, inputs, checks, ..NodeState::default() }
}

/// The record of `node` now: the state of its cycles and inputs, the checks of its
/// application and the log engine's losses. Reading it has no side effect, and needs neither
/// the `WaitSet` slot nor a step.
#[must_use]
pub fn node_record(node: &HyphaNode) -> NodeRecord {
    let log = hypha_log::health();
    NodeRecord {
        name: node.name.clone(),
        cycles: node.cycle_list.all().iter().map(|cycle| cycle_state(cycle)).collect(),
        checks: crate::locked(&node.checks).all(),
        log_lines_dropped: log.console_lines_dropped,
        log_write_failures: log.write_failures,
    }
}

/// The `~/state` message of `node` now: the verdicts of the required inputs of its cycles,
/// the checks of its application and the log engine's losses.
#[must_use]
pub fn node_state(node: &HyphaNode) -> NodeState {
    let record = node_record(node);
    let required =
        record.cycles.iter().flat_map(|cycle| &cycle.inputs).filter(|input| input.required);
    let mut state = state_of(&record.name, required, record.checks.clone());
    state.log_lines_dropped = record.log_lines_dropped;
    state.log_write_failures = record.log_write_failures;
    state
}

/// The topic of the node's own report.
const STATE_TOPIC: &str = "~/state";

/// The largest `~/state` report, in serialized bytes: the 64 checks at their longest take
/// 25 KB, and the rest holds about 200 inputs with 60-byte topic names. A larger report is
/// `TooLarge`, never grown.
const STATE_PAYLOAD_BOUND: usize = 65_536;

/// Open the node's own report on `~/state` (`hypha_msgs/NodeState`), as the application's
/// publisher: its sends count in the node's replay progress. A second call keeps the report
/// that is open. The report lives as long as the node.
///
/// # Errors
/// What opening the publisher gives: `InvalidTopic` for a node that has no `~/state` (a CLI
/// tool node), the transport's error, and `InvalidSchema` for a definition that does not parse.
pub fn node_report_open(node: &HyphaNode) -> Result<(), Error> {
    let mut report = crate::locked(&node.state_report);
    if report.is_some() {
        return Ok(());
    }
    let definition = node_state_definition()?;
    let settings = PublisherSettings::bounded_by(PayloadCapacity::Bounded(STATE_PAYLOAD_BOUND));
    let publisher = publish(
        node,
        STATE_TOPIC,
        <NodeState as MessageIdentity>::TYPE_NAME,
        <NodeState as MessageIdentity>::SCHEMA_HASH,
        &definition,
        settings,
    )?;
    *report = Some(publisher);
    Ok(())
}

/// Publish the state of `node` now (see [`node_state`]) on its open report. Nothing is built or
/// sent while the transport says that nobody reads the report: `Ok`. A count it cannot tell
/// publishes.
///
/// # Errors
/// `InvalidState` before [`node_report_open`]; `TooLarge` for a state above its bound of 64 KiB;
/// the transport's error.
pub fn node_report_publish(node: &HyphaNode) -> Result<(), Error> {
    let report = crate::locked(&node.state_report);
    let publisher = report.as_ref().ok_or(Error::InvalidState)?;
    if publisher_subscriber_count(publisher) == Some(0) {
        return Ok(());
    }
    let state = node_state(node);
    send_frame_with(publisher, state.encoded_len(), |payload| {
        state.encode_into(payload).map(drop).map_err(|_| Error::Backend)
    })
}

/// The `.msg` sources of `hypha_msgs/NodeState` and the two types it nests: package,
/// name, text. The first is the root.
const STATE_SOURCES: [(&str, &str, &str); 3] = [
    ("hypha_msgs", "NodeState", include_str!("../../hypha_msgs/msg/hypha_msgs/NodeState.msg")),
    ("hypha_msgs", "NodeCheck", include_str!("../../hypha_msgs/msg/hypha_msgs/NodeCheck.msg")),
    (
        "hypha_msgs",
        "RequiredInput",
        include_str!("../../hypha_msgs/msg/hypha_msgs/RequiredInput.msg"),
    ),
];

/// The `.msg` sources of `diagnostic_msgs/DiagnosticArray` and the types it nests.
const DIAGNOSTICS_SOURCES: [(&str, &str, &str); 4] = [
    (
        "diagnostic_msgs",
        "DiagnosticArray",
        include_str!("../../hypha_msgs/msg/diagnostic_msgs/DiagnosticArray.msg"),
    ),
    ("std_msgs", "Header", include_str!("../../hypha_msgs/msg/std_msgs/Header.msg")),
    (
        "diagnostic_msgs",
        "DiagnosticStatus",
        include_str!("../../hypha_msgs/msg/diagnostic_msgs/DiagnosticStatus.msg"),
    ),
    (
        "diagnostic_msgs",
        "KeyValue",
        include_str!("../../hypha_msgs/msg/diagnostic_msgs/KeyValue.msg"),
    ),
];

/// The definition text of the first of `sources`, with the types it nests, as a schema
/// record carries it.
fn definition_of(sources: &[(&str, &str, &str)]) -> Result<String, crate::status::Error> {
    use hypha_msgdef::spec::TypeName;
    let invalid = crate::status::Error::InvalidSchema;
    let (root_package, root_name, _) = sources.first().ok_or(invalid)?;
    let separator = "=".repeat(80);
    let mut text = String::new();
    for (index, (package, name, source)) in sources.iter().enumerate() {
        if index > 0 {
            text.push_str(&separator);
            text.push_str("\nMSG: ");
            text.push_str(package);
            text.push('/');
            text.push_str(name);
            text.push('\n');
        }
        text.push_str(source);
        if !source.ends_with('\n') {
            text.push('\n');
        }
    }
    let root = TypeName::new(root_package, root_name);
    hypha_msgdef::definition::parse_definition(&root, &text)
        .ok()
        .and_then(|specs| hypha_msgdef::resolve::definition_text(&specs, &root).ok())
        .ok_or(invalid)
}

/// The definition text of `hypha_msgs/NodeState`, as the schema record of `~/state`
/// carries it, so a tool decodes the report with no compiled-in type.
///
/// # Errors
/// `InvalidSchema` when the sources do not parse; they are compiled in, so this never
/// happens in a build whose tests pass.
pub fn node_state_definition() -> Result<String, crate::status::Error> {
    definition_of(&STATE_SOURCES)
}

/// The definition text of `diagnostic_msgs/DiagnosticArray`, for a node that publishes
/// its own diagnostics.
///
/// # Errors
/// As [`node_state_definition`].
pub fn diagnostics_definition() -> Result<String, crate::status::Error> {
    definition_of(&DIAGNOSTICS_SOURCES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_with_no_final_newline_reads_as_one_with_it() {
        let bare = definition_of(&[("hypha_msgs", "Probe", "int32 value")]);
        let ended = definition_of(&[("hypha_msgs", "Probe", "int32 value\n")]);
        assert!(bare.is_ok(), "{bare:?}");
        assert_eq!(bare, ended);
    }

    #[test]
    fn a_compiled_in_definition_hashes_to_its_generated_type() {
        use hypha_core::message::MessageIdentity;
        use hypha_msgdef::spec::TypeName;
        use hypha_msgs::diagnostic_msgs::DiagnosticArray;
        let cases = [
            (node_state_definition(), "hypha_msgs", "NodeState", NodeState::SCHEMA_HASH),
            (
                diagnostics_definition(),
                "diagnostic_msgs",
                "DiagnosticArray",
                <DiagnosticArray as MessageIdentity>::SCHEMA_HASH,
            ),
        ];
        for (text, package, name, hash) in cases {
            let text = text.expect("the compiled-in sources parse");
            let root = TypeName::new(package, name);
            let specs = hypha_msgdef::definition::parse_definition(&root, &text).expect("parses");
            let md5 = hypha_msgdef::resolve::message_identity(&specs, &root).expect("resolves");
            assert_eq!(md5, hash, "{package}/{name}");
        }
    }
    use crate::cycle::{InputCapture, Loss, Transport};

    /// The state of a node with no application checks.
    fn inputs_state(node: &str, inputs: &[InputState]) -> NodeState {
        state_of(node, inputs, Vec::new())
    }

    /// A required input at the capture `verdict` and `ok` describe.
    fn input(topic: &str, verdict: InputVerdict, ok: bool) -> InputState {
        let capture = InputCapture { verdict, ok, ..InputCapture::default() };
        InputState {
            topic: topic.to_owned(),
            required: true,
            capture: Some(capture),
            ..InputState::default()
        }
    }

    fn check(name: &str, level: u8) -> NodeCheck {
        NodeCheck { name: name.to_owned(), level, message: format!("{name} says {level}") }
    }

    fn judged(rows: &[(&str, InputVerdict, bool)]) -> Vec<InputState> {
        rows.iter().map(|(topic, verdict, ok)| input(topic, *verdict, *ok)).collect()
    }

    #[test]
    fn a_node_without_required_inputs_is_usable() {
        let state = inputs_state("n", &[]);
        assert_eq!(state.state, NodeState::INPUTS_USABLE);
        assert!(state.inputs.is_empty(), "{:?}", state.inputs);
    }

    #[test]
    fn the_worst_binding_of_a_topic_is_its_verdict_and_never_arrived_wins() {
        let state = inputs_state(
            "n",
            &judged(&[
                ("/a", InputVerdict::Usable, true),
                ("/b", InputVerdict::Stale, false),
                ("/a", InputVerdict::NeverArrived, false),
            ]),
        );
        assert_eq!(state.state, NodeState::WAITING);
        let verdicts: Vec<(&str, u8)> =
            state.inputs.iter().map(|input| (input.topic.as_str(), input.verdict)).collect();
        assert_eq!(verdicts, [("/a", RequiredInput::NEVER_ARRIVED), ("/b", RequiredInput::STALE)]);
    }

    #[test]
    fn two_schemas_of_one_topic_are_two_rows() {
        let version = |md5: &str, verdict, ok| InputState {
            data_type: "pkg/T".to_owned(),
            md5: md5.to_owned(),
            ..input("/a", verdict, ok)
        };
        let state = inputs_state(
            "n",
            &[
                version("d9d213e8c146065ec958333c617eb1a6", InputVerdict::Usable, true),
                version("581e4b1bda6a172aa19e1038a38e01eb", InputVerdict::NeverArrived, false),
            ],
        );
        let rows: Vec<(&str, u8)> =
            state.inputs.iter().map(|input| (input.md5.as_str(), input.verdict)).collect();
        assert_eq!(
            rows,
            [
                ("d9d213e8c146065ec958333c617eb1a6", RequiredInput::USABLE),
                ("581e4b1bda6a172aa19e1038a38e01eb", RequiredInput::NEVER_ARRIVED),
            ]
        );
    }

    #[test]
    fn a_stale_input_degrades_the_node() {
        let state = inputs_state(
            "n",
            &judged(&[("/a", InputVerdict::Usable, true), ("/b", InputVerdict::Stale, false)]),
        );
        assert_eq!(state.state, NodeState::DEGRADED);
    }

    #[test]
    fn the_state_follows_the_ok_bits_not_the_verdicts() {
        let stagnant = inputs_state("n", &judged(&[("/a", InputVerdict::Usable, false)]));
        assert_eq!(stagnant.state, NodeState::DEGRADED, "a usable stagnant input is not ok");
    }

    #[test]
    fn a_verdict_code_that_names_none_is_no_verdict() {
        for code in [3, 99, u32::MAX] {
            assert_eq!(InputVerdict::from_code(code), None, "{code}");
        }
    }

    #[test]
    fn a_topic_row_takes_its_worst_binding_and_sums_what_was_dropped() {
        let usable = InputState {
            data_type: "pkg/T".to_owned(),
            md5: "d9d213e8c146065ec958333c617eb1a6".to_owned(),
            capture: Some(InputCapture {
                verdict: InputVerdict::Usable,
                ok: true,
                age_nanos: 5,
                stagnant: true,
                ..InputCapture::default()
            }),
            loss: Loss { overflow: 1, work_limit: 1, sequence: 0 },
            transport: Transport { invalid_frame: 3, corrupt_payload: 4, ..Transport::default() },
            undecodable: 1,
            ..input("/a", InputVerdict::Usable, true)
        };
        let stale = InputState {
            capture: Some(InputCapture {
                verdict: InputVerdict::Stale,
                ok: false,
                age_nanos: 900,
                ..InputCapture::default()
            }),
            loss: Loss { overflow: 3, ..Loss::default() },
            ..usable.clone()
        };
        let node = inputs_state("n", &[usable, stale]);
        let rows: Vec<(u8, u64, bool, u64, u64, u64)> = node
            .inputs
            .iter()
            .map(|row| {
                let RequiredInput { verdict, age_nanos, stagnant, dropped, rejected, .. } = row;
                (*verdict, *age_nanos, *stagnant, *dropped, *rejected, row.undecodable)
            })
            .collect();
        assert_eq!(rows, [(RequiredInput::STALE, 900, true, 5, 7, 1)]);
    }

    #[test]
    fn an_error_check_degrades_a_node_whose_inputs_are_usable() {
        let ok = judged(&[("/a", InputVerdict::Usable, true)]);
        for level in [NodeCheck::ERROR, NodeCheck::STALE] {
            let state = state_of("n", &ok, vec![check("Device", level)]);
            assert_eq!(state.state, NodeState::DEGRADED, "level {level}");
            assert_eq!(state.checks, [check("Device", level)], "the row is kept");
        }
        let no_inputs = state_of("n", &[], vec![check("Device", NodeCheck::ERROR)]);
        assert_eq!(no_inputs.state, NodeState::DEGRADED, "a driver has no inputs to degrade");
    }

    #[test]
    fn a_warn_or_ok_check_shows_and_leaves_the_state_alone() {
        let checks = vec![check("Rate", NodeCheck::WARN), check("Device", NodeCheck::OK)];
        let state = state_of("n", &[], checks.clone());
        assert_eq!(state.state, NodeState::INPUTS_USABLE);
        assert_eq!(state.checks, checks);
    }

    #[test]
    fn a_level_nobody_defined_is_a_fault_not_a_pass() {
        let state = state_of("n", &[], vec![check("Device", 9)]);
        assert_eq!(state.state, NodeState::DEGRADED);
    }

    #[test]
    fn an_input_that_never_arrived_stays_waiting_beside_an_error_check() {
        let waiting = judged(&[("/a", InputVerdict::NeverArrived, false)]);
        let state = state_of("n", &waiting, vec![check("Device", NodeCheck::ERROR)]);
        assert_eq!(state.state, NodeState::WAITING);
    }
}
