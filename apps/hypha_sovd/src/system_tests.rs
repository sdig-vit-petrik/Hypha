use super::*;
use hypha_sdk::msgs::hypha_msgs::NodeState;
use std::path::Path;

const S: i64 = 1_000_000_000;

/// The time a report came.
const CAME: Moment = Moment { steady: 10 * S, replay: 0 };

fn state(code: u8) -> NodeState {
    NodeState { state: code, ..NodeState::default() }
}

fn app(online: bool, health: Option<(u8, bool)>) -> App {
    let silent = health.is_some_and(|(_, silent)| silent);
    let health = health.map(|(code, _)| Health { state: state(code), reported_utc_nanos: 0 });
    App { online, silent, health, ..App::remembered("a".into()) }
}

#[test]
fn an_app_is_ready_while_it_runs_and_its_last_state_is_usable() {
    const USABLE: u8 = NodeState::INPUTS_USABLE;
    let cases = [
        (app(false, None), false),
        (app(false, Some((USABLE, false))), false),
        (app(true, None), true),
        (app(true, Some((USABLE, false))), true),
        (app(true, Some((USABLE, true))), false),
        (app(true, Some((NodeState::WAITING, false))), false),
        (app(true, Some((NodeState::DEGRADED, false))), false),
        (app(true, Some((99, false))), false),
    ];
    for (app, ready) in cases {
        assert_eq!(app.ready(), ready, "{app:?}");
    }
}

#[test]
fn the_host_is_ready_when_every_running_app_is_and_there_is_one() {
    let (ready, gone) = (app(true, None), app(false, None));
    let degraded = app(true, Some((NodeState::DEGRADED, false)));
    assert!(!host_ready(&[]));
    assert!(!host_ready(std::slice::from_ref(&gone)));
    assert!(host_ready(&[ready.clone(), gone]));
    assert!(!host_ready(&[ready, degraded]));
}

#[test]
fn each_app_is_counted_once() {
    let apps = [
        app(true, None),
        app(true, Some((NodeState::INPUTS_USABLE, false))),
        app(true, Some((NodeState::WAITING, false))),
        app(true, Some((NodeState::DEGRADED, false))),
        app(true, Some((99, false))),
        app(true, Some((NodeState::DEGRADED, true))),
        app(false, Some((NodeState::DEGRADED, true))),
    ];
    let expected = Counts { nodes: 7, ready: 2, waiting: 1, degraded: 2, silent: 1, offline: 1 };
    assert_eq!(counts(&apps), expected);
}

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

#[test]
fn an_app_has_the_streams_it_publishes_or_subscribes() {
    let listing = [
        stream("/loop", 1, &["a"], &["a", "b"]),
        stream("/points", 2, &["b"], &["a"]),
        stream("/points", 3, &["a"], &[]),
        stream("/other", 4, &["b"], &["c"]),
    ];
    let types = |_: &str, hash: u64| (hash == 1).then(|| "std_msgs/Bool".to_owned());
    let topics = topics_of("a", &listing, types);
    let seen: Vec<_> = topics
        .iter()
        .map(|t| {
            let ports = (t.publishers, t.subscribers);
            (
                t.name.as_str(),
                t.schema_hash,
                t.data_type.as_deref(),
                t.publishes,
                t.subscribes,
                ports,
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            ("/loop", 1, Some("std_msgs/Bool"), true, true, (1, 2)),
            ("/points", 2, None, false, true, (1, 1)),
            ("/points", 3, None, true, false, (1, 0)),
        ]
    );
}

#[test]
fn a_report_tells_its_health_and_its_age() {
    let report = Report::new(state(NodeState::DEGRADED), CAME, 7);
    let health = report.health().expect("a health");
    assert_eq!((health.state.state, health.reported_utc_nanos), (NodeState::DEGRADED, 7));
    let now = Moment { steady: 14 * S, replay: S };
    assert_eq!(report.silent_nanos(now, false), 4 * S, "a node on host time");
    assert_eq!(report.silent_nanos(now, true), S, "a node on the time of a replay");
}

/// The server ticks once a second of the host. `/clock` is what it reads at each tick, `None`
/// when nothing came. The node reported at the first tick, and is silent after 3 s.
#[test]
fn a_node_on_replay_time_is_silent_only_when_its_clock_went_on() {
    const T: i64 = 1_797_973_925;
    let same = |seconds: i64| vec![Some(T * S + seconds * S); 6];
    let every = |step: i64| (0..6).map(|tick| Some((T + tick * step) * S)).collect::<Vec<_>>();
    let slow = (0..6).map(|tick| Some(T * S + tick * S / 5)).collect();
    let cases: [(&str, Vec<Option<i64>>, i64); 9] = [
        ("no /clock yet", vec![None; 6], 0),
        ("a player that starts late", [vec![None; 5], vec![Some(T * S)]].concat(), 0),
        ("a stopped clock", [vec![Some(T * S)], vec![None; 5]].concat(), 0),
        ("a clock that is sent again", same(0), 0),
        ("a slow clock", slow, S),
        ("the pace of the host", every(1), 5 * S),
        ("faster than the host", every(10), 5 * S),
        (
            "a seek after a pause",
            [vec![Some(T * S)], vec![None; 4], vec![Some((T + 100) * S)]].concat(),
            S,
        ),
        ("a loop back to the start", [every(1)[..5].to_vec(), vec![Some(T * S)]].concat(), 4 * S),
    ];
    for (case, clocks, silent) in cases {
        let mut replay = ReplayTime::default();
        let mut ticks = (10_i64..).zip(clocks).map(|(second, clock)| {
            replay.tick(second * S, clock);
            replay.at(second * S)
        });
        let report = Report::new(state(NodeState::DEGRADED), ticks.next().expect("a tick"), 7);
        let last = ticks.last().expect("a last tick");
        assert_eq!(report.silent_nanos(last, true), silent, "{case}");
        assert_eq!(report.silent_nanos(last, false), 5 * S, "{case}, on host time");
    }
}

#[test]
fn a_node_that_reads_the_clock_is_on_replay_time() {
    let on_replay_time = |name: &str, subscribers: &[&str]| {
        let listing = [stream(name, 1, &["player"], subscribers)];
        let topics = topics_of("a", &listing, |_, _| None);
        App { topics, ..App::remembered("a".into()) }.on_replay_time()
    };
    assert!(on_replay_time("/clock", &["a", "b"]));
    assert!(!on_replay_time("/clock", &["b"]), "another node reads it");
    assert!(!on_replay_time("/imu", &["a"]));
}

#[test]
fn a_new_process_does_not_show_the_report_of_the_one_before() {
    let later = |seconds| Moment { steady: CAME.steady + seconds * S, ..CAME };
    let mut report = Report::new(state(NodeState::DEGRADED), CAME, 7);
    report.of_process(41);
    report.of_process(41);
    assert!(report.health().is_some(), "the same process");
    // The last report of the old process comes in the same tick as the new process.
    report.renew(state(NodeState::DEGRADED), later(1), 8);
    report.of_process(42);
    assert_eq!(report.health(), None, "a new process under the name");
    assert_eq!(report.silent_nanos(later(1), false), 0, "the node was seen all the same");
    report.renew(state(NodeState::INPUTS_USABLE), later(2), 9);
    report.of_process(42);
    assert_eq!(report.health().map(|health| health.reported_utc_nanos), Some(9), "its own");
}

#[test]
fn a_silent_node_is_not_ready_even_when_its_state_is_not_known() {
    let hung = App { online: true, silent: true, ..App::remembered("a".into()) };
    assert!(!hung.ready());
    assert_eq!(counts(&[hung]), Counts { nodes: 1, silent: 1, ..Counts::default() });
}

#[test]
fn a_pid_is_trusted_only_when_it_runs_the_executable_of_the_node() {
    for (path, name, same) in [
        ("/usr/bin/gnss", "gnss", true),
        ("/usr/bin/gnss (deleted)", "gnss", true),
        ("/usr/bin/hypha_sovd", "gnss", false),
        ("/usr/bin/gnss", "", false),
    ] {
        assert_eq!(is_executable(Path::new(path), name), same, "{path} {name}");
    }
    let own = i32::try_from(std::process::id()).expect("a pid");
    let exe = std::env::current_exe().expect("an executable");
    let name = exe.file_name().expect("a name").to_string_lossy();
    assert!(runs(own, &name));
    // Only Linux tells it, and only there a node may count its pids in a container.
    assert_eq!(runs(own, "another"), cfg!(not(target_os = "linux")));
    assert_eq!(runs(-1, &name), cfg!(not(target_os = "linux")));
}

#[test]
fn types_are_asked_in_turn_a_few_at_a_time() {
    let mut types = Types::default();
    let listing: Vec<TopicInfo> =
        (1..=20).map(|n| stream(&format!("/t{n:02}"), n, &["a"], &[])).collect();
    let mut asked = Vec::new();
    // Only the last one is ever known.
    let mut round = |types: &mut Types| {
        asked.clear();
        types.learn(&listing, |_, hash| {
            asked.push(hash);
            (hash == 20).then(|| "a/B".to_owned())
        });
        asked.clone()
    };
    assert_eq!(round(&mut types), (1..=16).collect::<Vec<_>>());
    assert_eq!(round(&mut types), (17..=20).chain(1..=12).collect::<Vec<_>>());
    assert_eq!(types.get("/t20", 20).as_deref(), Some("a/B"));
    assert_eq!(types.get("/t01", 1), None);
    assert!(!round(&mut types).contains(&20), "a known type is not asked again");

    types.learn(&listing[..3], |_, _| None);
    assert_eq!(types.get("/t20", 20), None, "a stream that left the listing is forgotten");
}
