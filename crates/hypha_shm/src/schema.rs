//! Content-addressed file store and synchronous resolution for schemas, at
//! `<domain directory>/schemas/<md5(topic)>_<schema_hash:016x>`.
//!
//! Every endpoint that names an MD5 writes the record of its stream, an empty file when it
//! has no definition, so the records of a topic are the list of its streams
//! ([`topic_records`]). A record lives while its stream has a port: the endpoint whose
//! drop leaves the stream without publisher and subscriber removes it ([`SchemaRelease`]).
//!
//! The flat layout avoids per-topic subdirectories and directory-removal races (#767).
//! Empty placeholder records use `create_new(true)` so they can never overwrite an
//! existing full definition (#768); records with a definition are written atomically via
//! temp file + rename.
//!
//! The registry lock orders record removal against port creation. The remover holds it
//! shared while it checks the stream and removes the record, and every port is added under
//! it exclusively. A writer creates its port first and writes its record after, so a
//! remover either sees the port and keeps the record, or ran before the port existed.

use std::fs::DirBuilder;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration as StdDuration;

use hypha_core::port::stream::Stream;
use hypha_core::port::{PortError, SchemaSelector, TopicSpec};
use hypha_wire::schema_record::{
    MAX_SCHEMA_RECORD_LEN, parse_schema_record, schema_record_frame_len, write_schema_record,
};

use crate::control::{Control, stream_directory};
use crate::registry::{Access, Registry, create_private, entries_of, remove_file_if_present};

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

/// Atomically writes `bytes` to `path` via a temp file in the same directory. The temp file is
/// named by `node`: an id is never handed out twice in a domain, while the processes of two
/// containers may have one pid.
fn atomic_write_file(path: &Path, node: u64, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "path has no parent directory")
    })?;
    DirBuilder::new().recursive(true).mode(0o700).create(parent)?;
    let count = WRITE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("tmp");
    let temp_path = parent.join(format!(".{file_name}.tmp.{node}.{count}"));

    let write_res = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut file = create_private(&temp_path)?;
        file.write_all(bytes)?;
        crate::registry::step();
        std::fs::rename(&temp_path, path)?;
        Ok(())
    })();

    if write_res.is_err() {
        crate::registry::step();
        let _ = std::fs::remove_file(&temp_path);
    }
    write_res
}

/// Remove the schema temporaries `.<record>.tmp.<node>.<count>` that the dead `node` left.
pub(crate) fn remove_temporaries_of(directory: &Path, node: u64) -> Result<(), String> {
    let marker = format!(".tmp.{node}.");
    for record in entries_of(&schema_dir_in(directory))? {
        let leftover = record
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with('.') && name.contains(&marker));
        if leftover {
            remove_file_if_present(&record.path())?;
        }
    }
    Ok(())
}

/// The schema directory of the domain in `directory`.
fn schema_dir_in(directory: &Path) -> PathBuf {
    directory.join("schemas")
}

/// The filename prefix of every schema record of `topic`: `<md5(topic)>_`.
fn topic_prefix(topic: &str) -> String {
    format!("{}_", hypha_msgdef::md5::md5_hex(topic.as_bytes()))
}

/// The record path of a topic and schema hash in the domain in `directory`.
pub(crate) fn record_path_in(directory: &Path, topic: &str, schema_hash: u64) -> PathBuf {
    schema_dir_in(directory).join(format!("{}{schema_hash:016x}", topic_prefix(topic)))
}

/// Computes the content-addressed file path for a topic and schema hash.
///
/// # Errors
/// Returns [`PortError`] when the domain cannot be used.
pub fn schema_file_path(topic: &str, schema_hash: u64) -> Result<PathBuf, PortError> {
    Ok(record_path_in(crate::domain::directory()?, topic, schema_hash))
}

/// Removes the record of `stream` in the domain in `directory`. The caller holds the
/// registry lock.
fn remove_record_in(directory: &Path, stream: &Stream) -> Result<(), String> {
    let record = record_path_in(directory, &stream.topic, stream.schema_hash);
    remove_file_if_present(&record)
}

/// Removes the record of `stream` in the domain of the locked `registry`: a reclaim of a
/// dead node's ports does it with the stream it removes.
pub(crate) fn remove_record_locked(registry: &Registry, stream: &Stream) -> Result<(), String> {
    remove_record_in(registry.directory(), stream)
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

/// Removes the record of `stream` in the domain in `directory`, whose control segment a
/// probe found gone: the record of an endpoint whose process died, once a node start
/// reclaimed its ports and the stream went with them. Checked again under the lock, so a
/// stream created meanwhile keeps it.
pub(crate) fn remove_orphan_record_in(directory: &Path, stream: &Stream) -> Result<(), String> {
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
    let Ok(entries) = std::fs::read_dir(schema_dir_in(directory)) else {
        return Vec::new();
    };
    let prefix = topic_prefix(topic);
    let mut streams = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(digits) = name.to_str().and_then(|text| text.strip_prefix(&prefix)) else {
            continue;
        };
        let is_hash = digits.len() == 16
            && digits.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        let Some(schema_hash) = is_hash.then(|| u64::from_str_radix(digits, 16).ok()).flatten()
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
        if hypha_wire::schema_hash_from_md5(record.md5()) != Some(schema_hash) {
            INVALID_RECORDS.fetch_add(1, Ordering::Relaxed);
            continue;
        }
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
        // COVERAGE: the checks of `write_schema_record` (a type name, a valid MD5, a
        // definition, a record within the limit that fits the buffer) have all passed above,
        // and the buffer is the size of the frame, so it cannot refuse; the arms only turn
        // its error type into a port error.
        .map_err(|cause| match cause {
            hypha_wire::schema_record::SchemaRecordError::OversizedRecord => {
                PortError::TooLarge { requested, limit: SCHEMA_MAX_PAYLOAD }
            }
            _ => PortError::InvalidTopic,
        })?;
    frame.truncate(frame_size);
    Ok(frame)
}

/// Validate and build the schema record bytes for `spec` before creating a stream or port
/// (#778). Returns `Ok(None)` when `spec` names no MD5.
pub(crate) fn prepare_schema_record(spec: &TopicSpec) -> Result<Option<(u64, Vec<u8>)>, PortError> {
    if !spec.has_valid_schema_identity() {
        return Ok(None);
    }
    let frame = if spec.definition.is_empty() { Vec::new() } else { build_schema_frame(spec)? };
    let schema_hash = hypha_wire::schema_hash_from_md5(&spec.md5).ok_or(PortError::InvalidTopic)?;
    Ok(Some((schema_hash, frame)))
}

/// Write a previously prepared schema record for `topic` and `schema_hash`, as `node`.
pub(crate) fn write_prepared_schema(
    node: u64,
    topic: &str,
    schema_hash: u64,
    frame: &[u8],
) -> Result<(), PortError> {
    write_prepared_in(crate::domain::directory()?, node, topic, schema_hash, frame)
}

/// [`write_schema_file`] in the domain in `directory`.
#[cfg(test)]
fn write_schema_file_in(directory: &Path, spec: &TopicSpec) -> Result<(), PortError> {
    let Some((schema_hash, frame)) = prepare_schema_record(spec)? else {
        return Ok(());
    };
    write_prepared_in(directory, 1, &spec.name, schema_hash, &frame)
}

fn write_prepared_in(
    directory: &Path,
    node: u64,
    topic: &str,
    schema_hash: u64,
    frame: &[u8],
) -> Result<(), PortError> {
    let path = record_path_in(directory, topic, schema_hash);
    let write_failed = |err: std::io::Error| {
        log::error!(
            target: "hypha/schema",
            "failed to write schema file at {}: {err:?}",
            path.display()
        );
        PortError::Backend(BACKEND_WRITE_FAILED)
    };
    if frame.is_empty() {
        // Create an empty placeholder only if no record exists yet, so a concurrent empty
        // writer can never clobber a full definition (#768).
        let dir = schema_dir_in(directory);
        DirBuilder::new().recursive(true).mode(0o700).create(&dir).map_err(write_failed)?;
        return match create_private(&path) {
            Ok(_) => Ok(()),
            Err(cause) if cause.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            // COVERAGE: the directory was just made or found, and the create of a file in it
            // fails with another error than "exists" only on a full or read-only volume; no
            // test makes one. The write is refused with the backend code of a failed write.
            Err(cause) => Err(write_failed(cause)),
        };
    }
    if std::fs::metadata(&path).is_ok_and(|metadata| metadata.len() > 0) {
        return Ok(());
    }
    atomic_write_file(&path, node, frame).map_err(write_failed)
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
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                    log::error!(
                        target: "hypha/schema",
                        "failed to read schema file at {}: {err:?}",
                        path.display()
                    );
                    INVALID_RECORDS.fetch_add(1, Ordering::Relaxed);
                    return Ok(None);
                }
                // COVERAGE: the record is renamed or removed by another process between the
                // `exists` above and this read; the lookup then goes on to its next poll.
                Err(_) => {}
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
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use hypha_core::port::stream::Stream;
    use hypha_core::port::{PortError, SchemaSelector, TopicSpec};

    use super::{
        RecordedStream, atomic_write_file, lookup_schema_in, record_path_in, release_schema_in,
        remove_orphan_record_in, topic_records_in, write_schema_file_in,
    };
    use crate::control::Control;
    use crate::registry::{Access, Registry};
    use crate::test_log::{install, logged};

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

    /// A topic with no schema directory has no record; a file of the topic's prefix whose tail
    /// is no schema hash is no record either.
    #[test]
    fn a_listing_leaves_out_what_is_no_record() {
        let directory = domain_directory("listing");
        let spec = spec(DEFINITION);
        std::fs::remove_dir_all(directory.join("schemas")).expect("remove");
        assert!(topic_records_in(&directory, &spec.name).is_empty(), "no directory, no record");
        std::fs::create_dir_all(directory.join("schemas")).expect("create");
        write_schema_file_in(&directory, &spec).expect("write");
        let stray = format!("{}notahash", super::topic_prefix(&spec.name));
        std::fs::write(directory.join("schemas").join(stray), b"x").expect("write");
        assert_eq!(topic_records_in(&directory, &spec.name).len(), 1, "the record alone");
        std::fs::remove_dir_all(directory).expect("remove");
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
        install();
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
        let line = format!("schema file at {} is corrupted", path.display());
        assert!(logged(log::Level::Error, &line), "no line holds '{line}'");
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
        let control = Control::open_or_create(&registry, &stream, true, "t").expect("control");
        let index = control.add_publisher(&registry, 1, 2).expect("publisher");
        drop(registry);
        release_schema_in(&directory, &stream).expect("release");
        assert!(lookup(&directory, &spec).is_some(), "a port keeps the record");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        control.set_publisher_state(&registry, index, crate::layout::PortState::Free);
        drop(registry);
        release_schema_in(&directory, &stream).expect("release");
        assert_eq!(lookup(&directory, &spec), None);
        assert!(!record_path_in(&directory, &stream.topic, stream.schema_hash).exists());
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
        Control::open_or_create(&registry, &stream, true, "t").expect("control");
        drop(registry);
        remove_orphan_record_in(&directory, &stream).expect("orphan");
        assert!(lookup(&directory, &spec).is_some(), "the stream exists");
        let key = crate::control::stream_directory(&directory, &stream.service_name());
        std::fs::remove_dir_all(key).expect("remove stream");
        remove_orphan_record_in(&directory, &stream).expect("orphan");
        assert_eq!(lookup(&directory, &spec), None);
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A file is written whole or not at all: no directory to write in, or a destination
    /// that cannot be replaced, is an error and leaves no temporary file behind.
    #[test]
    fn a_record_file_is_written_whole_or_not_at_all() {
        let directory = domain_directory("atomic");
        let refused = atomic_write_file(std::path::Path::new("/"), 1, b"x").expect_err("no parent");
        assert_eq!(refused.kind(), std::io::ErrorKind::InvalidInput);

        let target = directory.join("schemas").join("record");
        std::fs::create_dir_all(target.join("occupied")).expect("a directory in place of the file");
        let refused = atomic_write_file(&target, 1, b"x");
        assert!(refused.is_err(), "a directory is not replaced by a file");
        let left: Vec<_> = std::fs::read_dir(directory.join("schemas"))
            .expect("list")
            .flatten()
            .map(|entry| entry.file_name())
            .collect();
        assert_eq!(left, [std::ffi::OsString::from("record")], "no temporary file stays");

        std::fs::remove_dir_all(&target).expect("remove");
        atomic_write_file(&target, 1, b"whole").expect("write");
        assert_eq!(std::fs::read(&target).expect("read"), b"whole");
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// Two containers of a domain may each run a process of one pid. The temporary of one that
    /// is writing a record is not touched by the other's write of the same record.
    #[test]
    fn a_write_leaves_the_temporary_of_another_node_of_the_same_pid() {
        let directory = domain_directory("same_pid");
        let target = directory.join("schemas/record");
        super::WRITE_COUNTER.store(0, std::sync::atomic::Ordering::Relaxed);
        let other = directory.join("schemas/.record.tmp.7.0");
        std::fs::write(&other, b"half").expect("the other node's temporary");
        atomic_write_file(&target, 8, b"whole").expect("write");
        assert_eq!(std::fs::read(&other).expect("it stays"), b"half");
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// Removing one stream's record leaves other streams' records intact, and removing a
    /// record already gone is a no-op (flat layout, #767).
    #[test]
    fn removing_one_record_leaves_other_records_intact() {
        let directory = domain_directory("flat_remove");
        let first = spec(DEFINITION);
        let stream = stream_of(&first);
        write_schema_file_in(&directory, &first).expect("write");
        let other = Stream { topic: stream.topic.clone(), schema_hash: stream.schema_hash + 1 };
        let other_record = record_path_in(&directory, &other.topic, other.schema_hash);
        std::fs::write(&other_record, b"").expect("another stream's record");

        super::remove_record_in(&directory, &stream).expect("remove");
        assert!(other_record.exists(), "the other record stays");
        super::remove_record_in(&directory, &stream).expect("a record already gone");
        super::remove_record_in(&directory, &other).expect("remove");
        assert!(!other_record.exists());
        super::remove_record_in(&directory, &other).expect("already gone");
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A control segment that cannot be read counts as a port: the record stays.
    #[test]
    fn a_stream_whose_control_segment_cannot_be_read_keeps_its_record() {
        let directory = domain_directory("unreadable_ctl");
        let spec = spec(DEFINITION);
        let stream = stream_of(&spec);
        write_schema_file_in(&directory, &spec).expect("write");
        let stream_dir = crate::control::stream_directory(&directory, &stream.service_name());
        std::fs::create_dir_all(&stream_dir).expect("create");
        std::fs::write(stream_dir.join("ctl"), b"not a control segment").expect("write");
        release_schema_in(&directory, &stream).expect("release");
        assert!(lookup(&directory, &spec).is_some());
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A file in a topic's directory that is no record's name is not a stream.
    #[test]
    fn a_file_that_is_no_hash_is_not_a_recorded_stream() {
        let directory = domain_directory("foreign_file");
        let spec = spec(DEFINITION);
        write_schema_file_in(&directory, &spec).expect("write");
        let record = record_path_in(&directory, &spec.name, stream_of(&spec).schema_hash);
        std::fs::write(record.with_file_name("readme"), b"x").expect("write");
        let listed = topic_records_in(&directory, &spec.name);
        assert_eq!(listed.len(), 1);
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A record that cannot be built or written is refused with the error that says why.
    #[test]
    fn a_record_that_cannot_be_built_or_written_is_refused() {
        install();
        let directory = domain_directory("refused");
        let mut nameless = spec(DEFINITION);
        nameless.name = "chatter".to_owned();
        assert_eq!(write_schema_file_in(&directory, &nameless), Err(PortError::InvalidTopic));

        let mut huge = spec(DEFINITION);
        huge.definition = "string data\n".repeat(8_000);
        let refused = write_schema_file_in(&directory, &huge);
        assert!(
            matches!(refused, Err(PortError::TooLarge { limit: super::SCHEMA_MAX_PAYLOAD, .. })),
            "{refused:?}"
        );

        let spec = spec(DEFINITION);
        let record = record_path_in(&directory, &spec.name, stream_of(&spec).schema_hash);
        std::fs::remove_dir_all(directory.join("schemas")).expect("remove schemas dir");
        std::fs::write(directory.join("schemas"), b"a file in place of schemas").expect("write");
        assert_eq!(write_schema_file_in(&directory, &spec), Err(PortError::Backend(3)));
        let line = format!("failed to write schema file at {}", record.display());
        assert!(logged(log::Level::Error, &line), "no line holds '{line}'");
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A record whose content names another schema than its file, and one that cannot be
    /// read, are counted and not served.
    #[test]
    fn a_record_that_is_not_what_its_file_says_or_cannot_be_read_is_not_served() {
        install();
        let directory = domain_directory("identity");
        let spec = spec(DEFINITION);
        write_schema_file_in(&directory, &spec).expect("write");
        let bytes = lookup(&directory, &spec).expect("found");
        let stream = stream_of(&spec);
        let misnamed = record_path_in(&directory, &spec.name, stream.schema_hash + 1);
        std::fs::write(&misnamed, &bytes).expect("a record under another hash");
        let before = super::invalid_record_count();
        let wanted = SchemaSelector::Hash(stream.schema_hash + 1);
        let found = lookup_schema_in(&directory, &spec.name, &wanted, Duration::ZERO);
        assert_eq!(found, Ok(None));
        // `topic_records` also rejects misnamed records whose MD5 disagrees with filename (#769).
        let listed = topic_records_in(&directory, &spec.name);
        assert_eq!(listed.len(), 1, "only the matching record is listed");
        assert_eq!(listed[0].schema_hash, stream.schema_hash);
        let line = format!("schema file at {} failed identity verification", misnamed.display());
        assert!(logged(log::Level::Error, &line), "no line holds '{line}'");

        std::fs::remove_file(&misnamed).expect("remove");
        std::fs::create_dir_all(&misnamed).expect("a directory in place of the record");
        let found = lookup_schema_in(&directory, &spec.name, &wanted, Duration::ZERO);
        assert_eq!(found, Ok(None));
        let line = format!("failed to read schema file at {}", misnamed.display());
        assert!(logged(log::Level::Error, &line), "no line holds '{line}'");
        assert!(super::invalid_record_count() >= before + 3);
        std::fs::remove_dir_all(directory).expect("remove");
    }
}
