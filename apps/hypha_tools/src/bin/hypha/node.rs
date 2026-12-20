//! `hypha node` -- process introspection for the hypha bus: list, info and graph.

mod graph;

use crate::cli::{connect, parse_cli, stop_on_signals};
use crate::doctor::{is_state_of, read_states, state_schema_hash};
use clap::{Parser, Subcommand};
use hypha_sdk::NodeInfo;
use hypha_sdk::{BusNode, domain};
use hypha_tools::replay_sync::parse_seconds;
use std::collections::{BTreeMap, BTreeSet};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

/// Process introspection for the hypha bus: list, info and graph.
#[derive(Debug, Parser)]
#[command(
    name = "hypha node",
    after_help = "`info` names the topics a node publishes and subscribes, as the transport lists \
                  their ports; it shows no settings."
)]
struct Cli {
    #[command(subcommand)]
    verb: Verb,
}

#[derive(Debug, Subcommand)]
enum Verb {
    /// Every process the bus's node registry currently knows about, alive or dead.
    List,
    /// Detail for the nodes of one name (name, executable, pid) and the topics they
    /// publish and subscribe; the processes of one CLI tool share its name.
    Info {
        /// Node name.
        name: String,
    },
    /// The node graph in Graphviz DOT on standard output: which node publishes to which,
    /// coloured by each node's health, with the loops between nodes. Render it with
    /// `hypha node graph | dot -Tsvg -o graph.svg`.
    Graph {
        /// Draw topics as vertices of their own, as `rqt_graph` does.
        #[arg(long)]
        topics: bool,
        /// Keep `/clock`, `/hypha/...` and the `~/state` topics.
        #[arg(long)]
        infrastructure: bool,
        /// Keep only vertices whose name contains this text, and their neighbours.
        #[arg(long, value_name = "text", default_value = "")]
        filter: String,
        /// How long to wait for the ~/state of each node, in seconds.
        #[arg(long, value_name = "s", default_value = "2", value_parser = parse_window)]
        window: Duration,
    },
}

fn parse_window(text: &str) -> Result<Duration, String> {
    parse_seconds("--window", text)
}

fn display_name(node: &NodeInfo) -> &str {
    if node.name.is_empty() { "<unnamed>" } else { &node.name }
}

fn print_one_line(node: &NodeInfo) {
    let state = if node.is_alive { "alive" } else { "dead" };
    let exe = if node.executable.is_empty() { "?" } else { &node.executable };
    println!("{state:<6} {:<28} pid={:<8} exe={exe}", display_name(node), node.pid);
}

fn run_list(bus: &BusNode) -> ExitCode {
    let nodes = match bus.list_nodes() {
        Ok(nodes) => nodes,
        Err(cause) => {
            eprintln!("hypha node: {cause}");
            return ExitCode::FAILURE;
        }
    };
    if nodes.is_empty() {
        println!(
            "(no nodes -- either nothing is running yet, or this backend has no node registry to query)"
        );
        return ExitCode::SUCCESS;
    }
    for node in &nodes {
        print_one_line(node);
    }
    ExitCode::SUCCESS
}

fn run_info(bus: &BusNode, name: &str) -> ExitCode {
    let nodes = match bus.list_nodes() {
        Ok(nodes) => nodes,
        Err(cause) => {
            eprintln!("hypha node: {cause}");
            return ExitCode::FAILURE;
        }
    };
    // Every process of a CLI tool holds the tool's name, so one name can list several nodes.
    let mut matching: Vec<&NodeInfo> = Vec::new();
    for node in &nodes {
        if node.name == name {
            matching.push(node);
        }
    }
    if matching.is_empty() {
        eprintln!("hypha node: no node named '{name}' (currently alive or recently dead)");
        return ExitCode::FAILURE;
    }

    let selected_domain = match domain() {
        Ok(value) => value,
        Err(error) => {
            eprintln!("hypha node: {error}");
            return ExitCode::FAILURE;
        }
    };
    for node in matching {
        println!(
            "Node [{}]
  state:      {}
  pid:        {}
  executable: {}
  domain:     {}
",
            display_name(node),
            if node.is_alive { "alive" } else { "dead" },
            node.pid,
            if node.executable.is_empty() { "?" } else { &node.executable },
            if selected_domain.is_empty() { "<none>" } else { &selected_domain },
        );
    }

    let topics = match bus.list_topics() {
        Ok(topics) => topics,
        Err(cause) => {
            eprintln!("hypha node: {cause}");
            return ExitCode::FAILURE;
        }
    };
    let named = |nodes: &[String]| nodes.iter().any(|node| node == name);
    let publishes = topics.iter().filter(|topic| named(&topic.publisher_nodes));
    let subscribes = topics.iter().filter(|topic| named(&topic.subscriber_nodes));
    print_topics("Publications", publishes.map(|topic| topic.name.as_str()));
    print_topics("Subscriptions", subscribes.map(|topic| topic.name.as_str()));

    ExitCode::SUCCESS
}

/// Prints `heading` and one line per topic, each once, sorted; `(none)` for none.
fn print_topics<'a>(heading: &str, topics: impl Iterator<Item = &'a str>) {
    let topics: std::collections::BTreeSet<&str> = topics.collect();
    println!("{heading}:");
    if topics.is_empty() {
        println!("  (none)");
    }
    for topic in topics {
        println!("  {topic}");
    }
}

/// The graph of every node the registry lists or that holds a port of the listing, CLI tools
/// left out. A node's health is its `~/state` read within `window`.
fn run_graph(bus: &Arc<BusNode>, options: &graph::Options<'_>, window: Duration) -> ExitCode {
    let stop = match stop_on_signals("hypha node: ") {
        Ok(flag) => flag,
        Err(code) => return code,
    };
    let listed = bus.list_nodes().and_then(|nodes| Ok((nodes, bus.list_topics()?)));
    let (nodes, topics) = match listed {
        Ok(listed) => listed,
        Err(cause) => {
            eprintln!("hypha node: {cause}");
            return ExitCode::FAILURE;
        }
    };
    let shown = |name: &str| !name.is_empty() && !hypha_sdk::is_cli_node_name(name);
    let mut alive: BTreeMap<&str, Option<bool>> = BTreeMap::new();
    for node in nodes.iter().filter(|node| shown(&node.name)) {
        let entry = alive.entry(node.name.as_str()).or_insert(Some(false));
        if node.is_alive {
            *entry = Some(true);
        }
    }
    let mut ports: BTreeMap<&str, (BTreeSet<&str>, BTreeSet<&str>)> = BTreeMap::new();
    for stream in &topics {
        for node in stream.publisher_nodes.iter().filter(|node| shown(node)) {
            ports.entry(node).or_default().0.insert(&stream.name);
        }
        for node in stream.subscriber_nodes.iter().filter(|node| shown(node)) {
            ports.entry(node).or_default().1.insert(&stream.name);
        }
    }
    for name in ports.keys() {
        alive.entry(name).or_insert(None);
    }

    let state_hash = state_schema_hash();
    let reports = |name: &str| topics.iter().any(|stream| is_state_of(stream, name, state_hash));
    let reporting: Vec<String> = alive
        .iter()
        .filter(|(name, is_alive)| **is_alive == Some(true) && reports(name))
        .map(|(name, _)| (*name).to_owned())
        .collect();
    let states = match read_states(bus, &reporting, window, &stop) {
        Ok(states) => states,
        Err(cause) => {
            eprintln!("hypha node: {cause}");
            return ExitCode::FAILURE;
        }
    };

    let none = (BTreeSet::new(), BTreeSet::new());
    let facts: Vec<graph::NodeFacts<'_>> = alive
        .iter()
        .map(|(name, is_alive)| {
            let (publishes, subscribes) = ports.get(name).unwrap_or(&none);
            let state = states.get(*name).and_then(|state| state.as_ref().ok());
            graph::NodeFacts {
                name,
                health: graph::Health::of(
                    *is_alive,
                    reporting.iter().any(|r| r.as_str() == *name),
                    state,
                ),
                publishes: publishes.iter().copied().collect(),
                subscribes: subscribes.iter().copied().collect(),
            }
        })
        .collect();
    print!("{}", graph::to_dot(&graph::build(&facts, options)));
    ExitCode::SUCCESS
}

/// Runs the tool; `args` is the whole command line, `args[0]` the name it shows.
pub(crate) fn main(args: Vec<String>) -> ExitCode {
    let cli: Cli = match parse_cli(&args) {
        Ok(cli) => cli,
        Err(code) => return code,
    };
    let bus = match connect("hypha node: ", "_hyphacli_node") {
        Ok(bus) => Arc::new(bus),
        Err(code) => return code,
    };

    match cli.verb {
        Verb::List => run_list(&bus),
        Verb::Info { name } => run_info(&bus, &name),
        Verb::Graph { topics, infrastructure, filter, window } => {
            let view = if topics { graph::View::Topics } else { graph::View::Nodes };
            let options = graph::Options { view, infrastructure, filter: &filter };
            run_graph(&bus, &options, window)
        }
    }
}
