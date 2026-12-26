//! The schema record of a stream: the file `schema` in the stream's directory.
//!
//! The first endpoint that gives a definition writes it, by a rename under the registry
//! lock, so a reader finds a whole record or none. The record goes with the directory, when
//! the last port of the stream goes. A writer places its port first, so the directory stays
//! while it writes.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use hypha_core::port::stream::Stream;
use hypha_core::port::{PortError, TopicSpec};
use hypha_wire::schema_record::{
    MAX_SCHEMA_RECORD_LEN, parse_schema_record, schema_record_frame_len, write_schema_record,
};

use crate::control::stream_directory;
use crate::registry::{Access, Registry, create_private};

/// The largest schema record, frame included.
pub(crate) const SCHEMA_MAX_PAYLOAD: usize = MAX_SCHEMA_RECORD_LEN;

/// Backend code of a schema record that cannot be written.
const BACKEND_WRITE_FAILED: u32 = 3;

/// The name of a record being written. It exists only inside a call that holds the registry
/// write lock, so a reclaim, which holds it too, removes the one a crash left.
pub(crate) const TEMPORARY: &str = "schema.new";

/// The message type of a stream, as its schema record names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSchema {
    /// ROS-compatible message type name.
    pub data_type: String,
    /// 32-character hexadecimal MD5 digest.
    pub md5: String,
    /// Full ROS message definition.
    pub definition: String,
}

/// The record path of `stream` in the domain in `directory`.
pub(crate) fn record_path(directory: &Path, stream: &Stream) -> PathBuf {
    stream_directory(directory, &stream.service_name()).join("schema")
}

/// The record of `stream` in the domain in `directory`, or `None` when the stream does not
/// exist or no endpoint of it gave a definition. A record that is damaged, or that names
/// another schema, is logged and not served.
pub(crate) fn read_record(directory: &Path, stream: &Stream) -> Option<ResolvedSchema> {
    let path = record_path(directory, stream);
    let refused = |what: &str| {
        log::error!(target: "hypha/schema", "schema file at {} {what}", path.display());
        None
    };
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => return None,
        Err(cause) => return refused(&format!("cannot be read: {cause}")),
    };
    match parse_schema_record(&bytes) {
        Ok(record)
            if hypha_wire::schema_hash_from_md5(record.md5()) == Some(stream.schema_hash) =>
        {
            Some(ResolvedSchema {
                data_type: record.data_type().to_owned(),
                md5: record.md5().to_owned(),
                definition: record.definition().to_owned(),
            })
        }
        Ok(record) => refused(&format!("names another schema, {}", record.md5())),
        Err(cause) => refused(&format!("is corrupted: {cause}")),
    }
}

/// The bytes of the schema record of `spec`, which gives a definition.
fn build_schema_frame(spec: &TopicSpec) -> Result<Vec<u8>, PortError> {
    if !spec.has_valid_public_name() || !spec.has_valid_schema_identity() {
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

/// The schema record of `spec`, checked before its stream or port exists (#778). `None` when
/// `spec` gives no definition.
pub(crate) fn prepare_record(spec: &TopicSpec) -> Result<Option<Vec<u8>>, PortError> {
    (!spec.definition.is_empty()).then(|| build_schema_frame(spec)).transpose()
}

/// Write the prepared `record` of `stream`, which has a port of the caller, in the domain in
/// `directory`. A stream that has a record keeps it.
pub(crate) fn write_record(
    directory: &Path,
    stream: &Stream,
    record: &[u8],
) -> Result<(), PortError> {
    let path = record_path(directory, stream);
    if path.exists() {
        return Ok(());
    }
    let _registry = Registry::lock(directory, Access::Write)?;
    place(&path, record).map_err(|cause| {
        log::error!(target: "hypha/schema",
            "failed to write schema file at {}: {cause}", path.display());
        PortError::Backend(BACKEND_WRITE_FAILED)
    })
}

/// Write `record` beside `path` and rename it there. The caller holds the registry lock.
fn place(path: &Path, record: &[u8]) -> std::io::Result<()> {
    let temporary = path.with_file_name(TEMPORARY);
    let _ = std::fs::remove_file(&temporary);
    create_private(&temporary)?.write_all(record)?;
    crate::registry::step();
    std::fs::rename(&temporary, path)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use hypha_core::port::stream::Stream;
    use hypha_core::port::{PortError, TopicSpec};

    use super::{
        ResolvedSchema, TEMPORARY, prepare_record, read_record, record_path, write_record,
    };
    use crate::test_log::{install, logged};

    const DEFINITION: &str = "string data\n";

    /// A domain with the directory of the stream of [`spec`].
    fn domain_directory(label: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("hypha_shm_schema_{label}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let record = record_path(&directory, &stream());
        std::fs::create_dir_all(record.parent().expect("a stream")).expect("create");
        directory
    }

    fn spec() -> TopicSpec {
        let md5 =
            hypha_msgdef::md5::md5_from_definition("std_msgs/String", DEFINITION).expect("md5");
        TopicSpec::new("/chatter")
            .with_type("std_msgs/String")
            .with_md5(&md5)
            .with_definition(DEFINITION)
    }

    fn stream() -> Stream {
        Stream::of(&spec()).expect("stream")
    }

    fn write(directory: &Path) -> Result<(), PortError> {
        let record = prepare_record(&spec()).expect("a good spec").expect("a definition");
        write_record(directory, &stream(), &record)
    }

    /// The first record of a stream stays, and a temporary that a crash left is no obstacle.
    #[test]
    fn a_written_record_is_read_back_and_kept() {
        let directory = domain_directory("write");
        assert_eq!(read_record(&directory, &stream()), None, "no endpoint gave a definition");
        let temporary = record_path(&directory, &stream()).with_file_name(TEMPORARY);
        std::fs::write(&temporary, b"half").expect("what a killed writer left");
        write(&directory).expect("write");
        assert!(!temporary.exists());
        let found = ResolvedSchema {
            data_type: "std_msgs/String".to_owned(),
            md5: spec().md5,
            definition: DEFINITION.to_owned(),
        };
        assert_eq!(read_record(&directory, &stream()), Some(found.clone()));
        write_record(&directory, &stream(), b"a later one").expect("nothing to write");
        assert_eq!(read_record(&directory, &stream()), Some(found));
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A record that is damaged, names another schema than its stream, or cannot be read is
    /// not served, and the line says why.
    #[test]
    fn a_record_that_is_not_the_streams_is_not_served() {
        install();
        let directory = domain_directory("refused");
        write(&directory).expect("write");
        let path = record_path(&directory, &stream());
        let good = std::fs::read(&path).expect("read");

        let other = Stream { schema_hash: stream().schema_hash + 1, ..stream() };
        let misplaced = record_path(&directory, &other);
        std::fs::create_dir_all(misplaced.parent().expect("a stream")).expect("create");
        std::fs::write(&misplaced, &good).expect("the record of another stream");
        let unreadable = Stream { schema_hash: stream().schema_hash + 2, ..stream() };
        std::fs::create_dir_all(record_path(&directory, &unreadable)).expect("a directory");
        std::fs::write(&path, b"not a record").expect("damage");

        for (stream, what) in [
            (other, "names another schema"),
            (unreadable, "cannot be read"),
            (stream(), "is corrupted"),
        ] {
            assert_eq!(read_record(&directory, &stream), None, "{what}");
            let path = record_path(&directory, &stream);
            let line = format!("schema file at {} {what}", path.display());
            assert!(logged(log::Level::Error, &line), "no line holds '{line}'");
        }
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A record that cannot be built or written is refused with the error that says why.
    #[test]
    fn a_record_that_cannot_be_built_or_written_is_refused() {
        install();
        assert_eq!(prepare_record(&spec().with_definition("")), Ok(None));
        let mut nameless = spec();
        nameless.name = "chatter".to_owned();
        assert_eq!(prepare_record(&nameless), Err(PortError::InvalidTopic));
        let refused = prepare_record(&spec().with_definition(&DEFINITION.repeat(8_000)));
        assert!(
            matches!(refused, Err(PortError::TooLarge { limit: super::SCHEMA_MAX_PAYLOAD, .. })),
            "{refused:?}"
        );

        let directory = domain_directory("unwritable");
        let path = record_path(&directory, &stream());
        std::fs::remove_dir_all(path.parent().expect("a stream")).expect("no stream directory");
        assert_eq!(write(&directory), Err(PortError::Backend(3)));
        let line = format!("failed to write schema file at {}", path.display());
        assert!(logged(log::Level::Error, &line), "no line holds '{line}'");
        std::fs::remove_dir_all(directory).expect("remove");
    }
}
