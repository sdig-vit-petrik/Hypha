//! The fault tests of the transport (#593): a process killed at each step of a loan, a
//! send, a receive and a release ([`kill`]); shared words overwritten by a faulty peer
//! ([`corruption`], [`corruption_process`] from another process); endpoints that join and leave while samples flow ([`churn`]); both at
//! once, at moments nobody chose ([`storm`]); a process that dies at each step that
//! changes a file or a table, in turn ([`crash`]); a process short of file descriptors at
//! each point of its start ([`exhaust`]). Each counts and none times (#64). They read the slot masks and rings in place, so they live
//! in the crate.
//!
//! A frame of these tests carries its sequence as its eight-byte payload and its publisher
//! in `publisher_id`, so a receiver can check what it got against what was sent.

mod chunks;
mod chunks_pressure;
mod chunks_process;
mod chunks_units;
mod churn;
mod corruption;
mod corruption_process;
pub(crate) mod crash;
mod exhaust;
mod kill;
mod limits;
mod storm;

use hypha_core::port::{PortError, TopicSpec};
use hypha_wire::frame::{FrameMetadata, verify};

use crate::{Publisher, Sample, Subscriber};

/// A session whose steady time is the value of `clock`, in nanoseconds: a test drives the
/// retries and the shrink of its publishers with it (#64).
pub(crate) fn clocked(
    name: &str,
    clock: &std::sync::Arc<std::sync::atomic::AtomicU64>,
) -> crate::Transport {
    let read = std::sync::Arc::clone(clock);
    let steady = crate::transport::Steady::new(move || {
        // A time past what the source can give (`u64::MAX`) is a steady source that fails.
        let nanos = read.load(std::sync::atomic::Ordering::Acquire);
        hypha_time::Time::from_nanos(i64::try_from(nanos).unwrap_or(-1))
    });
    crate::Transport::with_clock(name, steady, crate::waitset::Pace::Host).expect("a transport")
}

/// Write `bytes` to a new file `path` of mode 0600, as every file of a domain is.
pub(crate) fn write_private(path: &std::path::Path, bytes: &[u8]) {
    use std::io::Write as _;
    let mut file = crate::registry::create_private(path).expect("a private file");
    file.write_all(bytes).expect("its bytes");
}

/// The steady clock now, in nanoseconds, for the send stamps of a test.
fn steady_nanos() -> Result<u64, PortError> {
    u64::try_from(hypha_time::steady_now().nanos()).map_err(|_| PortError::Backend(3))
}

/// A pseudo-random schedule from a fixed seed: the same steps on every run.
struct Schedule(u64);

impl Schedule {
    /// The next number below `bound`.
    fn below(&mut self, bound: u64) -> u64 {
        self.0 =
            self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33).checked_rem(bound).unwrap_or(0)
    }
}

/// The schema hash every frame of these tests is sealed with.
const SCHEMA_HASH: u64 = 1;

/// A topic of `depth`-deep queues.
pub(crate) fn spec(topic: &str, depth: usize) -> TopicSpec {
    TopicSpec::new(topic).with_type("std_msgs/String").keeping(depth)
}

/// Send frame `sequence` of publisher `publisher_id`.
pub(crate) fn send(
    publisher: &Publisher,
    publisher_id: u64,
    sequence: u64,
) -> Result<(), PortError> {
    let mut loan = publisher.loan(8)?;
    loan.as_mut_bytes().copy_from_slice(&sequence.to_le_bytes());
    loan.send_frame(metadata(publisher_id, sequence), 0)
}

/// The metadata of frame `sequence` of publisher `publisher_id`, sent now.
fn metadata(publisher_id: u64, sequence: u64) -> FrameMetadata {
    let now = steady_nanos().expect("the steady clock");
    FrameMetadata {
        schema_hash: SCHEMA_HASH,
        publisher_id,
        sequence,
        transport_sent_nanos: now,
        framework_sent_nanos: now,
    }
}

/// The publisher and sequence of a sample whose frame verifies and whose payload is its
/// sequence: a whole frame of these tests.
fn whole_frame(sample: &Sample) -> (u64, u64) {
    let header = sample.header();
    let frame = verify(sample.topic_code(), &header, sample.payload()).expect("a whole frame");
    let metadata = header.metadata;
    assert_eq!(frame.payload(), metadata.sequence.to_le_bytes(), "the payload is the sequence");
    (metadata.publisher_id, metadata.sequence)
}

/// Take every pending sample, check that each is a whole frame, and drop it: the sequences.
fn drain(subscriber: &Subscriber) -> Vec<u64> {
    std::iter::from_fn(|| subscriber.try_receive().expect("a receive"))
        .map(|sample| whole_frame(&sample).1)
        .collect()
}
