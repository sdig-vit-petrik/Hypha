//! The SOVD routes, in the shape of `ros2_medkit` 0.7 under `/api/v1`, so that its web
//! UI and Foxglove panel show a hypha system. A resource that is not built answers 501.
//!
//! Routing is pure: it reads a [`View`] and says what to answer or do; `server.rs` does the I/O.

use hypha_sdk::log::LogFiles;

use crate::configurations;
use crate::data::{Item, app_item, app_items, host_item, host_items, summary};
use crate::fault::{Faults, Record, Severity};
use crate::json::{Json, obj, s};
use crate::logs::{self, Query};
use crate::parameters::NoParameters;
use crate::system::{App, Host, host_ready};
use crate::version::HYPHA_VERSION;

/// The base of every route.
pub const BASE: &str = "/api/v1";

/// What the routes read.
pub(crate) struct View<'a> {
    /// The host, the one component.
    pub(crate) host: &'a Host,
    /// Every app seen, by id.
    pub(crate) apps: &'a [App],
    /// The fault memory.
    pub(crate) faults: &'a Faults,
}

/// What a request asks for.
#[derive(Debug, PartialEq)]
pub(crate) enum Action {
    /// Answer with this status and body; no body for 204.
    Reply(u16, Option<Json>),
    /// Clear the faults of an app, or of all, and with a code only that one; answer 204.
    Clear { app: Option<String>, code: Option<String> },
    /// Open the fault stream.
    Stream,
    /// Read the next sample of a topic of the app; answered by the bus side.
    Read(String),
    /// Read the log of an app from its files.
    Logs { app: String, files: LogFiles, query: Query },
}

/// Why a request is refused, in words for a person.
#[derive(Debug, PartialEq, Eq)]
pub enum RequestError {
    /// There is no such host or app.
    NoEntity(String),
    /// The entity has no such thing.
    NoResource(String),
    /// The request asks for what no such resource has.
    Invalid(String),
    /// It can be read and not written.
    ReadOnly(String),
    /// hypha does not offer it.
    NotBuilt(String),
    /// It cannot be had now.
    Unavailable(String),
    /// The server failed.
    Failed(String),
}

impl RequestError {
    /// The status and the body of the answer, with medkit's code of the error.
    pub(crate) fn answer(self) -> (u16, Json) {
        let (status, code, message) = match self {
            Self::NoEntity(message) => (404, "entity-not-found", message),
            Self::NoResource(message) => (404, "resource-not-found", message),
            Self::Invalid(message) => (400, "invalid-request", message),
            Self::ReadOnly(message) => (403, "forbidden", message),
            Self::NotBuilt(message) => (501, "not-implemented", message),
            Self::Unavailable(message) => (503, "service-unavailable", message),
            Self::Failed(message) => (500, "internal-error", message),
        };
        (status, obj([("error_code", s(code)), ("message", s(message))]))
    }
}

/// The action for `method` on `url` (path and query).
#[must_use]
pub(crate) fn route(method: &str, url: &str, view: &View<'_>) -> Action {
    accepted(method, url, view).unwrap_or_else(|error| {
        let (status, body) = error.answer();
        Action::Reply(status, Some(body))
    })
}

fn accepted(method: &str, url: &str, view: &View<'_>) -> Result<Action, RequestError> {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let rest = path
        .strip_prefix(BASE)
        .filter(|rest| rest.is_empty() || rest.starts_with('/'))
        .ok_or_else(|| RequestError::NoResource("not an API route".to_owned()))?;
    let parts: Vec<String> = rest.split('/').filter(|p| !p.is_empty()).map(decode).collect();
    let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
    let status = asked(query, "status");
    Ok(match (method, parts.as_slice()) {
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
            component_route(method, more, status, view)?
        }
        (_, ["components", id, ..]) => {
            return Err(RequestError::NoEntity(format!("no component '{id}'")));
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
            let app = view
                .apps
                .iter()
                .find(|app| app.id == name)
                .ok_or_else(|| RequestError::NoEntity(format!("no app '{id}'")))?;
            app_route(method, app, more, query, view)?
        }
        _ => return Err(RequestError::NotBuilt("this resource is not built".to_owned())),
    })
}

fn app_route(
    method: &str,
    app: &App,
    more: &[&str],
    query: &str,
    view: &View<'_>,
) -> Result<Action, RequestError> {
    let id = Some(app.id.clone());
    Ok(match (method, more) {
        ("GET", []) => ok(app_detail(app, &view.host.name)),
        ("GET", ["status"]) => ok(lifecycle(app.ready())),
        ("GET", ["faults"]) => ok(fault_list(view.faults, Some(&app.id), asked(query, "status"))),
        ("GET", ["data"]) => ok(items(app_items(app))),
        ("GET", ["data", item]) => data(app_item(app, item), item)?,
        ("GET", ["configurations"]) => ok(configurations::list(&app.id, app.parameters.as_deref())),
        ("GET", ["configurations", name]) => {
            let parameters = app.parameters.as_deref();
            let parameters = parameters.map_err(|why| RequestError::NoResource(why.to_string()))?;
            configurations::one(&app.id, parameters, name)
                .map(ok)
                .ok_or_else(|| RequestError::NoResource(format!("no parameter '{name}'")))?
        }
        ("GET", ["logs"]) => {
            let files =
                app.logs.clone().map_err(|why| RequestError::NoResource(why.to_string()))?;
            let context = asked(query, "context").map(decode).unwrap_or_default();
            let query = Query::new(asked(query, "severity"), context)?;
            Action::Logs { app: app.id.clone(), files, query }
        }
        ("GET", ["logs", "configuration"]) => ok(logs::configuration()),
        ("PUT", ["logs", "configuration"]) => {
            return Err(RequestError::NotBuilt("the bounds of a log are fixed".to_owned()));
        }
        ("DELETE", ["faults"]) => Action::Clear { app: id, code: None },
        (_, ["faults", code]) => {
            let record = view
                .faults
                .records()
                .find(|record| record.app == app.id && record.code == *code)
                .ok_or_else(|| RequestError::NoResource(format!("no fault '{code}'")))?;
            match method {
                "GET" => ok(fault_detail(record)),
                "DELETE" => Action::Clear { app: id, code: Some((*code).to_owned()) },
                _ => return Err(RequestError::NotBuilt("this method is not built".to_owned())),
            }
        }
        _ => shared_route(method, more)?,
    })
}

/// The value of `name` in `query`, as it is written there; `None` for an empty one.
fn asked<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    let value = |pair: &'a str| pair.strip_prefix(name)?.strip_prefix('=');
    query.split('&').find_map(value).filter(|value| !value.is_empty())
}

/// What an app and the host answer alike for what hypha does not offer. The web UI shows an
/// error for a missing list of operations.
fn shared_route(method: &str, more: &[&str]) -> Result<Action, RequestError> {
    match (method, more) {
        ("GET", ["operations"]) => Ok(ok(items(Vec::new()))),
        // The web UI offers "Reset All" also when every parameter is read-only.
        ("PUT" | "DELETE", ["configurations", ..]) => Err(RequestError::ReadOnly(
            "parameters are read-only: a node reads its file when it starts".to_owned(),
        )),
        _ => Err(RequestError::NotBuilt("this resource is not built".to_owned())),
    }
}

/// The host, the one component: it hosts every app, so its faults and data are theirs.
fn component_route(
    method: &str,
    more: &[&str],
    status: Option<&str>,
    view: &View<'_>,
) -> Result<Action, RequestError> {
    Ok(match (method, more) {
        ("GET", []) => ok(component_detail(view)),
        ("GET", ["status"]) => ok(lifecycle(host_ready(view.apps))),
        ("GET", ["hosts"]) => {
            ok(items(view.apps.iter().map(|app| app_entry(app, &view.host.name)).collect()))
        }
        ("GET", ["subcomponents"]) => ok(items(Vec::new())),
        ("GET", ["faults"]) => ok(fault_list(view.faults, None, status)),
        ("GET", ["data"]) => ok(items(host_items(view.host, view.apps))),
        ("GET", ["data", item]) => data(host_item(view.host, view.apps, item), item)?,
        ("GET", ["configurations"]) => {
            ok(configurations::list(&view.host.name, Err(&NoParameters::NotANode)))
        }
        ("GET", ["logs", ..]) => {
            return Err(RequestError::NoResource("only a node has a log".to_owned()));
        }
        _ => shared_route(method, more)?,
    })
}

/// medkit's lifecycle status with no lifecycle provider: whether it can do its work.
fn lifecycle(ready: bool) -> Json {
    obj([("status", s(if ready { "ready" } else { "notReady" }))])
}

fn ok(body: Json) -> Action {
    Action::Reply(200, Some(body))
}

fn items(items: Vec<Json>) -> Json {
    obj([("items", Json::Arr(items))])
}

fn root() -> Json {
    let endpoints =
        ["/health", "/version-info", "/components", "/apps", "/faults", "/faults/stream"];
    let built = ["discovery", "data_access", "configurations", "faults", "logs"];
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
        ("version", s(HYPHA_VERSION)),
        ("api_base", s(BASE)),
        ("endpoints", Json::Arr(endpoints.iter().map(|e| s(format!("{BASE}{e}"))).collect())),
        ("capabilities", obj(all.map(|name| (name, Json::Bool(built.contains(&name)))))),
    ])
}

fn version_info() -> Json {
    let vendor = obj([("name", s("hypha")), ("version", s(HYPHA_VERSION))]);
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
    let fields = [
        ("type", s("app")),
        ("status", s(if app.online { "online" } else { "offline" })),
        ("description", s(&app.executable)),
        ("is-located-on", s(format!("{BASE}/components/{host}"))),
    ];
    detail("apps", &app.id, fields, &["logs"], &["fault-triggers"])
}

/// The host's page: its `description` says in a line how the system is.
fn component_detail(view: &View<'_>) -> Json {
    let fields = [
        ("type", s("component")),
        ("status", s("online")),
        ("description", s(summary(view.host, view.apps))),
    ];
    detail("components", &view.host.name, fields, &[], &["subcomponents", "hosts"])
}

/// The page of an entity: `fields`, and the path of each collection medkit's detail requires,
/// built or not, with the `own` that only this kind of entity has. Its capabilities are the
/// collections built for both kinds and `also`.
fn detail(
    kind: &str,
    id: &str,
    fields: impl IntoIterator<Item = (&'static str, Json)>,
    also: &[&'static str],
    own: &[&'static str],
) -> Json {
    let at = |collection: &str| s(format!("{BASE}/{kind}/{id}/{collection}"));
    let built = ["data", "configurations", "faults"].iter().chain(also);
    let built = built.map(|name| obj([("name", s(*name)), ("href", at(name))])).collect();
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
    let links = collections.iter().chain(own).map(|collection| (*collection, at(collection)));
    let head = [("id", s(id)), ("name", s(id))].into_iter().chain(fields);
    obj(head.chain([("capabilities", Json::Arr(built))]).chain(links))
}

/// The answer to a data item, or 404 when there is none of that name.
fn data(item: Option<Item>, id: &str) -> Result<Action, RequestError> {
    match item {
        Some(Item::Value(value)) => Ok(ok(value)),
        Some(Item::Read(topic)) => Ok(Action::Read(topic)),
        None => Err(RequestError::NoResource(format!("no data '{id}'"))),
    }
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
pub(crate) fn fault_item(record: &Record) -> Json {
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
        Severity::Warn => "WARN",
        Severity::Error => "ERROR",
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
