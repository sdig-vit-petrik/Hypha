//! The health rules of `hypha top` and `hypha doctor`: the findings of a listing, the registry
//! and a node's `~/state`.
#![cfg(test)]

use hypha_sdk::msgs::hypha_msgs::{NodeCheck, NodeState, RequiredInput};
use hypha_sdk::{NodeInfo, TopicInfo};
use hypha_tools::health::{Finding, Severity, listing_findings, registry_findings, state_findings};

fn stream(name: &str, schema_hash: u64, publishers: &[&str], subscribers: &[&str]) -> TopicInfo {
    let names = |nodes: &[&str]| nodes.iter().map(|node| (*node).to_owned()).collect();
    TopicInfo {
        name: name.to_owned(),
        schema_hash,
        published: !publishers.is_empty(),
        publishers: publishers.len(),
        subscribed: !subscribers.is_empty(),
        subscribers: subscribers.len(),
        publisher_nodes: names(publishers),
        subscriber_nodes: names(subscribers),
        waiting_subscribers: 0,
    }
}

fn lines(findings: &[Finding]) -> Vec<String> {
    findings.iter().map(ToString::to_string).collect()
}

#[test]
fn the_listing_names_a_topic_of_two_schemas_and_one_nobody_publishes() {
    let topics = [
        stream("/odom", 1, &["a"], &["b"]),
        stream("/odom", 2, &["c"], &[]),
        stream("/cmd", 3, &[], &["b", "d"]),
        stream("/ok", 4, &["a"], &["b"]),
    ];
    assert_eq!(
        lines(&listing_findings(&topics)),
        [
            "WARN  NO_PUBLISHER topic=/cmd: subscribed by b, d",
            "WARN  SCHEMA_CONFLICT topic=/odom: 2 schemas are published",
        ]
    );
}

/// A dead node whose ports a stream still names is an error that names the topics; one whose
/// ports are reclaimed is a warning about its node file alone (#877). A live node is nothing.
#[test]
fn a_dead_node_is_an_error_until_its_ports_are_reclaimed() {
    let node = |name: &str, is_alive| NodeInfo {
        name: name.to_owned(),
        executable: String::new(),
        pid: 41,
        is_alive,
    };
    let nodes = [node("up", true), node("gone", false)];
    let held = [stream("/b", 1, &["gone"], &["up"]), stream("/a", 2, &["up"], &["gone"])];
    let found = lines(&registry_findings(&nodes, &held, Some(8192)));
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("ERROR NODE_DEAD node=gone: pid 41 is gone. Its ports on /a, /b keep")
    );
    assert!(found[0].contains("a topic with no live endpoint is never probed"), "{}", found[0]);
    assert!(found[0].contains("a node named 'gone' starts, or `hypha clean` runs"), "{}", found[0]);
    assert!(found[0].ends_with("The domain holds 8192 bytes of shared memory in all."));

    let reclaimed = [stream("/a", 2, &["up"], &[])];
    assert_eq!(
        lines(&registry_findings(&nodes, &reclaimed, Some(8192))),
        ["WARN  NODE_DEAD node=gone: pid 41 is gone. Its ports are reclaimed; its node file \
             stays until a node named 'gone' starts or `hypha clean` runs with the domain stopped."]
    );
}

/// A subscriber that a publisher has not admitted is a warning on its topic, counted over the
/// topic's schemas.
#[test]
fn a_waiting_subscriber_is_a_warning_on_its_topic() {
    let waiting =
        |count| TopicInfo { waiting_subscribers: count, ..stream("/cam", 1, &["a"], &["b"]) };
    let found = lines(&listing_findings(&[waiting(1)]));
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0]
            .starts_with("WARN  SUBSCRIBER_WAITING topic=/cam: 1 subscriber waits to be admitted")
    );
    let two = [waiting(1), TopicInfo { schema_hash: 2, ..waiting(1) }];
    assert!(lines(&listing_findings(&two)).iter().any(|line| line.contains("2 subscribers wait")));
    assert!(listing_findings(&[waiting(0)]).is_empty());
}

/// An input or check weighs as an error only while the node's own state is not usable.
#[test]
fn a_finding_is_an_error_only_while_the_node_is_held_back() {
    let late = RequiredInput {
        topic: "/a".into(),
        verdict: RequiredInput::STALE,
        ..RequiredInput::default()
    };
    let failed = NodeCheck { name: "C".into(), level: NodeCheck::STALE, ..NodeCheck::default() };
    let cases = [
        (NodeState::DEGRADED, Severity::Error),
        (NodeState::WAITING, Severity::Error),
        (NodeState::INPUTS_USABLE, Severity::Warn),
    ];
    for (code, severity) in cases {
        let state = NodeState {
            state: code,
            inputs: vec![late.clone()],
            checks: vec![failed.clone()],
            ..NodeState::default()
        };
        let weights: Vec<Severity> =
            state_findings("n", &state).iter().map(|finding| finding.severity).collect();
        assert_eq!(weights, [severity, severity], "state {code}");
    }
}

#[test]
fn an_unknown_state_verdict_or_level_is_an_error() {
    let state = NodeState {
        state: 9,
        inputs: vec![RequiredInput { topic: "/a".into(), verdict: 7, ..RequiredInput::default() }],
        checks: vec![NodeCheck { name: "C".into(), level: 5, ..NodeCheck::default() }],
        ..NodeState::default()
    };
    assert_eq!(
        lines(&state_findings("n", &state)),
        [
            "ERROR NODE_STATE_UNKNOWN node=n: state code 9",
            "ERROR INPUT_VERDICT_UNKNOWN node=n topic=/a: verdict code 7",
            "ERROR CHECK_LEVEL_UNKNOWN node=n check=C",
        ]
    );
}
