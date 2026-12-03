//! The node's side of the replay progress contract: the publisher of `/clock_progress`,
//! the reads of `/clock` the node has seen and the offers of its `WaitSet`s. The rules are
//! in `hypha_support::replay_progress`.

use std::sync::MutexGuard;

use hypha_msgs::hypha_msgs::ReplayProgress;

use hypha_support::replay_progress::{self as runtime, REPLAY_PROGRESS_DEFINITION};
pub(crate) use hypha_support::replay_progress::{ClockRead, PROGRESS_TOPIC};

use crate::node::HyphaNode;
use crate::publisher::{HyphaPublisher, PublisherSettings, open_publisher, send_frame_with};
use crate::qos::Declaration;
use crate::status::HyphaStatus;

/// What a node on its own simulated time holds (`HYPHA_USE_SIM_TIME`). A node on host
/// time holds none (#284).
pub(crate) struct SimSession {
    /// The framework input on `/clock`.
    pub(crate) clock: std::sync::Mutex<Box<crate::subscriber::HyphaSubscriber>>,
    /// Whether the node takes part in the replay lockstep; `false` in an open-loop
    /// playback (no `HYPHA_ENABLE_LOCKSTEP`).
    pub(crate) lockstep: bool,
}

impl SimSession {
    /// The `/clock` input of a node on simulated time. A node reads no other node's
    /// report, in the lockstep or outside it: the scheduler orders the replay.
    pub(crate) fn create(
        transport: &hypha_iceoryx2::Iox2Transport,
        introspection: &std::sync::Arc<crate::introspection::IntrospectionRegistry>,
        lockstep: bool,
    ) -> Result<Self, crate::status::Error> {
        let clock = crate::subscriber::create_sim_clock_subscriber(transport, introspection)?;
        Ok(Self { clock: std::sync::Mutex::new(clock), lockstep })
    }
}

/// The node's progress rules and state, and the progress publisher.
#[derive(Default)]
pub(crate) struct NodeProgress {
    rules: runtime::ProgressReporter,
    publisher: Option<HyphaPublisher>,
    publish_failure_reported: bool,
    /// The node's count of sent samples at its last report.
    sent_reported: u64,
}

/// Record a `/clock` sample that a `WaitSet` of the node has read. The record is node-wide.
pub(crate) fn record_clock_read(node: &HyphaNode, read: ClockRead) {
    crate::locked(&node.progress).rules.note_read(read);
    open_round(node, read);
}

/// A round begins with `read`: in the lockstep the cycle inputs of `node` take, from now
/// on, the samples sent before it.
fn open_round(node: &HyphaNode, read: ClockRead) {
    if node.in_lockstep() {
        node.visible_before.store(read.sent_nanos, std::sync::atomic::Ordering::Release);
    }
}

/// Record `read`, the `/clock` sample a restarted process rejoins the replay on.
pub(crate) fn record_rejoin(node: &HyphaNode, read: ClockRead) {
    crate::locked(&node.progress).rules.note_read(read);
    open_round(node, read);
}

/// The newest `/clock` sample that any `WaitSet` of the node has read, if any.
pub(crate) fn newest_read(node: &HyphaNode) -> Option<ClockRead> {
    crate::locked(&node.progress).rules.newest()
}

/// Offer `read` as the progress of the `WaitSet` at `waitset`, with `next_nanos`, the
/// earliest event it has not run, and send the node's report if every offer now answers
/// one sample. A failure is logged once, and the node keeps running.
pub(crate) fn report_progress(node: &HyphaNode, waitset: usize, read: ClockRead, next_nanos: u64) {
    if node.open_loop() {
        return;
    }
    let mut reporter = crate::locked(&node.progress);
    reporter.rules.offer(waitset, read, next_nanos);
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
            hypha_support::clock_barrier::PROGRESS_MAX_PAYLOAD_BYTES,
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
    // Read before the report goes out: a sample sent after this is in the next report.
    let sent_total = node.sent_samples.load(std::sync::atomic::Ordering::Relaxed);
    let sent = sent_total.saturating_sub(reporter.sent_reported);
    let activity = runtime::Activity {
        next_nanos: reporter.rules.next_nanos(),
        sent: u32::try_from(sent).unwrap_or(u32::MAX),
    };
    let publisher = reporter.publisher.as_mut().ok_or(HyphaStatus::Backend)?;
    let name = node.name.as_str();
    let payload_len = runtime::progress_payload_len(name).ok_or(HyphaStatus::TooLarge)?;
    send_frame_with(publisher, payload_len, |payload| {
        runtime::encode_progress(payload, name, read, activity)
            .map_err(|_| HyphaStatus::InvalidFrame)
    })?;
    reporter.sent_reported = sent_total;
    Ok(())
}

/// The ids of the nodes that publish on `/clock_progress`, sorted: the participants of
/// the replay, this node among them. Empty outside the lockstep and before this node's
/// own progress publisher is open.
#[cfg(feature = "services")]
pub(crate) fn participant_ids(node: &HyphaNode, ids: &mut Vec<u128>) {
    ids.clear();
    if !node.in_lockstep() {
        return;
    }
    if let Some(publisher) = crate::locked(&node.progress).publisher.as_ref() {
        publisher.port.publisher_node_ids(ids);
    }
    ids.sort_unstable();
    ids.dedup();
}
