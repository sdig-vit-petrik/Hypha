use super::*;
use crate::fault::{Failing, Severity, Stamp};
use crate::parameters::NodeParameters;
use crate::parameters::tests::Process;
use crate::system::{Health, Topic};
use hypha_sdk::msgs::hypha_msgs::{NodeCheck, NodeState};
use hypha_sdk::parameters::Parameters;
use std::sync::Arc;

fn faults() -> Faults {
    let mut faults = Faults::default();
    let at = Stamp { boot: 1, since_boot_nanos: 1, utc_nanos: 2_500_000_000 };
    let fix = Failing {
        code: "CHECK:gnss/fix".into(),
        name: "GNSS receiver holds a position fix".into(),
        severity: Severity::Error,
        message: "only 3 satellites".into(),
    };
    faults.confirm("gnss", &fix, at);
    let warn = Failing {
        code: "CHECK:temp".into(),
        name: "Temperature".into(),
        severity: Severity::Warn,
        message: String::new(),
    };
    faults.confirm("gnss", &warn, at);
    faults.report("gnss", std::slice::from_ref(&fix), at);
    faults
}

fn apps() -> Vec<App> {
    vec![App {
        id: "gnss".into(),
        executable: "/usr/bin/gnss".into(),
        online: true,
        pid: Some(42),
        build_id: Some("ab01".into()),
        topics: vec![Topic {
            name: "/gnss/fix".into(),
            schema_hash: 1,
            data_type: Some("sensor_msgs/NavSatFix".into()),
            publishes: true,
            subscribes: false,
            publishers: 1,
            subscribers: 0,
        }],
        health: Some(Health {
            state: NodeState {
                state: NodeState::DEGRADED,
                checks: vec![NodeCheck {
                    name: "gnss/fix".into(),
                    level: NodeCheck::ERROR,
                    ..NodeCheck::default()
                }],
                ..NodeState::default()
            },
            reported_utc_nanos: 0,
        }),
        parameters: Ok(Arc::new(NodeParameters { values: Parameters::new(), changed: false })),
        ..App::remembered("gnss".into())
    }]
}

fn body(action: Action) -> String {
    match action {
        Action::Reply(_, Some(json)) => json.to_string(),
        other => format!("{other:?}"),
    }
}

fn car() -> Host {
    Host { name: "car".into(), ..Host::default() }
}

fn get(url: &str, faults: &Faults) -> Action {
    let apps = apps();
    route("GET", url, &View { host: &car(), apps: &apps, faults })
}

#[test]
fn the_start_routes_of_the_medkit_clients_answer() {
    let faults = faults();
    for url in [
        "/api/v1",
        "/api/v1/",
        "/api/v1/health",
        "/api/v1/version-info",
        "/api/v1/areas",
        "/api/v1/components",
        "/api/v1/apps",
        "/api/v1/functions",
        "/api/v1/faults",
    ] {
        assert!(matches!(get(url, &faults), Action::Reply(200, Some(_))), "{url}");
    }
    assert_eq!(get("/api/v1/faults/stream", &faults), Action::Stream);
    assert!(body(get("/api/v1/", &faults)).contains(r#""faults":true"#));
    assert!(body(get("/api/v1/version-info", &faults)).contains(r#""base_uri":"/api/v1""#));
}

#[test]
fn apps_list_their_faults_with_the_check_text() {
    let faults = faults();
    let apps = body(get("/api/v1/apps", &faults));
    assert!(apps.contains(r#""id":"gnss""#) && apps.contains(r#""is_online":true"#), "{apps}");
    let list = body(get("/api/v1/apps/gnss/faults?status=confirmed", &faults));
    let expected = r#"{"items":[{"fault_code":"CHECK:gnss/fix","description":"GNSS receiver holds a position fix: only 3 satellites","severity":2,"severity_label":"ERROR","status":"CONFIRMED","first_occurred":2.500000000,"last_occurred":2.500000000,"occurrence_count":1,"reporting_sources":["gnss"]}]}"#;
    assert_eq!(list, expected);
    let pending = body(get("/api/v1/faults?status=pending", &faults));
    assert!(
        pending.contains(r#""fault_code":"CHECK:temp""#) && pending.contains("PREPASSED"),
        "{pending}"
    );
    assert_eq!(body(get("/api/v1/faults?status=cleared", &faults)), r#"{"items":[]}"#);
}

#[test]
fn a_fault_code_with_a_slash_is_read_escaped() {
    let faults = faults();
    let detail = body(get("/api/v1/apps/gnss/faults/CHECK%3Agnss%2Ffix", &faults));
    assert!(detail.contains(r#""aggregatedStatus":"active""#), "{detail}");
    assert!(detail.contains(r#""message":"only 3 satellites""#), "{detail}");
}

#[test]
fn deletes_ask_for_a_clear_of_what_exists() {
    let faults = faults();
    let apps = apps();
    let host = car();
    let view = View { host: &host, apps: &apps, faults: &faults };
    assert_eq!(route("DELETE", "/api/v1/faults", &view), Action::Clear { app: None, code: None });
    assert_eq!(
        route("DELETE", "/api/v1/apps/gnss/faults/CHECK%3Atemp", &view),
        Action::Clear { app: Some("gnss".into()), code: Some("CHECK:temp".into()) }
    );
    assert!(matches!(
        route("DELETE", "/api/v1/apps/gnss/faults/CHECK%3Anone", &view),
        Action::Reply(404, _)
    ));
}

#[test]
fn unknown_apps_are_404_and_unbuilt_resources_501() {
    let faults = faults();
    assert!(matches!(get("/api/v1/apps/nobody", &faults), Action::Reply(404, _)));
    assert_eq!(
        get("/api/v1/apps/gnss/data/%2Fgnss%2Ffix", &faults),
        Action::Read("/gnss/fix".into())
    );
    assert!(matches!(get("/api/v1/apps/gnss/data/nothing", &faults), Action::Reply(404, _)));
    assert!(matches!(get("/api/v1/updates", &faults), Action::Reply(501, _)));
    assert!(matches!(get("/elsewhere", &faults), Action::Reply(404, _)));
    assert!(matches!(get("/api/v10/apps", &faults), Action::Reply(404, _)));
    assert!(body(get("/api/v1/apps/nobody", &faults)).contains("entity-not-found"));
}

#[test]
fn the_host_and_its_apps_answer_the_routes_the_web_ui_polls() {
    let faults = faults();
    let host = car();
    let online = [App { online: true, ..App::remembered("gnss".into()) }];
    let ready = View { host: &host, apps: &online, faults: &faults };
    for (url, expected) in [
        ("/api/v1/apps/gnss/status", r#"{"status":"notReady"}"#),
        ("/api/v1/components/car/status", r#"{"status":"notReady"}"#),
        ("/api/v1/components/car/subcomponents", r#"{"items":[]}"#),
    ] {
        assert_eq!(body(get(url, &faults)), expected, "{url}");
    }
    assert_eq!(body(route("GET", "/api/v1/apps/gnss/status", &ready)), r#"{"status":"ready"}"#);
    assert_eq!(
        body(route("GET", "/api/v1/components/car/status", &ready)),
        r#"{"status":"ready"}"#
    );
    let hosts = body(get("/api/v1/components/car/hosts", &faults));
    assert!(hosts.contains(r#""id":"gnss""#), "{hosts}");
    let host_faults = body(get("/api/v1/components/car/faults?status=confirmed", &faults));
    assert!(host_faults.contains("CHECK:gnss/fix") && !host_faults.contains("CHECK:temp"));
    // the web UI names a topic without its leading slash
    for url in ["/api/v1/apps/gnss/data/gnss%2Ffix", "/api/v1/components/car/data/gnss%2Ffix"] {
        assert_eq!(get(url, &faults), Action::Read("/gnss/fix".into()), "{url}");
    }
    assert!(matches!(get("/api/v1/components/car/data/none", &faults), Action::Reply(404, _)));
    assert!(matches!(get("/api/v1/components/boat/status", &faults), Action::Reply(404, _)));
}

#[test]
fn the_data_routes_answer_the_items_of_the_app_and_of_the_host() {
    let faults = faults();
    for (url, row) in [
        ("/api/v1/apps/gnss/data", r#""id":"state","name":"state","category":"x-hypha-health""#),
        ("/api/v1/apps/gnss/data/check%3Agnss%2Ffix", r#""level":"ERROR""#),
        ("/api/v1/components/car/data", r#""id":"nodes","name":"nodes""#),
        ("/api/v1/components/car/data/nodes", r#""degraded":1"#),
    ] {
        let answer = body(get(url, &faults));
        assert!(answer.contains(row), "{url}: {answer}");
    }
}

#[test]
fn the_host_describes_itself_on_its_page_and_not_in_the_list() {
    let faults = faults();
    let detail = body(get("/api/v1/components/car", &faults));
    assert!(detail.contains(r#""description":"1 node: 1 degraded""#), "{detail}");
    let list = body(get("/api/v1/components", &faults));
    assert!(!list.contains("description"), "Foxglove shows it as the host's name: {list}");
}

#[test]
fn what_a_screen_asks_for_and_hypha_has_not_is_no_error_to_the_technician() {
    let faults = faults();
    for entity in ["apps/gnss", "components/car"] {
        let url = |resource: &str| format!("/api/v1/{entity}/{resource}");
        assert_eq!(body(get(&url("operations"), &faults)), r#"{"items":[]}"#, "{entity}");
        let logs = get(&url("logs"), &faults);
        assert!(matches!(logs, Action::Reply(404, _)), "{entity}: the UI says not available");
    }
    let root = body(get("/api/v1/", &faults));
    assert!(root.contains(r#""operations":false"#) && root.contains(r#""logs":true"#), "{root}");
}

#[test]
fn the_log_of_a_node_is_read_with_the_filters_asked_for() {
    let process = Process::new("api_log", "node.toml\0", b"");
    let files = logs::tests::files(&process, "[log.sink.main]\npath = 'node.log'\n").unwrap();
    let mut gnss = apps().remove(0);
    gnss.logs = Ok(files.clone());
    let (host, faults, apps) = (car(), Faults::default(), [gnss, App::remembered("old".into())]);
    let view = View { host: &host, apps: &apps, faults: &faults };
    let ask = |method: &str, path: &str| route(method, &format!("{BASE}/{path}"), &view);
    for (query, severity, context) in [
        ("", None, ""),
        ("?severity=&context=", None, ""),
        ("?context=gnss%2Fport&severity=error", Some("error"), "gnss/port"),
    ] {
        let query_asked = Query::new(severity, context.to_owned()).unwrap();
        let expected =
            Action::Logs { app: "gnss".into(), files: files.clone(), query: query_asked };
        assert_eq!(ask("GET", &format!("apps/gnss/logs{query}")), expected, "{query}");
    }
    for (method, path, status, text) in [
        ("GET", "apps/gnss/logs?severity=loud", 400, "loud"),
        ("GET", "apps/old/logs", 404, "has not run since"),
        ("GET", "apps/gnss/logs/configuration", 200, r#""max_entries":200"#),
        ("PUT", "apps/gnss/logs/configuration", 501, "are fixed"),
        ("GET", "components/car/logs/configuration", 404, "only a node"),
    ] {
        let Action::Reply(answered, Some(json)) = ask(method, path) else { panic!("{path}") };
        assert_eq!(answered, status, "{path}: {json}");
        assert!(json.to_string().contains(text), "{path}: {json}");
    }
    let capability = r#"{"name":"logs","href":"/api/v1/apps/gnss/logs"}"#;
    assert!(body(ask("GET", "apps/gnss")).contains(capability));
    assert!(!body(ask("GET", "components/car")).contains(r#"{"name":"logs""#));
}

#[test]
fn parameters_are_read_and_not_written() {
    let faults = Faults::default();
    let host = car();
    let apps = [apps().remove(0), App::remembered("old".into())];
    let view = View { host: &host, apps: &apps, faults: &faults };
    let ask = |method: &str, path: &str| route(method, &format!("{BASE}/{path}"), &view);
    let no_reason = body(ask("GET", "apps/gnss/configurations"));
    assert!(!no_reason.contains("x-hypha"), "{no_reason}");
    for (path, reason) in [
        ("apps/old/configurations", r#""x-hypha":{"reason":"the node does not run"}"#),
        ("components/car/configurations", r#""x-hypha":{"reason":"only a node has parameters"}"#),
    ] {
        let answer = ask("GET", path);
        assert!(matches!(answer, Action::Reply(200, _)), "{path}");
        assert!(body(answer).contains(reason), "{path}");
    }
    for (path, message) in [
        ("apps/gnss/configurations/rate", "no parameter 'rate'"),
        ("apps/old/configurations/rate", "the node does not run"),
    ] {
        let answer = ask("GET", path);
        assert!(matches!(answer, Action::Reply(404, _)), "{path}");
        assert!(body(answer).contains(message), "{path}");
    }
    for entity in ["apps/gnss", "components/car"] {
        for (method, resource) in [
            ("PUT", "configurations/rate"),
            ("DELETE", "configurations/rate"),
            ("DELETE", "configurations"),
        ] {
            let answer = ask(method, &format!("{entity}/{resource}"));
            assert!(matches!(answer, Action::Reply(403, _)), "{method} {entity}/{resource}");
        }
    }
    assert!(body(ask("GET", "")).contains(r#""configurations":true"#));
}

#[test]
fn an_app_is_found_by_the_name_foxglove_makes_of_it() {
    let faults = Faults::default();
    let apps = [App::remembered("ekf_localizer".into())];
    let host = car();
    let view = View { host: &host, apps: &apps, faults: &faults };
    assert_eq!(
        route("DELETE", "/api/v1/apps/ekf-localizer/faults", &view),
        Action::Clear { app: Some("ekf_localizer".into()), code: None }
    );
    assert!(matches!(route("GET", "/api/v1/apps/no-body", &view), Action::Reply(404, _)));
}

#[test]
fn a_topic_cannot_be_written() {
    let faults = faults();
    let apps = apps();
    let host = car();
    let view = View { host: &host, apps: &apps, faults: &faults };
    let put = route("PUT", "/api/v1/apps/gnss/data/%2Fgnss%2Ffix", &view);
    assert!(matches!(put, Action::Reply(501, _)));
}
