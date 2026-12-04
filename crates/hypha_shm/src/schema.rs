//! Content-addressed file store and synchronous resolution for schemas, at
//! `<domain directory>/schemas/<hex(topic)>/<schema_hash:016x>`.
//!
//! Every endpoint that names an MD5 writes the record of its stream, an empty file when it
//! has no definition, so the records of a topic are the list of its streams
//! ([`topic_records`]). A record lives while its stream has a port: the endpoint whose
//! drop leaves the stream without publisher and subscriber removes it, and the topic's
//! directory once it is empty ([`SchemaRelease`]).
//!
//! The registry lock orders that removal against the creation of a port. The remover holds
//! it shared while it checks the stream and removes the record, and every port is added
//! under it exclusively. A writer creates its port first and writes its record after, so a
//! remover either sees the port and keeps the record, or ran before the port existed. A
//! record is written without a lock: it is renamed into place whole.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration as StdDuration;

use hypha_core::port::stream::Stream;
use hypha_core::port::{PortError, SchemaSelector, TopicSpec};
use hypha_wire::schema_record::{
    MAX_SCHEMA_RECORD_LEN, parse_schema_record, schema_record_frame_len, write_schema_record,
};

use crate::control::{Control, stream_directory};
use crate::registry::{Access, Registry};

/// The largest schema record, frame included.
pub(crate) const SCHEMA_MAX_PAYLOAD: usize = MAX_SCHEMA_RECORD_LEN;

/// Backend code of a schema record that cannot be written.
const BACKEND_WRITE_FAILED: u32 = 3;

static WRITE_COUNTER: AtomicU64 = AtomicU64::new(0);
static INVALID_RECORDS: AtomicU64 = AtomicU64::new(0);

/// Number of corrupted or invalid schema records encountered.
#[must_use]
pub fn invalid_record_count() -> u64 {
    INVALID_RECORDS.load(Ordering::Relaxed)
}

/// Atomically writes `bytes` to `path` via a temp file in the same directory.
pub(crate) fn atomic_write_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "path has no parent directory")
    })?;
    std::fs::create_dir_all(parent)?;
    let count = WRITE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("tmp");
    let temp_path = parent.join(format!(".{file_name}.tmp.{pid}.{count}"));

    let write_res = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut file = std::fs::File::create(&temp_path)?;
        file.write_all(bytes)?;
        std::fs::rename(&temp_path, path)?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
    write_res
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &b in bytes {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// The schema directory of the domain in `directory`.
fn schema_dir_in(directory: &Path) -> PathBuf {
    directory.join("schemas")
}

/// The directory that holds every schema of `topic` in the domain in `directory`.
fn topic_dir_in(directory: &Path, topic: &str) -> PathBuf {
    schema_dir_in(directory).join(hex_encode(topic.as_bytes()))
}

/// The record path of a topic and schema hash in the domain in `directory`.
pub(crate) fn record_path_in(directory: &Path, topic: &str, schema_hash: u64) -> PathBuf {
    topic_dir_in(directory, topic).join(format!("{schema_hash:016x}"))
}

/// Computes the content-addressed file path for a topic and schema hash.
///
/// # Errors
/// Returns [`PortError`] when the domain cannot be used.
pub fn schema_file_path(topic: &str, schema_hash: u64) -> Result<PathBuf, PortError> {
    Ok(record_path_in(crate::domain::directory()?, topic, schema_hash))
}

/// Removes the record of `stream` in the domain in `directory`, then the topic's directory
/// when it is empty. The caller holds the registry lock.
fn remove_record_in(directory: &Path, stream: &Stream) -> Result<(), String> {
    let record = record_path_in(directory, &stream.topic, stream.schema_hash);
    match std::fs::remove_file(&record) {
        Ok(()) => {}
        Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => {}
        Err(cause) => return Err(format!("cannot remove {}: {cause}", record.display())),
    }
    remove_empty_dir(&topic_dir_in(directory, &stream.topic))
}

/// Removes the record of `stream` in the domain of the locked `registry`: a reclaim of a
/// dead node's ports does it with the stream it removes.
pub(crate) fn remove_record_locked(registry: &Registry, stream: &Stream) -> Result<(), String> {
    remove_record_in(registry.directory(), stream)
}

/// Removes `dir` if it is empty; a missing or non-empty directory is left as it is.
fn remove_empty_dir(dir: &Path) -> Result<(), String> {
    match std::fs::remove_dir(dir) {
        Ok(()) => Ok(()),
        Err(cause)
            if matches!(
                cause.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::DirectoryNotEmpty
            ) =>
        {
            Ok(())
        }
        Err(cause) => Err(format!("cannot remove {}: {cause}", dir.display())),
    }
}

/// True while `stream` has a publisher or a subscriber, in any process of the domain in
/// `directory`. A control segment that cannot be read counts as in use, so its record
/// stays for a later release.
fn stream_has_ports(directory: &Path, stream: &Stream) -> bool {
    match Control::open(&stream_directory(directory, &stream.service_name())) {
        Ok(None) => false,
        Ok(Some(control)) => control.has_ports(),
        Err(_) => true,
    }
}

/// Removes the record of a stream when it drops, if the stream has no port left in any
/// process. An endpoint holds it as its last field, so its own port is gone by then.
#[derive(Debug)]
pub(crate) struct SchemaRelease {
    stream: Stream,
}

impl SchemaRelease {
    /// Release the record of `stream` when this value drops.
    pub(crate) fn new(stream: &Stream) -> Self {
        Self { stream: stream.clone() }
    }
}

impl Drop for SchemaRelease {
    fn drop(&mut self) {
        if let Err(cause) = release_schema(&self.stream) {
            log::warn!(target: "hypha/schema",
                "hypha_shm: the schema {:016x} of topic '{}' stays on disk: {cause}",
                self.stream.schema_hash, self.stream.topic);
        }
    }
}

/// Removes the record of `stream` when the stream has no port.
fn release_schema(stream: &Stream) -> Result<(), String> {
    let directory = crate::domain::directory().map_err(|cause| format!("{cause:?}"))?;
    release_schema_in(directory, stream)
}

/// [`release_schema`] in the domain in `directory`.
fn release_schema_in(directory: &Path, stream: &Stream) -> Result<(), String> {
    let _registry = Registry::lock(directory, Access::Read)
        .map_err(|cause| format!("cannot lock the registry: {cause:?}"))?;
    if stream_has_ports(directory, stream) {
        return Ok(());
    }
    remove_record_in(directory, stream)
}

/// Removes the record of `stream`, whose control segment a probe found gone: the record of
/// an endpoint whose process died, once a node start reclaimed its ports and the stream
/// went with them. Checked again under the lock, so a stream created meanwhile keeps it.
pub(crate) fn remove_orphan_record(stream: &Stream) -> Result<(), String> {
    let directory = crate::domain::directory().map_err(|cause| format!("{cause:?}"))?;
    remove_orphan_record_in(directory, stream)
}

/// [`remove_orphan_record`] in the domain in `directory`.
fn remove_orphan_record_in(directory: &Path, stream: &Stream) -> Result<(), String> {
    let _registry = Registry::lock(directory, Access::Read)
        .map_err(|cause| format!("cannot lock the registry: {cause:?}"))?;
    if stream_directory(directory, &stream.service_name()).join("ctl").exists() {
        return Ok(());
    }
    remove_record_in(directory, stream)
}

/// One stream of a topic, as its record names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedStream {
    /// The schema hash of the stream.
    pub schema_hash: u64,
    /// The message type; empty when the stream's endpoints gave no definition.
    pub data_type: String,
    /// The message MD5; empty when the stream's endpoints gave no definition.
    pub md5: String,
}

/// The streams of `topic` that have a record: one read of its directory and of each
/// record. A record that does not parse is counted as an invalid record and left out.
///
/// # Errors
/// [`PortError`] when the domain cannot be used.
pub fn topic_records(topic: &str) -> Result<Vec<RecordedStream>, PortError> {
    Ok(topic_records_in(crate::domain::directory()?, topic))
}

/// [`topic_records`] in the domain in `directory`.
fn topic_records_in(directory: &Path, topic: &str) -> Vec<RecordedStream> {
    let Ok(entries) = std::fs::read_dir(topic_dir_in(directory, topic)) else {
        return Vec::new();
    };
    let mut streams = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(schema_hash) = name.to_str().and_then(|text| u64::from_str_radix(text, 16).ok())
        else {
            continue;
        };
        let Ok(bytes) = std::fs::read(entry.path()) else { continue };
        if bytes.is_empty() {
            streams.push(RecordedStream {
                schema_hash,
                data_type: String::new(),
                md5: String::new(),
            });
            continue;
        }
        let Ok(record) = parse_schema_record(&bytes) else {
            INVALID_RECORDS.fetch_add(1, Ordering::Relaxed);
            continue;
        };
        streams.push(RecordedStream {
            schema_hash,
            data_type: record.data_type().to_owned(),
            md5: record.md5().to_owned(),
        });
    }
    streams
}

/// Builds the fixed schema record frame for `spec`.
fn build_schema_frame(spec: &TopicSpec) -> Result<Vec<u8>, PortError> {
    if !spec.has_valid_public_name()
        || !spec.has_valid_schema_identity()
        || spec.definition.is_empty()
    {
        return Err(PortError::InvalidTopic);
    }
    let requested =
        schema_record_frame_len(spec.data_type.len(), spec.md5.len(), spec.definition.len())
            .ok_or(PortError::TooLarge { requested: usize::MAX, limit: SCHEMA_MAX_PAYLOAD })?;
    if requested > SCHEMA_MAX_PAYLOAD {
        return Err(PortError::TooLarge { requested, limit: SCHEMA_MAX_PAYLOAD });
    }
    let mut frame = vec![0_u8; requested];
    let frame_size = write_schema_record(&mut frame, &spec.data_type, &spec.md5, &spec.definition)
        .map_err(|cause| match cause {
            hypha_wire::schema_record::SchemaRecordError::OversizedRecord => {
                PortError::TooLarge { requested, limit: SCHEMA_MAX_PAYLOAD }
            }
            _ => PortError::InvalidTopic,
        })?;
    frame.truncate(frame_size);
    Ok(frame)
}

/// Writes the record of the stream of `spec`, an empty file when it has no definition;
/// nothing for an endpoint that names no MD5.
///
/// The caller has created its port first, so a [`SchemaRelease`] that runs meanwhile
/// either sees the port and keeps the file or removed it before this write. An existing
/// record is not rewritten, except an empty one by a record with a definition. The caller
/// may hold the registry lock: this takes none.
pub(crate) fn write_schema_file(spec: &TopicSpec) -> Result<(), PortError> {
    write_schema_file_in(crate::domain::directory()?, spec)
}

/// [`write_schema_file`] in the domain in `directory`.
fn write_schema_file_in(directory: &Path, spec: &TopicSpec) -> Result<(), PortError> {
    if !spec.has_valid_schema_identity() {
        return Ok(());
    }
    let frame = if spec.definition.is_empty() { Vec::new() } else { build_schema_frame(spec)? };
    let schema_hash = hypha_wire::schema_hash_from_md5(&spec.md5).ok_or(PortError::InvalidTopic)?;
    let path = record_path_in(directory, &spec.name, schema_hash);
    // A record with a definition replaces one without; nothing else is rewritten.
    let recorded = std::fs::metadata(&path).map(|metadata| metadata.len());
    if recorded.is_ok_and(|length| length > 0 || frame.is_empty()) {
        return Ok(());
    }
    atomic_write_file(&path, &frame).map_err(|err| {
        log::error!(
            target: "hypha/schema",
            "failed to write schema file at {}: {err:?}",
            path.display()
        );
        PortError::Backend(BACKEND_WRITE_FAILED)
    })
}

/// Synchronously look up a schema record for `topic` and `wanted`.
///
/// Re-checks every 10 ms until `timeout` expires or the record is found. Corrupted
/// or invalid files are counted and return `Ok(None)`.
///
/// # Errors
/// Returns [`PortError::InvalidTopic`] when `wanted` names a malformed MD5,
/// and another [`PortError`] when the domain cannot be used.
pub fn lookup_schema(
    topic: &str,
    wanted: SchemaSelector,
    timeout: StdDuration,
) -> Result<Option<Vec<u8>>, PortError> {
    lookup_schema_in(crate::domain::directory()?, topic, &wanted, timeout)
}

/// [`lookup_schema`] in the domain in `directory`.
fn lookup_schema_in(
    directory: &Path,
    topic: &str,
    wanted: &SchemaSelector,
    timeout: StdDuration,
) -> Result<Option<Vec<u8>>, PortError> {
    let schema_hash = match wanted {
        SchemaSelector::Hash(hash) => *hash,
        SchemaSelector::Md5(md5) => {
            hypha_wire::schema_hash_from_md5(md5).ok_or(PortError::InvalidTopic)?
        }
    };
    let path = record_path_in(directory, topic, schema_hash);
    let start = std::time::Instant::now();
    let poll_interval = StdDuration::from_millis(10);

    loop {
        if path.exists() {
            match std::fs::read(&path) {
                // A stream whose endpoints gave no definition: nothing to resolve yet.
                Ok(bytes) if bytes.is_empty() => {}
                Ok(bytes) => match parse_schema_record(&bytes) {
                    Ok(record) => {
                        let hash_matches =
                            hypha_wire::schema_hash_from_md5(record.md5()) == Some(schema_hash);
                        let md5_matches = match wanted {
                            SchemaSelector::Md5(expected_md5) => record.md5() == expected_md5,
                            SchemaSelector::Hash(_) => true,
                        };
                        if hash_matches && md5_matches {
                            return Ok(Some(bytes));
                        }
                        log::error!(
                            target: "hypha/schema",
                            "schema file at {} failed identity verification",
                            path.display()
                        );
                        INVALID_RECORDS.fetch_add(1, Ordering::Relaxed);
                        return Ok(None);
                    }
                    Err(err) => {
                        log::error!(
                            target: "hypha/schema",
                            "schema file at {} is corrupted: {err:?}",
                            path.display()
                        );
                        INVALID_RECORDS.fetch_add(1, Ordering::Relaxed);
                        return Ok(None);
                    }
                },
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    // File might have been concurrently renamed
                }
                Err(err) => {
                    log::error!(
                        target: "hypha/schema",
                        "failed to read schema file at {}: {err:?}",
                        path.display()
                    );
                    INVALID_RECORDS.fetch_add(1, Ordering::Relaxed);
                    return Ok(None);
                }
            }
        }

        if start.elapsed() >= timeout {
            return Ok(None);
        }
        let remaining = timeout.saturating_sub(start.elapsed());
        std::thread::sleep(remaining.min(poll_interval));
    }
}

#[cfg(test)]
#[expect(clippy::expect_used, reason = "a failed setup is a test failure")]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use hypha_core::port::stream::Stream;
    use hypha_core::port::{QosRequest, SchemaSelector, TopicSpec};

    use super::{
        RecordedStream, lookup_schema_in, record_path_in, release_schema_in,
        remove_orphan_record_in, topic_records_in, write_schema_file_in,
    };
    use crate::control::Control;
    use crate::registry::{Access, Registry};

    const DEFINITION: &str = "string data\n";

    fn domain_directory(label: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("hypha_shm_schema_{label}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        for sub in ["nodes", "streams", "schemas"] {
            std::fs::create_dir_all(directory.join(sub)).expect("create");
        }
        directory
    }

    fn spec(definition: &str) -> TopicSpec {
        let mut spec = TopicSpec::new("/chatter");
        spec.data_type = "std_msgs/String".to_owned();
        spec.md5 =
            hypha_msgdef::md5::md5_from_definition("std_msgs/String", DEFINITION).expect("md5");
        spec.definition = definition.to_owned();
        spec
    }

    fn stream_of(spec: &TopicSpec) -> Stream {
        Stream::of(spec).expect("stream")
    }

    fn lookup(directory: &Path, spec: &TopicSpec) -> Option<Vec<u8>> {
        let selector = SchemaSelector::Md5(spec.md5.clone());
        lookup_schema_in(directory, &spec.name, &selector, Duration::ZERO).expect("lookup")
    }

    /// A record with a definition is found by its MD5 and by its hash, and is listed.
    #[test]
    fn a_written_record_is_looked_up_and_listed() {
        let directory = domain_directory("write");
        let spec = spec(DEFINITION);
        write_schema_file_in(&directory, &spec).expect("write");
        let bytes = lookup(&directory, &spec).expect("found");
        let stream = stream_of(&spec);
        let by_hash = SchemaSelector::Hash(stream.schema_hash);
        let found = lookup_schema_in(&directory, &spec.name, &by_hash, Duration::ZERO)
            .expect("lookup")
            .expect("found");
        assert_eq!(found, bytes);
        let listed = topic_records_in(&directory, &spec.name);
        assert_eq!(
            listed,
            [RecordedStream {
                schema_hash: stream.schema_hash,
                data_type: "std_msgs/String".to_owned(),
                md5: spec.md5.clone()
            }]
        );
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// An endpoint with no definition leaves an empty record: listed, but not resolvable;
    /// a record with a definition replaces it, and an empty one never replaces that.
    #[test]
    fn an_empty_record_is_listed_and_replaced_by_one_with_a_definition() {
        let directory = domain_directory("empty");
        let without = spec("");
        write_schema_file_in(&directory, &without).expect("write");
        assert_eq!(lookup(&directory, &without), None);
        let listed = topic_records_in(&directory, &without.name);
        assert_eq!(listed.iter().map(|record| record.data_type.as_str()).collect::<Vec<_>>(), [""]);
        let with = spec(DEFINITION);
        write_schema_file_in(&directory, &with).expect("write");
        assert!(lookup(&directory, &with).is_some());
        write_schema_file_in(&directory, &without).expect("write");
        assert!(lookup(&directory, &with).is_some(), "an empty record does not erase one");
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// An endpoint that names no MD5 writes nothing; a corrupted record is counted.
    #[test]
    fn no_md5_writes_nothing_and_a_corrupted_record_is_counted() {
        let directory = domain_directory("corrupt");
        let none = TopicSpec::new("/chatter");
        write_schema_file_in(&directory, &none).expect("write");
        assert!(topic_records_in(&directory, "/chatter").is_empty());
        let spec = spec(DEFINITION);
        let path = record_path_in(&directory, &spec.name, stream_of(&spec).schema_hash);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create");
        std::fs::write(&path, b"not a record").expect("write");
        let before = super::invalid_record_count();
        assert_eq!(lookup(&directory, &spec), None);
        assert!(topic_records_in(&directory, &spec.name).is_empty());
        assert!(super::invalid_record_count() >= before + 2);
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// The record lives while the stream has a port and goes with the last one.
    #[test]
    fn a_release_removes_the_record_only_when_the_stream_has_no_port() {
        let directory = domain_directory("release");
        let spec = spec(DEFINITION);
        let stream = stream_of(&spec);
        write_schema_file_in(&directory, &spec).expect("write");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        let control =
            Control::open_or_create(&registry, &stream, &QosRequest::Undeclared, true, "t")
                .expect("control");
        let index = control.add_publisher(&registry, 1, 2, false).expect("publisher");
        drop(registry);
        release_schema_in(&directory, &stream).expect("release");
        assert!(lookup(&directory, &spec).is_some(), "a port keeps the record");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        control.set_publisher_state(&registry, index, crate::layout::PortState::Free);
        drop(registry);
        release_schema_in(&directory, &stream).expect("release");
        assert_eq!(lookup(&directory, &spec), None);
        assert!(!directory.join("schemas").join(super::hex_encode(b"/chatter")).exists());
        assert!(directory.join("schemas").exists());
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A record of a stream whose control segment is gone is an orphan; one of a stream
    /// that exists is not.
    #[test]
    fn an_orphan_record_is_removed_and_one_of_a_live_stream_is_kept() {
        let directory = domain_directory("orphan");
        let spec = spec(DEFINITION);
        let stream = stream_of(&spec);
        write_schema_file_in(&directory, &spec).expect("write");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        Control::open_or_create(&registry, &stream, &QosRequest::Undeclared, true, "t")
            .expect("control");
        drop(registry);
        remove_orphan_record_in(&directory, &stream).expect("orphan");
        assert!(lookup(&directory, &spec).is_some(), "the stream exists");
        let key = crate::control::stream_directory(&directory, &stream.service_name());
        std::fs::remove_dir_all(key).expect("remove stream");
        remove_orphan_record_in(&directory, &stream).expect("orphan");
        assert_eq!(lookup(&directory, &spec), None);
        std::fs::remove_dir_all(directory).expect("remove");
    }
}
