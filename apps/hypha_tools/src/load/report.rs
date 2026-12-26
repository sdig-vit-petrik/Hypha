//! The one report of a `hypha load` run, written as JSON.

use std::fmt;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::load::histogram::HistogramSummary;
use crate::load::protocol::{PublisherResult, SubscriberResult};
use crate::load::series::SeriesPoint;
use crate::load::workload::Workload;

/// The schema name and version a report carries.
pub const SCHEMA: &str = "hypha.load.report/1";

/// How the run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// It ran, and every limit passed.
    Pass,
    /// It ran, and a limit failed.
    LimitFailed,
    /// The run itself failed; its numbers are incomplete.
    RunFailed,
}

/// How late the host wakes a thread that only sleeps: no bus and no other process of the run.
/// The share of a latency or a missed period that is the host's own.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimerBaseline {
    /// The time between two deadlines.
    pub period_ns: u64,
    /// The deadlines that passed before the thread woke for an earlier one.
    pub missed_periods: u64,
    /// The time from each deadline to the wake-up for it.
    pub overshoot: HistogramSummary,
}

impl fmt::Display for TimerBaseline {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let micros =
            |nanos: Option<u64>| nanos.map_or(0.0, |nanos| hypha_sdk::approx_f64(nanos) / 1e3);
        write!(
            out,
            "host timer, every {} us: {} wake-ups late by {:.1} us (median), {:.1} us (p99), \
             {:.1} us (worst); {} periods missed",
            micros(Some(self.period_ns)),
            self.overshoot.count,
            micros(self.overshoot.p50_ns),
            micros(self.overshoot.p99_ns),
            micros(self.overshoot.max_ns),
            self.missed_periods
        )
    }
}

/// The host the run measured.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Host {
    /// The host name (`uname -n`).
    pub hostname: Option<String>,
    /// The operating system, as Rust names it (`linux`, `macos`).
    pub os: String,
    /// The kernel release (`uname -r`).
    pub os_release: Option<String>,
    /// The machine architecture.
    pub arch: String,
    /// The processors the coordinator may run on.
    pub cpus: Option<usize>,
    /// The hypha version.
    pub hypha_version: String,
    /// `release` or `debug`: a debug build measures unoptimised code.
    pub build: String,
    /// Its timer, measured before the workers start; `None` in a report of an older version.
    #[serde(default)]
    pub timer: Option<TimerBaseline>,
}

/// One word of `uname`, such as `-n` for the host name.
fn uname(flag: &str) -> Option<String> {
    let output = Command::new("uname").arg(flag).stderr(Stdio::null()).output().ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    let text = text.trim();
    (output.status.success() && !text.is_empty()).then(|| text.to_owned())
}

impl Host {
    /// This machine, with its timer not measured.
    pub(crate) fn of_this_machine() -> Self {
        Self {
            hostname: uname("-n"),
            os: std::env::consts::OS.to_owned(),
            os_release: uname("-r"),
            arch: std::env::consts::ARCH.to_owned(),
            cpus: std::thread::available_parallelism().ok().map(std::num::NonZeroUsize::get),
            hypha_version: env!("CARGO_PKG_VERSION").to_owned(),
            build: if cfg!(debug_assertions) { "debug" } else { "release" }.to_owned(),
            timer: None,
        }
    }
}

/// The run's setup.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The workload file, as given.
    pub workload_path: String,
    /// The MD5 of the workload file's text.
    pub workload_md5: String,
    /// The workload as parsed.
    pub workload: Workload,
    /// The private bus domain of the run.
    pub domain: String,
    /// The start of the run, in nanoseconds since the UNIX epoch.
    pub started_unix_ns: u64,
}

/// A quantity this run did not measure, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotMeasured {
    /// The report key it would fill.
    pub quantity: String,
    /// Why it is `null`.
    pub reason: String,
}

/// One subscriber of a topic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubscriberReport {
    /// Its process.
    pub process: String,
    /// What it received; `None` when the run failed before its result.
    pub result: Option<SubscriberResult>,
}

/// One topic.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TopicReport {
    /// The topic.
    pub name: String,
    /// The size of each message.
    pub bytes: usize,
    /// Messages per second; `None` for `"max"`.
    pub rate_hz: Option<f64>,
    /// The publishing process.
    pub publisher: String,
    /// What its publisher did; `None` when the run failed before it reported.
    pub publish: Option<PublisherResult>,
    /// Its subscribers, in workload order.
    pub subscribers: Vec<SubscriberReport>,
}

/// One process of the run: a worker, or the recorder.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessReport {
    /// The worker's name, or `recorder`.
    pub name: String,
    /// Its process id.
    pub pid: u32,
    /// Resident bytes at the window's start.
    pub rss_at_window_start: Option<u64>,
    /// The largest resident bytes from the window's start to the end of publishing.
    pub rss_peak: Option<u64>,
    /// Resident shared-memory bytes at the window's start (Linux only).
    pub shmem_at_window_start: Option<u64>,
    /// The largest resident shared-memory bytes, as `rss_peak` (Linux only).
    pub shmem_peak: Option<u64>,
    /// Callbacks its `WaitSet` reported slow; `None` for the recorder.
    pub slow_callbacks: Option<u64>,
}

/// The written shared memory of the run's domain.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DomainMemory {
    /// At the window's start.
    pub at_window_start: Option<u64>,
    /// The largest from the window's start to the end of publishing.
    pub peak: Option<u64>,
}

/// What the recorder recorded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecorderReport {
    /// The recording.
    pub output: String,
    /// Its exit code; `None` when it ended by a signal or was not waited for.
    pub exit_code: Option<i32>,
    /// Per topic: messages recorded, and messages sent over the run minus recorded.
    pub topics: Vec<RecordedTopic>,
}

/// One recorded topic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordedTopic {
    /// The topic.
    pub topic: String,
    /// Messages in the recording.
    pub recorded: u64,
    /// Messages sent over the whole run that the recording does not hold.
    pub unrecorded: u64,
}

/// The time series of the run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeriesReport {
    /// Milliseconds one point spans: the sample interval times the decimation.
    pub point_ms: u64,
    /// The subscribers of `p99_ns`, as `topic@process`.
    pub subscribers: Vec<String>,
    /// The points, oldest first.
    pub points: Vec<SeriesPoint>,
}

/// One checked limit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitResult {
    /// The limit's key, such as `latency_p99_us`.
    pub key: String,
    /// What it was checked on: `topic@process`, a topic, a process, or `domain`.
    pub scope: String,
    /// The limit, in the key's unit; a boolean limit is 1.
    pub limit: u64,
    /// The measured value in the same unit; `None` when it was not measured.
    pub measured: Option<u64>,
    /// Whether it passed. A limit whose value was not measured fails.
    pub pass: bool,
}

/// The report of one run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    /// [`SCHEMA`].
    pub schema: String,
    /// How the run ended.
    pub outcome: Outcome,
    /// Why the run failed; `None` otherwise.
    pub reason: Option<String>,
    /// The host.
    pub host: Host,
    /// The setup.
    pub config: Config,
    /// The quantities this host or run did not measure.
    pub not_measured: Vec<NotMeasured>,
    /// The topics, in workload order.
    pub topics: Vec<TopicReport>,
    /// The workers in workload order, then the recorder.
    pub processes: Vec<ProcessReport>,
    /// The domain's written shared memory.
    pub domain_shared_memory: DomainMemory,
    /// The recorder; `None` when it was off.
    pub recorder: Option<RecorderReport>,
    /// The time series.
    pub series: SeriesReport,
    /// Every checked limit.
    pub limits: Vec<LimitResult>,
}
