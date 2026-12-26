use std::time::Duration;

use hypha_sdk::host_usage::{HostUsage, Space};
use hypha_sdk::msgs::hypha_msgs::{NodeCheck, NodeState, RequiredInput};
use hypha_sdk::proc_usage::Usage;

use super::*;
use crate::system::{Health, Topic};

const MIB: u64 = 1 << 20;
/// 14:32:05 UTC on 2026-12-21.
const REPORTED: i64 = 1_797_863_525_000_000_000;

fn check(name: &str, level: u8, message: &str) -> NodeCheck {
    NodeCheck {
        name: name.into(),
        description: format!("what {name} is"),
        level,
        message: message.into(),
        ..NodeCheck::default()
    }
}

fn input(topic: &str, md5: &str, verdict: u8, age_nanos: u64) -> RequiredInput {
    RequiredInput {
        topic: topic.into(),
        data_type: "a/B".into(),
        md5: md5.into(),
        verdict,
        age_nanos,
        ..RequiredInput::default()
    }
}

fn topic(name: &str, schema_hash: u64, publishes: bool, subscribes: bool) -> Topic {
    Topic {
        name: name.into(),
        schema_hash,
        data_type: Some("a/B".into()),
        publishes,
        subscribes,
        publishers: 1,
        subscribers: 2,
    }
}

/// An app with every kind of row.
fn full() -> App {
    let state = NodeState {
        state: NodeState::DEGRADED,
        reason: "no position".into(),
        checks: vec![
            check("gnss/fix", NodeCheck::ERROR, "only 3 satellites in view"),
            check("temp", NodeCheck::NOT_SET, ""),
            check("lidar", NodeCheck::OK, ""),
        ],
        inputs: vec![
            RequiredInput {
                dropped: 3,
                ..input("/points", "abcdef0123456789", RequiredInput::STALE, 1_800_000_000)
            },
            input("/map", "00", RequiredInput::NEVER_ARRIVED, 0),
            RequiredInput {
                stagnant: true,
                ..input("/odom", "11", RequiredInput::USABLE, 50_000_000)
            },
        ],
        ..NodeState::default()
    };
    App {
        executable: "/usr/bin/gnss".into(),
        online: true,
        pid: Some(42),
        build_id: Some("ab01".into()),
        topics: vec![
            topic("/gnss/fix", 1, true, false),
            Topic { data_type: None, ..topic("/late", 2, false, true) },
            topic("/loop", 3, true, true),
            topic("/state", 4, true, false),
            topic("/two", 5, true, false),
            Topic { data_type: Some("c/D".into()), ..topic("/two", 6, false, true) },
        ],
        health: Some(Health { state, reported_utc_nanos: REPORTED }),
        usage: Some(Usage { cpu_percent: Some(34.21), rss_bytes: 212 * MIB }),
        uptime: Some(Duration::from_secs(3 * 3600 + 12 * 60 + 9)),
        ..App::remembered("gnss".into())
    }
}

fn field<'a>(json: &'a Json, path: &[&str]) -> Option<&'a Json> {
    path.iter().try_fold(json, |json, key| match json {
        Json::Obj(pairs) => pairs.iter().find(|(name, _)| name == key).map(|(_, value)| value),
        _ => None,
    })
}

fn text(json: &Json, path: &[&str]) -> Option<String> {
    match field(json, path) {
        Some(Json::Str(text)) => Some(text.clone()),
        _ => None,
    }
}

/// The id and the inline value of each row.
fn rows(items: &[Json]) -> Vec<(String, Option<String>)> {
    items.iter().map(|i| (text(i, &["id"]).expect("an id"), text(i, &["value"]))).collect()
}

#[test]
fn an_app_lists_its_health_load_identity_and_topics_in_this_order() {
    let expected = [
        ("state", Some("DEGRADED at 14:32:05 UTC: no position")),
        ("check:gnss/fix", Some("ERROR: only 3 satellites in view")),
        ("check:temp", Some("NOT_SET: what temp is")),
        ("check:lidar", Some("OK")),
        ("input:/points", Some("STALE, 1.80 s old, 3 dropped")),
        ("input:/map", Some("NEVER_ARRIVED")),
        ("input:/odom", Some("USABLE, 0.05 s old, the data stopped changing")),
        ("cpu", Some("34.2 %")),
        ("memory", Some("212.0 MiB")),
        ("uptime", Some("3 h 12 min")),
        ("executable", Some("/usr/bin/gnss")),
        ("pid", Some("42")),
        ("build_id", Some("ab01")),
        ("hypha_version", Some(crate::version::HYPHA_VERSION)),
        ("abi_revision", Some(crate::version::ABI_REVISION.trim())),
        ("/gnss/fix", None),
        ("/late", None),
        ("/loop", None),
        ("/state", None),
        ("/two", None),
    ];
    let expected = expected.map(|(id, value)| (id.to_owned(), value.map(str::to_owned)));
    assert_eq!(rows(&app_items(&full())), expected);

    let bare = rows(&app_items(&App::remembered("gnss".into())));
    let ids: Vec<&str> = bare.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["hypha_version", "abi_revision"], "what is not known has no row");
}

#[test]
fn every_health_row_of_a_silent_node_says_since_when() {
    let mut app = full();
    app.silent = true;
    let expected = [
        ("state", "DEGRADED: no position"),
        ("check:gnss/fix", "ERROR: only 3 satellites in view"),
        ("check:temp", "NOT_SET: what temp is"),
        ("check:lidar", "OK"),
        ("input:/points", "STALE, 1.80 s old, 3 dropped"),
        ("input:/map", "NEVER_ARRIVED"),
        ("input:/odom", "USABLE, 0.05 s old, the data stopped changing"),
    ];
    let listed = rows(&app_items(&app));
    for ((id, value), (expected_id, last)) in listed.iter().zip(expected) {
        assert_eq!(id, expected_id);
        let expected = format!("{last}, silent since 2026-12-21 14:32:05 UTC");
        assert_eq!(value.as_ref(), Some(&expected), "{id}");
        let Some(Item::Value(item)) = app_item(&app, id) else { panic!("{id} does not open") };
        assert_eq!(field(&item, &["data", "silent"]), Some(&Json::Bool(true)), "{id}");
    }
    assert_eq!(listed[expected.len()].1.as_deref(), Some("34.2 %"), "no other row says it");
}

#[test]
fn a_topic_row_has_its_type_direction_and_ports() {
    let items = app_items(&full());
    let seen: Vec<_> = items
        .iter()
        .filter(|item| text(item, &["category"]).as_deref() == Some("currentData"))
        .map(|item| {
            let ros2 = |key| text(item, &["x-medkit", "ros2", key]);
            (ros2("topic").expect("a topic"), ros2("type"), ros2("direction").expect("one"))
        })
        .collect();
    let row = |topic: &str, data_type: Option<&str>, direction: &str| {
        (topic.to_owned(), data_type.map(str::to_owned), direction.to_owned())
    };
    assert_eq!(
        seen,
        [
            row("/gnss/fix", Some("a/B"), "publish"),
            row("/late", None, "subscribe"),
            row("/loop", Some("a/B"), "both"),
            row("/state", Some("a/B"), "publish"),
            row("/two", None, "both"),
        ]
    );
    let two = items.last().expect("the last row");
    assert_eq!(field(two, &["x-medkit", "publisher_count"]), Some(&Json::Int(2)));
    assert_eq!(field(two, &["x-medkit", "subscriber_count"]), Some(&Json::Int(4)));
}

#[test]
fn every_listed_item_opens_and_can_only_be_read() {
    let app = full();
    let readable = |item: &Json| text(item, &["x-medkit", "access"]).as_deref() == Some("read");
    for item in app_items(&app) {
        assert!(readable(&item), "{item}");
        let id = text(&item, &["id"]).expect("an id");
        match app_item(&app, &id) {
            Some(Item::Value(single)) => {
                assert!(readable(&single) && field(&single, &["data"]).is_some(), "{single}");
            }
            Some(Item::Read(topic)) => {
                assert_eq!(topic, id);
                let short = id.trim_start_matches('/');
                if short != "state" {
                    assert_eq!(app_item(&app, short), Some(Item::Read(id.clone())));
                }
            }
            None => panic!("'{id}' does not open"),
        }
    }
    assert!(matches!(app_item(&app, "state"), Some(Item::Value(_))), "the health wins");
    assert_eq!(app_item(&app, "nothing"), None);
    assert!(readable(&data_reply("/gnss/fix", "a/B", Json::Null)));
}

#[test]
fn two_schemas_of_one_input_are_two_rows() {
    let mut app = full();
    let health = app.health.as_mut().expect("a health");
    let other = input("/points", "9999999999999999", RequiredInput::USABLE, 0);
    health.state.inputs.push(other);
    let ids: Vec<String> = rows(&app_items(&app)).into_iter().map(|(id, _)| id).collect();
    assert_eq!(
        ids[4..8],
        ["input:/points:abcdef01", "input:/map", "input:/odom", "input:/points:99999999"]
    );
    let Some(Item::Value(second)) = app_item(&app, "input:/points:99999999") else {
        panic!("the second stream does not open");
    };
    assert_eq!(text(&second, &["data", "verdict"]).as_deref(), Some("USABLE"));
}

#[test]
fn a_message_of_two_lines_is_one_line_in_the_list_and_whole_in_the_item() {
    let mut app = full();
    let health = app.health.as_mut().expect("a health");
    health.state.checks[0].message = "said \"no\"\nthen left".into();
    let value = rows(&app_items(&app))[1].1.clone();
    assert_eq!(value.as_deref(), Some("ERROR: said \"no\" then left"));
    let Some(Item::Value(item)) = app_item(&app, "check:gnss/fix") else {
        panic!("the check does not open");
    };
    assert_eq!(text(&item, &["data", "message"]).as_deref(), Some("said \"no\"\nthen left"));
}

#[test]
fn a_single_item_gives_the_facts_apart() {
    let data = |id: &str| match app_item(&full(), id) {
        Some(Item::Value(item)) => field(&item, &["data"]).expect("data").to_string(),
        other => panic!("{id}: {other:?}"),
    };
    let expected = [
        (
            "state",
            r#"{"state":"DEGRADED","reason":"no position","reported":"2026-12-21T14:32:05Z","silent":false,"log_lines_dropped":0,"log_write_failures":0}"#,
        ),
        (
            "check:gnss/fix",
            r#"{"level":"ERROR","description":"what gnss/fix is","message":"only 3 satellites in view","freshness":"every step","reported":"2026-12-21T14:32:05Z","silent":false}"#,
        ),
        (
            "input:/points",
            r#"{"type":"a/B","md5":"abcdef0123456789","verdict":"STALE","age_seconds":1.8,"stagnant":false,"dropped":3,"rejected":0,"undecodable":0,"reported":"2026-12-21T14:32:05Z","silent":false}"#,
        ),
        ("cpu", r#"{"value":34.21,"unit":"%"}"#),
        ("memory", r#"{"value":222298112,"unit":"bytes"}"#),
        ("uptime", r#"{"value":11529,"unit":"s"}"#),
        ("build_id", r#"{"value":"ab01"}"#),
    ];
    for (id, expected) in expected {
        assert_eq!(data(id), expected, "{id}");
    }
}

fn host() -> Host {
    let space = |used, total| Some(Space { used: used * MIB, total: total * MIB });
    Host {
        name: "car".into(),
        usage: HostUsage {
            cpu_percent: Some(34.21),
            memory: space(5222, 16384),
            uptime: Some(Duration::from_secs(2 * 86400 + 3 * 3600)),
        },
        shared_memory: space(64, 512),
        disk: None,
    }
}

/// A host with a degraded node, a ready one and one that does not run.
fn apps() -> [App; 3] {
    let ready = App {
        online: true,
        topics: vec![topic("/gnss/fix", 1, false, true)],
        ..App::remembered("map".into())
    };
    [full(), ready, App::remembered("old".into())]
}

#[test]
fn the_host_sums_itself_up_in_a_line() {
    let expected = "3 nodes: 1 ready, 1 degraded, 1 offline. CPU 34 %, memory 5.1 of 16.0 GiB";
    assert_eq!(summary(&host(), &apps()), expected);
    let unknown = Host { name: "car".into(), ..Host::default() };
    assert_eq!(summary(&unknown, &apps()[1..2]), "1 node: 1 ready");
    assert_eq!(summary(&unknown, &[]), "0 nodes");
}

#[test]
fn the_host_lists_its_load_its_nodes_and_every_topic_once() {
    let items = host_items(&host(), &apps());
    let expected = [
        ("cpu", Some("34.2 %")),
        ("memory", Some("5.1 of 16.0 GiB")),
        ("shared_memory", Some("64.0 of 512.0 MiB")),
        ("uptime", Some("2 d 3 h")),
        ("nodes", Some("3 nodes: 1 ready, 1 degraded, 1 offline")),
        ("/gnss/fix", None),
        ("/late", None),
        ("/loop", None),
        ("/state", None),
        ("/two", None),
    ];
    let expected = expected.map(|(id, value)| (id.to_owned(), value.map(str::to_owned)));
    assert_eq!(rows(&items), expected);
    let kinds: Vec<_> = items[..5].iter().map(|i| text(i, &["x-medkit", "type"])).collect();
    assert_eq!(kinds, ["load", "load", "load", "load", "health"].map(|k| Some(k.to_owned())));
    let fix = &items[5];
    assert_eq!(text(fix, &["x-medkit", "ros2", "direction"]).as_deref(), Some("both"));
    assert_eq!(field(fix, &["x-medkit", "publisher_count"]), Some(&Json::Int(1)), "one stream");

    let data = |id: &str| match host_item(&host(), &apps(), id) {
        Some(Item::Value(item)) => field(&item, &["data"]).expect("data").to_string(),
        other => panic!("{id}: {other:?}"),
    };
    assert_eq!(data("memory"), r#"{"used":5475663872,"total":17179869184,"unit":"bytes"}"#);
    assert_eq!(
        data("nodes"),
        r#"{"nodes":3,"ready":1,"waiting":0,"degraded":1,"silent":0,"offline":1}"#
    );
    assert_eq!(host_item(&host(), &apps(), "gnss/fix"), Some(Item::Read("/gnss/fix".into())));
    assert_eq!(host_item(&host(), &apps(), "disk"), None);
}

#[test]
fn the_freshness_of_a_check_is_said_in_words() {
    let of = |freshness, cycle: &str, silence_nanos| NodeCheck {
        freshness,
        cycle: cycle.into(),
        silence_nanos,
        ..NodeCheck::default()
    };
    for (check, expected) in [
        (of(NodeCheck::EVERY_STEP, "control", 0), "every step of 'control'"),
        (of(NodeCheck::SILENCE, "", 500_000_000), "every 0.5 s"),
        (of(NodeCheck::HOLDS, "", 0), "holds once set"),
        (of(9, "", 0), "freshness 9"),
    ] {
        assert_eq!(freshness(&check), expected);
    }
}

#[test]
fn a_utc_time_has_its_date() {
    for (seconds, expected) in [
        (0, "1970-01-01T00:00:00Z"),
        (951_782_399, "2000-02-28T23:59:59Z"),
        (951_782_400, "2000-02-29T00:00:00Z"),
        (1_767_225_599, "2025-12-31T23:59:59Z"),
        (1_797_863_525, "2026-12-21T14:32:05Z"),
    ] {
        assert_eq!(utc_date_time(seconds * 1_000_000_000), expected);
    }
}

#[test]
fn a_small_use_of_a_large_space_does_not_show_as_none() {
    let of = |used, total| used_of(Space { used: used * MIB, total: total * MIB });
    assert_eq!(of(40, 2048), "40.0 MiB of 2.0 GiB");
    assert_eq!(of(5222, 16384), "5.1 of 16.0 GiB");
    assert_eq!(of(64, 512), "64.0 of 512.0 MiB");
}
