//! The node's side of the replay progress contract: the publisher of `/clock_progress`,
//! the reads of `/clock` the node has seen and the offers of its `WaitSet`s. The rules are
//! in `crate::rules::replay_progress`. The state lives in the node's [`SimTimeline`].

use std::sync::MutexGuard;

use hypha_msgs::hypha_msgs::ReplayProgress;

use crate::rules::replay_progress::PROGRESS_TOPIC;
use crate::rules::replay_progress::{self as runtime, ClockRead, REPLAY_PROGRESS_DEFINITION};
use hypha_node::WaitSetId;
use hypha_node::node::HyphaNode;
use hypha_node::status::HyphaStatus;
use hypha_node::timeline::{FrameworkOutput, FrameworkTopic};

use crate::timeline::SimTimeline;

/// The identity of `/clock_progress` frames.
pub(crate) const PROGRESS: FrameworkTopic<'static> = FrameworkTopic {
    topic: PROGRESS_TOPIC,
    data_type: ReplayProgress::TYPE_NAME,
    md5: ReplayProgress::SCHEMA_HASH,
};

/// The node's progress rules and state, and the progress publisher.
#[derive(Default)]
pub(crate) struct NodeProgress {
    rules: runtime::ProgressReporter,
    publisher: Option<FrameworkOutput>,
    publish_failure_reported: bool,
    /// The node's count of sent samples at its last report.
    sent_reported: u64,
}

impl NodeProgress {
    /// Record a `/clock` read.
    pub(crate) fn note_read(&mut self, read: ClockRead) {
        self.rules.note_read(read);
    }

    /// The newest `/clock` read, if any.
    pub(crate) fn newest(&self) -> Option<ClockRead> {
        self.rules.newest()
    }
}

impl SimTimeline {
    /// Offer `read` as the progress of the `WaitSet` `waitset`, with `next_nanos`, the
    /// earliest event it has not run, and send the node's report if every offer now answers
    /// one sample. A failure is logged once, and the node keeps running.
    pub(crate) fn report(
        &self,
        node: &HyphaNode,
        waitset: WaitSetId,
        read: ClockRead,
        next_nanos: u64,
    ) {
        if self.open_loop() {
            return;
        }
        // The report is sent with the progress lock held, so that a due report goes out
        // once and the reports of several WaitSets stay in order. The send does not wait:
        // the progress publisher has a bounded pool, so its loan neither grows nor takes the
        // registry lock. Only the open, which may wait, runs without the lock.
        let mut reporter = crate::locked(&self.progress);
        reporter.rules.offer(waitset.get(), read, next_nanos);
        let mut reporter = self.open_if_due(node, reporter);
        send_due(node, &mut reporter);
    }

    /// Forget the `WaitSet` `waitset`. The offers left may now all answer one sample.
    pub(crate) fn withdraw(&self, node: &HyphaNode, waitset: WaitSetId) {
        if self.open_loop() {
            return;
        }
        let mut reporter = crate::locked(&self.progress);
        if reporter.rules.withdraw(waitset.get()) {
            let mut reporter = self.open_if_due(node, reporter);
            send_due(node, &mut reporter);
        }
    }

    /// Open the progress publisher when a report is due and none is open. The progress lock
    /// is released while it runs, because the open may wait for other endpoints of the domain.
    fn open_if_due<'a>(
        &'a self,
        node: &HyphaNode,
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
        let mut reporter = crate::locked(&self.progress);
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

    /// Open the progress publisher unless it is open already, so that an upstream is
    /// visible to its downstream before its first report. A node in an open-loop playback
    /// (`HYPHA_OPEN_LOOP=1`) opens none: it reports nothing.
    pub(crate) fn ensure_publisher(&self, node: &HyphaNode) -> Result<(), HyphaStatus> {
        if self.open_loop() {
            return Ok(());
        }
        let is_open = crate::locked(&self.progress).publisher.is_some();
        if is_open {
            return Ok(());
        }
        let publisher = open_progress_publisher(node)?;
        let mut reporter = crate::locked(&self.progress);
        if reporter.publisher.is_none() {
            reporter.publisher = Some(publisher);
        }
        Ok(())
    }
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
/// Open the progress publisher. The caller stores it, and holds no progress lock.
fn open_progress_publisher(node: &HyphaNode) -> Result<FrameworkOutput, HyphaStatus> {
    // The report of the longest node name; the node name makes the type variable.
    let capacity = hypha_core::port::PayloadCapacity::Bounded(
        crate::rules::clock_barrier::PROGRESS_MAX_PAYLOAD_BYTES,
    );
    FrameworkOutput::open(node, PROGRESS, REPLAY_PROGRESS_DEFINITION, capacity)
        .map_err(HyphaStatus::from)
}

/// Encodes the borrowed fields straight into the progress publisher's transport loan. A
/// send that finds no publisher fails.
fn send_progress(
    node: &HyphaNode,
    reporter: &mut NodeProgress,
    read: ClockRead,
) -> Result<(), HyphaStatus> {
    // Read before the report goes out: a sample sent after this is in the next report.
    let sent_total = hypha_node::timeline::sent_samples(node);
    let sent = sent_total.saturating_sub(reporter.sent_reported);
    let activity = runtime::Activity {
        next_nanos: reporter.rules.next_nanos(),
        sent: u32::try_from(sent).unwrap_or(u32::MAX),
    };
    let publisher = reporter.publisher.as_ref().ok_or(HyphaStatus::Backend)?;
    let name = hypha_node::node::node_name(node);
    let payload_len = runtime::progress_payload_len(name).ok_or(HyphaStatus::TooLarge)?;
    publisher.send_with(payload_len, |payload| {
        runtime::encode_progress(payload, name, read, activity)
            .map_err(|_| HyphaStatus::InvalidFrame)
    })?;
    reporter.sent_reported = sent_total;
    Ok(())
}
