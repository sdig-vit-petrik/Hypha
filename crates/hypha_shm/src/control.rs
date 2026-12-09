//! A stream's control segment: its policy stamp and its port tables
//! (`docs/architecture/shm-transport.md` §5.2).
//!
//! The segment lives in `streams/<key>/ctl`, `<key>` the hex MD5 of the stream name. It is
//! written whole and renamed into place under the registry lock, then only its atomics
//! change. Entries are added and removed under the registry lock alone, so every creation
//! is ordered after or before every other (SHM-C2); the epochs tell an endpoint, without
//! the lock, that a table changed.

use std::fs::{DirBuilder, File};
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, FileExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use hypha_core::port::stream::Stream;
use hypha_core::port::{PortError, QosPolicy, QosRequest, qos};
use hypha_sys::shm::AtomicMapping;

use crate::layout::{ControlShape, PortState, WORD, control, publisher_entry, subscriber_entry};
use crate::registry::{Liveness, Registry, failed, open_private};

/// Backend code of a control segment that is not one of this build, or of another stream.
pub(crate) const BACKEND_CORRUPTED: u32 = 22;

/// The directory of the stream `name` in the domain `directory`.
pub(crate) fn stream_directory(directory: &Path, name: &str) -> PathBuf {
    directory.join("streams").join(hypha_msgdef::md5::md5_hex(name.as_bytes()))
}

pub(crate) fn corrupted(path: &Path, what: &str) -> PortError {
    log::error!(target: "hypha/transport",
        "hypha_shm: {}: {what}; another hypha build or a stale domain made it (run `hypha clean` with \
         the domain stopped)", path.display());
    PortError::Backend(BACKEND_CORRUPTED)
}

/// One publisher entry, as read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PublisherEntry {
    pub(crate) index: usize,
    pub(crate) state: PortState,
    pub(crate) node: u64,
    pub(crate) port: u64,
}

/// One subscriber entry, as read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SubscriberEntry {
    pub(crate) index: usize,
    pub(crate) generation: u64,
    pub(crate) node: u64,
    pub(crate) port: u64,
    pub(crate) depth: usize,
    pub(crate) observer: bool,
}

/// An open control segment.
#[derive(Debug)]
pub(crate) struct Control {
    map: AtomicMapping,
    /// The device and inode of the file mapped: [`Self::is_current`] compares them.
    identity: (u64, u64),
    shape: ControlShape,
    directory: PathBuf,
    name: String,
    policy: QosPolicy,
    creator: String,
    max_depth: usize,
}

impl Control {
    /// Open the stream of `stream` under the locked `registry`, or create it when
    /// `may_create`, stamping the policy of `request` and `creator`. An endpoint that
    /// declares another policy than the stamp is refused.
    ///
    /// # Errors
    /// [`PortError::NotAvailable`] for a stream that does not exist and may not be
    /// created, [`PortError::QosMismatch`] for another policy, [`PortError::Backend`] for
    /// a segment that cannot be written or read.
    pub(crate) fn open_or_create(
        registry: &Registry,
        stream: &Stream,
        request: &QosRequest,
        may_create: bool,
        creator: &str,
    ) -> Result<Self, PortError> {
        let name = stream.service_name();
        let directory = stream_directory(registry.directory(), &name);
        let path = directory.join("ctl");
        if !path.exists() {
            if !may_create {
                return Err(PortError::NotAvailable);
            }
            let policy = qos::creation_policy(&stream.topic, request);
            write_segment(&directory, &name, stream, &policy, creator)?;
        }
        let mut control = Self::open(&directory)?.ok_or(PortError::NotAvailable)?;
        if control.name != name {
            return Err(corrupted(
                &path,
                &format!("holds the stream '{}', not '{name}'", control.name),
            ));
        }
        if let Some(reason) =
            qos::stamp_mismatch(&stream.topic, request, &control.policy, Some(&control.creator))
        {
            // A dead node's sole stream must not block a live node with a new policy (#773).
            if may_create {
                control.reclaim_dead(registry);
                if !control.has_ports() {
                    let _ = std::fs::remove_dir_all(&directory);
                    let _ = crate::schema::remove_record_locked(registry, stream);
                    let policy = qos::creation_policy(&stream.topic, request);
                    write_segment(&directory, &name, stream, &policy, creator)?;
                    control = Self::open(&directory)?.ok_or(PortError::NotAvailable)?;
                    return Ok(control);
                }
            }
            log::error!(target: "hypha/transport", "hypha_shm: {reason}");
            return Err(PortError::QosMismatch);
        }
        Ok(control)
    }

    /// Open the control segment in `directory`; `None` when there is none.
    ///
    /// # Errors
    /// [`PortError::Backend`] for a segment that cannot be read or is not one of this build.
    pub(crate) fn open(directory: &Path) -> Result<Option<Self>, PortError> {
        let path = directory.join("ctl");
        let file = match open_private(&path, false) {
            Ok(file) => file,
            Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(cause) => return Err(failed("cannot open a control segment", cause)),
        };
        Self::map(&file, &path, directory).map(Some)
    }

    fn map(file: &File, path: &Path, directory: &Path) -> Result<Self, PortError> {
        let metadata =
            file.metadata().map_err(|cause| failed("cannot read a control segment", cause))?;
        let identity = (metadata.dev(), metadata.ino());
        let len = metadata.len();
        let len = usize::try_from(len).map_err(|_| corrupted(path, "is too large"))?;
        if len < control::HEADER_WORDS.saturating_mul(WORD) {
            return Err(corrupted(path, "is too short"));
        }
        let map = AtomicMapping::map(file, 0, len)
            .map_err(|cause| failed("cannot map a control segment", cause))?;
        let header = map
            .atomics_u64(0, control::HEADER_WORDS)
            .ok_or_else(|| corrupted(path, "is too short"))?;
        let word = |index: usize| header.get(index).map_or(0, |word| word.load(Ordering::Relaxed));
        if word(control::MAGIC) != crate::layout::CONTROL_MAGIC {
            return Err(corrupted(path, "has no control magic"));
        }
        let shape = ControlShape {
            max_publishers: usize::try_from(word(control::MAX_PUBLISHERS)).unwrap_or(0),
            subscribers: usize::try_from(word(control::SUBSCRIBERS)).unwrap_or(0),
        };
        let max_depth = usize::try_from(word(control::MAX_DEPTH)).unwrap_or(0);
        if shape.words().saturating_mul(WORD) > len || max_depth == 0 {
            return Err(corrupted(path, "is shorter than its tables"));
        }
        let text_len = usize::try_from(word(control::TEXT_LEN)).unwrap_or(usize::MAX);
        if text_len > control::TEXT_WORDS.saturating_mul(WORD) {
            return Err(corrupted(path, "has no readable text"));
        }
        let mut text_bytes = vec![0_u8; text_len];
        let text_offset = u64::try_from(control::HEADER_WORDS.saturating_mul(WORD))
            .map_err(|_| corrupted(path, "has no readable text"))?;
        file.read_exact_at(&mut text_bytes, text_offset)
            .map_err(|_| corrupted(path, "has no readable text"))?;
        let text = core::str::from_utf8(&text_bytes)
            .map_err(|_| corrupted(path, "has no readable text"))?;
        let mut lines = text.split('\n');
        let (Some(name), Some(stamp), Some(creator)) = (lines.next(), lines.next(), lines.next())
        else {
            return Err(corrupted(path, "has no stamp"));
        };
        let policy = qos::parse_stamp(stamp)
            .ok_or_else(|| corrupted(path, "names no policy of this build"))?;
        // The header sizes every ring and table: only the stamp's policy may state it. The
        // stamp is bounded by `QosPolicy::validate`, so this caps the depth as well.
        let topic = Stream::of_service(name).map_or_else(String::new, |stream| stream.topic);
        if (shape_of(&topic, &policy), policy.max_depth) != (shape, max_depth) {
            return Err(corrupted(path, "has a header that disagrees with its stamp"));
        }
        let (name, creator) = (name.to_owned(), creator.to_owned());
        Ok(Self {
            map,
            identity,
            shape,
            directory: directory.to_path_buf(),
            name,
            policy,
            creator,
            max_depth,
        })
    }

    /// Every word of the header and the tables, for the fault tests to write into.
    #[cfg(test)]
    pub(crate) fn words(&self) -> &[AtomicU64] {
        self.map.atomics_u64(0, self.shape.words()).unwrap_or_default()
    }

    /// The stream's name.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// The stream's directory.
    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }

    /// The stamped policy.
    pub(crate) const fn policy(&self) -> &QosPolicy {
        &self.policy
    }

    /// The subscriber slots of the stream, observers included.
    pub(crate) const fn subscriber_slots(&self) -> usize {
        self.shape.subscribers
    }

    /// The deepest queue of the stream: every ring's capacity.
    pub(crate) const fn max_depth(&self) -> usize {
        self.max_depth
    }

    fn header_word(&self, index: usize) -> Option<&AtomicU64> {
        self.map.atomics_u64(index.saturating_mul(WORD), 1)?.first()
    }

    /// True while the stream's directory holds the segment this value maps. A stream that its
    /// last port left is removed, and another endpoint may create it again at the same path:
    /// a port added to the old table is listed by nobody. Call it under the registry lock,
    /// before adding an entry to a table that was opened before the lock was taken.
    pub(crate) fn is_current(&self) -> bool {
        std::fs::metadata(self.directory.join("ctl"))
            .is_ok_and(|metadata| (metadata.dev(), metadata.ino()) == self.identity)
    }

    /// The publisher table's epoch.
    pub(crate) fn publisher_epoch(&self) -> u64 {
        self.header_word(control::PUBLISHER_EPOCH).map_or(0, |word| word.load(Ordering::Acquire))
    }

    /// The subscriber table's epoch.
    pub(crate) fn subscriber_epoch(&self) -> u64 {
        self.header_word(control::SUBSCRIBER_EPOCH).map_or(0, |word| word.load(Ordering::Acquire))
    }

    fn bump(&self, index: usize) {
        if let Some(word) = self.header_word(index) {
            word.fetch_add(1, Ordering::AcqRel);
        }
    }

    fn publisher_words(&self, index: usize) -> Option<&[AtomicU64]> {
        let at =
            self.shape.publishers_at().checked_add(index.checked_mul(control::PUBLISHER_WORDS)?)?;
        (index < self.shape.max_publishers).then_some(())?;
        self.map.atomics_u64(at.checked_mul(WORD)?, control::PUBLISHER_WORDS)
    }

    pub(crate) fn subscriber_words(&self, index: usize) -> Option<&[AtomicU64]> {
        let at = self
            .shape
            .subscribers_at()
            .checked_add(index.checked_mul(control::SUBSCRIBER_WORDS)?)?;
        (index < self.shape.subscribers).then_some(())?;
        self.map.atomics_u64(at.checked_mul(WORD)?, control::SUBSCRIBER_WORDS)
    }

    /// The publisher entries that are not free.
    pub(crate) fn publishers(&self) -> impl Iterator<Item = PublisherEntry> + '_ {
        (0..self.shape.max_publishers).filter_map(|index| {
            let (state, node, port) = publisher_entry::read(self.publisher_words(index)?)?;
            Some(PublisherEntry { index, state, node, port })
        })
    }

    /// The subscriber entries that are active.
    pub(crate) fn subscribers(&self) -> impl Iterator<Item = SubscriberEntry> + '_ {
        (0..self.shape.subscribers).filter_map(|index| self.subscriber(index))
    }

    /// Subscriber entry `index`, when active: one snapshot ([`subscriber_entry::read`]).
    pub(crate) fn subscriber(&self, index: usize) -> Option<SubscriberEntry> {
        let entry = subscriber_entry::read(self.subscriber_words(index)?)?;
        Some(SubscriberEntry {
            index,
            generation: entry.generation,
            node: entry.node,
            port: entry.port,
            depth: usize::try_from(entry.depth).unwrap_or(1),
            observer: entry.observer,
        })
    }

    /// Free the entries of every node of this stream that is not alive, and unlink the
    /// segments of its publisher ports (#678). Liveness is the node file's lock (SHM-C1).
    /// A subscriber's slots are cleared from every mask by the publishers at their next
    /// send (SHM-P4); a sample of a dead publisher's segment that a subscriber still holds
    /// stays readable (SHM-D1). Called before an entry is added, so a node that died never
    /// holds the table against a live one.
    fn reclaim_dead(&self, registry: &Registry) {
        let mut nodes: Vec<u64> = self
            .publishers()
            .map(|entry| entry.node)
            .chain(self.subscribers().map(|entry| entry.node))
            .collect();
        nodes.sort_unstable();
        nodes.dedup();
        for node in nodes {
            if crate::registry::probe(registry.directory(), node) == Liveness::Alive {
                continue;
            }
            log::info!(target: "hypha/transport",
                "hypha_shm: stream '{}': the ports of node {node} are reclaimed: it is dead", self.name);
            for port in self.remove_node(registry, node) {
                let segment = crate::segment::segment_path(&self.directory, port);
                crate::registry::step();
                match std::fs::remove_file(&segment) {
                    Ok(()) => {}
                    Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => {}
                    Err(cause) => log::warn!(target: "hypha/transport",
                        "hypha_shm: cannot remove {}: {cause}; it stays until `hypha clean`", segment.display()),
                }
            }
        }
    }

    /// Add a publisher port under the locked registry; its entry's index. A port
    /// `replacing` an older port of its publisher (growth) is not counted against the
    /// policy's publishers: the table has room for each to be replaced once.
    ///
    /// # Errors
    /// [`PortError::ResourceLimit`] when the stream holds its policy's publishers.
    pub(crate) fn add_publisher(
        &self,
        registry: &Registry,
        node: u64,
        port: u64,
        replacing: bool,
    ) -> Result<usize, PortError> {
        crate::registry::step();
        self.reclaim_dead(registry);
        self.place_publisher(registry, node, port, replacing)
    }

    /// [`Self::add_publisher`] without the reclaim of dead nodes' entries.
    pub(crate) fn place_publisher(
        &self,
        _registry: &Registry,
        node: u64,
        port: u64,
        replacing: bool,
    ) -> Result<usize, PortError> {
        let active = self.publishers().filter(|entry| entry.state == PortState::Active).count();
        if !replacing && active >= self.policy.max_publishers {
            return Err(PortError::ResourceLimit);
        }
        let index = (0..self.shape.max_publishers)
            .find(|index| {
                self.publisher_words(*index)
                    .and_then(|words| words.get(publisher_entry::STATE))
                    .is_some_and(|state| {
                        PortState::of(state.load(Ordering::Acquire)) == PortState::Free
                    })
            })
            .ok_or(PortError::ResourceLimit)?;
        let words = self.publisher_words(index).ok_or(PortError::ResourceLimit)?;
        publisher_entry::take(words, node, port);
        self.bump(control::PUBLISHER_EPOCH);
        Ok(index)
    }

    /// Set publisher entry `index`'s state under the locked registry (`Free` removes it).
    pub(crate) fn set_publisher_state(&self, _registry: &Registry, index: usize, state: PortState) {
        crate::registry::step();
        if let Some(words) = self.publisher_words(index) {
            publisher_entry::set_state(words, state);
            self.bump(control::PUBLISHER_EPOCH);
        }
    }

    /// Add a subscriber port under the locked registry: its entry's index and generation.
    ///
    /// # Errors
    /// [`PortError::ResourceLimit`] when the slots of its kind (`slots`) are full.
    pub(crate) fn add_subscriber(
        &self,
        registry: &Registry,
        node: u64,
        port: u64,
        depth: usize,
        slots: qos::SubscriberSlots,
        topic: &str,
    ) -> Result<(usize, u64), PortError> {
        crate::registry::step();
        self.reclaim_dead(registry);
        self.place_subscriber(registry, node, port, depth, slots, topic)
    }

    /// [`Self::add_subscriber`] without the reclaim of dead nodes' entries.
    pub(crate) fn place_subscriber(
        &self,
        _registry: &Registry,
        node: u64,
        port: u64,
        depth: usize,
        slots: qos::SubscriberSlots,
        topic: &str,
    ) -> Result<(usize, u64), PortError> {
        let observers = self.subscribers().filter(|entry| entry.observer).count();
        let all = self.subscribers().count();
        let (limit, held, kind, observer) = match slots {
            qos::SubscriberSlots::Unsplit => (self.shape.subscribers, all, "", false),
            qos::SubscriberSlots::Declared { limit } => {
                (limit, all.saturating_sub(observers), "declared ", false)
            }
            qos::SubscriberSlots::Observer { limit } => (limit, observers, "undeclared ", true),
        };
        let free = (0..self.shape.subscribers).find(|index| self.subscriber(*index).is_none());
        let (true, Some(index)) = (held < limit, free) else {
            log::error!(target: "hypha/transport",
                "hypha_shm: topic '{topic}': all {limit} {kind}subscriber slots of the stream are in use; this \
                 {kind}subscriber is refused. Undeclared subscribers (tools) may hold only their reserved \
                 slots, so a declared subscriber is refused only when its own slots are full");
            return Err(PortError::ResourceLimit);
        };
        let words = self.subscriber_words(index).ok_or(PortError::ResourceLimit)?;
        let depth = u64::try_from(depth).unwrap_or(1);
        let generation = subscriber_entry::take(words, node, port, depth, observer);
        self.bump(control::SUBSCRIBER_EPOCH);
        Ok((index, generation))
    }

    /// Remove subscriber entry `index` under the locked registry.
    pub(crate) fn remove_subscriber(&self, _registry: &Registry, index: usize) {
        crate::registry::step();
        if let Some(words) = self.subscriber_words(index) {
            subscriber_entry::free(words);
            self.bump(control::SUBSCRIBER_EPOCH);
        }
    }

    /// True while a port of any state is in a table.
    pub(crate) fn has_ports(&self) -> bool {
        self.publishers().next().is_some() || self.subscribers().next().is_some()
    }

    /// Remove this stream's directory under the registry write lock when it holds no port
    /// (#764): rolls back a stream created by an endpoint whose setup then failed.
    pub(crate) fn remove_if_empty(&self, _registry: &Registry) {
        if self.is_current() && !self.has_ports() {
            crate::registry::step();
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }

    /// Remove every port of node `node` under the locked registry: the ports of a dead
    /// node (§5.3). Returns the publisher ports removed, whose segments the caller unlinks.
    pub(crate) fn remove_node(&self, registry: &Registry, node: u64) -> Vec<u64> {
        crate::registry::step();
        let publishers: Vec<PublisherEntry> =
            self.publishers().filter(|entry| entry.node == node).collect();
        for entry in &publishers {
            self.set_publisher_state(registry, entry.index, PortState::Free);
        }
        let subscribers: Vec<usize> = self
            .subscribers()
            .filter(|entry| entry.node == node)
            .map(|entry| entry.index)
            .collect();
        for index in subscribers {
            self.remove_subscriber(registry, index);
        }
        publishers.iter().map(|entry| entry.port).collect()
    }
}

/// The tables of `topic`'s control segment under `policy`. Each publisher has room to
/// replace its port once while the old one drains (growth).
fn shape_of(topic: &str, policy: &QosPolicy) -> ControlShape {
    ControlShape {
        max_publishers: policy.max_publishers.saturating_mul(2),
        subscribers: qos::subscriber_capacity(topic, policy),
    }
}

/// Write the control segment of `stream` in `directory`, whole, then rename it into place.
fn write_segment(
    directory: &Path,
    name: &str,
    stream: &Stream,
    policy: &QosPolicy,
    creator: &str,
) -> Result<(), PortError> {
    let shape = shape_of(&stream.topic, policy);
    let text = format!("{name}\n{}\n{creator}", qos::stamp_text(policy));
    let text_bytes = control::TEXT_WORDS.saturating_mul(WORD);
    if text.len() > text_bytes {
        return Err(failed("cannot stamp a stream", "its name and stamp exceed the text area"));
    }
    let mut bytes = vec![0_u8; shape.words().saturating_mul(WORD)];
    let header = [
        (control::MAGIC, crate::layout::CONTROL_MAGIC),
        (control::MAX_PUBLISHERS, u64::try_from(shape.max_publishers).unwrap_or(0)),
        (control::SUBSCRIBERS, u64::try_from(shape.subscribers).unwrap_or(0)),
        (control::MAX_DEPTH, u64::try_from(policy.max_depth).unwrap_or(0)),
        (control::SCHEMA_HASH, stream.schema_hash),
        (control::TEXT_LEN, u64::try_from(text.len()).unwrap_or(0)),
    ];
    for (index, value) in header {
        let at = index.saturating_mul(WORD);
        if let Some(word) = bytes.get_mut(at..at.saturating_add(WORD)) {
            word.copy_from_slice(&value.to_le_bytes());
        }
    }
    let text_at = control::HEADER_WORDS.saturating_mul(WORD);
    if let Some(area) = bytes.get_mut(text_at..text_at.saturating_add(text.len())) {
        area.copy_from_slice(text.as_bytes());
    }
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)
        .map_err(|cause| failed("cannot create a stream directory", cause))?;
    let temporary = directory.join("ctl.new");
    let _ = std::fs::remove_file(&temporary);
    let mut file = crate::registry::create_private(&temporary)
        .map_err(|cause| failed("cannot create a control segment", cause))?;
    file.write_all(&bytes).map_err(|cause| failed("cannot write a control segment", cause))?;
    drop(file);
    crate::registry::step();
    std::fs::rename(&temporary, directory.join("ctl"))
        .map_err(|cause| failed("cannot place a control segment", cause))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::FileExt as _;
    use std::path::PathBuf;

    use hypha_core::port::stream::Stream;
    use hypha_core::port::{PortError, QosRequest, qos};

    use super::{BACKEND_CORRUPTED, Control, WORD, control, stream_directory, write_segment};
    use crate::registry::{Access, Registry};
    use crate::test_log::{install, logged};

    fn domain(label: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("hypha_shm_control_{label}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(directory.join("streams")).expect("create");
        directory
    }

    fn stream(topic: &str) -> Stream {
        Stream { topic: topic.to_owned(), schema_hash: 7 }
    }

    /// A control segment of `stream` that is valid, in its stream directory.
    fn written(directory: &std::path::Path, stream: &Stream, creator: &str) -> PathBuf {
        let policy = qos::creation_policy(&stream.topic, &QosRequest::Undeclared);
        let stream_dir = stream_directory(directory, &stream.service_name());
        write_segment(&stream_dir, &stream.service_name(), stream, &policy, creator)
            .expect("write the segment");
        stream_dir
    }

    /// A damage to a control segment: its name, how it is made, and the line it earns.
    type Damage<'a> = (&'a str, &'a dyn Fn(&std::path::Path), &'a str);

    fn patch_word(ctl: &std::path::Path, index: usize, value: u64) {
        let file = std::fs::OpenOptions::new().write(true).open(ctl).expect("open");
        let at = index.checked_mul(WORD).and_then(|at| u64::try_from(at).ok()).expect("offset");
        file.write_all_at(&value.to_le_bytes(), at).expect("patch");
    }

    /// Replace the text of the segment (name, stamp, creator, one a line) by `text`.
    fn patch_text(ctl: &std::path::Path, text: &[u8]) {
        let file = std::fs::OpenOptions::new().write(true).open(ctl).expect("open");
        let at = u64::try_from(control::HEADER_WORDS * WORD).expect("offset");
        file.write_all_at(text, at).expect("patch");
        patch_word(ctl, control::TEXT_LEN, u64::try_from(text.len()).expect("length"));
    }

    /// A control segment this build did not write is refused with the backend code 22 and
    /// a line that names the file and what is wrong with it.
    #[test]
    fn a_control_segment_that_is_not_of_this_build_is_refused_and_named() {
        install();
        let stamp = qos::stamp_text(&qos::creation_policy("/odom", &QosRequest::Undeclared));
        let text_bytes = control::TEXT_WORDS * WORD;
        let cases: [Damage<'_>; 12] = [
            ("magic", &|ctl| patch_word(ctl, control::MAGIC, 0), "has no control magic"),
            (
                "empty",
                &|ctl| {
                    std::fs::OpenOptions::new()
                        .write(true)
                        .open(ctl)
                        .expect("open")
                        .set_len(0)
                        .expect("truncate to 0");
                },
                "is too short",
            ),
            (
                "short",
                &|ctl| {
                    std::fs::OpenOptions::new()
                        .write(true)
                        .open(ctl)
                        .expect("open")
                        .set_len(8)
                        .expect("truncate");
                },
                "is too short",
            ),
            (
                "tables",
                &|ctl| {
                    std::fs::OpenOptions::new()
                        .write(true)
                        .open(ctl)
                        .expect("open")
                        .set_len(
                            u64::try_from((control::HEADER_WORDS + control::TEXT_WORDS) * WORD)
                                .expect("length"),
                        )
                        .expect("truncate");
                },
                "is shorter than its tables",
            ),
            ("depth", &|ctl| patch_word(ctl, control::MAX_DEPTH, 0), "is shorter than its tables"),
            (
                "stamped depth",
                &|ctl| patch_word(ctl, control::MAX_DEPTH, 1 << 30),
                "has a header that disagrees with its stamp",
            ),
            (
                "stamped subscribers",
                &|ctl| patch_word(ctl, control::SUBSCRIBERS, 1),
                "has a header that disagrees with its stamp",
            ),
            (
                "stamped publishers",
                &|ctl| patch_word(ctl, control::MAX_PUBLISHERS, 1),
                "has a header that disagrees with its stamp",
            ),
            (
                "text_len",
                &|ctl| {
                    patch_word(ctl, control::TEXT_LEN, u64::try_from(text_bytes + 1).expect("n"));
                },
                "has no readable text",
            ),
            ("utf8", &|ctl| patch_text(ctl, &[0xff, 0xfe, b'\n']), "has no readable text"),
            ("stamp", &|ctl| patch_text(ctl, b"/odom@7\nonly two lines"), "has no stamp"),
            (
                "policy",
                &|ctl| patch_text(ctl, b"/odom@7\nnot a stamp\ncreator"),
                "names no policy of this build",
            ),
        ];
        for (label, corrupt, what) in cases {
            let directory = domain(&format!("corrupt_{label}"));
            let stream = stream("/odom");
            let stream_dir = written(&directory, &stream, "t");
            let ctl = stream_dir.join("ctl");
            corrupt(&ctl);
            let opened = Control::open(&stream_dir);
            assert_eq!(opened.err(), Some(PortError::Backend(BACKEND_CORRUPTED)), "{label}");
            let line = format!("{}: {what}", ctl.display());
            assert!(logged(log::Level::Error, &line), "{label}: no line holds '{line}'");
            std::fs::remove_dir_all(directory).expect("remove");
        }
        assert!(stamp.len() < text_bytes, "the stamp fits the text area");
    }

    /// A segment that holds another stream's name is refused, not read as this stream.
    #[test]
    fn a_segment_of_another_stream_is_refused() {
        install();
        let directory = domain("foreign");
        let other = stream("/other");
        let policy = qos::creation_policy(&other.topic, &QosRequest::Undeclared);
        let wanted = stream("/odom");
        let stream_dir = stream_directory(&directory, &wanted.service_name());
        write_segment(&stream_dir, &other.service_name(), &other, &policy, "t").expect("write");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        let refused =
            Control::open_or_create(&registry, &wanted, &QosRequest::Undeclared, false, "t");
        assert_eq!(refused.err(), Some(PortError::Backend(BACKEND_CORRUPTED)));
        let line =
            format!("holds the stream '{}', not '{}'", other.service_name(), wanted.service_name());
        assert!(logged(log::Level::Error, &line));
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A control segment that cannot be opened for another reason than being absent is a
    /// backend failure of the registry (code 0), not an absent stream.
    #[test]
    fn a_control_segment_that_cannot_be_opened_is_a_backend_failure() {
        install();
        let directory = domain("unopenable");
        let stream_dir = stream_directory(&directory, &stream("/odom").service_name());
        std::fs::create_dir_all(stream_dir.join("ctl")).expect("a directory in place of ctl");
        assert_eq!(Control::open(&stream_dir).err(), Some(PortError::Backend(0)));
        let line = format!("cannot open a control segment: {}", "Is a directory");
        assert!(logged(log::Level::Error, &line));
        assert!(Control::open(&directory.join("none")).expect("absent").is_none());
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// The text of a stamp is bounded by its 1 KiB area: a creator name that does not fit
    /// refuses the stream, and no segment is written.
    #[test]
    fn a_stamp_that_does_not_fit_its_text_area_writes_no_segment() {
        let directory = domain("long_text");
        let stream = stream("/odom");
        let policy = qos::creation_policy(&stream.topic, &QosRequest::Undeclared);
        let stream_dir = stream_directory(&directory, &stream.service_name());
        let creator = "n".repeat(control::TEXT_WORDS * WORD);
        let refused =
            write_segment(&stream_dir, &stream.service_name(), &stream, &policy, &creator);
        assert_eq!(refused, Err(PortError::Backend(0)));
        assert!(!stream_dir.join("ctl").exists());
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// An index past the table removes nothing and changes no epoch.
    #[test]
    fn removing_a_subscriber_past_the_table_changes_nothing() {
        let directory = domain("remove_past");
        let stream = stream("/odom");
        written(&directory, &stream, "t");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        let control =
            Control::open_or_create(&registry, &stream, &QosRequest::Undeclared, false, "t")
                .expect("control");
        let (index, _) = control
            .add_subscriber(&registry, 1, 2, 1, qos::SubscriberSlots::Unsplit, "/odom")
            .expect("subscriber");
        let epoch = control.subscriber_epoch();
        control.remove_subscriber(&registry, control.subscriber_slots());
        assert_eq!(control.subscriber_epoch(), epoch);
        assert!(control.subscriber(index).is_some());
        control.remove_subscriber(&registry, index);
        assert_eq!(control.subscriber_epoch(), epoch + 1);
        assert!(!control.has_ports());
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A stale longer `ctl.new` left by a crash is replaced, not truncated-false overwritten
    /// (#772), and a dead node's sole stream does not block a live node with a new policy (#773).
    #[test]
    fn stale_ctl_new_is_not_bloated_and_dead_stream_yields_to_new_policy() {
        let directory = domain("dead_qos_and_ctl_new");
        std::fs::create_dir_all(directory.join("nodes")).expect("nodes");
        std::fs::write(directory.join("nodes/90.node"), "old\n4242\nexe\n").expect("dead");
        let s = stream("/sensor");
        let sdir = stream_directory(&directory, &s.service_name());
        std::fs::create_dir_all(&sdir).expect("sdir");
        std::fs::write(sdir.join("ctl.new"), vec![0xFF_u8; 65_536]).expect("stale ctl.new");

        let pol_a = hypha_core::port::QosPolicy::new("pol_a", 1, 2, 4);
        let pol_b = hypha_core::port::QosPolicy::new("pol_b", 1, 2, 16);
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        let ctl = Control::open_or_create(&registry, &s, &QosRequest::Declared(pol_a), true, "old")
            .expect("create");
        assert!(std::fs::metadata(sdir.join("ctl")).expect("meta").len() < 65_536);
        ctl.place_publisher(&registry, 90, 10, false).expect("dead pub");
        drop(ctl);

        let replaced =
            Control::open_or_create(&registry, &s, &QosRequest::Declared(pol_b.clone()), true, "n")
                .expect("dead stream replaced by new policy");
        assert_eq!(replaced.policy(), &pol_b);
        drop(registry);
        std::fs::remove_dir_all(directory).expect("remove");
    }
}
