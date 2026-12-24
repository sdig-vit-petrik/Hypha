//! What the server knows of the system now: the host, and each node with its last report, its
//! load and its topics. The bus side fills it and the routes read it; it holds no wire format.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use hypha_sdk::TopicInfo;
use hypha_sdk::host_usage::{HostUsage, Space};
use hypha_sdk::log::LogFiles;
use hypha_sdk::msgs::hypha_msgs::NodeState;
use hypha_sdk::proc_usage::Usage;

use crate::logs::NoLogs;
use crate::parameters::{NoParameters, NodeParameters};

/// The most unresolved types asked for in one tick, so that streams whose schema never comes
/// do not slow it.
const TYPES_A_TICK: usize = 16;

/// The topic of simulated time.
pub const CLOCK_TOPIC: &str = "/clock";

/// The last report of a node.
#[derive(Clone, Debug, PartialEq)]
pub struct Health {
    /// What it reported.
    pub state: NodeState,
    /// When it came, UTC.
    pub reported_utc_nanos: i64,
}

/// One stream that a node publishes or subscribes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Topic {
    /// The topic's name.
    pub name: String,
    /// The schema of the stream: one topic may carry several.
    pub schema_hash: u64,
    /// The message type, `None` until it is resolved.
    pub data_type: Option<String>,
    /// Whether the node publishes it.
    pub publishes: bool,
    /// Whether the node subscribes it.
    pub subscribes: bool,
    /// Its publishers, of every node.
    pub publishers: usize,
    /// Its subscribers, of every node.
    pub subscribers: usize,
}

/// One app: a node the server has seen.
#[derive(Clone, Debug, PartialEq)]
pub struct App {
    /// The node's name, which is the app's id.
    pub id: String,
    /// Its executable, empty when the registry has none.
    pub executable: String,
    /// Whether its process is alive now.
    pub online: bool,
    /// Its process id, `None` when it does not run and the registry has forgotten it.
    pub pid: Option<i32>,
    /// The GNU build id of its executable, `None` when it has none or cannot be read.
    pub build_id: Option<String>,
    /// The topics it publishes or subscribes.
    pub topics: Vec<Topic>,
    /// Whether it reported once and does so no more, also under an earlier process.
    pub silent: bool,
    /// Its last report, `None` for a process that sent none.
    pub health: Option<Health>,
    /// The CPU and memory of its process, `None` when it cannot be read.
    pub usage: Option<Usage>,
    /// How long its process runs, `None` when it cannot be read.
    pub uptime: Option<Duration>,
    /// Its parameters, or why they are not known.
    pub parameters: Result<Arc<NodeParameters>, NoParameters>,
    /// Its log files, or why there are none to read.
    pub logs: Result<LogFiles, NoLogs>,
}

impl App {
    /// An app of `id` that does not run, known from the fault memory or an earlier report.
    #[must_use]
    pub fn remembered(id: String) -> Self {
        Self {
            id,
            executable: String::new(),
            online: false,
            pid: None,
            build_id: None,
            topics: Vec::new(),
            silent: false,
            health: None,
            usage: None,
            uptime: None,
            parameters: Err(NoParameters::NotRunning),
            logs: Err(NoLogs::NotRunning),
        }
    }

    /// Whether the timer of its reports follows `/clock`: a node on simulated time reads it.
    #[must_use]
    pub fn on_replay_time(&self) -> bool {
        self.topics.iter().any(|topic| topic.name == CLOCK_TOPIC && topic.subscribes)
    }

    /// Whether the node can do its work, as far as it says: a running node that sends no
    /// report is taken as ready.
    #[must_use]
    pub(crate) fn ready(&self) -> bool {
        self.online
            && !self.silent
            && self
                .health
                .as_ref()
                .is_none_or(|health| health.state.state == NodeState::INPUTS_USABLE)
    }
}

/// The host, the one component.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Host {
    /// Its name.
    pub name: String,
    /// Its CPU, memory and uptime.
    pub usage: HostUsage,
    /// The shared memory that carries the bus.
    pub shared_memory: Option<Space>,
    /// The file system of the state directory.
    pub disk: Option<Space>,
}

/// Whether every app that runs is ready, and one does.
#[must_use]
pub(crate) fn host_ready(apps: &[App]) -> bool {
    let mut running = apps.iter().filter(|app| app.online).peekable();
    running.peek().is_some() && running.all(App::ready)
}

/// The apps of the host by what they are now, each in one class.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    /// Every app.
    pub nodes: usize,
    /// Running, and ready.
    pub ready: usize,
    /// Running, waiting for an input or a check.
    pub waiting: usize,
    /// Running, reporting that it cannot do its work.
    pub degraded: usize,
    /// Running, but reporting no more.
    pub silent: usize,
    /// Not running.
    pub offline: usize,
}

/// Count `apps` by class.
#[must_use]
pub(crate) fn counts(apps: &[App]) -> Counts {
    let mut counts = Counts { nodes: apps.len(), ..Counts::default() };
    for app in apps {
        let class = match &app.health {
            _ if !app.online => &mut counts.offline,
            _ if app.ready() => &mut counts.ready,
            _ if app.silent => &mut counts.silent,
            Some(health) if health.state.state == NodeState::WAITING => &mut counts.waiting,
            _ => &mut counts.degraded,
        };
        *class += 1;
    }
    counts
}

/// The streams of `listing` that `node` publishes or subscribes, their types by `type_of`.
#[must_use]
pub fn topics_of(
    node: &str,
    listing: &[TopicInfo],
    type_of: impl Fn(&str, u64) -> Option<String>,
) -> Vec<Topic> {
    let has = |nodes: &[String]| nodes.iter().any(|name| name == node);
    listing
        .iter()
        .map(|stream| (stream, has(&stream.publisher_nodes), has(&stream.subscriber_nodes)))
        .filter(|(_, publishes, subscribes)| *publishes || *subscribes)
        .map(|(stream, publishes, subscribes)| Topic {
            name: stream.name.clone(),
            schema_hash: stream.schema_hash,
            data_type: type_of(&stream.name, stream.schema_hash),
            publishes,
            subscribes,
            publishers: stream.publishers,
            subscribers: stream.subscribers,
        })
        .collect()
}

/// An instant on the two clocks that nodes report by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Moment {
    /// The host's steady clock.
    pub steady: i64,
    /// The time of the replay so far, as [`ReplayTime`] counts it.
    pub replay: i64,
}

/// The time that `/clock` gave the nodes that follow it, counted at each tick of the server.
///
/// It goes on by what `/clock` moved, but never faster than the host's clock. So neither a
/// stopped or slow `/clock`, nor a seek, nor a replay faster than the host makes a node look
/// silent that had no time to report.
#[derive(Debug, Default)]
pub struct ReplayTime {
    elapsed: i64,
    /// The steady clock and `/clock` at the last tick, once `/clock` was read.
    last: Option<(i64, i64)>,
}

impl ReplayTime {
    /// Count up to `steady`. `clock` is the newest `/clock`, `None` when none came since the
    /// last tick: it stood still, and what it moves later counts from now.
    pub fn tick(&mut self, steady: i64, clock: Option<i64>) {
        let Some(clock) = clock.or(self.last.map(|(_, clock)| clock)) else { return };
        if let Some((steady_before, clock_before)) = self.last.replace((steady, clock)) {
            let moved = clock.saturating_sub(clock_before);
            let step = moved.min(steady.saturating_sub(steady_before)).max(0);
            self.elapsed = self.elapsed.saturating_add(step);
        }
    }

    /// `steady` on both clocks.
    #[must_use]
    pub const fn at(&self, steady: i64) -> Moment {
        Moment { steady, replay: self.elapsed }
    }
}

/// The last report of a node name, and the process it came from.
#[derive(Debug)]
pub struct Report {
    came: Moment,
    utc_nanos: i64,
    /// `None` once another process runs under the name.
    state: Option<NodeState>,
    /// `None` until the registry was read after the report.
    pid: Option<i32>,
}

impl Report {
    /// A report that came at `now`.
    #[must_use]
    pub fn new(state: NodeState, now: Moment, utc_nanos: i64) -> Self {
        Self { came: now, utc_nanos, state: Some(state), pid: None }
    }

    /// Take the next report. It counts as one of the process known so far: the registry
    /// tells of a new one at the next tick.
    pub fn renew(&mut self, state: NodeState, now: Moment, utc_nanos: i64) {
        *self = Self { pid: self.pid, ..Self::new(state, now, utc_nanos) };
    }

    /// Tell which process the registry has under the name: a report of an earlier one says
    /// nothing about it.
    pub fn of_process(&mut self, pid: i32) {
        if self.pid.replace(pid).is_some_and(|before| before != pid) {
            self.state = None;
        }
    }

    /// How long no report came at `now`, in nanoseconds. For a node `on_replay_time` no more
    /// than the replay went on: its report timer stands still with `/clock`.
    #[must_use]
    pub fn silent_nanos(&self, now: Moment, on_replay_time: bool) -> i64 {
        let steady = now.steady.saturating_sub(self.came.steady);
        let replay = now.replay.saturating_sub(self.came.replay);
        if on_replay_time { steady.min(replay) } else { steady }
    }

    /// The health it gives.
    #[must_use]
    pub fn health(&self) -> Option<Health> {
        let state = self.state.clone()?;
        Some(Health { state, reported_utc_nanos: self.utc_nanos })
    }
}

/// Whether the process `pid`, as this server sees it, runs `executable`. A node in another
/// container has a pid that is another process here, or none.
#[must_use]
pub fn runs(pid: i32, executable: &str) -> bool {
    match std::fs::read_link(format!("/proc/{pid}/exe")) {
        Ok(path) => is_executable(&path, executable),
        Err(_) => !cfg!(target_os = "linux"),
    }
}

/// Whether `path`, as `/proc` gives it, is the file `executable`, also once it was replaced.
fn is_executable(path: &Path, executable: &str) -> bool {
    let name = path.file_name().map(|name| name.to_string_lossy());
    name.is_some_and(|name| name.strip_suffix(" (deleted)").unwrap_or(&name) == executable)
}

/// The message types of the listed streams, learned a few at a time.
#[derive(Debug, Default)]
pub struct Types {
    /// By topic and schema hash; `None` until resolved.
    known: BTreeMap<(String, u64), Option<String>>,
    /// The stream asked last, so that the next tick asks those after it.
    last: Option<(String, u64)>,
}

impl Types {
    /// The type of a stream, when it is known.
    #[must_use]
    pub fn get(&self, topic: &str, schema_hash: u64) -> Option<String> {
        self.known.get(&(topic.to_owned(), schema_hash)).cloned().flatten()
    }

    /// Keep the streams of `listing` and ask `resolve` for the next unresolved ones, in turn.
    pub fn learn(
        &mut self,
        listing: &[TopicInfo],
        mut resolve: impl FnMut(&str, u64) -> Option<String>,
    ) {
        let key = |stream: &TopicInfo| (stream.name.clone(), stream.schema_hash);
        let mut before = std::mem::take(&mut self.known);
        self.known =
            listing.iter().map(key).map(|k| (k.clone(), before.remove(&k).flatten())).collect();
        let open = |(_, data_type): &(&(String, u64), &Option<String>)| data_type.is_none();
        let after = |k: &(String, u64)| self.last.as_ref().is_none_or(|last| k > last);
        let (later, earlier): (Vec<_>, Vec<_>) =
            self.known.iter().filter(open).map(|(k, _)| k.clone()).partition(after);
        for stream in later.into_iter().chain(earlier).take(TYPES_A_TICK) {
            let data_type = resolve(&stream.0, stream.1);
            self.known.insert(stream.clone(), data_type);
            self.last = Some(stream);
        }
    }
}

#[cfg(test)]
#[path = "system_tests.rs"]
mod tests;
