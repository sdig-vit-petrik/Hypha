//! The node's side of the replay progress contract: the publisher of `/clock_progress`,
//! the reads of `/clock` the node has seen and the offers of its `WaitSet`s. The rules are
//! in `hypha_runtime::replay_progress`.

use std::sync::MutexGuard;

use hypha_msgs::hypha_msgs::ReplayProgress;

use hypha_runtime::replay_progress::{self as runtime, REPLAY_PROGRESS_DEFINITION};
pub(crate) use hypha_runtime::replay_progress::{ClockRead, PROGRESS_INPUT_DEPTH, PROGRESS_TOPIC};
use hypha_runtime::upstream_reports::decode_report;

use crate::node::HyphaNode;
use crate::publisher::{HyphaPublisher, PublisherSettings, open_publisher, send_frame_with};
use crate::qos::Declaration;
use crate::status::HyphaStatus;

/// What a node on its own simulated time holds (`HYPHA_USE_SIM_TIME`). A node on host
/// time holds none (#284).
pub(crate) struct SimSession {
    /// The framework input on `/clock`.
    pub(crate) clock: std::sync::Mutex<Box<crate::subscriber::HyphaSubscriber>>,
    /// The replay lockstep; `None` in an open-loop playback (no `HYPHA_ENABLE_LOCKSTEP`).
    pub(crate) lockstep: Option<Lockstep>,
}

/// What a node in the replay lockstep holds besides its `/clock` input.
pub(crate) struct Lockstep {
    /// The framework input on `/clock_progress`: the reports of the other nodes.
    pub(crate) reports: std::sync::Mutex<Box<crate::subscriber::HyphaSubscriber>>,
    /// The newest replay progress each other node has reported.
    pub(crate) upstream: std::sync::Mutex<hypha_runtime::upstream_reports::UpstreamReports>,
}

impl SimSession {
    /// The inputs of a node on simulated time; with `lockstep`, also the reports of the
    /// other nodes. Outside the lockstep no report is read: the node waits for no other.
    pub(crate) fn create(
        transport: &hypha_iceoryx2::Iox2Transport,
        introspection: &std::sync::Arc<crate::introspection::IntrospectionRegistry>,
        lockstep: bool,
    ) -> Result<Self, crate::status::Error> {
        let clock = crate::subscriber::create_sim_clock_subscriber(transport, introspection)?;
        let lockstep = lockstep
            .then(|| {
                let reports =
                    crate::subscriber::create_progress_subscriber(transport, introspection)?;
                Ok::<_, crate::status::Error>(Lockstep {
                    reports: std::sync::Mutex::new(reports),
                    upstream: std::sync::Mutex::default(),
                })
            })
            .transpose()?;
        Ok(Self { clock: std::sync::Mutex::new(clock), lockstep })
    }
}

/// The node's progress rules and state, and the progress publisher.
#[derive(Default)]
pub(crate) struct NodeProgress {
    rules: runtime::ProgressReporter,
    publisher: Option<HyphaPublisher>,
    publish_failure_reported: bool,
}

/// Record a `/clock` sample that a `WaitSet` of the node has read. The record is node-wide.
pub(crate) fn record_clock_read(node: &HyphaNode, read: ClockRead) {
    crate::locked(&node.progress).rules.note_read(read);
}

/// Record `read`, the `/clock` sample a restarted process rejoins the replay on.
pub(crate) fn record_rejoin(node: &HyphaNode, read: ClockRead) {
    let mut reporter = crate::locked(&node.progress);
    reporter.rules.rejoin(read);
}

/// The send time of the `/clock` sample this restarted process rejoined on, or zero.
pub(crate) fn epoch(node: &HyphaNode) -> u64 {
    crate::locked(&node.progress).rules.epoch()
}

/// The newest `/clock` sample that any `WaitSet` of the node has read, if any.
pub(crate) fn newest_read(node: &HyphaNode) -> Option<ClockRead> {
    crate::locked(&node.progress).rules.newest()
}

/// Offer `read` as the progress of the `WaitSet` at `waitset`, and send the node's report
/// if every offer now answers one sample. A failure is logged once, and the node keeps running.
pub(crate) fn report_progress(node: &HyphaNode, waitset: usize, read: ClockRead) {
    if node.open_loop() {
        return;
    }
    let mut reporter = crate::locked(&node.progress);
    reporter.rules.offer(waitset, read);
    let mut reporter = open_if_due(node, reporter);
    send_due(node, &mut reporter);
}

/// Forget the `WaitSet` at `waitset`. The offers left may now all answer one sample.
pub(crate) fn withdraw_progress(node: &HyphaNode, waitset: usize) {
    if node.open_loop() {
        return;
    }
    let mut reporter = crate::locked(&node.progress);
    if reporter.rules.withdraw(waitset) {
        let mut reporter = open_if_due(node, reporter);
        send_due(node, &mut reporter);
    }
}

/// Open the progress publisher when a report is due and none is open. The progress lock
/// is released while it runs, because the open may wait for other endpoints of the domain.
fn open_if_due<'a>(
    node: &'a HyphaNode,
    reporter: MutexGuard<'a, NodeProgress>,
) -> MutexGuard<'a, NodeProgress> {
    let publisher_missing = reporter.publisher.is_none();
    let report_due = reporter.rules.due().is_some();
    let open_needed = publisher_missing && report_due;
    if !open_needed {
        return reporter;
    }
    drop(reporter);
    let opened = open_progress_publisher(node);
    let mut reporter = crate::locked(&node.progress);
    match opened {
        Ok(publisher) => {
            if reporter.publisher.is_none() {
                reporter.publisher = Some(publisher);
            }
        }
        Err(status) => {
            if !reporter.publish_failure_reported {
                reporter.publish_failure_reported = true;
                log::error!(target: "hypha", "hypha: cannot publish the replay progress on {PROGRESS_TOPIC}: {status:?}");
            }
        }
    }
    reporter
}

/// Send the report the rules make due, if any, and record it as sent.
fn send_due(node: &HyphaNode, reporter: &mut NodeProgress) {
    let Some(read) = reporter.rules.due() else {
        return;
    };
    match send_progress(node, reporter, read) {
        Ok(()) => reporter.rules.mark_reported(read),
        Err(status) => {
            if !reporter.publish_failure_reported {
                reporter.publish_failure_reported = true;
                log::error!(target: "hypha", "hypha: cannot publish the replay progress on {PROGRESS_TOPIC}: {status:?}");
            }
        }
    }
}

/// Open the progress publisher unless it is open already, so that an upstream is visible
/// to its downstream before its first report.
/// A node in an open-loop playback (no `HYPHA_ENABLE_LOCKSTEP`) opens none: it reports nothing.
pub(crate) fn ensure_publisher(node: &HyphaNode) -> Result<(), HyphaStatus> {
    if node.open_loop() {
        return Ok(());
    }
    let is_open = crate::locked(&node.progress).publisher.is_some();
    if is_open {
        return Ok(());
    }
    let publisher = open_progress_publisher(node)?;
    let mut reporter = crate::locked(&node.progress);
    if reporter.publisher.is_none() {
        reporter.publisher = Some(publisher);
    }
    Ok(())
}

/// Open the progress publisher. The caller stores it, and holds no progress lock.
fn open_progress_publisher(node: &HyphaNode) -> Result<HyphaPublisher, HyphaStatus> {
    let settings = PublisherSettings {
        latch: false,
        loaned_samples: 0,
        // The report of the longest node name; the node name makes the type variable.
        declaration: Declaration::undeclared(hypha_core::port::PayloadCapacity::Bounded(
            hypha_runtime::clock_barrier::PROGRESS_MAX_PAYLOAD_BYTES,
        )),
    };
    let publisher = open_publisher(
        node,
        PROGRESS_TOPIC,
        ReplayProgress::TYPE_NAME,
        ReplayProgress::SCHEMA_HASH,
        REPLAY_PROGRESS_DEFINITION,
        settings,
    )?;
    Ok(publisher)
}

/// Encodes the borrowed fields straight into the progress publisher's transport loan. A
/// send that finds no publisher fails.
fn send_progress(
    node: &HyphaNode,
    reporter: &mut NodeProgress,
    read: ClockRead,
) -> Result<(), HyphaStatus> {
    let publisher = reporter.publisher.as_mut().ok_or(HyphaStatus::Backend)?;
    let name = node.name.as_str();
    let payload_len = runtime::progress_payload_len(name).ok_or(HyphaStatus::TooLarge)?;
    send_frame_with(publisher, payload_len, |payload| {
        runtime::encode_progress(payload, name, read).map_err(|_| HyphaStatus::InvalidFrame)
    })
}

/// Keep the report in `sample`, unless it is this node's own. A frame or payload that
/// does not decode fails the run.
pub(crate) fn accept_report(
    node: &HyphaNode,
    lockstep: &Lockstep,
    sample: &hypha_iceoryx2::Iox2Sample,
) -> Result<(), HyphaStatus> {
    let report =
        decode_report(&node.name, sample.payload()).map_err(|_| HyphaStatus::CorruptPayload)?;
    if let Some((name, report)) = report {
        crate::locked(&lockstep.upstream).store(name, report);
    }
    Ok(())
}

/// Note the reports the progress input has missed since the last check; see
/// `UpstreamReports::note_missing`.
pub(crate) fn note_progress_gaps(lockstep: &Lockstep) {
    let Ok(reports) = lockstep.reports.try_lock() else {
        return;
    };
    let missing = reports.missing_sequences();
    drop(reports);
    crate::locked(&lockstep.upstream).note_missing(missing);
}

/// The clock node `name` reported for a sample sent at or after `epoch`, if it has. A
/// node outside the lockstep has heard no report.
pub(crate) fn valid_clock(node: &HyphaNode, name: &str, epoch: u64) -> Option<u64> {
    let lockstep = node.lockstep()?;
    crate::locked(&lockstep.upstream).valid_clock(name, epoch)
}

/// Whether every other node on `/clock_progress` has answered a `/clock` sample sent after
/// `nanos`: each drained its inputs before it answered. `None` while another `WaitSet` of
/// the node holds the progress input; outside the lockstep nobody is waited for.
///
/// # Errors
/// The transport's error when the nodes on `/clock_progress` cannot be named.
pub(crate) fn others_answered_after(
    node: &HyphaNode,
    nanos: u64,
) -> Result<Option<bool>, crate::status::Error> {
    let Some(lockstep) = node.lockstep() else {
        return Ok(Some(true));
    };
    let mut ids = Vec::new();
    {
        let Ok(reports) = lockstep.reports.try_lock() else {
            return Ok(None);
        };
        reports.port.publisher_node_ids(&mut ids);
    }
    ids.sort_unstable();
    ids.dedup();
    let names = hypha_iceoryx2::node_names(&ids).map_err(crate::status::Error::from)?;
    let others = names.values().map(String::as_str).filter(|name| *name != node.name);
    Ok(Some(crate::locked(&lockstep.upstream).all_answered_after(others, nanos)))
}
