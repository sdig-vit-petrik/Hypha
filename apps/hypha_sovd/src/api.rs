//! The SOVD routes, in the shape of `ros2_medkit` 0.7 under `/api/v1`, so that its web
//! UI and Foxglove panel show a hypha system. A resource that is not built answers 501.
//!
//! Routing is pure: it reads a [`View`] and says what to answer or do; `server.rs` does the I/O.

use crate::configurations;
use crate::data::{Item, app_item, app_items, host_item, host_items, summary};
use crate::fault::{Faults, Record};
use crate::json::{Json, obj, s};
use crate::system::{App, Host, host_ready};

/// The base of every route.
pub const BASE: &str = "/api/v1";

/// What the routes read.
pub struct View<'a> {
    /// The host, the one component.
    pub host: &'a Host,
    /// Every app seen, by id.
    pub apps: &'a [App],
    /// The fault memory.
    pub faults: &'a Faults,
}

/// What a request asks for.
#[derive(Debug, PartialEq)]
pub enum Action {
    /// Answer with this status and body; no body for 204.
    Reply(u16, Option<Json>),
    /// Clear the faults of an app, or of all, and with a code only that one; answer 204.
    Clear { app: Option<String>, code: Option<String> },
    /// Open the fault stream.
    Stream,
    /// Read the next sample of a topic of the app; answered by the bus side.
    Read(String),
}

/// The action for `method` on `url` (path and query).
#[must_use]
pub fn route(method: &str, url: &str, view: &View<'_>) -> Action {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let Some(rest) =
        path.strip_prefix(BASE).filter(|rest| rest.is_empty() || rest.starts_with('/'))
    else {
        return error(404, "resource-not-found", "not an API route");
    };
    let parts: Vec<String> = rest.split('/').filter(|p| !p.is_empty()).map(decode).collect();
    let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
    let status = query.split('&').find_map(|pair| pair.strip_prefix("status="));
    match (method, parts.as_slice()) {
        ("GET", []) => ok(root()),
        ("GET", ["health"]) => ok(obj([
            ("status", s("healthy")),
            ("timestamp", Json::Int(hypha_sdk::clock::now_nanos())),
            ("warning_schema_version", Json::Int(1)),
            ("warnings", Json::Arr(Vec::new())),
        ])),
        ("GET", ["version-info"]) => ok(version_info()),
        ("GET", ["areas" | "functions"]) => ok(items(Vec::new())),
        // Foxglove shows the description of a listed component as its name, so none is here.
        ("GET", ["components"]) => ok(items(vec![component(&view.host.name)])),
        (_, ["components", id, more @ ..]) if *id == view.host.name => {
            component_route(method, more, status, view)
        }
        (_, ["components", id, ..]) => {
            error(404, "entity-not-found", &format!("no component '{id}'"))
        }
        ("GET", ["apps"]) => {
            ok(items(view.apps.iter().map(|app| app_entry(app, &view.host.name)).collect()))
        }
        ("GET", ["faults"]) => ok(fault_list(view.faults, None, status)),
        ("DELETE", ["faults"]) => Action::Clear { app: None, code: None },
        ("GET", ["faults", "stream"]) => Action::Stream,
        (_, ["apps", id, more @ ..]) => {
            // The Foxglove extension writes `-` for the `_` of a node's name in the app of a
            // fault. A node's name holds no `-`, so it can only stand for `_`.
            let name = id.replace('-', "_");
            let Some(app) = view.apps.iter().find(|app| app.id == name) else {
                return error(404, "entity-not-found", &format!("no app '{id}'"));
            };
            app_route(method, app, more, status, view)
        }
        _ => error(501, "not-implemented", "this resource is not built"),
    }
}

fn app_route(
    method: &str,
    app: &App,
    more: &[&str],
    status: Option<&str>,
    view: &View<'_>,
) -> Action {
    let id = Some(app.id.clone());
    match (method, more) {
        ("GET", []) => ok(app_detail(app, &view.host.name)),
        ("GET", ["status"]) => ok(lifecycle(app.ready())),
        ("GET", ["faults"]) => ok(fault_list(view.faults, Some(&app.id), status)),
        ("GET", ["data"]) => ok(items(app_items(app))),
        ("GET", ["data", item]) => data(app_item(app, item), item),
        ("GET", ["configurations"]) => {
            let parameters = app.parameters.as_deref().map_err(String::as_str);
            ok(configurations::list(&app.id, parameters))
        }
        ("GET", ["configurations", name]) => match &app.parameters {
            Err(reason) => error(404, "resource-not-found", reason),
            Ok(parameters) => configurations::one(&app.id, parameters, name).map_or_else(
                || error(404, "resource-not-found", &format!("no parameter '{name}'")),
                ok,
            ),
        },
        ("DELETE", ["faults"]) => Action::Clear { app: id, code: None },
        (_, ["faults", code]) => {
            let found = view.faults.records().find(|r| r.app == app.id && r.code == *code);
            match (method, found) {
                (_, None) => error(404, "resource-not-found", &format!("no fault '{code}'")),
                ("GET", Some(record)) => ok(fault_detail(record)),
                ("DELETE", Some(_)) => Action::Clear { app: id, code: Some((*code).to_owned()) },
                _ => error(501, "not-implemented", "this method is not built"),
            }
        }
        _ => shared_route(method, more),
    }
}

/// What an app and the host answer alike for what hypha does not offer. The web UI shows an
/// error for a missing list of operations, and "not available" for a 503 of the logs.
fn shared_route(method: &str, more: &[&str]) -> Action {
    match (method, more) {
        ("GET", ["operations"]) => ok(items(Vec::new())),
        ("GET", ["logs", ..]) => error(503, "service-unavailable", "the logs are not served yet"),
        // The web UI offers "Reset All" also when every parameter is read-only.
        ("PUT" | "DELETE", ["configurations", ..]) => error(
            403,
            "forbidden",
            "parameters are read-only: a node reads its file when it starts",
        ),
        _ => error(501, "not-implemented", "this resource is not built"),
    }
}

/// The host, the one component: it hosts every app, so its faults and data are theirs.
fn component_route(method: &str, more: &[&str], status: Option<&str>, view: &View<'_>) -> Action {
    match (method, more) {
        ("GET", []) => ok(component_detail(view)),
        ("GET", ["status"]) => ok(lifecycle(host_ready(view.apps))),
        ("GET", ["hosts"]) => {
            ok(items(view.apps.iter().map(|app| app_entry(app, &view.host.name)).collect()))
        }
        ("GET", ["subcomponents"]) => ok(items(Vec::new())),
        ("GET", ["faults"]) => ok(fault_list(view.faults, None, status)),
        ("GET", ["data"]) => ok(items(host_items(view.host, view.apps))),
        ("GET", ["data", item]) => data(host_item(view.host, view.apps, item), item),
        ("GET", ["configurations"]) => {
            ok(configurations::list(&view.host.name, Err("only a node has parameters")))
        }
        _ => shared_route(method, more),
    }
}

/// medkit's lifecycle status with no lifecycle provider: whether it can do its work.
fn lifecycle(ready: bool) -> Json {
    obj([("status", s(if ready { "ready" } else { "notReady" }))])
}

fn ok(body: Json) -> Action {
    Action::Reply(200, Some(body))
}

fn error(status: u16, code: &str, message: &str) -> Action {
    Action::Reply(status, Some(error_body(code, message)))
}

fn items(items: Vec<Json>) -> Json {
    obj([("items", Json::Arr(items))])
}

fn root() -> Json {
    let endpoints =
        ["/health", "/version-info", "/components", "/apps", "/faults", "/faults/stream"];
    let built = ["discovery", "data_access", "configurations", "faults"];
    let all = [
        "discovery",
        "data_access",
        "operations",
        "async_actions",
        "configurations",
        "faults",
        "logs",
        "bulk_data",
        "cyclic_subscriptions",
        "locking",
        "triggers",
        "updates",
        "authentication",
        "tls",
        "scripts",
        "aggregation",
        "vendor_extensions",
    ];
    obj([
        ("name", s("hypha_sovd")),
        ("version", s(env!("CARGO_PKG_VERSION"))),
        ("api_base", s(BASE)),
        ("endpoints", Json::Arr(endpoints.iter().map(|e| s(format!("{BASE}{e}"))).collect())),
        (
            "capabilities",
            Json::Obj(all.iter().map(|c| ((*c).into(), Json::Bool(built.contains(c)))).collect()),
        ),
    ])
}

fn version_info() -> Json {
    let vendor = obj([("name", s("hypha")), ("version", s(env!("CARGO_PKG_VERSION")))]);
    let entry = obj([("version", s("1.0.0")), ("base_uri", s(BASE)), ("vendor_info", vendor)]);
    items(vec![entry])
}

fn component(host: &str) -> Json {
    obj([
        ("id", s(host)),
        ("name", s(host)),
        ("href", s(format!("{BASE}/components/{host}"))),
        ("type", s("component")),
    ])
}

fn app_entry(app: &App, host: &str) -> Json {
    obj([
        ("id", s(&app.id)),
        ("name", s(&app.id)),
        ("href", s(format!("{BASE}/apps/{}", app.id))),
        ("type", s("app")),
        ("x-medkit", obj([("is_online", Json::Bool(app.online)), ("component_id", s(host))])),
    ])
}

fn app_detail(app: &App, host: &str) -> Json {
    let fields = vec![
        ("type", s("app")),
        ("status", s(if app.online { "online" } else { "offline" })),
        ("description", s(&app.executable)),
        ("is-located-on", s(format!("{BASE}/components/{host}"))),
    ];
    detail("apps", &app.id, fields, &["fault-triggers"])
}

/// The host's page: its `description` says in a line how the system is.
fn component_detail(view: &View<'_>) -> Json {
    let fields = vec![
        ("type", s("component")),
        ("status", s("online")),
        ("description", s(summary(view.host, view.apps))),
    ];
    detail("components", &view.host.name, fields, &["subcomponents", "hosts"])
}

/// The page of an entity: `fields`, and the path of each collection medkit's detail requires,
/// built or not, with those that only this kind of entity has.
fn detail(kind: &str, id: &str, fields: Vec<(&'static str, Json)>, own: &[&'static str]) -> Json {
    let at = |collection: &str| s(format!("{BASE}/{kind}/{id}/{collection}"));
    let built = ["data", "configurations", "faults"]
        .map(|name| obj([("name", s(name)), ("href", at(name))]));
    let collections = [
        "data",
        "data-categories",
        "data-groups",
        "operations",
        "configurations",
        "faults",
        "logs",
        "bulk-data",
        "cyclic-subscriptions",
        "triggers",
    ];
    let mut all = vec![("id", s(id)), ("name", s(id))];
    all.extend(fields);
    all.push(("capabilities", Json::Arr(built.to_vec())));
    all.extend(collections.iter().chain(own).map(|collection| (*collection, at(collection))));
    Json::Obj(all.into_iter().map(|(key, value)| (key.into(), value)).collect())
}

/// The answer to a data item, or 404 when there is none of that name.
fn data(item: Option<Item>, id: &str) -> Action {
    match item {
        Some(Item::Value(value)) => ok(value),
        Some(Item::Read(topic)) => Action::Read(topic),
        None => error(404, "resource-not-found", &format!("no data '{id}'")),
    }
}

/// An error answer, for the server's own replies.
#[must_use]
pub fn error_body(code: &str, message: &str) -> Json {
    obj([("error_code", s(code)), ("message", s(message))])
}

/// The list of stored faults, of `app` or of all, filtered by `status`: `confirmed` the active
/// ones, `pending` those that passed and wait for a clear, anything else every stored fault.
fn fault_list(faults: &Faults, app: Option<&str>, status: Option<&str>) -> Json {
    let chosen = |record: &&Record| {
        app.is_none_or(|app| record.app == app)
            && match status {
                Some("confirmed") => record.active,
                Some("pending") => !record.active,
                Some("cleared" | "healed") => false,
                _ => true,
            }
    };
    items(faults.records().filter(chosen).map(fault_item).collect())
}

/// One fault in the flat list shape, also the `fault` of a stream event.
#[must_use]
pub fn fault_item(record: &Record) -> Json {
    let description = if record.message.is_empty() {
        record.name.clone()
    } else {
        format!("{}: {}", record.name, record.message)
    };
    obj([
        ("fault_code", s(&record.code)),
        ("description", s(description)),
        ("severity", Json::Int(record.severity as i64)),
        ("severity_label", s(label(record))),
        ("status", s(raw_status(record))),
        ("first_occurred", Json::Seconds(record.first.utc_nanos)),
        ("last_occurred", Json::Seconds(record.last.utc_nanos)),
        ("occurrence_count", Json::Int(i64::from(record.count))),
        ("reporting_sources", Json::Arr(vec![s(&record.app)])),
    ])
}

fn fault_detail(record: &Record) -> Json {
    let flag = |on: bool| s(if on { "1" } else { "0" });
    let status = obj([
        ("aggregatedStatus", s(if record.active { "active" } else { "passive" })),
        ("testFailed", flag(record.active)),
        ("confirmedDTC", flag(true)),
        ("pendingDTC", flag(false)),
    ]);
    let records = obj([
        ("first_occurrence", Json::Seconds(record.first.utc_nanos)),
        ("last_occurrence", Json::Seconds(record.last.utc_nanos)),
    ]);
    obj([
        (
            "item",
            obj([
                ("code", s(&record.code)),
                ("fault_name", s(&record.name)),
                ("severity", Json::Int(record.severity as i64)),
                ("status", status),
            ]),
        ),
        (
            "environment_data",
            obj([("extended_data_records", records), ("snapshots", Json::Arr(Vec::new()))]),
        ),
        (
            "x-medkit",
            obj([
                ("occurrence_count", Json::Int(i64::from(record.count))),
                ("reporting_sources", Json::Arr(vec![s(&record.app)])),
                ("severity_label", s(label(record))),
                ("status_raw", s(raw_status(record))),
                ("message", s(&record.message)),
            ]),
        ),
    ])
}

fn label(record: &Record) -> &'static str {
    match record.severity {
        crate::fault::Severity::Warn => "WARN",
        crate::fault::Severity::Error => "ERROR",
    }
}

/// medkit's raw status: `CONFIRMED` while it fails, `PREPASSED` once it passed and waits for
/// a clear (SOVD passive).
fn raw_status(record: &Record) -> &'static str {
    if record.active { "CONFIRMED" } else { "PREPASSED" }
}

/// A path segment with its `%XX` escapes decoded; a bad escape stays as written.
fn decode(segment: &str) -> String {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = bytes.get(at + 1..at + 3).and_then(|h| std::str::from_utf8(h).ok());
        match (bytes[at], hex.and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(byte)) => {
                out.push(byte);
                at += 3;
            }
            (byte, _) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
#[path = "api_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "contract_tests.rs"]
mod contract;
