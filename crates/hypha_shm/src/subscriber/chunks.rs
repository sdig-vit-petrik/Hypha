//! The publisher ports a subscriber reads, and the slot chunks it maps of each
//! (`docs/architecture/shm-transport.md` §6.5).
//!
//! A port is read from its ring in the subscriber's own region, once the publisher has reset
//! it to the subscriber's generation (`SHM-K3`). The region is opened when the port is listed
//! and again when the subscriber entry's chunk hint moves (`SHM-K4`). A ring entry names a
//! chunk by serial; the chunk is mapped once, read-only, before the entry is popped, so a
//! chunk that cannot be mapped loses no entry uncounted (`SHM-K5`): the receive fails with a
//! resource limit, the mapping is tried again after a second of steady time, and the ring
//! evicts meanwhile, counted. A mapping goes once no sample holds it and its file is gone.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use hypha_core::port::PortError;
use hypha_core::port::qos::MAX_BORROWED_SAMPLES;
use hypha_wire::frame::FrameHeader;

use super::{MAX_LISTINGS, Missed, Sample, StreamEntry};
use crate::chunk::{ChunkView, RegionView, slot_chunk_path};
use crate::layout::{PortState, decode};
use crate::registry::Liveness;

/// The steady nanoseconds between two tries to map a chunk or a region the system refused.
const MAP_RETRY_NANOS: u64 = 1_000_000_000;

/// The chunks of a port that a reader remembers as refused, so a faulty peer's file is
/// opened and named once.
const MAX_REFUSED: usize = 16;

/// The steady nanoseconds a subscriber waits for a publisher's admission before it warns.
const WAIT_WARNING_NANOS: u64 = 2_000_000_000;

/// One publisher port a subscriber reads.
#[derive(Debug)]
pub(crate) struct PortReader {
    id: u64,
    node: u64,
    /// The port's entry in the publisher table.
    entry: usize,
    /// True while the port is in the table.
    listed: bool,
    /// The subscriber's own region of the port, once the publisher made it.
    region: Option<Arc<RegionView>>,
    /// The slot chunks mapped, each once.
    chunks: Vec<Arc<ChunkView>>,
    /// The serials of chunks that are not of this build or port, opened once each and
    /// named in one line each; at most [`MAX_REFUSED`].
    refused: Vec<u64>,
    /// Samples of this port the subscriber holds.
    borrowed: Arc<AtomicUsize>,
    /// The steady time a refused mapping is tried again; `None` while none failed.
    retry_at: Option<u64>,
    /// Why the last open or mapping failed: what each receive returns until the next try.
    cause: PortError,
    /// The steady time the subscriber began to wait for its admission.
    waiting_since: Option<u64>,
    /// True once the wait was warned of.
    warned: bool,
}

/// What one port gave a receive.
enum Taken {
    Sample(Sample),
    Empty,
    AtLimit,
    Failed(PortError),
}

impl PortReader {
    fn new(id: u64, node: u64, entry: usize) -> Self {
        Self {
            id,
            node,
            entry,
            listed: true,
            region: None,
            chunks: Vec::new(),
            refused: Vec::new(),
            borrowed: Arc::new(AtomicUsize::new(0)),
            retry_at: None,
            cause: PortError::ResourceLimit,
            waiting_since: None,
            warned: false,
        }
    }

    /// The serials of the chunks mapped now.
    #[cfg(test)]
    pub(crate) fn serials(&self) -> Vec<u64> {
        self.chunks.iter().map(|chunk| chunk.shape.serial).collect()
    }

    /// True once the publisher admitted the subscriber of `entry`: its ring is of the
    /// subscriber's generation.
    fn admitted(&self, entry: &StreamEntry) -> bool {
        self.region
            .as_ref()
            .and_then(|region| region.ring())
            .is_some_and(|ring| ring.generation() == entry.generation)
    }

    /// True while the ring holds an entry for the subscriber of `entry`.
    fn has_entries(&self, entry: &StreamEntry) -> bool {
        self.region
            .as_ref()
            .and_then(|region| region.ring())
            .is_some_and(|ring| ring.generation() == entry.generation && !ring.is_empty())
    }

    /// Open the subscriber's region of the port, when the publisher made it.
    fn open_region(&mut self, entry: &StreamEntry) {
        match RegionView::open(entry.control.directory(), self.id, entry.index) {
            Ok(region) => {
                self.region = region.map(Arc::new);
                if self.region.is_some() {
                    self.recovered(entry);
                }
            }
            // No memory, no descriptor or a file that cannot be read now: tried again on the
            // timer, not only at the next hint.
            Err(cause) => self.refused(entry, "its region", cause),
        }
    }

    /// The chunk of `serial`, mapped now or before. `None` when its file is gone.
    fn chunk(
        &mut self,
        entry: &StreamEntry,
        serial: u64,
    ) -> Result<Option<Arc<ChunkView>>, PortError> {
        if let Some(chunk) = self.chunks.iter().find(|chunk| chunk.shape.serial == serial) {
            return Ok(Some(Arc::clone(chunk)));
        }
        let corrupt = PortError::Backend(crate::control::BACKEND_CORRUPTED);
        if self.refused.contains(&serial) {
            return Err(corrupt);
        }
        let opened = ChunkView::open(entry.control.directory(), self.id, serial);
        if opened.as_ref().err() == Some(&corrupt) && self.refused.len() < MAX_REFUSED {
            self.refused.push(serial);
        }
        let Some(chunk) = opened? else {
            return Ok(None);
        };
        let chunk = Arc::new(chunk);
        self.chunks.push(Arc::clone(&chunk));
        self.recovered(entry);
        Ok(Some(chunk))
    }

    /// An open or a mapping of `what` failed with `cause`: tried again after a second of
    /// steady time, named once.
    fn refused(&mut self, entry: &StreamEntry, what: &str, cause: PortError) {
        // A steady source that failed leaves the next try due at the next receive.
        let next =
            entry.session.steady_nanos().map_or(0, |now| now.saturating_add(MAP_RETRY_NANOS));
        if self.retry_at.is_none() {
            log::error!(target: "hypha/transport",
                "hypha_shm: topic '{}': the system refuses to open or map {what} of publisher port {} \
                 ({cause}: no memory or address space, RLIMIT_MEMLOCK under HYPHA_MLOCK=1, or no file \
                 descriptor left); its receives fail with this error, the open is tried again each \
                 second, and the frames it misses meanwhile count as missing sequences",
                entry.topic, self.id);
        }
        self.retry_at = Some(next);
        self.cause = cause;
    }

    /// An open or a mapping succeeded: one line when one had failed.
    fn recovered(&mut self, entry: &StreamEntry) {
        if self.retry_at.take().is_some() {
            log::info!(target: "hypha/transport",
                "hypha_shm: topic '{}': the chunks of publisher port {} map again", entry.topic, self.id);
        }
    }

    /// Let go of this subscriber's hold bit of global `index`, of an entry it popped and does
    /// not take. The bit is cleared where it is known to lie on a reserved page: in a chunk
    /// the port holds, or below the first index whose hold word may lie on a region's second
    /// page; a faulty peer's index past that is left, never touching an unreserved page.
    fn let_go(region: &RegionView, chunk: Option<&ChunkView>, index: usize) {
        let reserved = chunk.is_some_and(|chunk| chunk.slot_bytes(index).is_some())
            || index < crate::layout::high_index(crate::chunk::page());
        if reserved {
            region.release_hold(index);
        }
    }

    /// True while the table still holds this port, active: a chunk of a port that left is
    /// gone with it, which is no peer's fault.
    fn in_table(&self, entry: &StreamEntry) -> bool {
        entry
            .control
            .publishers()
            .any(|port| port.port == self.id && port.state == PortState::Active)
    }

    /// True while a refused mapping waits for its next try.
    fn refusing(&self, entry: &StreamEntry) -> bool {
        self.retry_at.is_some_and(|at| entry.session.steady_nanos().is_ok_and(|now| now < at))
    }

    /// Drop each chunk mapping that no sample holds and whose file is gone (`SHM-K4`). A
    /// live publisher releases a chunk only once no entry names it (`SHM-K2`); the chunks of
    /// a publisher that left stay mapped until its ring is read out.
    fn drop_released(&mut self, entry: &StreamEntry) {
        if !self.listed {
            return;
        }
        let directory = entry.control.directory();
        let id = self.id;
        self.chunks.retain(|chunk| {
            Arc::strong_count(chunk) > 1
                || slot_chunk_path(directory, id, chunk.shape.serial).exists()
        });
    }

    /// Track the wait for the publisher's admission: one warning after 2 s of steady time,
    /// naming the publisher's node and the cause it stored, and one line once admitted.
    fn watch_admission(&mut self, entry: &StreamEntry) {
        if self.admitted(entry) {
            if self.warned {
                log::info!(target: "hypha/transport",
                    "hypha_shm: topic '{}': publisher port {} admitted this subscriber", entry.topic, self.id);
            }
            self.waiting_since = None;
            self.warned = false;
            return;
        }
        if self.warned {
            return;
        }
        let Ok(now) = entry.session.steady_nanos() else { return };
        let since = *self.waiting_since.get_or_insert(now);
        if now.saturating_sub(since) < WAIT_WARNING_NANOS {
            return;
        }
        let directory = entry.session.directory();
        if crate::registry::probe(directory, self.node) != Liveness::Alive {
            return;
        }
        self.warned = true;
        let node = crate::registry::nodes(directory)
            .ok()
            .and_then(|nodes| nodes.into_iter().find(|node| node.id == self.node))
            .map_or_else(|| format!("node {}", self.node), |node| format!("node '{}'", node.name));
        let cause = entry.control.status(self.entry).map_or(
            "it has not made the chunk and the region yet",
            crate::layout::GrowthStatus::cause,
        );
        log::warn!(target: "hypha/transport",
            "hypha_shm: topic '{}': the publisher of {node} has not admitted this subscriber for 2 s: \
             {cause}. Its frames reach this subscriber from its admission on", entry.topic);
    }

    /// Take the next sample of the port: map the chunk the head entry names before it is
    /// popped (`SHM-K5`), skip an entry a faulty peer wrote, and history of an unlatched
    /// publisher. At most one pop per entry of the queue (SHM-R5).
    fn take(&mut self, entry: &Arc<StreamEntry>, skipped: &mut usize) -> Taken {
        if self.region.is_none() && self.retry_at.is_some() && !self.refusing(entry) {
            self.open_region(entry);
        }
        let Some(region) = self.region.clone() else { return Taken::Empty };
        let Some(ring) = region.ring() else { return Taken::Empty };
        if ring.generation() != entry.generation || ring.is_empty() {
            return Taken::Empty;
        }
        if self.borrowed.load(Ordering::Acquire) >= MAX_BORROWED_SAMPLES {
            return Taken::AtLimit;
        }
        if self.refusing(entry) {
            return Taken::Failed(self.cause);
        }
        let corrupt = PortError::Backend(crate::control::BACKEND_CORRUPTED);
        for _ in 0..entry.depth.max(1) {
            let Some(head) = ring.peek() else { return Taken::Empty };
            // A chunk that cannot be opened or mapped now (no memory, no descriptor) is not
            // popped: the entry waits for the next try, and the ring evicts meanwhile, counted.
            // A chunk not of this build or shape is a faulty peer's: its entry is popped below.
            match self.chunk(entry, decode(head).0) {
                Err(cause) if cause != corrupt => {
                    self.refused(entry, "a slot chunk", cause);
                    return Taken::Failed(cause);
                }
                _ => {}
            }
            let Some(popped) = ring.pop() else { return Taken::Empty };
            let (serial, index) = decode(popped);
            let chunk = match self.chunk(entry, serial) {
                Ok(Some(chunk)) if whole_slot(&chunk, index) => chunk,
                // The chunk of a publisher that left before this subscriber mapped it: the
                // frame went with it.
                Ok(None) if !self.listed || !self.in_table(entry) => {
                    self.listed = false;
                    Self::let_go(&region, None, index);
                    continue;
                }
                // An unknown serial, or an index outside its chunk: a faulty peer wrote it.
                Ok(found) => {
                    Self::let_go(&region, found.as_deref(), index);
                    *skipped = skipped.saturating_add(1);
                    continue;
                }
                Err(cause) if cause == corrupt => {
                    Self::let_go(&region, None, index);
                    *skipped = skipped.saturating_add(1);
                    continue;
                }
                // An eviction took the head meanwhile and the next entry's chunk cannot be
                // opened now: the frame is lost, as an eviction, and seen as a missing sequence.
                Err(_) => {
                    Self::let_go(&region, None, index);
                    continue;
                }
            };
            self.borrowed.fetch_add(1, Ordering::AcqRel);
            let sample = Sample {
                port: self.id,
                region: Arc::clone(&region),
                chunk,
                borrowed: Arc::clone(&self.borrowed),
                entry: Arc::clone(entry),
                index,
            };
            let history = hypha_core::port::stream::is_unlatched_history(
                &entry.topic,
                &sample.header(),
                sample.payload(),
                entry.created_nanos,
            );
            if !history {
                return Taken::Sample(sample);
            }
        }
        Taken::Empty
    }
}

/// True when the slot of global `index` lies in `chunk` and holds a frame header at least:
/// what `Sample::frame` relies on.
fn whole_slot(chunk: &ChunkView, index: usize) -> bool {
    chunk.slot_bytes(index).is_some_and(|bytes| bytes.len() >= FrameHeader::ENCODED_LEN)
}

/// The ports of a stream, as last read from its table.
#[derive(Debug)]
pub(crate) struct Ports {
    /// The publisher epoch they were read at; `u64::MAX` before the first read.
    epoch: u64,
    /// The subscriber entry's chunk hint last seen; `u64::MAX` before.
    hint: u64,
    /// Sorted by id. A port no longer in the table stays until its ring is empty.
    readers: Vec<PortReader>,
}

impl Ports {
    pub(super) const fn new() -> Self {
        Self { epoch: u64::MAX, hint: u64::MAX, readers: Vec::new() }
    }

    /// The reader of port `id`.
    #[cfg(test)]
    pub(crate) fn reader(&self, id: u64) -> Option<&PortReader> {
        self.readers.iter().find(|reader| reader.id == id)
    }

    /// Read the publisher table again when it changed, and the regions and chunks again when
    /// the hint moved (`SHM-K4`). The hint is loaded once, before the files are looked at, so
    /// a chunk made after the look moves it again.
    fn refresh(&mut self, entry: &StreamEntry) {
        let hint = entry.control.chunks_hint(entry.index);
        let moved = hint != self.hint;
        self.hint = hint;
        let epoch = entry.control.publisher_epoch();
        if epoch != self.epoch
            && let Some((epoch, listed)) = listing(entry)
        {
            self.epoch = epoch;
            for reader in &mut self.readers {
                reader.listed = listed.iter().any(|(id, ..)| *id == reader.id);
            }
            for (id, node, index) in listed {
                if self.readers.iter().any(|reader| reader.id == id) {
                    continue;
                }
                let mut reader = PortReader::new(id, node, index);
                reader.open_region(entry);
                let at = self.readers.partition_point(|other| other.id < id);
                self.readers.insert(at, reader);
            }
        }
        if moved {
            for reader in &mut self.readers {
                if reader.region.is_none() {
                    reader.open_region(entry);
                }
                reader.drop_released(entry);
            }
        }
    }

    /// The next sample of the stream, in the order of the port ids.
    pub(super) fn receive(&mut self, entry: &Arc<StreamEntry>) -> Result<Sample, Missed> {
        self.refresh(entry);
        let mut skipped = 0_usize;
        let mut limited = false;
        let mut failed = None;
        let mut taken = None;
        for reader in &mut self.readers {
            reader.watch_admission(entry);
            match reader.take(entry, &mut skipped) {
                Taken::Sample(sample) => {
                    taken = Some(sample);
                    break;
                }
                Taken::Empty => {}
                Taken::AtLimit => limited = true,
                Taken::Failed(cause) => failed = Some(cause),
            }
        }
        if skipped > 0 {
            log::warn!(target: "hypha/transport",
                "hypha_shm: topic '{}': a ring named a chunk or a slot its publisher does not hold \
                 ({skipped} entries); another process of the domain wrote into it, and the entries \
                 are skipped", entry.topic);
        }
        self.readers.retain(|reader| reader.listed || reader.has_entries(entry));
        match (taken, failed) {
            (Some(sample), _) => Ok(sample),
            (None, Some(cause)) => Err(Missed::Failed(cause)),
            (None, None) if limited => Err(Missed::BorrowLimit),
            (None, None) => Err(Missed::Empty),
        }
    }

    /// The live publishers of the stream that have not admitted the subscriber of `entry`.
    pub(super) fn waiting(&mut self, entry: &StreamEntry) -> usize {
        self.refresh(entry);
        let directory = entry.session.directory();
        self.readers
            .iter()
            .filter(|reader| reader.listed && !reader.admitted(entry))
            .filter(|reader| crate::registry::probe(directory, reader.node) == Liveness::Alive)
            .count()
    }
}

/// A listed port: its id, its node and its entry in the publisher table.
type Listed = (u64, u64, usize);

/// The active ports of the publisher table, each with its node and its entry, and the
/// epoch they were read at.
///
/// The table is read with no lock, one entry after another, while writers add and free
/// entries. A listing during which the epoch moved is made again, up to [`MAX_LISTINGS`]
/// times; `None` keeps the ports read so far.
fn listing(entry: &StreamEntry) -> Option<(u64, Vec<Listed>)> {
    let control = &entry.control;
    (0..MAX_LISTINGS).find_map(|_| {
        let epoch = control.publisher_epoch();
        let listed = control
            .publishers()
            .filter(|port| port.state == PortState::Active)
            .map(|port| (port.port, port.node, port.index))
            .collect();
        (control.publisher_epoch() == epoch).then_some((epoch, listed))
    })
}
