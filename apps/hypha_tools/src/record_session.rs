//! Bus-facing adapter for `hypha record`: manages wildcard subscriptions and schema resolution.
//!
//! Each message is written with the frame's framework send stamp as its MCAP log and
//! publish time. A frame without a stamp (a node on simulated time sent it before the first
//! `/clock`) waits in a lenient session until a frame with a stamp arrives, and is written at
//! that stamp.

use crate::recorder::{RecordSample, Recorder};
use crate::stream::{stream_label, stream_title};
use hypha_sdk::SchemaIdentityCache;
use hypha_sdk::{BusNode, ResolvedSchema, SampleIdentity, StreamKey};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a strict session waits for a topic's retained schema record.
const SCHEMA_WAIT: Duration = Duration::from_secs(5);
/// The most payload bytes of frames that wait for a framework send time.
const HELD_LIMIT_BYTES: usize = 64 * 1024 * 1024;

/// A frame that came without a framework send time, kept until one is known.
struct HeldFrame {
    topic: String,
    transport_sent_nanos: u64,
    schema_hash: u64,
    bytes: Vec<u8>,
}

impl HeldFrame {
    /// The identity the frame came with: no framework send time.
    fn identity(&self) -> SampleIdentity<'_> {
        SampleIdentity {
            topic: &self.topic,
            transport_sent_nanos: self.transport_sent_nanos,
            framework_sent_nanos: 0,
            schema_hash: self.schema_hash,
        }
    }
}

/// Active recording session: resolves each sample's schema and writes it to its `Recorder`.
pub struct RecorderSession<'bus> {
    bus: &'bus BusNode,
    recorder: Recorder,
    /// A frame carries only a schema hash, so the complete type identity comes
    /// from the retained schema service.
    identities: SchemaIdentityCache,
    strict: bool,
    /// The first drop of a strict session, which stops the recording.
    failure: Option<String>,
    /// Streams already reported as dropping samples, so a lenient session warns once each.
    dropping: BTreeSet<StreamKey>,
    /// The schema hashes seen on each topic: a name of several streams is told apart from a
    /// name of one when a drop is reported.
    streams: BTreeMap<String, BTreeSet<u64>>,
    /// Frames without a framework send time, in arrival order.
    held: Vec<HeldFrame>,
    /// The payload bytes of `held`.
    held_bytes: usize,
}

impl<'bus> RecorderSession<'bus> {
    /// Starts a recording session that writes to `recorder`.
    #[must_use]
    pub fn new(bus: &'bus BusNode, recorder: Recorder, strict: bool) -> Self {
        Self {
            bus,
            recorder,
            identities: SchemaIdentityCache::new(),
            strict,
            failure: None,
            dropping: BTreeSet::new(),
            streams: BTreeMap::new(),
            held: Vec::new(),
            held_bytes: 0,
        }
    }

    /// The recorder this session writes to.
    #[must_use]
    pub fn recorder(&self) -> &Recorder {
        &self.recorder
    }

    /// Finalizes the recording and returns its recorder.
    #[must_use]
    pub fn finish(mut self) -> Recorder {
        // No frame with a framework send time came, so these have no time to be written at.
        for frame in std::mem::take(&mut self.held) {
            self.drop_sample(
                &frame.identity(),
                "no frame with a framework send time was recorded, so it has no time to be written at",
            );
        }
        if let Err(error) = self.recorder.finish() {
            eprintln!("hypha record: {error}");
        }
        self.recorder
    }

    /// Records one received bus sample, written straight from its payload.
    pub fn on_sample(&mut self, sample: &SampleIdentity<'_>, bytes: &[u8]) {
        // A strict session that has failed writes nothing more: the recording is over.
        if self.strict && self.failure.is_some() {
            return;
        }
        self.note_stream(sample);
        if sample.framework_sent_nanos == 0 && !self.strict {
            self.hold(sample, bytes);
            return;
        }
        // The first stamp is the recording's start on the framework timeline: the frames that
        // waited for it are written there, before the frame that brought it.
        if sample.framework_sent_nanos != 0 {
            self.write_held(sample.framework_sent_nanos);
        }
        if let Err(cause) = self.record(sample, bytes) {
            self.drop_sample(sample, &cause);
        }
    }

    /// Keeps a frame that has no framework send time until a stamp is known. A session that
    /// holds more than [`HELD_LIMIT_BYTES`] drops the frame instead.
    fn hold(&mut self, sample: &SampleIdentity<'_>, bytes: &[u8]) {
        let total = self.held_bytes.saturating_add(bytes.len());
        if total > HELD_LIMIT_BYTES {
            let cause = format!(
                "more than {} MiB of frames wait for a framework send time",
                HELD_LIMIT_BYTES / (1024 * 1024)
            );
            self.drop_sample(sample, &cause);
            return;
        }
        self.held_bytes = total;
        self.held.push(HeldFrame {
            topic: sample.topic.to_owned(),
            transport_sent_nanos: sample.transport_sent_nanos,
            schema_hash: sample.schema_hash,
            bytes: bytes.to_vec(),
        });
    }

    /// Writes the held frames at `stamp`, in arrival order.
    fn write_held(&mut self, stamp: u64) {
        self.held_bytes = 0;
        for frame in std::mem::take(&mut self.held) {
            let identity = frame.identity();
            if let Err(cause) = self.record_at(&identity, &frame.bytes, stamp) {
                self.drop_sample(&identity, &cause);
            }
        }
    }

    /// The failure of a strict session, once a sample could not be recorded.
    #[must_use]
    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    /// Writes one sample, or says why it cannot be written.
    fn record(&mut self, sample: &SampleIdentity<'_>, bytes: &[u8]) -> Result<(), String> {
        let stamp = sample.framework_sent_nanos;
        if stamp == 0 {
            return Err("the frame carries no framework send time".to_string());
        }
        self.record_at(sample, bytes, stamp)
    }

    /// Writes one sample with `stamp` as its MCAP times.
    fn record_at(
        &mut self,
        sample: &SampleIdentity<'_>,
        bytes: &[u8],
        stamp: u64,
    ) -> Result<(), String> {
        // A channel holds one stream: a frame of another schema is on a channel of its own.
        let identity = self.resolve_identity(sample)?;
        let record_sample = RecordSample {
            topic: sample.topic,
            data_type: &identity.data_type,
            md5: &identity.md5,
            definition: &identity.definition,
            bytes,
            log_time_nanos: stamp,
            publish_time_nanos: stamp,
        };
        self.recorder.record(&record_sample)
    }

    /// Remembers that a frame of `sample`'s schema came on its topic.
    fn note_stream(&mut self, sample: &SampleIdentity<'_>) {
        match self.streams.get_mut(sample.topic) {
            Some(hashes) => {
                hashes.insert(sample.schema_hash);
            }
            None => {
                self.streams.insert(sample.topic.to_owned(), BTreeSet::from([sample.schema_hash]));
            }
        }
    }

    /// The stream of `sample` as a drop names it: its topic, and its type when the topic
    /// has several streams.
    fn describe(&self, sample: &SampleIdentity<'_>) -> String {
        let shared = self.streams.get(sample.topic).is_some_and(|hashes| hashes.len() > 1);
        let identity = self.identities.cached(sample.topic, sample.schema_hash);
        let label = stream_label(identity.as_deref(), sample.schema_hash);
        stream_title(&format!("'{}'", sample.topic), &label, shared)
    }

    /// Handles a sample that was not recorded. A strict session keeps its first drop as the
    /// failure. A lenient session warns once per stream.
    fn drop_sample(&mut self, sample: &SampleIdentity<'_>, cause: &str) {
        if self.strict {
            if self.failure.is_none() {
                self.failure = Some(format!("cannot record {}: {cause}", self.describe(sample)));
            }
            return;
        }
        if self.dropping.insert(StreamKey::of(sample)) {
            eprintln!(
                "hypha record: cannot record {}: {cause}; its samples that cannot be recorded are dropped (reported once per stream)",
                self.describe(sample)
            );
        }
    }

    /// Resolves the complete type identity behind a frame's schema hash.
    fn resolve_identity(&self, sample: &SampleIdentity<'_>) -> Result<Arc<ResolvedSchema>, String> {
        if sample.schema_hash == 0 {
            return Err("the frame carries no schema hash".to_string());
        }
        let resolved = if self.strict {
            let deadline = Instant::now().checked_add(SCHEMA_WAIT).unwrap_or_else(Instant::now);
            self.identities.resolve_until(self.bus, sample.topic, sample.schema_hash, deadline)
        } else {
            self.identities.resolve(self.bus, sample.topic, sample.schema_hash, Instant::now())
        };
        match resolved {
            Ok(Some(identity)) => Ok(identity),
            Ok(None) if self.strict => {
                Err(format!("no retained schema record arrived within {}s", SCHEMA_WAIT.as_secs()))
            }
            Ok(None) => Err("its retained schema record is not available yet".to_string()),
            Err(cause) => Err(format!("schema hash lookup failed: {cause}")),
        }
    }
}

/// One frame a ring keeps: what a session needs to write it later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RingFrame {
    topic: String,
    transport_sent_nanos: u64,
    framework_sent_nanos: u64,
    schema_hash: u64,
    bytes: Vec<u8>,
}

impl RingFrame {
    /// The identity the frame came with.
    #[must_use]
    pub fn identity(&self) -> SampleIdentity<'_> {
        SampleIdentity {
            topic: &self.topic,
            transport_sent_nanos: self.transport_sent_nanos,
            framework_sent_nanos: self.framework_sent_nanos,
            schema_hash: self.schema_hash,
        }
    }

    /// The payload.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The framework send stamp the ring orders and cuts by.
    #[must_use]
    pub fn stamp(&self) -> u64 {
        self.framework_sent_nanos
    }
}

/// The frames of one trigger, to be written to a file of their own.
#[derive(Debug)]
pub struct RingWindow {
    /// The trigger's time: the send stamp of the newest frame when it came.
    pub trigger: u64,
    /// Every kept frame whose send stamp is in `[trigger - before, trigger + after]`, in
    /// arrival order.
    pub frames: Vec<RingFrame>,
    /// Triggers that came while this window was open, merged into it.
    pub merged: u64,
    /// Frames of the window the memory bound dropped before the window was written.
    pub cut: u64,
}

/// The newest frames of the followed topics, held in memory up to a time span and a byte
/// bound, and the window a trigger opens over them (`hypha record --ring`).
///
/// Time is the frames' framework send stamps, so a ring on a replay follows simulated time
/// and a test needs no clock. A trigger at time `T` takes the frames stamped from
/// `T - before` to `T + after`; the window is due once a frame stamped after `T + after`
/// arrives, or at the end of the recording.
#[derive(Debug)]
pub struct FrameRing {
    before: u64,
    after: u64,
    byte_limit: usize,
    frames: VecDeque<RingFrame>,
    bytes: usize,
    newest: u64,
    /// The open window: its trigger time, the triggers merged into it, frames cut from it.
    open: Option<(u64, u64, u64)>,
    /// Frames without a framework send stamp: the ring cannot place them.
    unstamped: u64,
}

impl FrameRing {
    /// A ring that keeps `before` of frames, waits `after` past a trigger, and holds at most
    /// `byte_limit` payload bytes.
    #[must_use]
    pub fn new(before: Duration, after: Duration, byte_limit: usize) -> Self {
        let nanos = |span: Duration| u64::try_from(span.as_nanos()).unwrap_or(u64::MAX);
        Self {
            before: nanos(before),
            after: nanos(after),
            byte_limit,
            frames: VecDeque::new(),
            bytes: 0,
            newest: 0,
            open: None,
            unstamped: 0,
        }
    }

    /// Keeps one frame, drops what fell out of the span or the byte bound, and returns the
    /// open window once this frame closed it.
    pub fn push(&mut self, sample: &SampleIdentity<'_>, bytes: &[u8]) -> Option<RingWindow> {
        if sample.framework_sent_nanos == 0 {
            self.unstamped = self.unstamped.saturating_add(1);
            return None;
        }
        self.newest = self.newest.max(sample.framework_sent_nanos);
        self.bytes = self.bytes.saturating_add(bytes.len());
        self.frames.push_back(RingFrame {
            topic: sample.topic.to_owned(),
            transport_sent_nanos: sample.transport_sent_nanos,
            framework_sent_nanos: sample.framework_sent_nanos,
            schema_hash: sample.schema_hash,
            bytes: bytes.to_vec(),
        });
        let due = self
            .open
            .filter(|(trigger, ..)| self.newest > trigger.saturating_add(self.after))
            .and_then(|_| self.close());
        self.evict();
        due
    }

    /// Opens a window at the newest frame's stamp. A trigger while a window is open is merged
    /// into it and counted. Returns `false` when no frame came yet, so there is no time.
    pub fn trigger(&mut self) -> bool {
        if self.newest == 0 {
            return false;
        }
        match &mut self.open {
            Some((_, merged, _)) => *merged = merged.saturating_add(1),
            None => self.open = Some((self.newest, 0, 0)),
        }
        true
    }

    /// The open window, cut at what has arrived: at the end of the recording.
    pub fn close(&mut self) -> Option<RingWindow> {
        let (trigger, merged, cut) = self.open.take()?;
        let first = trigger.saturating_sub(self.before);
        let last = trigger.saturating_add(self.after);
        let frames = self
            .frames
            .iter()
            .filter(|frame| (first..=last).contains(&frame.stamp()))
            .cloned()
            .collect();
        Some(RingWindow { trigger, frames, merged, cut })
    }

    /// Frames without a framework send stamp, which the ring could not keep.
    #[must_use]
    pub fn unstamped(&self) -> u64 {
        self.unstamped
    }

    /// The payload bytes held.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Drops the oldest frames: those older than the span of the newest frame and of the open
    /// window, then any past the byte bound. A frame the bound drops from inside the open
    /// window is counted as cut.
    fn evict(&mut self) {
        let keep_from = self.newest.saturating_sub(self.before);
        let keep_from = self
            .open
            .map_or(keep_from, |(trigger, ..)| keep_from.min(trigger.saturating_sub(self.before)));
        while let Some(front) = self.frames.front() {
            let old = front.stamp() < keep_from;
            if !old && self.bytes <= self.byte_limit {
                break;
            }
            if !old && let Some((_, _, cut)) = &mut self.open {
                *cut = cut.saturating_add(1);
            }
            let size = front.bytes.len();
            self.frames.pop_front();
            self.bytes = self.bytes.saturating_sub(size);
        }
    }
}

#[cfg(test)]
mod ring_tests {
    use super::*;

    const MS: u64 = 1_000_000;

    fn push(ring: &mut FrameRing, stamp_ms: u64, size: usize) -> Option<RingWindow> {
        let sample = SampleIdentity {
            topic: "/t",
            transport_sent_nanos: stamp_ms * MS,
            framework_sent_nanos: stamp_ms * MS,
            schema_hash: 1,
        };
        ring.push(&sample, &vec![0; size])
    }

    fn stamps_ms(window: &RingWindow) -> Vec<u64> {
        window.frames.iter().map(|frame| frame.stamp() / MS).collect()
    }

    fn ring(before_ms: u64, after_ms: u64, byte_limit: usize) -> FrameRing {
        let span = Duration::from_millis;
        FrameRing::new(span(before_ms), span(after_ms), byte_limit)
    }

    #[test]
    fn a_window_holds_exactly_the_frames_stamped_in_it() {
        let mut ring = ring(300, 200, usize::MAX);
        for stamp in (0..=1000).step_by(100) {
            assert!(push(&mut ring, stamp, 1).is_none(), "no trigger, no window");
        }
        assert!(ring.trigger(), "the trigger takes the newest stamp, 1000 ms");
        assert!(push(&mut ring, 1100, 1).is_none());
        assert!(push(&mut ring, 1200, 1).is_none(), "1200 is the window's last stamp");
        let window = push(&mut ring, 1300, 1).expect("a frame past the window closes it");
        assert_eq!(window.trigger, 1000 * MS);
        assert_eq!(stamps_ms(&window), [700, 800, 900, 1000, 1100, 1200]);
        assert_eq!((window.merged, window.cut), (0, 0));
        assert!(ring.close().is_none(), "the window was taken");
    }

    #[test]
    fn a_trigger_during_an_open_window_is_counted() {
        let mut ring = ring(100, 100, usize::MAX);
        assert!(!ring.trigger(), "no frame yet: no time to trigger at");
        push(&mut ring, 100, 1);
        assert!(ring.trigger());
        push(&mut ring, 150, 1);
        assert!(ring.trigger(), "merged into the open window");
        let window = push(&mut ring, 300, 1).expect("closed");
        assert_eq!((window.trigger, window.merged), (100 * MS, 1));
        assert_eq!(stamps_ms(&window), [100, 150]);
    }

    #[test]
    fn memory_stays_within_the_bound_and_a_cut_is_counted() {
        let mut ring = ring(10_000, 1000, 1000);
        for stamp in 0..50 {
            push(&mut ring, stamp, 100);
            assert!(ring.bytes() <= 1000, "{} bytes held", ring.bytes());
        }
        assert!(ring.trigger());
        for stamp in 50..55 {
            push(&mut ring, stamp, 100);
        }
        let window = ring.close().expect("closed at the end");
        assert_eq!(window.frames.len(), 10, "ten frames of 100 bytes fit");
        assert_eq!(window.cut, 5, "each later frame pushed one frame of the window out");
        assert_eq!(stamps_ms(&window), (45..55).collect::<Vec<_>>());
    }

    #[test]
    fn an_unstamped_frame_is_counted_not_kept() {
        let mut ring = ring(100, 100, usize::MAX);
        let sample = SampleIdentity {
            topic: "/t",
            transport_sent_nanos: 5,
            framework_sent_nanos: 0,
            schema_hash: 1,
        };
        assert!(ring.push(&sample, &[1]).is_none());
        assert_eq!((ring.unstamped(), ring.bytes()), (1, 0));
    }
}
