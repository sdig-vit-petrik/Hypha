//! `hypha node` -- process introspection for the hypha bus: list and info.

use crate::cli::{connect, parse_cli};
use clap::{Parser, Subcommand};
use hypha_sdk::NodeInfo;
use hypha_sdk::{BusNode, domain};
use std::process::ExitCode;

/// Process introspection for the hypha bus: list and info.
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

/// Runs the tool; `args` is the whole command line, `args[0]` the name it shows.
pub(crate) fn main(args: Vec<String>) -> ExitCode {
    let cli: Cli = match parse_cli(&args) {
        Ok(cli) => cli,
        Err(code) => return code,
    };
    let bus = match connect("hypha node: ", "_hyphacli_node") {
        Ok(bus) => bus,
        Err(code) => return code,
    };

    match cli.verb {
        Verb::List => run_list(&bus),
        Verb::Info { name } => run_info(&bus, &name),
    }
}
