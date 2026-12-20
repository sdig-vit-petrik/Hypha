//! `hypha doctor` -- a one-shot health check of a bus domain.

use crate::cli::{connect, parse_cli, stop_on_signals};
use clap::Parser;
use hypha_sdk::message::DecodeOwned as _;
use hypha_sdk::msgs::hypha_msgs::NodeState;
use hypha_sdk::{BusNode, NodeInfo, StreamFollower, StreamSelector, TopicInfo};
use hypha_tools::figures::format_bytes;
use hypha_tools::following::{Following, IDLE_WAIT};
use hypha_tools::health::{self, Finding, Severity};
use hypha_tools::replay_sync::parse_seconds;
use hypha_tools::stream::follow_error_text;
use std::collections::BTreeMap;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The pause between two rounds of `--wait`.
const RETRY_PAUSE: Duration = Duration::from_millis(250);

/// The exit code of an unhealthy domain.
const UNHEALTHY: u8 = 2;

/// Check the health of a bus domain once and list what is wrong.
#[derive(Debug, Parser)]
#[command(
    name = "hypha doctor",
    after_help = "Each line is one finding: ERROR or WARN, a stable code, and the node, topic or \
                  check it is about. A node's verdict is its own ~/state: an input or a check is \
                  an error while it holds the node back.\n\nExit codes: 0 healthy, 1 the check \
                  failed, 2 unhealthy."
)]
struct Cli {
    /// Check only these nodes and their topics. Default: every node of the domain.
    nodes: Vec<String>,
    /// How long to wait for the ~/state of each node, in seconds.
    #[arg(long, value_name = "s", default_value = "2", value_parser = parse_window)]
    window: Duration,
    /// Check again until the domain is healthy, for at most this many seconds.
    #[arg(long, value_name = "s", value_parser = parse_wait)]
    wait: Option<Duration>,
}

fn parse_window(text: &str) -> Result<Duration, String> {
    parse_seconds("--window", text)
}

fn parse_wait(text: &str) -> Result<Duration, String> {
    parse_seconds("--wait", text)
}

/// What one round found.
struct Round {
    findings: Vec<Finding>,
    nodes: usize,
    reporting: usize,
    /// The domain checked, empty for the domain "none".
    domain: String,
    /// The shared memory the domain holds, when it has a directory.
    held: Option<u64>,
}

impl Round {
    fn healthy(&self) -> bool {
        self.findings.iter().all(|finding| finding.severity != Severity::Error)
    }
}

/// The topic a node reports its state on.
pub(crate) fn state_topic(node: &str) -> String {
    format!("/{}/state", node.trim_start_matches('/'))
}

/// The schema hash of a `~/state` frame.
pub(crate) fn state_schema_hash() -> Option<u64> {
    hypha_sdk::schema_hash_from_md5(NodeState::SCHEMA_HASH)
}

/// Whether `stream` is the `~/state` of `node`, published by it.
pub(crate) fn is_state_of(stream: &TopicInfo, node: &str, state_hash: Option<u64>) -> bool {
    stream.name == state_topic(node)
        && Some(stream.schema_hash) == state_hash
        && stream.publisher_nodes.iter().any(|publisher| publisher == node)
}

/// Whether `stream` touches one of `nodes`; every stream when none is named.
fn touches(stream: &TopicInfo, nodes: &[String]) -> bool {
    nodes.is_empty()
        || stream
            .publisher_nodes
            .iter()
            .chain(&stream.subscriber_nodes)
            .any(|node| nodes.contains(node))
}

/// The `~/state` of each node in `names` that arrives within `window`: the decoded state, or
/// why it does not decode.
pub(crate) fn read_states(
    bus: &Arc<BusNode>,
    names: &[String],
    window: Duration,
    stop: &AtomicBool,
) -> Result<BTreeMap<String, Result<NodeState, String>>, String> {
    let mut states = BTreeMap::new();
    if names.is_empty() {
        return Ok(states);
    }
    let state_hash = state_schema_hash();
    let follower = StreamFollower::new(
        names.iter().map(|name| state_topic(name)).collect(),
        StreamSelector::default(),
        0,
    );
    let mut following = Following::inline(bus, follower).map_err(|error| error.to_string())?;
    let deadline = Instant::now().checked_add(window).unwrap_or_else(Instant::now);
    while states.len() < names.len() && !stop.load(Ordering::Relaxed) {
        following.pass(bus).map_err(|error| follow_error_text(bus, &error))?;
        while let Some(sample) = following.next_sample()? {
            let (Some(identity), Some(bytes)) = (sample.identity(), sample.bytes()) else {
                continue;
            };
            let topic_of = |name: &&String| state_topic(name) == identity.topic;
            let Some(name) = names.iter().find(topic_of) else { continue };
            if Some(identity.schema_hash) != state_hash {
                continue;
            }
            let state = NodeState::decode_from(bytes).map_err(|error| error.to_string());
            states.insert(name.clone(), state);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        following.wait(bus, left.min(IDLE_WAIT))?;
    }
    Ok(states)
}

/// The streams of the domain that touch `nodes`; every stream when none is named.
fn listing(bus: &BusNode, nodes: &[String]) -> Result<Vec<TopicInfo>, String> {
    Ok(bus.list_topics()?.into_iter().filter(|stream| touches(stream, nodes)).collect())
}

/// One check of the domain: the registry, the `~/state` of each node, then the listing. The
/// listing is taken after the states, so a topic finding and a state are of one moment.
fn check_once(bus: &Arc<BusNode>, cli: &Cli, stop: &AtomicBool) -> Result<Round, String> {
    let wanted = |node: &NodeInfo| cli.nodes.is_empty() || cli.nodes.contains(&node.name);
    let nodes: Vec<NodeInfo> = bus
        .list_nodes()?
        .into_iter()
        .filter(|node| !hypha_sdk::is_cli_node_name(&node.name) && wanted(node))
        .collect();
    let topics = listing(bus, &cli.nodes)?;

    let mut findings = Vec::new();
    for name in &cli.nodes {
        if !nodes.iter().any(|node| &node.name == name) {
            let detail = "the registry does not list it".to_owned();
            findings.push(Finding::of_node(Severity::Error, "NODE_MISSING", name, detail));
        }
    }
    let domain = hypha_sdk::domain()?;
    let held = hypha_sdk::clean::domain_shared_memory(&domain)?;
    findings.extend(health::registry_findings(&nodes, &topics, held));

    let state_hash = state_schema_hash();
    let mut reporting = Vec::new();
    for node in nodes.iter().filter(|node| node.is_alive) {
        if topics.iter().any(|stream| is_state_of(stream, &node.name, state_hash)) {
            reporting.push(node.name.clone());
        } else {
            let detail = "publishes no ~/state".to_owned();
            findings.push(Finding::of_node(Severity::Warn, "NO_STATE", &node.name, detail));
        }
    }
    let states = read_states(bus, &reporting, cli.window, stop)?;
    for name in &reporting {
        match states.get(name) {
            Some(Ok(state)) => findings.extend(health::state_findings(name, state)),
            Some(Err(reason)) => findings.push(Finding::of_node(
                Severity::Error,
                "STATE_UNDECODABLE",
                name,
                reason.clone(),
            )),
            None => findings.push(Finding::of_node(
                Severity::Error,
                "STATE_SILENT",
                name,
                format!("no ~/state within {:.1} s", cli.window.as_secs_f64()),
            )),
        }
    }
    findings.extend(health::listing_findings(&listing(bus, &cli.nodes)?));
    findings.sort_by_key(|finding| std::cmp::Reverse(finding.severity));
    Ok(Round { findings, nodes: nodes.len(), reporting: reporting.len(), domain, held })
}

/// The last line: the domain, its size and the verdict.
fn summary(round: &Round) -> String {
    let memory = round
        .held
        .map_or_else(String::new, |bytes| format!(", {} of shared memory", format_bytes(bytes)));
    let count = |severity| round.findings.iter().filter(|f| f.severity == severity).count();
    let verdict = if round.healthy() { "healthy" } else { "unhealthy" };
    format!(
        "hypha doctor: {}{memory}: {} nodes, {} report a state; {} errors, {} warnings: {verdict}",
        hypha_sdk::clean::domain_label(&round.domain),
        round.nodes,
        round.reporting,
        count(Severity::Error),
        count(Severity::Warn),
    )
}

/// Runs the tool; `args` is the whole command line, `args[0]` the name it shows.
pub(crate) fn main(args: Vec<String>) -> ExitCode {
    let cli: Cli = match parse_cli(&args) {
        Ok(cli) => cli,
        Err(code) => return code,
    };
    let stop = match stop_on_signals("hypha doctor: ") {
        Ok(flag) => flag,
        Err(code) => return code,
    };
    let bus = match connect("hypha doctor: ", "_hyphacli_doctor") {
        Ok(bus) => Arc::new(bus),
        Err(code) => return code,
    };
    let give_up = cli.wait.and_then(|wait| Instant::now().checked_add(wait));
    loop {
        let round = match check_once(&bus, &cli, &stop) {
            Ok(round) => round,
            Err(error) => {
                eprintln!("hypha doctor: {error}");
                return ExitCode::FAILURE;
            }
        };
        let again = !round.healthy()
            && !stop.load(Ordering::Relaxed)
            && give_up.is_some_and(|deadline| Instant::now() < deadline);
        if again {
            std::thread::sleep(RETRY_PAUSE);
            continue;
        }
        for finding in &round.findings {
            println!("{finding}");
        }
        println!("{}", summary(&round));
        return if round.healthy() { ExitCode::SUCCESS } else { ExitCode::from(UNHEALTHY) };
    }
}
