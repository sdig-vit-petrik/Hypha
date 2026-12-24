//! The rules of a node's declared checks: names, bounds, rules, the worst level of a step.

use super::*;

fn declaration(name: &str, freshness: Freshness, cycle: &str) -> CheckDeclaration {
    CheckDeclaration {
        name: name.to_owned(),
        description: "what is checked".to_owned(),
        freshness,
        cycle: cycle.to_owned(),
    }
}

#[test]
fn a_declaration_is_refused_unless_its_name_and_rule_fit() {
    let silence = Freshness::Silence { nanos: 1 };
    let long = "a".repeat(MAX_NAME_BYTES + 1);
    let refused = [
        declaration("", Freshness::Holds, ""),
        declaration("GNSS/fix", Freshness::Holds, ""),
        declaration("gnss fix", Freshness::Holds, ""),
        declaration(&long, Freshness::Holds, ""),
        declaration("gnss/fix", Freshness::EveryStep, ""),
        declaration("gnss/fix", Freshness::Silence { nanos: 0 }, ""),
        declaration("gnss/fix", silence, "control"),
        declaration("gnss/fix", Freshness::Holds, "control"),
    ];
    for refused in refused {
        let mut checks = NodeChecks::default();
        assert_eq!(checks.declare(refused.clone()), Err(Error::InvalidArgument), "{refused:?}");
    }
    let mut checks = NodeChecks::default();
    assert_eq!(checks.declare(declaration("gnss/fix", Freshness::EveryStep, "control")), Ok(0));
    assert_eq!(checks.declare(declaration("gnss/serial_port", silence, "")), Ok(1));
    let twice = checks.declare(declaration("gnss/fix", Freshness::Holds, ""));
    assert_eq!(twice, Err(Error::InvalidArgument), "a duplicate name is refused");
    let mut description = declaration("a", Freshness::Holds, "");
    description.description = "d".repeat(MAX_DESCRIPTION_BYTES + 1);
    assert_eq!(checks.declare(description), Err(Error::InvalidArgument));
}

#[test]
fn a_node_declares_at_most_the_bound() {
    let mut checks = NodeChecks::default();
    for index in 0..MAX_CHECKS {
        checks.declare(declaration(&format!("n{index}"), Freshness::Holds, "")).expect("fits");
    }
    let over = checks.declare(declaration("over", Freshness::Holds, ""));
    assert_eq!(over, Err(Error::TooLarge));
}

#[test]
fn a_long_message_is_cut_at_a_character_boundary() {
    let mut kept = String::new();
    keep_message(&mut kept, &"é".repeat(MAX_MESSAGE_BYTES));
    assert!(kept.len() <= MAX_MESSAGE_BYTES, "{} bytes", kept.len());
    assert!(kept.ends_with(CUT_MARK));
    keep_message(&mut kept, "short");
    assert_eq!(kept, "short");
}

#[test]
fn the_worst_level_of_a_step_stays_until_the_next_step() {
    let mark = |completed_steps| SetMark { completed_steps, at_nanos: 0 };
    let mut checks = NodeChecks::default();
    let id = checks.declare(declaration("control/loop", Freshness::EveryStep, "control"));
    let check = checks.get_mut(id.expect("declared")).expect("the check");
    let set = |check: &Declared| (check.last.map(|(_, level)| level), check.message.clone());

    check.set(mark(3), SetLevel::Warn, "slow");
    check.set(mark(3), SetLevel::Error, "no command");
    check.set(mark(3), SetLevel::Ok, "");
    assert_eq!(set(check), (Some(SetLevel::Error), "no command".to_owned()));
    check.set(mark(3), SetLevel::Error, "still none");
    assert_eq!(set(check).1, "still none", "the last message of the worst level");
    check.set(mark(4), SetLevel::Ok, "");
    assert_eq!(set(check), (Some(SetLevel::Ok), String::new()), "a new step starts over");
}

#[test]
fn a_changed_verdict_is_logged_with_its_word_and_its_message() {
    let mut checks = NodeChecks::default();
    let id = checks.declare(declaration("gnss/fix", Freshness::Silence { nanos: 5_000_000 }, ""));
    let check = checks.get_mut(id.expect("declared")).expect("the check");
    check.message = "3 satellites".to_owned();
    let cases = [
        (CheckVerdict::NotSet, log::Level::Info, "NOT_SET "),
        (CheckVerdict::Set(SetLevel::Ok), log::Level::Info, "OK 3 satellites"),
        (CheckVerdict::Set(SetLevel::Warn), log::Level::Warn, "WARN 3 satellites"),
        (CheckVerdict::Set(SetLevel::Error), log::Level::Warn, "ERROR 3 satellites"),
        (CheckVerdict::Stale, log::Level::Warn, "STALE not set for 5 ms"),
    ];
    for (verdict, severity, text) in cases {
        let line = format!("hypha: check 'gnss/fix': {text}");
        assert_eq!(transition_line(check, verdict), (severity, line));
    }
}
