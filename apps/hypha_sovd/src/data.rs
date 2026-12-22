//! The data items of the medkit clients: the health, load, identity and topics of a node, and
//! the load of the host. The fields are those of `ros2_medkit`; `docs/tools/diagnostics.md`
//! lists the rows.
//!
//! A fact that is not known has no row. A list gives the value of every row but the topics,
//! as one line of text; an item opened alone gives the facts apart. A topic costs a
//! subscription, so it is read only when it is opened.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use hypha_sdk::approx_f64;
use hypha_sdk::health::check_level_word;
use hypha_sdk::host_usage::Space;
use hypha_sdk::msgs::hypha_msgs::{NodeCheck, NodeState, RequiredInput};

use crate::json::{Json, obj, s};
use crate::system::{App, Counts, Health, Host, Topic, counts};

/// What a data item answers with.
#[derive(Debug, PartialEq)]
pub enum Item {
    /// This answer.
    Value(Json),
    /// The next sample of this topic.
    Read(String),
}

/// A row that the server itself has the value of.
struct Row {
    id: String,
    category: &'static str,
    /// medkit's label of what the value is, for a row that has no message type.
    kind: &'static str,
    /// The value in the list, one line.
    line: String,
    /// The value of the item opened alone.
    data: Json,
}

const HEALTH: (&str, &str) = ("x-hypha-health", "health");
const LOAD: (&str, &str) = ("sysInfo", "load");
const IDENTITY: (&str, &str) = ("identData", "identity");
const TOPIC: &str = "currentData";

impl Row {
    fn new(
        id: impl Into<String>,
        (category, kind): (&'static str, &'static str),
        line: String,
        data: Json,
    ) -> Self {
        // A message may hold line breaks; a row is one line.
        let line = line.replace(char::is_control, " ");
        Self { id: id.into(), category, kind, line, data }
    }

    fn json(&self, key: &'static str, value: Json) -> Json {
        let medkit = vec![("type", s(self.kind))];
        item(&self.id, self.category, medkit, Some((key, value)))
    }
}

/// A data item with what `medkit` says of it. Every item can only be read: without that the
/// web UI offers a form to publish.
fn item(
    id: &str,
    category: &str,
    medkit: Vec<(&'static str, Json)>,
    value: Option<(&'static str, Json)>,
) -> Json {
    let pairs = |pairs: Vec<(&'static str, Json)>| {
        Json::Obj(pairs.into_iter().map(|(key, value)| (key.into(), value)).collect())
    };
    let medkit = [("access", s("read"))].into_iter().chain(medkit).collect();
    let mut fields = vec![("id", s(id)), ("name", s(id)), ("category", s(category))];
    fields.extend(value);
    fields.push(("x-medkit", pairs(medkit)));
    pairs(fields)
}

/// The data of an app: health, load, identity, then its topics.
#[must_use]
pub fn app_items(app: &App) -> Vec<Json> {
    listed(&app_rows(app), app.topics.iter())
}

/// The data item `id` of an app.
#[must_use]
pub fn app_item(app: &App, id: &str) -> Option<Item> {
    opened(&app_rows(app), app.topics.iter(), id)
}

/// The data of the host: its load, its nodes, then every topic of its apps.
#[must_use]
pub fn host_items(host: &Host, apps: &[App]) -> Vec<Json> {
    listed(&host_rows(host, apps), apps.iter().flat_map(|app| &app.topics))
}

/// The data item `id` of the host.
#[must_use]
pub fn host_item(host: &Host, apps: &[App], id: &str) -> Option<Item> {
    opened(&host_rows(host, apps), apps.iter().flat_map(|app| &app.topics), id)
}

fn listed<'a>(rows: &[Row], topics: impl Iterator<Item = &'a Topic>) -> Vec<Json> {
    let rows = rows.iter().map(|row| row.json("value", s(&row.line)));
    rows.chain(topic_items(topics)).collect()
}

/// A row wins over a topic of its name, which the clients may ask for without its first `/`.
fn opened<'a>(rows: &[Row], mut topics: impl Iterator<Item = &'a Topic>, id: &str) -> Option<Item> {
    if let Some(row) = rows.iter().find(|row| row.id == id) {
        return Some(Item::Value(row.json("data", row.data.clone())));
    }
    topics
        .find(|topic| topic.name == id || topic.name.strip_prefix('/') == Some(id))
        .map(|topic| Item::Read(topic.name.clone()))
}

/// A topic's sample as a data item.
#[must_use]
pub fn data_reply(topic: &str, data_type: &str, value: Json) -> Json {
    let ros2 = obj([("topic", s(topic)), ("type", s(data_type))]);
    item(topic, TOPIC, vec![("ros2", ros2)], Some(("data", value)))
}

/// One item per topic name: the streams of a topic that carries several schemas are one row
/// without a type.
fn topic_items<'a>(topics: impl Iterator<Item = &'a Topic>) -> Vec<Json> {
    let mut names: BTreeMap<&str, Vec<&Topic>> = BTreeMap::new();
    for topic in topics {
        names.entry(&topic.name).or_default().push(topic);
    }
    let row = |(name, streams): (&str, Vec<&Topic>)| {
        let direction = match (
            streams.iter().any(|stream| stream.publishes),
            streams.iter().any(|stream| stream.subscribes),
        ) {
            (true, true) => "both",
            (true, false) => "publish",
            _ => "subscribe",
        };
        // Every app of a stream gives the same counts, so each stream counts once.
        let ports: BTreeMap<u64, (usize, usize)> =
            streams.iter().map(|t| (t.schema_hash, (t.publishers, t.subscribers))).collect();
        let sum =
            |count: fn(&(usize, usize)) -> usize| int(ports.values().map(count).sum::<usize>());
        let mut ros2 = vec![("topic", s(name)), ("direction", s(direction))];
        if let (1, Some(data_type)) = (ports.len(), &streams[0].data_type) {
            ros2.push(("type", s(data_type)));
        }
        let ros2 = Json::Obj(ros2.into_iter().map(|(key, value)| (key.into(), value)).collect());
        let medkit = vec![
            ("ros2", ros2),
            ("publisher_count", sum(|ports| ports.0)),
            ("subscriber_count", sum(|ports| ports.1)),
        ];
        item(name, TOPIC, medkit, None)
    };
    names.into_iter().map(row).collect()
}

fn app_rows(app: &App) -> Vec<Row> {
    let mut rows =
        app.health.as_ref().map(|health| health_rows(health, app.silent)).unwrap_or_default();
    if let Some(usage) = app.usage {
        rows.extend(usage.cpu_percent.map(cpu_row));
        let data = measure(int(usage.rss_bytes), "bytes");
        rows.push(Row::new("memory", LOAD, bytes(usage.rss_bytes), data));
    }
    rows.extend(app.uptime.map(uptime_row));
    let identity = [
        ("executable", app.executable.clone()),
        ("pid", if app.pid == 0 { String::new() } else { app.pid.to_string() }),
        ("build_id", app.build_id.clone()),
        ("hypha_version", crate::version::HYPHA_VERSION.to_owned()),
        ("abi_revision", crate::version::ABI_REVISION.trim().to_owned()),
    ];
    rows.extend(identity.into_iter().filter(|(_, value)| !value.is_empty()).map(|(id, value)| {
        let data = obj([("value", s(&value))]);
        Row::new(id, IDENTITY, value, data)
    }));
    rows
}

fn host_rows(host: &Host, apps: &[App]) -> Vec<Row> {
    let space = |id: &'static str, space: Option<Space>| {
        space.map(|space| {
            let data =
                obj([("used", int(space.used)), ("total", int(space.total)), ("unit", s("bytes"))]);
            Row::new(id, LOAD, used_of(space), data)
        })
    };
    let count = counts(apps);
    let nodes = obj([
        ("nodes", int(count.nodes)),
        ("ready", int(count.ready)),
        ("waiting", int(count.waiting)),
        ("degraded", int(count.degraded)),
        ("silent", int(count.silent)),
        ("offline", int(count.offline)),
    ]);
    [
        host.usage.cpu_percent.map(cpu_row),
        space("memory", host.usage.memory),
        space("shared_memory", host.shared_memory),
        space("disk", host.disk),
        host.usage.uptime.map(uptime_row),
        Some(Row::new("nodes", HEALTH, nodes_line(count), nodes)),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The host in one line: `26 nodes: 24 ready, 2 waiting. CPU 34 %, memory 5.1 of 16.0 GiB`.
#[must_use]
pub fn summary(host: &Host, apps: &[App]) -> String {
    let cpu = host.usage.cpu_percent.map(|percent| format!("CPU {percent:.0} %"));
    let memory = host.usage.memory.map(|space| format!("memory {}", used_of(space)));
    let load: Vec<String> = cpu.into_iter().chain(memory).collect();
    let nodes = nodes_line(counts(apps));
    if load.is_empty() { nodes } else { format!("{nodes}. {}", load.join(", ")) }
}

fn nodes_line(count: Counts) -> String {
    let classes = [
        (count.ready, "ready"),
        (count.waiting, "waiting"),
        (count.degraded, "degraded"),
        (count.silent, "silent"),
        (count.offline, "offline"),
    ];
    let classes: Vec<String> =
        classes.iter().filter(|(n, _)| *n > 0).map(|(n, class)| format!("{n} {class}")).collect();
    let nodes = if count.nodes == 1 { "1 node".into() } else { format!("{} nodes", count.nodes) };
    if classes.is_empty() { nodes } else { format!("{nodes}: {}", classes.join(", ")) }
}

fn health_rows(health: &Health, silent: bool) -> Vec<Row> {
    let state = &health.state;
    let reported = || s(utc_date_time(health.reported_utc_nanos));
    let word = match state.state {
        NodeState::INPUTS_USABLE => "INPUTS_USABLE".to_owned(),
        NodeState::WAITING => "WAITING".to_owned(),
        NodeState::DEGRADED => "DEGRADED".to_owned(),
        other => format!("STATE {other}"),
    };
    let line = if silent {
        word.clone()
    } else {
        format!("{word} at {} UTC", utc_time(health.reported_utc_nanos))
    };
    let data = obj([
        ("state", s(word)),
        ("reported", reported()),
        ("silent", Json::Bool(silent)),
        ("log_lines_dropped", int(state.log_lines_dropped)),
        ("log_write_failures", int(state.log_write_failures)),
    ]);
    let mut rows = vec![Row::new("state", HEALTH, line, data)];
    rows.extend(state.checks.iter().map(|check| check_row(check, silent, reported())));
    let mut topics = BTreeSet::new();
    let repeated: BTreeSet<&str> = state
        .inputs
        .iter()
        .map(|input| input.topic.as_str())
        .filter(|topic| !topics.insert(*topic))
        .collect();
    rows.extend(state.inputs.iter().map(|input| {
        let md5: String = input.md5.chars().take(8).collect();
        let several = repeated.contains(input.topic.as_str());
        let id = format!(
            "input:{}{}",
            input.topic,
            if several { format!(":{md5}") } else { String::new() }
        );
        input_row(id, input, silent, reported())
    }));
    if silent {
        // The report may be days old, so each row names its day.
        let since = utc_date_time(health.reported_utc_nanos).replace('T', " ").replace('Z', " UTC");
        let since = format!(", silent since {since}");
        for row in &mut rows {
            row.line.push_str(&since);
        }
    }
    rows
}

fn check_row(check: &NodeCheck, silent: bool, reported: Json) -> Row {
    let level = check_level_word(check.level);
    // A check with no message says what it checks, unless nothing is wrong.
    let line = match (check.message.as_str(), check.level) {
        ("", NodeCheck::OK) => level.clone(),
        ("", _) => format!("{level}: {}", check.description),
        (message, _) => format!("{level}: {message}"),
    };
    let data = obj([
        ("level", s(level)),
        ("description", s(&check.description)),
        ("message", s(&check.message)),
        ("freshness", s(freshness(check))),
        ("reported", reported),
        ("silent", Json::Bool(silent)),
    ]);
    Row::new(format!("check:{}", check.name), HEALTH, line, data)
}

/// How often the node must set the check.
fn freshness(check: &NodeCheck) -> String {
    match check.freshness {
        NodeCheck::EVERY_STEP if check.cycle.is_empty() => "every step".to_owned(),
        NodeCheck::EVERY_STEP => format!("every step of '{}'", check.cycle),
        NodeCheck::SILENCE => {
            format!(
                "every {} s",
                Duration::from_nanos(check.silence_nanos.unsigned_abs()).as_secs_f64()
            )
        }
        NodeCheck::HOLDS => "holds once set".to_owned(),
        other => format!("freshness {other}"),
    }
}

fn input_row(id: String, input: &RequiredInput, silent: bool, reported: Json) -> Row {
    let verdict = match input.verdict {
        RequiredInput::USABLE => "USABLE".to_owned(),
        RequiredInput::NEVER_ARRIVED => "NEVER_ARRIVED".to_owned(),
        RequiredInput::STALE => "STALE".to_owned(),
        other => format!("VERDICT {other}"),
    };
    let age = approx_f64(input.age_nanos) / 1e9;
    let mut line = vec![verdict.clone()];
    if input.verdict != RequiredInput::NEVER_ARRIVED {
        line.push(format!("{age:.2} s old"));
    }
    if input.stagnant {
        line.push("the data stopped changing".to_owned());
    }
    let losses = [
        (input.dropped, "dropped"),
        (input.rejected, "rejected"),
        (input.undecodable, "undecodable"),
    ];
    line.extend(losses.iter().filter(|(n, _)| *n > 0).map(|(n, what)| format!("{n} {what}")));
    let data = obj([
        ("type", s(&input.data_type)),
        ("md5", s(&input.md5)),
        ("verdict", s(verdict)),
        ("age_seconds", Json::Number(age)),
        ("stagnant", Json::Bool(input.stagnant)),
        ("dropped", int(input.dropped)),
        ("rejected", int(input.rejected)),
        ("undecodable", int(input.undecodable)),
        ("reported", reported),
        ("silent", Json::Bool(silent)),
    ]);
    Row::new(id, HEALTH, line.join(", "), data)
}

fn cpu_row(percent: f64) -> Row {
    Row::new("cpu", LOAD, format!("{percent:.1} %"), measure(Json::Number(percent), "%"))
}

fn uptime_row(uptime: Duration) -> Row {
    let seconds = uptime.as_secs();
    let (days, hours, minutes) = (seconds / 86_400, seconds / 3600 % 24, seconds / 60 % 60);
    let line = match (days, hours, minutes) {
        (0, 0, 0) => format!("{seconds} s"),
        (0, 0, _) => format!("{minutes} min"),
        (0, ..) => format!("{hours} h {minutes} min"),
        _ => format!("{days} d {hours} h"),
    };
    Row::new("uptime", LOAD, line, measure(int(seconds), "s"))
}

fn measure(value: Json, unit: &str) -> Json {
    obj([("value", value), ("unit", s(unit))])
}

/// A count as a JSON integer, at its largest when it does not fit.
fn int(value: impl TryInto<i64>) -> Json {
    Json::Int(value.try_into().unwrap_or(i64::MAX))
}

/// The unit a size of `bytes` is shown in, and its bytes.
fn unit(bytes: u64) -> (&'static str, f64) {
    if bytes >= 1 << 30 { ("GiB", approx_f64(1 << 30)) } else { ("MiB", approx_f64(1 << 20)) }
}

fn bytes(bytes: u64) -> String {
    let (name, size) = unit(bytes);
    format!("{:.1} {name}", approx_f64(bytes) / size)
}

/// The unit is said once when both share it.
fn used_of(space: Space) -> String {
    let (used, total) = (bytes(space.used), bytes(space.total));
    let shared = unit(space.used).0 == unit(space.total).0;
    let used = if shared { used.split(' ').next().unwrap_or(&used) } else { &used };
    format!("{used} of {total}")
}

/// `HH:MM:SS` of a time in UTC.
fn utc_time(utc_nanos: i64) -> String {
    let seconds = utc_nanos.div_euclid(1_000_000_000).rem_euclid(86_400);
    format!("{:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60)
}

/// `YYYY-MM-DDTHH:MM:SSZ` of a time in UTC.
fn utc_date_time(utc_nanos: i64) -> String {
    // The days since 0000-03-01, in eras of 400 years that start in March: the leap day is
    // then the last of its year, and 153 days are 5 months.
    let days = utc_nanos.div_euclid(86_400_000_000_000) + 719_468;
    let (era, day) = (days.div_euclid(146_097), days.rem_euclid(146_097));
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let date = day - (153 * month + 2) / 5 + 1;
    let (month, next) = if month < 10 { (month + 3, 0) } else { (month - 9, 1) };
    format!("{:04}-{month:02}-{date:02}T{}Z", era * 400 + year + next, utc_time(utc_nanos))
}

#[cfg(test)]
#[path = "data_tests.rs"]
mod tests;
