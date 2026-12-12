//! Drawing tests of the Graph tab, on a `TestBackend`.

use super::*;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

/// One stream of a bus listing, with the nodes on its ends.
fn stream(topic: &str, publisher: &str, subscriber: &str) -> hypha_sdk::TopicInfo {
    let nodes = |name: &str| if name.is_empty() { Vec::new() } else { vec![name.to_string()] };
    hypha_sdk::TopicInfo {
        name: topic.to_string(),
        schema_hash: 1,
        published: !publisher.is_empty(),
        publishers: nodes(publisher).len(),
        subscribed: !subscriber.is_empty(),
        subscribers: nodes(subscriber).len(),
        publisher_nodes: nodes(publisher),
        subscriber_nodes: nodes(subscriber),
        waiting_subscribers: 0,
    }
}

fn node(name: &str) -> NodeInfo {
    NodeInfo { name: name.to_string(), executable: String::new(), pid: 1, is_alive: true }
}

fn render(state: &mut AppState, nodes: &[NodeInfo]) -> String {
    let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
    terminal.draw(|f| draw_graph_tab(f, f.area(), state, nodes)).unwrap();
    let buffer = terminal.backend().buffer();
    let mut text = String::new();
    for (index, cell) in buffer.content.iter().enumerate() {
        if index % 120 == 0 {
            text.push('\n');
        }
        text.push_str(cell.symbol());
    }
    text
}

#[test]
fn a_loop_is_drawn_and_reported() {
    let mut state = AppState::new();
    state.set_listing(&[stream("/ping", "ping", "pong"), stream("/pong", "pong", "ping")]);
    let nodes = [node("ping"), node("pong")];
    let screen = render(&mut state, &nodes);
    assert!(screen.contains("? ping"), "{screen}");
    assert!(screen.contains("? pong"), "{screen}");
    assert!(screen.contains("[ping, pong]"), "{screen}");
    assert!(screen.contains('\u{25b6}') && screen.contains('\u{25c0}'), "{screen}");
}

#[test]
fn the_topics_view_draws_topics_and_enter_opens_the_node() {
    let mut state = AppState::new();
    state.set_listing(&[stream("/in", "", "source"), stream("/data", "source", "")]);
    let nodes = [node("source")];
    state.active_tab = Tab::Graph;
    assert!(state.graph.handle_key(KeyCode::Char('g')));
    let screen = render(&mut state, &nodes);
    assert!(screen.contains("/data") && screen.contains("/in"), "{screen}");
    assert!(screen.contains("No loops"), "{screen}");

    // Reading order is /in, source, /data. A topic without traffic stays here.
    state.graph.handle_key(KeyCode::Home);
    state.graph.handle_key(KeyCode::Enter);
    let screen = render(&mut state, &nodes);
    assert_eq!(state.graph.selected.as_deref(), Some("t:/in"));
    assert_eq!(state.active_tab, Tab::Graph);
    assert!(screen.contains("/in has carried no traffic yet"), "{screen}");

    state.graph.handle_key(KeyCode::Down);
    state.graph.handle_key(KeyCode::Enter);
    render(&mut state, &nodes);
    assert_eq!(state.graph.selected.as_deref(), Some("n:source"));
    assert_eq!(state.active_tab, Tab::NodeRegistry);
}

#[test]
fn keys_outside_the_tab_fall_through() {
    let mut view = GraphView::default();
    assert!(!view.handle_key(KeyCode::Char('q')));
    assert!(!view.handle_key(KeyCode::Char('3')));
    assert!(view.handle_key(KeyCode::Char('i')));
    assert!(view.infrastructure);
}

#[test]
fn line_ends_join_into_box_characters() {
    assert_eq!(line_char(LEFT | RIGHT), '\u{2500}');
    assert_eq!(line_char(UP | DOWN), '\u{2502}');
    assert_eq!(line_char(LEFT | DOWN), '\u{2510}');
    assert_eq!(line_char(UP | RIGHT), '\u{2514}');
    assert_eq!(line_char(UP | DOWN | LEFT | RIGHT), '\u{253c}');
}
