//! Simulated time going back ends the run; nothing rewinds in place.
//!
//! A `/clock` sample lower than the node's last one, and a rewound timer or cycle, end
//! the run with `ClockRewound`. The process then builds its node again (`hypha::runNode`
//! does, with a new application object), and in the lockstep the new node waits at its
//! creation ([`rejoin`]) for a `/clock` sample of the new timeline before it opens any
//! port of its own.

use std::time::Duration;

use crate::rules::clock_barrier::NAMED_START_TIMEOUT;
use crate::rules::process_restart::RewindMarker;

use crate::rules::replay_progress::ClockRead;

use hypha_node::node::{HyphaNode, node_name};
use hypha_node::status::Error;
use hypha_node::timeline::{Received, host_clock};

use crate::timeline::SimTimeline;

/// How often the rejoin looks for the next `/clock` sample.
const REJOIN_POLL: Duration = Duration::from_millis(1);

/// The `/clock` rewind this process refused and has not built a node for yet.
static REWOUND: RewindMarker = RewindMarker::new();

/// Refuse the `/clock` sample `to`, which `node` read after it applied `from_nanos`, and
/// mark the process: the node it creates next starts on the new timeline.
pub(crate) fn refuse_clock_rewind(node: &str, from_nanos: u64, to: ClockRead) -> Error {
    REWOUND.note(to.sent_nanos);
    log::warn!(target: "hypha", "hypha: '{node}' saw /clock go back from {from_nanos} ns to {} ns: nothing rewinds in place; the run ends, and the process builds its node again for a backward seek", to.nanos);
    Error::ClockRewound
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
pub(crate) fn rejoin(timeline: &SimTimeline, node: &HyphaNode, after: u64) -> Result<(), Error> {
    let name = node_name(node);
    let started = host_clock().instant();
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
        if host_clock().instant().saturating_duration_since(started) >= NAMED_START_TIMEOUT {
            log::error!(target: "hypha", "hypha: '{name}' restarted for a backward seek, but no new /clock came within {NAMED_START_TIMEOUT:?}");
            return Err(Error::Timeout);
        }
        std::thread::sleep(REJOIN_POLL);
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
            Received::Failed(status) => return Err(status),
        }
    }
}
