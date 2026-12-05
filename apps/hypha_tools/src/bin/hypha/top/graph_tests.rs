//! Tests of the node graph: edges, loop grading, filters and the DOT export.
#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "a failing test stops with its message"
)]

use super::*;

/// A node that reads `input` and writes `output`.
fn node<'a>(name: &'a str, input: &'a str, output: &'a str) -> NodeFacts<'a> {
    NodeFacts { name, health: Health::Ok, publishes: vec![output], subscribes: vec![input] }
}

fn options(view: View) -> Options<'static> {
    Options { view, infrastructure: false, filter: "" }
}

#[test]
fn a_chain_has_edges_and_no_loop() {
    let nodes = [node("a", "/in", "/x"), node("b", "/x", "/out")];
    let graph = build(&nodes, &options(View::Nodes));
    assert_eq!(graph.edges.len(), 1);
    assert_eq!((graph.edges[0].from, graph.edges[0].to), (0, 1));
    assert_eq!(graph.edges[0].label, "/x");
    assert!(graph.loops.is_empty(), "{:?}", graph.loops);
    assert!(graph.vertices.iter().all(|vertex| vertex.level == LoopLevel::None));
}

#[test]
fn a_loop_between_nodes_is_reported() {
    let nodes = [node("controller", "/state", "/cmd"), node("plant", "/cmd", "/state")];
    let graph = build(&nodes, &options(View::Nodes));
    assert_eq!(graph.loops.len(), 1);
    assert_eq!(graph.loops[0].nodes, ["controller", "plant"]);
    assert_eq!(graph.loops[0].level, LoopLevel::Feedback);
    assert!(graph.edges.iter().all(|edge| edge.level == LoopLevel::Feedback));
}

#[test]
fn a_node_reading_its_own_output_is_a_self_loop() {
    let nodes = [node("echo", "/x", "/x")];
    let graph = build(&nodes, &options(View::Nodes));
    assert!(graph.vertices[0].self_loop);
    assert!(graph.edges.is_empty(), "{:?}", graph.edges);
    assert_eq!(graph.loops[0].level, LoopLevel::Feedback);
}

#[test]
fn infrastructure_topics_are_hidden_unless_asked_for() {
    let nodes = [node("a", "/clock", "/a/state")];
    let hidden = build(&nodes, &options(View::Topics));
    assert_eq!(hidden.vertices.len(), 1);
    let shown_options = Options { view: View::Topics, infrastructure: true, filter: "" };
    let shown = build(&nodes, &shown_options);
    let names: Vec<&str> = shown.vertices.iter().map(|vertex| vertex.name.as_str()).collect();
    assert_eq!(names, ["a", "/a/state", "/clock"]);
}

#[test]
fn the_filter_keeps_matches_and_their_neighbours() {
    let nodes = [node("a", "/in", "/x"), node("b", "/x", "/y"), node("c", "/y", "/z")];
    let filter = Options { view: View::Nodes, infrastructure: false, filter: "a" };
    let graph = build(&nodes, &filter);
    let names: Vec<&str> = graph.vertices.iter().map(|vertex| vertex.name.as_str()).collect();
    assert_eq!(names, ["a", "b"]);
    assert_eq!(graph.edges.len(), 1);
}

#[test]
fn health_follows_liveness_and_state() {
    let now = Instant::now();
    let usable = (NodeState { state: NodeState::INPUTS_USABLE, ..NodeState::default() }, now);
    assert_eq!(Health::of(Some(false), Some(&usable), now), Health::Dead);
    assert_eq!(Health::of(None, None, now), Health::Dead);
    assert_eq!(Health::of(Some(true), None, now), Health::NoState);
    assert_eq!(Health::of(Some(true), Some(&usable), now), Health::Ok);
    let later = now.checked_add(Duration::from_secs(10)).unwrap();
    assert_eq!(Health::of(Some(true), Some(&usable), later), Health::Silent);
    let waiting = (NodeState { state: NodeState::WAITING, ..NodeState::default() }, now);
    assert_eq!(Health::of(Some(true), Some(&waiting), now), Health::Waiting);
}

#[test]
fn the_dot_export_names_vertices_and_loops() {
    let nodes = [node("ping", "/pong", "/ping"), node("pong", "/ping", "/pong")];
    let graph = build(&nodes, &options(View::Nodes));
    let dot = to_dot(&graph);
    assert!(dot.starts_with("digraph hypha {"));
    assert!(dot.contains("label=\"ping\\nok\""));
    assert!(dot.contains("v0 -> v1 [color=\"orange\", label=\"/ping\"]"));
    assert!(dot.contains("// loop: ping, pong"));
}
