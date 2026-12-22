//! The log of a node: the newest entries of the file that its `[log]` table names, in the form
//! of the medkit clients. A node that logs only to the console has none to show.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use hypha_sdk::log::{Entry, Level, LogFiles};

use crate::api::RequestError;
use crate::json::{Json, obj, s};
use crate::parameters::{NoParameters, NodeParameters, seen_alike};
use crate::system::App;

/// The most entries of one answer.
const MAX_ENTRIES: usize = 200;

/// Why a node shows no log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoLogs {
    /// The node does not run, and the server never saw it run.
    NotRunning,
    /// Its parameters are not known, and they name the file.
    NoParameters(NoParameters),
    /// Its parameters name no file.
    NoFile,
    /// Its `[log]` table is one that a node refuses.
    Refused(String),
    /// The node may see another directory under this name.
    AnotherDirectory(PathBuf),
}

impl fmt::Display for NoLogs {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRunning => out.write_str("the node has not run since the server started"),
            Self::NoParameters(reason) => write!(out, "its log file is not known: {reason}"),
            Self::NoFile => {
                out.write_str("the node logs to no file: its parameters have no [log.sink]")
            }
            Self::Refused(reason) => out.write_str(reason),
            Self::AnotherDirectory(path) => {
                write!(out, "the node may see another directory as {}", path.display())
            }
        }
    }
}

impl std::error::Error for NoLogs {}

/// The log files of the process whose directory in `/proc` is `process`, by its `parameters`.
///
/// # Errors
/// Why there are none to read.
pub fn files_of(
    process: &Path,
    parameters: Result<&NodeParameters, &NoParameters>,
) -> Result<LogFiles, NoLogs> {
    let values = &parameters.map_err(|reason| NoLogs::NoParameters(reason.clone()))?.values;
    let (Some(table), Some(file)) = (values.log_table(), values.files().first()) else {
        return Err(NoLogs::NoFile);
    };
    let files = LogFiles::of(table, file)
        .map_err(|error| NoLogs::Refused(error.to_string()))?
        .ok_or(NoLogs::NoFile)?;
    // The file itself is away for a moment when it rolls; its directory stays.
    let directory = files.path().parent().unwrap_or(files.path());
    if seen_alike(process, directory).is_none() {
        return Err(NoLogs::AnotherDirectory(directory.to_owned()));
    }
    Ok(files)
}

/// Where the log of each node is, kept once the node died: it is then needed most.
#[derive(Debug, Default)]
pub struct KnownLogs(BTreeMap<String, LogFiles>);

impl KnownLogs {
    /// Learn the files of a node that runs, and give them to `app` when it does not.
    pub fn follow(&mut self, app: &mut App) {
        match &app.logs {
            Ok(files) => {
                self.0.insert(app.id.clone(), files.clone());
            }
            Err(_) if app.online => {
                self.0.remove(&app.id);
            }
            Err(_) => {
                if let Some(files) = self.0.get(&app.id) {
                    app.logs = Ok(files.clone());
                }
            }
        }
    }
}

/// Which entries a client asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Query {
    least: Level,
    context: String,
}

impl Query {
    /// The entries at `severity` or above, in medkit's words, of a node or module whose name
    /// holds `context`. Without them, every entry.
    pub(crate) fn new(severity: Option<&str>, context: String) -> Result<Self, RequestError> {
        let least = match severity.unwrap_or("debug") {
            "debug" => Level::Trace,
            "info" => Level::Info,
            "warning" => Level::Warn,
            "error" => Level::Error,
            "fatal" => Level::Fatal,
            other => return Err(RequestError::Invalid(format!("no severity '{other}'"))),
        };
        Ok(Self { least, context })
    }

    fn takes(&self, node: &str, entry: &Entry) -> bool {
        entry.level >= self.least
            && (node.contains(&self.context) || entry.module.contains(&self.context))
    }
}

/// The newest entries of `files`, the log of `node`, that `query` takes, oldest first.
pub(crate) fn list(node: &str, files: &LogFiles, query: &Query) -> Result<Json, RequestError> {
    let entries = files.newest(MAX_ENTRIES, |entry| query.takes(node, entry)).map_err(|error| {
        RequestError::NoResource(format!("cannot read {}: {error}", files.path().display()))
    })?;
    Ok(obj([("items", Json::Arr(entries.into_iter().map(|entry| item(node, entry)).collect()))]))
}

/// The bounds of every list, as medkit's log configuration.
pub(crate) fn configuration() -> Json {
    let most = i64::try_from(MAX_ENTRIES).unwrap_or(i64::MAX);
    obj([("max_entries", Json::Int(most)), ("severity_filter", s("debug"))])
}

fn item(node: &str, entry: Entry) -> Json {
    let (file, offset) = entry.place;
    obj([
        ("id", s(format!("{file:x}-{offset}"))),
        ("timestamp", s(entry.time)),
        ("severity", s(severity(entry.level))),
        ("message", s(entry.text)),
        ("context", obj([("node", s(node)), ("function", s(entry.module))])),
    ])
}

/// medkit's word for a level; it has none for `trace`.
const fn severity(level: Level) -> &'static str {
    match level {
        Level::Trace | Level::Debug => "debug",
        Level::Info => "info",
        Level::Warn => "warning",
        Level::Error => "error",
        Level::Fatal | Level::Off => "fatal",
    }
}

#[cfg(test)]
#[path = "logs_tests.rs"]
pub(crate) mod tests;
