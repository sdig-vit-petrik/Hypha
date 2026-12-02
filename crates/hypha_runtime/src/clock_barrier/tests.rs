#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a failing test stops with its message"
)]

use super::*;

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| (*name).to_string()).collect()
}

fn first_silent(
    participants: &Participants,
    pending: &[String],
    since: Instant,
    now: Instant,
    timeout: Duration,
) -> Option<Silent> {
    first_silent_among(participants, pending.iter(), since, now, timeout)
}

#[test]
fn a_node_is_a_participant_from_its_first_report() {
    let start = Instant::now();
    let mut parts = Participants::new(start);
    assert_eq!(parts.len(), 0);
    assert!(parts.observe("a", 1, 10, start));
    assert!(!parts.observe("a", 2, 20, start));
    assert_eq!(parts.names(), names(&["a"]));
    assert_eq!(parts.get("a").map(|heard| heard.sent_nanos), Some(20));
    assert!(parts.get("b").is_none());
}

#[test]
fn an_ack_needs_a_send_time_at_or_after_the_floor() {
    let start = Instant::now();
    let required = names(&["a", "b"]);
    let mut parts = Participants::new(start);
    // A huge clock value sent before the floor is not an ack.
    parts.observe("a", u64::MAX, 99, start);
    parts.observe("b", 0, 100, start);
    assert_eq!(unacknowledged(&parts, &required, 100, 0), names(&["a"]));
    parts.observe("a", 0, 100, start);
    assert_eq!(unacknowledged(&parts, &required, 100, 0).len(), 0);
}

#[test]
fn a_partial_report_is_not_an_acknowledgement() {
    let start = Instant::now();
    let required = names(&["a"]);
    let mut parts = Participants::new(start);
    // Sent after the floor, but the clock is one short of the awaited value.
    parts.observe("a", 999, 100, start);
    assert_eq!(unacknowledged(&parts, &required, 100, 1_000), names(&["a"]));
    parts.observe("a", 1_000, 100, start);
    assert_eq!(unacknowledged(&parts, &required, 100, 1_000).len(), 0);
    parts.observe("a", 1_005, 100, start);
    assert_eq!(unacknowledged(&parts, &required, 100, 1_000).len(), 0);
}

#[test]
fn a_node_that_never_reported_is_unacknowledged() {
    let parts = Participants::new(Instant::now());
    assert_eq!(unacknowledged(&parts, &names(&["ghost"]), 0, 0), names(&["ghost"]));
    assert_eq!(unacknowledged(&parts, &[], 0, 0).len(), 0);
}

#[test]
fn a_node_that_answered_is_not_named_however_quiet_it_becomes() {
    let start = Instant::now();
    let mut parts = Participants::new(start);
    // "answered" acked the sample at once and then fell silent; "late" never answered.
    parts.observe("answered", 5, 100, start);
    parts.observe("late", 5, 1, start + Duration::from_secs(5));
    let at_six = start + Duration::from_secs(6);
    let timeout = Duration::from_secs(5);
    let required = names(&["answered", "late"]);

    // Only "late" is awaited, and it has been heard recently: nobody is silent.
    let pending = unacknowledged(&parts, &required, 100, 0);
    assert_eq!(pending, names(&["late"]));
    assert_eq!(first_silent(&parts, &pending, start, at_six, timeout), None);

    // Checked against all required nodes, the quiet acker would be named instead.
    let quiet = first_silent(&parts, &required, start, at_six, timeout);
    assert_eq!(quiet.map(|silent| silent.node), Some("answered".to_string()));
}

#[test]
fn a_silent_node_is_named_with_its_last_clock() {
    let start = Instant::now();
    let mut parts = Participants::new(start);
    parts.observe("quiet", 40, 1, start);
    let required = names(&["quiet", "ghost"]);
    let timeout = Duration::from_secs(5);

    let at_four = start + Duration::from_secs(4);
    assert_eq!(first_silent(&parts, &required, start, at_four, timeout), None);

    let at_six = start + Duration::from_secs(6);
    assert_eq!(
        first_silent(&parts, &required, start, at_six, timeout),
        Some(Silent { node: "quiet".to_string(), last_clock_nanos: Some(40) })
    );
}

#[test]
fn the_longest_quiet_node_is_named_first() {
    let start = Instant::now();
    let mut parts = Participants::new(start);
    // "a" was heard last, at +4 s; "b" at +1 s. Both are still awaited.
    parts.observe("a", 1, 1, start + Duration::from_secs(4));
    parts.observe("b", 1, 1, start + Duration::from_secs(1));
    let pending = names(&["a", "b"]);
    let timeout = Duration::from_secs(5);
    let at_seven = start + Duration::from_secs(7);
    assert_eq!(
        first_silent(&parts, &pending, start, at_seven, timeout).map(|silent| silent.node),
        Some("b".to_string())
    );
    // At +9 s "b" has been quiet longer and is named, though "a" comes first.
    let at_nine = start + Duration::from_secs(9);
    assert_eq!(
        first_silent(&parts, &pending, start, at_nine, timeout).map(|silent| silent.node),
        Some("b".to_string())
    );
}

#[test]
fn a_fresh_report_restarts_the_quiet_time() {
    let start = Instant::now();
    let mut parts = Participants::new(start);
    let later = start + Duration::from_secs(4);
    parts.observe("a", 1, 1, later);
    let at_six = start + Duration::from_secs(6);
    assert_eq!(first_silent(&parts, &names(&["a"]), start, at_six, Duration::from_secs(5)), None);
}

#[test]
fn the_start_barrier_settles_once_no_new_node_has_joined() {
    let start = Instant::now();
    let settle = Duration::from_secs(2);
    let parts = Participants::new(start);
    assert_eq!(
        start_state(&parts, &[], start, start + Duration::from_secs(3), settle, 0),
        StartState::NoneSeen
    );
    let mut parts = Participants::new(start);
    let first = start + Duration::from_millis(500);
    parts.observe("a", 0, 1, first);
    assert_eq!(
        start_state(&parts, &[], start, first + Duration::from_secs(1), settle, 1),
        StartState::Waiting
    );
    // A new node resets the settle time.
    let second = first + Duration::from_millis(1500);
    parts.observe("b", 0, 1, second);
    assert_eq!(
        start_state(&parts, &[], start, second + Duration::from_millis(1900), settle, 2),
        StartState::Waiting
    );
    assert_eq!(start_state(&parts, &[], start, second + settle, settle, 2), StartState::Ready);
}

#[test]
fn the_start_barrier_is_ready_once_every_connected_publisher_has_reported() {
    let start = Instant::now();
    let mut parts = Participants::new(start);
    parts.observe("a", 0, 1, start);
    parts.observe("b", 0, 1, start);
    let later = start + Duration::from_secs(3);
    assert_eq!(
        start_state(&parts, &names(&["a", "b"]), start, later, Duration::ZERO, 2),
        StartState::Ready
    );
    assert_eq!(
        start_state(&parts, &[], start, later, Duration::from_secs(2), 2),
        StartState::Ready
    );
}

#[test]
fn the_start_barrier_waits_while_a_connected_publisher_is_unheard_within_settle() {
    let start = Instant::now();
    let settle = Duration::from_secs(2);
    let mut parts = Participants::new(start);
    parts.observe("a", 0, 1, start);
    let named = names(&["a"]);
    let within = start + Duration::from_millis(1900);
    assert_eq!(start_state(&parts, &named, start, within, settle, 2), StartState::Waiting);
}

#[test]
fn the_start_barrier_gives_up_on_a_silent_publisher_after_settle() {
    let start = Instant::now();
    let settle = Duration::from_secs(2);
    let mut parts = Participants::new(start);
    parts.observe("a", 0, 1, start);
    let after = start + settle;
    assert_eq!(start_state(&parts, &names(&["a"]), start, after, settle, 2), StartState::Ready);
    assert_eq!(start_state(&parts, &[], start, after, settle, 2), StartState::Ready);
}

#[test]
fn the_start_barrier_with_named_nodes_waits_for_each_of_them() {
    let start = Instant::now();
    let named = names(&["a", "b"]);
    let mut parts = Participants::new(start);
    parts.observe("a", 0, 1, start);
    assert_eq!(
        start_state(&parts, &named, start, start + Duration::from_secs(10), Duration::ZERO, 0),
        StartState::Waiting
    );
    parts.observe("b", 0, 1, start);
    assert_eq!(
        start_state(&parts, &named, start, start + Duration::from_secs(10), Duration::ZERO, 0),
        StartState::Ready
    );
}

#[test]
fn a_named_node_that_never_appears_fails_the_barrier_after_thirty_seconds() {
    let start = Instant::now();
    let named = names(&["late"]);
    let parts = Participants::new(start);
    let state = start_state(&parts, &named, start, start + NAMED_START_TIMEOUT, Duration::ZERO, 0);
    assert_eq!(state, StartState::Missing(names(&["late"])));
    let before = start + Duration::from_secs(29);
    assert_eq!(start_state(&parts, &named, start, before, Duration::ZERO, 0), StartState::Waiting);
}

mod driver;
