//! The delivery rules of one topic, checked against a reference model (#944).
//!
//! A case is a drawn sequence of operations on one topic: publishers and subscribers open
//! and close, publishers loan, send and give loans back, subscribers receive, hold and
//! release samples, and steady time moves. The case runs on `hypha_shm`, one session per
//! endpoint, and on the model below. After each operation the two must agree.
//!
//! The model is the specification, [`Model`]:
//!
//! - A subscriber has one queue per publisher, of the subscriber's depth.
//! - A publisher admits the subscribers that are open at each loan it takes. A frame
//!   reaches the subscribers its publisher has admitted when it is sent.
//! - A full queue drops its oldest frame.
//! - A receive takes the oldest frame of one queue. Frames of one publisher arrive in the
//!   order sent. The order across publishers is not part of the model.
//! - A subscriber holds at most `MAX_BORROWED_SAMPLES` samples of one publisher. With
//!   that many held, the publisher's queue gives nothing until one is released.
//! - A publisher lends at most `PUBLISHER_LOANED_SAMPLES` loans at once.
//! - The frames a publisher leaves queued when it closes may be lost (#616): the model
//!   accepts any of them, in order, and none.
//!
//! Every frame carries its sequence in its payload, so a sample is checked whole: the
//! frame verifies, and its bytes are those sent. Not modelled: latched publishers,
//! wildcard subscribers, a second schema, and anything two processes do at once (the
//! fault tests and the loom models own those).
#![cfg(test)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use hypha_core::port::{PUBLISHER_LOANED_SAMPLES, PortError, TopicSpec};
use hypha_shm::waitset::Pace;
use hypha_shm::{Loan, MAX_BORROWED_SAMPLES, Publisher, Sample, Steady, Subscriber, Transport};
use hypha_wire::frame::{FrameMetadata, verify};
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::test_runner::FileFailurePersistence;

/// Shrunk failures are kept here, relative to the crate directory, and replayed first.
const REGRESSIONS: &str = "proptest-regressions/delivery_model.txt";

const TOPIC: &str = "/delivery_model";
const SCHEMA_HASH: u64 = 1;
/// The endpoints of each kind a case may have open at once.
const ENDPOINTS: usize = 3;
/// A payload that fits the first slot class, and one that makes a port grow.
const SMALL: usize = 8;
const LARGE: usize = 6_000;
const SECOND: u64 = 1_000_000_000;

/// One operation of a case. An operation on an endpoint that is not open, or an open of
/// one that is, does nothing.
#[derive(Debug, Clone)]
enum Op {
    OpenPublisher(usize),
    ClosePublisher(usize),
    OpenSubscriber(usize, usize),
    CloseSubscriber(usize),
    /// Loan and send at once.
    Send(usize, usize),
    /// Loan and keep the loan.
    Loan(usize, usize),
    /// Send the oldest kept loan.
    SendLoan(usize),
    /// Give the oldest kept loan back unsent.
    ReturnLoan(usize),
    /// Receive a sample and release it at once.
    Receive(usize),
    /// Receive a sample and keep it.
    Hold(usize),
    /// Release the oldest kept sample.
    Release(usize),
    /// Move steady time on, by milliseconds.
    Advance(u64),
}

fn op() -> impl Strategy<Value = Op> {
    let slot = 0..ENDPOINTS;
    let depth = prop_oneof![1_usize..=4, Just(32_usize)];
    let len = prop_oneof![4 => Just(SMALL), 1 => Just(LARGE)];
    prop_oneof![
        3 => slot.clone().prop_map(Op::OpenPublisher),
        1 => slot.clone().prop_map(Op::ClosePublisher),
        3 => (slot.clone(), depth).prop_map(|(slot, depth)| Op::OpenSubscriber(slot, depth)),
        1 => slot.clone().prop_map(Op::CloseSubscriber),
        12 => (slot.clone(), len.clone()).prop_map(|(slot, len)| Op::Send(slot, len)),
        2 => (slot.clone(), len).prop_map(|(slot, len)| Op::Loan(slot, len)),
        2 => slot.clone().prop_map(Op::SendLoan),
        1 => slot.clone().prop_map(Op::ReturnLoan),
        6 => slot.clone().prop_map(Op::Receive),
        2 => slot.clone().prop_map(Op::Hold),
        2 => slot.prop_map(Op::Release),
        1 => (1_u64..3_000).prop_map(Op::Advance),
    ]
}

/// A frame as the model knows it: its publisher, its sequence and its payload length.
type Frame = (u64, u64, usize);

/// The frames one publisher has queued for one subscriber.
#[derive(Debug, Default)]
struct Queue {
    frames: VecDeque<(u64, usize)>,
    /// True once the publisher took a loan while the subscriber was open.
    admitted: bool,
    /// True once the publisher closed: what is queued may be lost (#616).
    departed: bool,
    /// The samples of this publisher the subscriber holds.
    held: usize,
}

#[derive(Debug)]
struct ModelSubscriber {
    depth: usize,
    /// The queue of each publisher, by the publisher's id.
    queues: BTreeMap<u64, Queue>,
}

#[derive(Debug)]
struct ModelPublisher {
    id: u64,
    next_sequence: u64,
    loans: usize,
}

/// What a receive may give, as the model sees it.
enum Expect {
    Frame(Frame),
    Nothing,
    BorrowLimit,
}

/// The reference model: what every subscriber of the topic must receive.
#[derive(Debug, Default)]
struct Model {
    publishers: [Option<ModelPublisher>; ENDPOINTS],
    subscribers: [Option<ModelSubscriber>; ENDPOINTS],
    next_id: u64,
}

impl Model {
    fn open_publisher(&mut self, slot: usize) -> u64 {
        self.next_id = self.next_id.saturating_add(1);
        self.publishers[slot] =
            Some(ModelPublisher { id: self.next_id, next_sequence: 0, loans: 0 });
        self.next_id
    }

    fn close_publisher(&mut self, slot: usize) {
        let Some(publisher) = self.publishers[slot].take() else { return };
        for subscriber in self.subscribers.iter_mut().flatten() {
            if let Some(queue) = subscriber.queues.get_mut(&publisher.id) {
                queue.departed = true;
            }
        }
    }

    /// A loan of `slot`: whether the publisher may take one. A loan taken admits every
    /// open subscriber.
    fn loan(&mut self, slot: usize) -> bool {
        let Some(publisher) = self.publishers[slot].as_mut() else { return false };
        if publisher.loans >= PUBLISHER_LOANED_SAMPLES {
            return false;
        }
        publisher.loans = publisher.loans.saturating_add(1);
        for subscriber in self.subscribers.iter_mut().flatten() {
            subscriber.queues.entry(publisher.id).or_default().admitted = true;
        }
        true
    }

    fn return_loan(&mut self, slot: usize) {
        if let Some(publisher) = self.publishers[slot].as_mut() {
            publisher.loans = publisher.loans.saturating_sub(1);
        }
    }

    /// Send a loan of `slot` with `len` payload bytes: the frame's publisher and sequence.
    fn send(&mut self, slot: usize, len: usize) -> (u64, u64) {
        let publisher = self.publishers[slot].as_mut().expect("an open publisher");
        publisher.loans = publisher.loans.saturating_sub(1);
        let sequence = publisher.next_sequence;
        publisher.next_sequence = publisher.next_sequence.saturating_add(1);
        for subscriber in self.subscribers.iter_mut().flatten() {
            let depth = subscriber.depth;
            let Some(queue) = subscriber.queues.get_mut(&publisher.id) else { continue };
            if queue.admitted {
                queue.frames.push_back((sequence, len));
                if queue.frames.len() > depth {
                    queue.frames.pop_front();
                }
            }
        }
        (publisher.id, sequence)
    }

    /// Check what a receive of `slot` gave against the queues, and take it from them.
    fn receive(&mut self, slot: usize, got: &Expect) -> Result<(), String> {
        let subscriber = self.subscribers[slot].as_mut().expect("an open subscriber");
        if let Expect::Frame((publisher, sequence, len)) = *got {
            let queue = subscriber.queues.get_mut(&publisher).ok_or_else(|| {
                format!("a frame of publisher {publisher}, which never admitted it")
            })?;
            if queue.held >= MAX_BORROWED_SAMPLES {
                return Err(format!("a sample of publisher {publisher} past the borrow limit"));
            }
            let at = queue.frames.iter().position(|&frame| frame == (sequence, len)).ok_or_else(
                || {
                    format!(
                        "frame {sequence} of publisher {publisher} is not queued: {:?}",
                        queue.frames
                    )
                },
            )?;
            if at > 0 && !queue.departed {
                return Err(format!(
                    "frame {sequence} of publisher {publisher} before older ones: {:?}",
                    queue.frames
                ));
            }
            queue.frames.drain(..=at);
            queue.held = queue.held.saturating_add(1);
            return Ok(());
        }
        // Nothing came. Every queue that may give a frame is then empty, or its publisher
        // left and its frames went with it.
        let mut limited = false;
        for (publisher, queue) in &mut subscriber.queues {
            if queue.frames.is_empty() {
                continue;
            }
            if queue.held >= MAX_BORROWED_SAMPLES {
                limited = true;
            } else if queue.departed {
                queue.frames.clear();
            } else {
                return Err(format!(
                    "nothing, with frames of publisher {publisher} queued: {:?}",
                    queue.frames
                ));
            }
        }
        match (got, limited) {
            (Expect::Nothing, true) => {
                Err("nothing, where the borrow limit holds frames back".to_owned())
            }
            (Expect::BorrowLimit, false) => {
                Err("a borrow limit with no queue at its limit".to_owned())
            }
            _ => Ok(()),
        }
    }

    /// The frames queued for the subscriber of `slot`; `None` when a publisher left, whose
    /// frames may be lost.
    fn queued(&self, slot: usize) -> Option<usize> {
        let queues = &self.subscribers[slot].as_ref()?.queues;
        let all_here = queues.values().all(|queue| !queue.departed);
        all_here.then(|| queues.values().map(|queue| queue.frames.len()).sum())
    }

    fn release(&mut self, slot: usize, publisher: u64) {
        let subscriber = self.subscribers[slot].as_mut().expect("an open subscriber");
        let queue = subscriber.queues.get_mut(&publisher).expect("the queue of a held sample");
        queue.held = queue.held.saturating_sub(1);
    }
}

/// An open publisher of the transport, with the loans the case keeps.
struct RealPublisher {
    loans: VecDeque<(Loan, usize)>,
    publisher: Publisher,
    _session: Transport,
}

/// An open subscriber of the transport, with the samples the case keeps.
struct RealSubscriber {
    held: VecDeque<(Sample, Frame)>,
    subscriber: Subscriber,
    _session: Transport,
}

/// The case as it runs on the transport and on the model.
struct Case {
    name: String,
    clock: Arc<AtomicU64>,
    model: Model,
    publishers: [Option<RealPublisher>; ENDPOINTS],
    subscribers: [Option<RealSubscriber>; ENDPOINTS],
    sessions: u64,
}

/// The payload of frame `sequence`: its sequence, then a byte of it up to `len`.
fn payload(sequence: u64, len: usize) -> Vec<u8> {
    let mut bytes = vec![sequence.to_le_bytes()[0]; len];
    bytes[..SMALL].copy_from_slice(&sequence.to_le_bytes());
    bytes
}

/// The frame a sample carries, checked whole.
fn frame_of(sample: &Sample) -> Result<Frame, String> {
    let header = sample.header();
    let frame = verify(sample.topic_code(), &header, sample.payload())
        .map_err(|cause| format!("a sample that does not verify: {cause:?}"))?;
    let metadata = header.metadata;
    let (publisher, sequence) = (metadata.publisher_id, metadata.sequence);
    if frame.payload() != payload(sequence, frame.payload().len()) {
        return Err(format!("frame {sequence} of publisher {publisher} carries other bytes"));
    }
    Ok((publisher, sequence, frame.payload().len()))
}

impl Case {
    fn new(name: String) -> Self {
        Self {
            name,
            clock: Arc::new(AtomicU64::new(SECOND)),
            model: Model::default(),
            publishers: [const { None }; ENDPOINTS],
            subscribers: [const { None }; ENDPOINTS],
            sessions: 0,
        }
    }

    /// A session of its own for an endpoint, on the case's steady time.
    fn session(&mut self) -> Transport {
        self.sessions = self.sessions.saturating_add(1);
        let clock = Arc::clone(&self.clock);
        let steady = Steady::new(move || {
            hypha_time::Time::from_nanos(i64::try_from(clock.load(Ordering::Acquire)).unwrap_or(-1))
        });
        Transport::with_clock(&format!("{}_{}", self.name, self.sessions), steady, Pace::Host)
            .expect("a session: /dev/shm must be writable")
    }

    fn send(&mut self, slot: usize, mut loan: Loan, len: usize) -> Result<(), String> {
        let (publisher_id, sequence) = self.model.send(slot, len);
        loan.as_mut_bytes().copy_from_slice(&payload(sequence, len));
        let now = self.clock.load(Ordering::Acquire);
        let metadata = FrameMetadata {
            schema_hash: SCHEMA_HASH,
            publisher_id,
            sequence,
            transport_sent_nanos: now,
            framework_sent_nanos: now,
        };
        loan.send_frame(metadata, 0).map_err(|cause| format!("send {sequence}: {cause:?}"))
    }

    /// Take a loan of `len` bytes on `slot`, or `None` where the model refuses one too.
    fn loan(&mut self, slot: usize, len: usize) -> Result<Option<Loan>, String> {
        let Some(real) = self.publishers[slot].as_ref() else { return Ok(None) };
        let allowed = self.model.loan(slot);
        match (real.publisher.loan(len), allowed) {
            (Ok(loan), true) => Ok(Some(loan)),
            (Err(PortError::LoanLimit), false) => Ok(None),
            (Ok(_), false) => Err("a loan past the loan limit".to_owned()),
            (Err(cause), _) => Err(format!("a loan of {len} bytes: {cause:?}")),
        }
    }

    /// Receive on `slot` and check the result against the model.
    fn receive(&mut self, slot: usize, keep: bool) -> Result<bool, String> {
        let Some(real) = self.subscribers[slot].as_mut() else { return Ok(false) };
        let queued = real.subscriber.queued();
        if self.model.queued(slot).is_some_and(|expected| expected != queued) {
            return Err(format!("{queued} queued, not {:?}", self.model.queued(slot)));
        }
        let (got, sample) = match real.subscriber.try_receive() {
            Ok(Some(sample)) => (Expect::Frame(frame_of(&sample)?), Some(sample)),
            Ok(None) => (Expect::Nothing, None),
            Err(PortError::BorrowLimit) => (Expect::BorrowLimit, None),
            Err(cause) => return Err(format!("a receive: {cause:?}")),
        };
        self.model
            .receive(slot, &got)
            .map_err(|what| format!("subscriber {slot} received {what}"))?;
        let Some(sample) = sample else { return Ok(false) };
        let Expect::Frame(frame) = got else { return Ok(false) };
        if keep {
            real.held.push_back((sample, frame));
        } else {
            drop(sample);
            self.model.release(slot, frame.0);
        }
        Ok(true)
    }

    fn release(&mut self, slot: usize) -> Result<(), String> {
        let Some(real) = self.subscribers[slot].as_mut() else { return Ok(()) };
        let Some((sample, frame)) = real.held.pop_front() else { return Ok(()) };
        // A held sample keeps its bytes, whatever its publisher sent or did meanwhile.
        if frame_of(&sample)? != frame {
            return Err(format!("the held frame {frame:?} changed"));
        }
        drop(sample);
        self.model.release(slot, frame.0);
        Ok(())
    }

    fn close_subscriber(&mut self, slot: usize) -> Result<(), String> {
        while self.subscribers[slot].as_ref().is_some_and(|real| !real.held.is_empty()) {
            self.release(slot)?;
        }
        self.subscribers[slot] = None;
        self.model.subscribers[slot] = None;
        Ok(())
    }

    fn close_publisher(&mut self, slot: usize) {
        if let Some(mut real) = self.publishers[slot].take() {
            real.loans.clear();
        }
        self.model.close_publisher(slot);
    }

    fn apply(&mut self, op: &Op) -> Result<(), String> {
        match *op {
            Op::OpenPublisher(slot) if self.publishers[slot].is_none() => {
                let session = self.session();
                let publisher = session
                    .publish(&TopicSpec::new(TOPIC).with_type("std_msgs/String"))
                    .map_err(|cause| format!("a publisher: {cause:?}"))?;
                self.model.open_publisher(slot);
                self.publishers[slot] =
                    Some(RealPublisher { loans: VecDeque::new(), publisher, _session: session });
            }
            Op::ClosePublisher(slot) => self.close_publisher(slot),
            Op::OpenSubscriber(slot, depth) if self.subscribers[slot].is_none() => {
                let session = self.session();
                let spec = TopicSpec::new(TOPIC).with_type("std_msgs/String").keeping(depth);
                let subscriber =
                    session.subscribe(&spec).map_err(|cause| format!("a subscriber: {cause:?}"))?;
                if subscriber.buffer_size() != depth {
                    return Err(format!("a queue of {}, not {depth}", subscriber.buffer_size()));
                }
                self.model.subscribers[slot] =
                    Some(ModelSubscriber { depth, queues: BTreeMap::new() });
                self.subscribers[slot] =
                    Some(RealSubscriber { held: VecDeque::new(), subscriber, _session: session });
            }
            Op::CloseSubscriber(slot) => self.close_subscriber(slot)?,
            Op::Send(slot, len) => {
                if let Some(loan) = self.loan(slot, len)? {
                    self.send(slot, loan, len)?;
                }
            }
            Op::Loan(slot, len) => {
                if let Some(loan) = self.loan(slot, len)? {
                    let real = self.publishers[slot].as_mut().expect("the publisher of a loan");
                    real.loans.push_back((loan, len));
                }
            }
            Op::SendLoan(slot) => {
                let kept = self.publishers[slot].as_mut().and_then(|real| real.loans.pop_front());
                if let Some((loan, len)) = kept {
                    self.send(slot, loan, len)?;
                }
            }
            Op::ReturnLoan(slot) => {
                let kept = self.publishers[slot].as_mut().and_then(|real| real.loans.pop_front());
                if kept.is_some() {
                    self.model.return_loan(slot);
                }
            }
            Op::Receive(slot) => {
                self.receive(slot, false)?;
            }
            Op::Hold(slot) => {
                self.receive(slot, true)?;
            }
            Op::Release(slot) => self.release(slot)?,
            Op::Advance(millis) => {
                self.clock.fetch_add(millis.saturating_mul(1_000_000), Ordering::AcqRel);
            }
            Op::OpenPublisher(_) | Op::OpenSubscriber(..) => {}
        }
        Ok(())
    }

    /// End the case: every subscriber releases what it holds and reads its queues out, so
    /// each frame the model still has queued is delivered. Then every endpoint closes.
    fn finish(&mut self) -> Result<(), String> {
        for slot in 0..ENDPOINTS {
            while self.subscribers[slot].as_ref().is_some_and(|real| !real.held.is_empty()) {
                self.release(slot)?;
            }
            while self.receive(slot, false)? {}
            self.close_subscriber(slot)?;
        }
        (0..ENDPOINTS).for_each(|slot| self.close_publisher(slot));
        Ok(())
    }
}

/// Every path under the domain's directory.
fn domain_files() -> BTreeSet<PathBuf> {
    let directory = hypha_shm::domain::directory().expect("the domain").to_path_buf();
    let mut found = BTreeSet::new();
    let mut pending = vec![directory];
    while let Some(path) = pending.pop() {
        if let Ok(entries) = std::fs::read_dir(&path) {
            pending.extend(entries.flatten().map(|entry| entry.path()));
        }
        found.insert(path);
    }
    found
}

/// Run `ops` on the transport and on the model. The error names the operation that
/// disagreed and what the transport did.
fn run(name: String, ops: &[Op]) -> Result<(), String> {
    let mut case = Case::new(name);
    // The first session of a domain makes the files every later one shares.
    drop(case.session());
    let before = domain_files();
    for (index, op) in ops.iter().enumerate() {
        case.apply(op).map_err(|what| format!("operation {index}, {op:?}: {what}"))?;
    }
    case.finish().map_err(|what| format!("at the end: {what}"))?;
    drop(case);
    // A case leaves the domain as it found it: no file of a port, a session or a stream.
    let left: Vec<_> = domain_files().difference(&before).cloned().collect();
    if left.is_empty() { Ok(()) } else { Err(format!("the case left files: {left:?}")) }
}

/// A name for the sessions of a case that no other case of this process uses.
fn case_name() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!("model_{}_{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 256,
        failure_persistence: Some(Box::new(FileFailurePersistence::Direct(REGRESSIONS))),
        ..ProptestConfig::default()
    })]

    #[test]
    fn every_subscriber_receives_what_the_model_says(ops in vec(op(), 1..120)) {
        if let Err(what) = run(case_name(), &ops) {
            prop_assert!(false, "{what}");
        }
    }
}
