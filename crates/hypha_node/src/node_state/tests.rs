//! The rule of a node's state and its input rows.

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

/// A required input that its cycle's last step judged `verdict`.
fn input(topic: &str, verdict: InputVerdict) -> InputState {
    let capture = InputCapture { verdict, ..InputCapture::default() };
    InputState {
        topic: topic.to_owned(),
        required: true,
        capture: Some(capture),
        ..InputState::default()
    }
}

/// A cycle whose last step returned `level` for `reason`.
fn returned(name: &str, level: StateLevel, reason: &str) -> CycleState {
    CycleState {
        name: name.to_owned(),
        reported: ReportedState { level, reason: reason.to_owned() },
        steps: 1,
        ..CycleState::default()
    }
}

#[test]
fn the_worst_state_of_the_cycles_is_the_state_and_its_reason_names_the_cycle() {
    use StateLevel::{Degraded, Ready, Waiting};
    let not_stepped = CycleState { name: "slow".to_owned(), ..CycleState::default() };
    let cases = [
        (vec![returned("a", Waiting, "no fix yet")], (Waiting, "no fix yet")),
        (vec![returned("a", Ready, "idle: no job")], (Ready, "idle: no job")),
        (vec![returned("a", Ready, ""), returned("b", Ready, "")], (Ready, "")),
        (
            vec![returned("a", Ready, ""), returned("b", Waiting, "no fix yet")],
            (Waiting, "cycle 'b': no fix yet"),
        ),
        (
            vec![returned("a", Waiting, "no fix yet"), returned("b", Degraded, "3 satellites")],
            (Degraded, "cycle 'b': 3 satellites"),
        ),
        (
            vec![returned("a", Degraded, "first"), returned("b", Degraded, "second")],
            (Degraded, "cycle 'a': first"),
        ),
        (vec![returned("a", Ready, ""), returned("b", Degraded, "")], (Degraded, "cycle 'b'")),
        (vec![returned("a", Ready, ""), not_stepped], (Waiting, "cycle 'slow': not stepped yet")),
    ];
    for (cycles, (level, reason)) in cases {
        let worst = worst_of(&cycles).expect("a node with a cycle");
        assert_eq!((worst.level, worst.reason.as_str()), (level, reason), "{cycles:?}");
    }
    assert_eq!(worst_of(&[]), None, "a node without a cycle sets its state");
}

#[test]
fn a_reason_is_cut_as_the_message_of_a_check_is() {
    let mut state = ReportedState::default();
    state.set(StateLevel::Degraded, &"é".repeat(MAX_MESSAGE_BYTES));
    assert!(state.reason.len() <= MAX_MESSAGE_BYTES, "{} bytes", state.reason.len());
    assert!(state.reason.ends_with("..."));
    let buffer = state.reason.as_ptr();
    state.set(StateLevel::Ready, "");
    assert_eq!(state.reason, "", "a state without a reason drops the one before");
    state.set(StateLevel::Waiting, &"a".repeat(MAX_MESSAGE_BYTES));
    assert_eq!(state.reason.as_ptr(), buffer, "a later reason allocates nothing");
}

#[test]
fn a_level_has_the_code_of_the_message_and_no_other_code_is_one() {
    for level in [StateLevel::Ready, StateLevel::Waiting, StateLevel::Degraded] {
        assert_eq!(StateLevel::from_code(level.code()), Some(level));
    }
    assert_eq!(StateLevel::from_code(3), None);
}

#[test]
fn a_cycle_row_ages_from_its_last_step_and_has_no_age_before_the_first() {
    let mut cycle = CycleState { due_nanos: Some(10), ..CycleState::default() };
    assert_eq!(cycle_row(&cycle, 100).age_nanos, 0, "not stepped yet");
    cycle.stepped_at_nanos = Some(40);
    let row = cycle_row(&cycle, 100);
    assert_eq!((row.age_nanos, row.due_nanos), (60, 10));
}

#[test]
fn the_worst_binding_of_a_topic_is_its_verdict_and_never_arrived_wins() {
    let rows = input_rows(&[
        input("/a", InputVerdict::Usable),
        input("/b", InputVerdict::Stale),
        input("/a", InputVerdict::NeverArrived),
    ]);
    let verdicts: Vec<(&str, u8)> =
        rows.iter().map(|input| (input.topic.as_str(), input.verdict)).collect();
    assert_eq!(verdicts, [("/a", RequiredInput::NEVER_ARRIVED), ("/b", RequiredInput::STALE)]);
}

#[test]
fn two_schemas_of_one_topic_are_two_rows() {
    let version = |md5: &str, verdict| InputState {
        data_type: "pkg/T".to_owned(),
        md5: md5.to_owned(),
        ..input("/a", verdict)
    };
    let rows = input_rows(&[
        version("d9d213e8c146065ec958333c617eb1a6", InputVerdict::Usable),
        version("581e4b1bda6a172aa19e1038a38e01eb", InputVerdict::NeverArrived),
    ]);
    let rows: Vec<(&str, u8)> =
        rows.iter().map(|input| (input.md5.as_str(), input.verdict)).collect();
    assert_eq!(
        rows,
        [
            ("d9d213e8c146065ec958333c617eb1a6", RequiredInput::USABLE),
            ("581e4b1bda6a172aa19e1038a38e01eb", RequiredInput::NEVER_ARRIVED),
        ]
    );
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
            age_nanos: 5,
            stagnant: true,
            ..InputCapture::default()
        }),
        loss: Loss { overflow: 1, work_limit: 1, sequence: 0 },
        transport: Transport { invalid_frame: 3, corrupt_payload: 4, ..Transport::default() },
        undecodable: 1,
        ..input("/a", InputVerdict::Usable)
    };
    let stale = InputState {
        capture: Some(InputCapture {
            verdict: InputVerdict::Stale,
            age_nanos: 900,
            ..InputCapture::default()
        }),
        loss: Loss { overflow: 3, ..Loss::default() },
        ..usable.clone()
    };
    let rows = input_rows(&[usable, stale]);
    let rows: Vec<(u8, u64, bool, u64, u64, u64)> = rows
        .iter()
        .map(|row| {
            let RequiredInput { verdict, age_nanos, stagnant, dropped, rejected, .. } = row;
            (*verdict, *age_nanos, *stagnant, *dropped, *rejected, row.undecodable)
        })
        .collect();
    assert_eq!(rows, [(RequiredInput::STALE, 900, true, 5, 7, 1)]);
}
