//! The health of a domain as findings: one fact each, with a stable code, the node, topic or
//! check it is about, and a severity.
//!
//! The verdict of a node is the node's own: `~/state` says `INPUTS_USABLE`, `WAITING` or
//! `DEGRADED` by the one rule of `hypha_node::node_state`. A finding explains it and adds
//! nothing to it: an input or a check that holds a node back is an error while the node is
//! not usable, and a warning otherwise. `hypha top` and `hypha doctor` read these rules, so
//! the two show one verdict.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use hypha_sdk::msgs::hypha_msgs::{NodeCheck, NodeState, RequiredInput};
use hypha_sdk::{NodeInfo, TopicInfo};

use crate::approx_f64;

/// How much a finding weighs: an error makes the domain unhealthy, a warning only shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Shown; the domain stays healthy.
    Warn,
    /// The domain is unhealthy.
    Error,
}

/// One fact about the health of a domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// Whether it makes the domain unhealthy.
    pub severity: Severity,
    /// The stable code, such as `INPUT_STALE`.
    pub code: &'static str,
    /// The node it is about.
    pub node: Option<String>,
    /// The topic it is about.
    pub topic: Option<String>,
    /// The application check it is about.
    pub check: Option<String>,
    /// What was seen, for a person.
    pub detail: String,
}

impl Finding {
    /// A finding about `node`.
    #[must_use]
    pub fn of_node(severity: Severity, code: &'static str, node: &str, detail: String) -> Self {
        Self { severity, code, node: Some(node.to_owned()), topic: None, check: None, detail }
    }

    fn of_topic(severity: Severity, code: &'static str, topic: &str, detail: String) -> Self {
        Self { severity, code, node: None, topic: Some(topic.to_owned()), check: None, detail }
    }
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let word = match self.severity {
            Severity::Warn => "WARN ",
            Severity::Error => "ERROR",
        };
        write!(f, "{word} {}", self.code)?;
        if let Some(node) = &self.node {
            write!(f, " node={node}")?;
        }
        if let Some(topic) = &self.topic {
            write!(f, " topic={topic}")?;
        }
        if let Some(check) = &self.check {
            write!(f, " check={check}")?;
        }
        if !self.detail.is_empty() {
            write!(f, ": {}", self.detail)?;
        }
        Ok(())
    }
}

/// The word of a check level, as `diagnostic_msgs` names it.
#[must_use]
pub fn check_level_word(level: u8) -> String {
    match level {
        NodeCheck::OK => "OK".to_owned(),
        NodeCheck::WARN => "WARN".to_owned(),
        NodeCheck::ERROR => "ERROR".to_owned(),
        NodeCheck::STALE => "STALE".to_owned(),
        NodeCheck::NOT_SET => "NOT_SET".to_owned(),
        other => format!("LEVEL {other}"),
    }
}

/// Whether the state counts the check against the node: any level but `OK` and `WARN`.
#[must_use]
pub fn check_blocks(check: &NodeCheck) -> bool {
    !matches!(check.level, NodeCheck::OK | NodeCheck::WARN)
}

/// Whether an input holds its node back: a verdict other than usable, or stagnant data.
#[must_use]
pub fn input_unusable(input: &RequiredInput) -> bool {
    input.verdict != RequiredInput::USABLE || input.stagnant
}

/// The findings of one node's `~/state`.
#[must_use]
pub fn state_findings(node: &str, state: &NodeState) -> Vec<Finding> {
    let known_state =
        matches!(state.state, NodeState::INPUTS_USABLE | NodeState::WAITING | NodeState::DEGRADED);
    let held_back = state.state != NodeState::INPUTS_USABLE;
    let weight = if held_back { Severity::Error } else { Severity::Warn };
    let mut findings = Vec::new();
    if !known_state {
        let detail = format!("state code {}", state.state);
        findings.push(Finding::of_node(Severity::Error, "NODE_STATE_UNKNOWN", node, detail));
    }
    for input in &state.inputs {
        findings.extend(input_findings(node, input, weight));
    }
    for check in &state.checks {
        let (code, severity) = match check.level {
            NodeCheck::OK => continue,
            NodeCheck::WARN => ("CHECK_WARN", Severity::Warn),
            NodeCheck::ERROR => ("CHECK_ERROR", weight),
            NodeCheck::STALE => ("CHECK_STALE", weight),
            NodeCheck::NOT_SET => ("CHECK_NOT_SET", weight),
            _ => ("CHECK_LEVEL_UNKNOWN", Severity::Error),
        };
        // A check never set has no message: what it checks says what is missing.
        let detail = if check.message.is_empty() {
            check.description.clone()
        } else {
            check.message.clone()
        };
        let mut finding = Finding::of_node(severity, code, node, detail);
        finding.check = Some(check.name.clone());
        findings.push(finding);
    }
    if state.log_lines_dropped > 0 {
        let detail = format!("{} console lines", state.log_lines_dropped);
        findings.push(Finding::of_node(Severity::Warn, "LOG_LINES_DROPPED", node, detail));
    }
    if state.log_write_failures > 0 {
        let detail = format!("{} writes", state.log_write_failures);
        findings.push(Finding::of_node(Severity::Warn, "LOG_WRITE_FAILED", node, detail));
    }
    let explained = findings.iter().any(|finding| finding.severity == Severity::Error);
    if held_back && known_state && !explained {
        let code = if state.state == NodeState::WAITING { "NODE_WAITING" } else { "NODE_DEGRADED" };
        findings.push(Finding::of_node(Severity::Error, code, node, String::new()));
    }
    findings
}

fn input_findings(node: &str, input: &RequiredInput, weight: Severity) -> Vec<Finding> {
    let with_topic = |severity, code, detail| {
        let mut finding = Finding::of_node(severity, code, node, detail);
        finding.topic = Some(input.topic.clone());
        finding
    };
    let age = format!("last {:.2} s ago", approx_f64(input.age_nanos) / 1e9);
    let mut findings = Vec::new();
    match input.verdict {
        RequiredInput::USABLE => {}
        RequiredInput::NEVER_ARRIVED => {
            findings.push(with_topic(weight, "INPUT_NEVER_ARRIVED", String::new()));
        }
        RequiredInput::STALE => findings.push(with_topic(weight, "INPUT_STALE", age)),
        other => findings.push(with_topic(
            Severity::Error,
            "INPUT_VERDICT_UNKNOWN",
            format!("verdict code {other}"),
        )),
    }
    if input.stagnant {
        findings.push(with_topic(weight, "INPUT_STAGNANT", "the data stopped changing".into()));
    }
    let lost = [
        ("dropped", input.dropped),
        ("rejected", input.rejected),
        ("undecodable", input.undecodable),
    ];
    let counts: Vec<String> = lost
        .iter()
        .filter(|(_, count)| *count > 0)
        .map(|(what, n)| format!("{n} {what}"))
        .collect();
    if !counts.is_empty() {
        findings.push(with_topic(Severity::Warn, "INPUT_LOSS", counts.join(", ")));
    }
    findings
}

/// The findings of the node registry: a node that died without leaving it. While a stream of
/// `topics` names it, its ports hold their shared memory: an error that names those topics and
/// what frees them. Once they are reclaimed only its node file is left: a warning.
/// `domain_bytes` is the shared memory the domain holds, when it can be read.
#[must_use]
pub fn registry_findings(
    nodes: &[NodeInfo],
    topics: &[TopicInfo],
    domain_bytes: Option<u64>,
) -> Vec<Finding> {
    let held = domain_bytes.map_or_else(String::new, |bytes| {
        format!(" The domain holds {bytes} bytes of shared memory in all.")
    });
    nodes
        .iter()
        .filter(|node| !node.is_alive)
        .map(|node| {
            let names = |stream: &TopicInfo| {
                stream
                    .publisher_nodes
                    .iter()
                    .chain(&stream.subscriber_nodes)
                    .any(|n| *n == node.name)
            };
            let holding: BTreeSet<&str> =
                topics.iter().filter(|stream| names(stream)).map(|s| s.name.as_str()).collect();
            if holding.is_empty() {
                let detail = format!(
                    "pid {} is gone. Its ports are reclaimed; its node file stays until a node \
                     named '{}' starts or `hypha clean` runs with the domain stopped.",
                    node.pid, node.name
                );
                return Finding::of_node(Severity::Warn, "NODE_DEAD", &node.name, detail);
            }
            let detail = format!(
                "pid {} is gone. Its ports on {} keep their shared memory until a live endpoint \
                 of those topics probes it (each session probes every 5 s of steady time, from \
                 its WaitSet tick, its loans and its receives; a topic with no live endpoint is \
                 never probed), a node named '{}' starts, or `hypha clean` runs with the domain \
                 stopped.{held}",
                node.pid,
                holding.into_iter().collect::<Vec<_>>().join(", "),
                node.name
            );
            Finding::of_node(Severity::Error, "NODE_DEAD", &node.name, detail)
        })
        .collect()
}

/// The findings of a bus listing: a topic published under several schemas, a subscribed
/// topic that nothing publishes, and subscribers that a publisher has not admitted.
#[must_use]
pub fn listing_findings(topics: &[TopicInfo]) -> Vec<Finding> {
    let mut by_name: BTreeMap<&str, Vec<&TopicInfo>> = BTreeMap::new();
    for stream in topics {
        by_name.entry(stream.name.as_str()).or_default().push(stream);
    }
    let mut findings = Vec::new();
    for (name, streams) in by_name {
        let published = streams.iter().filter(|stream| stream.published).count();
        if published > 1 {
            let detail = format!("{published} schemas are published");
            findings.push(Finding::of_topic(Severity::Warn, "SCHEMA_CONFLICT", name, detail));
        }
        let readers: Vec<&str> = streams
            .iter()
            .filter(|stream| stream.subscribed)
            .flat_map(|stream| stream.subscriber_nodes.iter().map(String::as_str))
            .collect();
        let subscribed = streams.iter().any(|stream| stream.subscribed);
        if subscribed && published == 0 {
            let detail = if readers.is_empty() {
                "subscribed".to_owned()
            } else {
                format!("subscribed by {}", readers.join(", "))
            };
            findings.push(Finding::of_topic(Severity::Warn, "NO_PUBLISHER", name, detail));
        }
        let waiting: usize = streams.iter().map(|stream| stream.waiting_subscribers).sum();
        if waiting > 0 {
            let who = if waiting == 1 {
                "1 subscriber waits".to_owned()
            } else {
                format!("{waiting} subscribers wait")
            };
            let detail = format!(
                "{who} to be admitted by a publisher: the publisher tries at its next loan or \
                 its node's WaitSet tick, and its node's log names a refused try"
            );
            findings.push(Finding::of_topic(Severity::Warn, "SUBSCRIBER_WAITING", name, detail));
        }
    }
    findings
}
