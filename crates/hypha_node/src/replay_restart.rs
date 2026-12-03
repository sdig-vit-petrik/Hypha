//! Simulated time going back ends the run; nothing rewinds in place.
//!
//! A `/clock` sample lower than the node's last one, and a rewound timer or cycle, end
//! the run with `ClockRewound`. The process then builds its node again (`hypha::runNode`
//! does, with a new application object), and in the lockstep the new node waits at its
//! creation ([`rejoin`]) for a `/clock` sample of the new timeline before it opens any
//! port of its own.

use std::time::{Duration, Instant};

use hypha_support::clock_barrier::NAMED_START_TIMEOUT;
use hypha_support::process_restart::RewindMarker;

use crate::node::HyphaNode;
use crate::node_progress::{self, ClockRead};
use crate::status::{Error, HyphaStatus};
use crate::subscriber::ReceiveFailure;

/// How often the rejoin looks for the next `/clock` sample.
const REJOIN_POLL: Duration = Duration::from_millis(1);

/// The `/clock` rewind this process refused and has not built a node for yet.
static REWOUND: RewindMarker = RewindMarker::new();

/// Refuse a rewind of simulated time to `now_nanos` seen by `subject` (a cycle or a timer).
pub(crate) fn refuse_rewind(subject: &str, now_nanos: i64) -> HyphaStatus {
    log::error!(target: "hypha", "hypha: {subject} saw simulated time go back to {now_nanos} ns: a running cycle never rewinds; the run ends, and the process builds its node again for a backward seek");
    HyphaStatus::ClockRewound
}

/// Refuse the `/clock` sample `to`, which `node` read after it applied `from_nanos`, and
/// mark the process: the node it creates next starts on the new timeline.
pub(crate) fn refuse_clock_rewind(node: &str, from_nanos: u64, to: ClockRead) -> HyphaStatus {
    REWOUND.note(to.sent_nanos);
    log::warn!(target: "hypha", "hypha: '{node}' saw /clock go back from {from_nanos} ns to {} ns: nothing rewinds in place; the run ends, and the process builds its node again for a backward seek", to.nanos);
    HyphaStatus::ClockRewound
}

/// The send time of the `/clock` sample that rewound this process, once: for the node it
/// creates next on simulated time.
pub(crate) fn take_rewind() -> Option<u64> {
    REWOUND.take()
}

/// In a process that a rewind restarted, wait on `node`'s creation for a `/clock` sample
/// sent after `after`, the one that rewound it, and start the node's timeline there.
/// Older `/clock` samples are dropped.
///
/// # Errors
/// `Timeout` when no such sample comes within [`NAMED_START_TIMEOUT`], `InvalidState`
/// when the process is asked to stop first, and the status of a `/clock` sample that
/// cannot be applied.
pub(crate) fn rejoin(node: &HyphaNode, after: u64) -> Result<(), Error> {
    let started = Instant::now();
    loop {
        if let Some(read) = clock_sent_after(node, after)? {
            node_progress::record_rejoin(node, read);
            log::info!(target: "hypha", "hypha: '{}' rejoins the replay at {} ns", node.name, read.nanos);
            return Ok(());
        }
        if crate::process_stop::stop_requested() {
            log::error!(target: "hypha", "hypha: '{}' was asked to stop while it waited to rejoin the replay", node.name);
            return Err(Error::InvalidState);
        }
        if started.elapsed() >= NAMED_START_TIMEOUT {
            log::error!(target: "hypha", "hypha: '{}' restarted for a backward seek, but no new /clock came within {NAMED_START_TIMEOUT:?}", node.name);
            return Err(Error::Timeout);
        }
        std::thread::sleep(REJOIN_POLL);
    }
}

/// Apply the first queued `/clock` sample sent after `after` and drop the ones before it.
fn clock_sent_after(node: &HyphaNode, after: u64) -> Result<Option<ClockRead>, Error> {
    let sim = node.sim.as_ref().ok_or(Error::InvalidState)?;
    let subscriber = crate::locked(&sim.clock);
    loop {
        match subscriber.receive_validated() {
            Ok(Some(sample)) if sample.header().metadata.transport_sent_nanos > after => {
                return crate::waitset::apply_sim_clock_sample(&sample).map(Some);
            }
            Ok(Some(_)) | Err(ReceiveFailure::Refused(_)) => {}
            Ok(None) => return Ok(None),
            Err(ReceiveFailure::Transport(status)) => return Err(status),
        }
    }
}
