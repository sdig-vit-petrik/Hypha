use super::*;
use crate::fault::{Failing, Severity, Stamp};
use crate::system::Topic;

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
        pid: 42,
        build_id: "ab01".into(),
        topics: vec![Topic {
            name: "/gnss/fix".into(),
            schema_hash: 1,
            data_type: Some("sensor_msgs/NavSatFix".into()),
            publishes: true,
            subscribes: false,
            publishers: 1,
            subscribers: 0,
        }],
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
    assert!(matches!(get("/api/v1/apps/gnss/operations", &faults), Action::Reply(501, _)));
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
fn an_app_lists_what_software_it_runs_and_its_topics() {
    let faults = faults();
    let list = body(get("/api/v1/apps/gnss/data", &faults));
    for id in ["executable", "pid", "build_id", "hypha_version", "abi_revision"] {
        assert!(
            list.contains(&format!(r#""id":"{id}","name":"{id}","category":"identData""#)),
            "{id}: {list}"
        );
    }
    assert!(
        list.contains(r#""id":"/gnss/fix","name":"/gnss/fix","category":"currentData""#),
        "{list}"
    );
    let build = body(get("/api/v1/apps/gnss/data/build_id", &faults));
    assert_eq!(build, r#"{"id":"build_id","data":{"value":"ab01"}}"#);
    let remembered = App::remembered("old".into());
    assert_eq!(
        ident(&remembered).iter().map(|(id, _)| *id).collect::<Vec<_>>(),
        ["hypha_version", "abi_revision"]
    );
}

#[test]
fn the_host_and_its_apps_answer_the_routes_the_web_ui_polls() {
    let faults = faults();
    let offline = [App::remembered("gnss".into())];
    let host = car();
    let none = View { host: &host, apps: &offline, faults: &faults };
    for (url, expected) in [
        ("/api/v1/apps/gnss/status", r#"{"status":"ready"}"#),
        ("/api/v1/components/car/status", r#"{"status":"ready"}"#),
        ("/api/v1/components/car/subcomponents", r#"{"items":[]}"#),
        (
            "/api/v1/components/car/data",
            r#"{"items":[{"id":"/gnss/fix","name":"/gnss/fix","category":"currentData"}]}"#,
        ),
    ] {
        assert_eq!(body(get(url, &faults)), expected, "{url}");
    }
    assert_eq!(body(route("GET", "/api/v1/apps/gnss/status", &none)), r#"{"status":"notReady"}"#);
    assert_eq!(
        body(route("GET", "/api/v1/components/car/status", &none)),
        r#"{"status":"notReady"}"#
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
    assert!(matches!(get("/api/v1/components/car/operations", &faults), Action::Reply(501, _)));
}
