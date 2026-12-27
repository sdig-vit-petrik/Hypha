//! The check rows and the badge of `hypha top`.

use super::*;

#[test]
fn the_card_lists_failing_checks_first_and_counts_what_it_does_not_show() {
    type Check = hypha_sdk::msgs::hypha_msgs::NodeCheck;
    let check = |name: &str, level: u8, message: &str| Check {
        name: name.to_owned(),
        level,
        message: message.to_owned(),
        ..Check::default()
    };
    let state = |checks: Vec<Check>| hypha_sdk::msgs::hypha_msgs::NodeState {
        checks,
        ..hypha_sdk::msgs::hypha_msgs::NodeState::default()
    };
    let text_color = |lines: &[Line<'_>], at: usize| {
        lines.get(at).and_then(|line| line.spans.get(1)).and_then(|span| span.style.fg)
    };
    let text = |lines: &[Line<'_>]| -> Vec<String> {
        lines
            .iter()
            .map(|line| line.spans.iter().map(|span| span.content.as_ref()).collect())
            .collect()
    };

    assert!(check_lines(&state(Vec::new())).is_empty(), "a node with no checks has no line");
    assert_eq!(
        text(&check_lines(&state(vec![check("A", Check::OK, "fine"), check("B", Check::OK, "")]))),
        [" Check: 2 OK"]
    );

    let mixed = state(vec![
        check("Rate", Check::WARN, "8 Hz"),
        check("Device", Check::ERROR, "serial port absent"),
        check("Fix", Check::STALE, ""),
        check("Calibration", Check::OK, "loaded"),
    ]);
    let lines = check_lines(&mixed);
    assert_eq!(
        text(&lines),
        [
            " Check: Device: ERROR serial port absent",
            " Check: Fix: STALE",
            " Check: Rate: WARN 8 Hz",
        ],
        "the failing checks first, the OK one not at all"
    );
    assert_eq!(text_color(&lines, 0), Some(ERR));
    assert_eq!(text_color(&lines, 2), Some(WARN), "a WARN is not red");

    let many = state((0..7).map(|index| check(&format!("c{index}"), Check::ERROR, "")).collect());
    let shown = text(&check_lines(&many));
    assert_eq!(shown.len(), CHECK_LINES_SHOWN + 1);
    assert_eq!(shown.last().map(String::as_str), Some(" Check: ... and 3 more"));
    assert_eq!(check_line_text(&check("X", 9, "")), "X: LEVEL 9");
}

#[test]
fn the_badge_is_the_state_of_the_step_with_its_reason() {
    type State = hypha_sdk::msgs::hypha_msgs::NodeState;
    let badge = |state, reason: &str| {
        state_badge(&State { state, reason: reason.to_owned(), ..State::default() }).0
    };
    assert_eq!(badge(State::READY, ""), "[● READY]");
    assert_eq!(badge(State::READY, "idle: no job"), "[● READY: idle: no job]");
    assert_eq!(badge(State::WAITING, "no fix yet"), "[▲ WAITING: no fix yet]");
    assert_eq!(badge(State::DEGRADED, "3 satellites"), "[✖ DEGRADED: 3 satellites]");
    assert_eq!(badge(9, "x"), "[UNKNOWN STATE]");
}
