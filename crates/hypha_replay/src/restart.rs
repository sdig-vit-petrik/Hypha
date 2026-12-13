//! Simulated time going back ends the run; nothing rewinds in place.
//!
//! A `/clock` sample lower than the node's last one, and a rewound timer or cycle, end
//! the run with `ClockRewound`. The process then builds its node again (`hypha::runNode`
//! does, with a new application object), and in the lockstep the new node waits at its
//! creation ([`rejoin`]) for a `/clock` sample of the new timeline before it opens any
//! port of its own.

use crate::rules::clock_barrier::NAMED_START_TIMEOUT;
use crate::rules::process_restart::RewindMarker;

use crate::rules::replay_progress::ClockRead;

use hypha_node::node::{HyphaNode, node_name};
use hypha_node::status::Error;
use hypha_node::timeline::Received;

use crate::timeline::SimTimeline;

/// The `/clock` rewinds this process refused, by node name, and has not built a node for
/// yet. It moves into the node's context with #656.
static REWOUND: RewindMarker = RewindMarker::new();

/// Refuse the `/clock` sample `to`, which `node` read after it applied `from_nanos`, and
/// mark the node's name: the node of that name the process creates next starts on the new
/// timeline.
pub(crate) fn refuse_clock_rewind(node: &str, from_nanos: u64, to: ClockRead) -> Error {
    REWOUND.note(node, to.sent_nanos);
    log::warn!(target: "hypha", "hypha: '{node}' saw /clock go back from {from_nanos} ns to {} ns: nothing rewinds in place; the run ends, and the process builds its node again for a backward seek", to.nanos);
    Error::ClockRewound
}

/// The send time of the `/clock` sample that rewound the node named `node`, once: for the
/// node of that name the process creates next on simulated time.
pub(crate) fn take_rewind(node: &str) -> Option<u64> {
    REWOUND.take(node)
}

/// In a process that a rewind restarted, wait on `node`'s creation for a `/clock` sample
/// sent after `after`, the one that rewound it, and start the node's timeline there.
/// Older `/clock` samples are dropped. The thread sleeps until a `/clock` sample arrives;
/// the deadline is read from the node's host clock.
///
/// # Errors
/// `Timeout` when no such sample comes within [`NAMED_START_TIMEOUT`], `InvalidState`
/// when the process is asked to stop first or the node's clock cannot sleep, and the
/// status of a `/clock` sample that cannot be applied.
pub(crate) fn rejoin(timeline: &SimTimeline, node: &HyphaNode, after: u64) -> Result<(), Error> {
    let name = node_name(node);
    let clock = node.host_clock();
    let input = timeline.clock().ok_or(Error::InvalidState)?;
    // Opened before the first read, so a sample that comes after that read ends the wait.
    let mut watch = input.watch(node)?;
    let started = clock.instant();
    loop {
        if let Some(read) = clock_sent_after(timeline, after)? {
            timeline.record_read(read);
            log::info!(target: "hypha", "hypha: '{name}' rejoins the replay at {} ns", read.nanos);
            return Ok(());
        }
        if hypha_node::process_stop::stop_requested() {
            log::error!(target: "hypha", "hypha: '{name}' was asked to stop while it waited to rejoin the replay");
            return Err(Error::InvalidState);
        }
        let left =
            NAMED_START_TIMEOUT.saturating_sub(clock.instant().saturating_duration_since(started));
        if left.is_zero() {
            log::error!(target: "hypha", "hypha: '{name}' restarted for a backward seek, but no new /clock came within {NAMED_START_TIMEOUT:?}");
            return Err(Error::Timeout);
        }
        watch.wait(left)?;
    }
}

/// Apply the first queued `/clock` sample sent after `after` and drop the ones before it.
fn clock_sent_after(timeline: &SimTimeline, after: u64) -> Result<Option<ClockRead>, Error> {
    let clock = timeline.clock().ok_or(Error::InvalidState)?;
    loop {
        let received = clock.receive(|sample| {
            (sample.sent_nanos() > after).then(|| crate::timeline::apply_clock_sample(sample))
        });
        match received {
            Received::Sample(Some(applied)) => return applied.map(Some),
            Received::Sample(None) | Received::Refused => {}
            Received::Empty => return Ok(None),
        }
    }
}
