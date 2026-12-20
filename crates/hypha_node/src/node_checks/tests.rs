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
    let long = "é".repeat(MAX_MESSAGE_BYTES);
    let cut = bounded_message(&long);
    assert!(cut.len() <= MAX_MESSAGE_BYTES, "{} bytes", cut.len());
    assert!(cut.ends_with(CUT_MARK));
    assert_eq!(bounded_message("short"), "short");
}
