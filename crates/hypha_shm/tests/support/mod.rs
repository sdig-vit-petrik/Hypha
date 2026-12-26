//! Helpers shared by the integration tests of this crate.

pub(crate) mod sealed_send;

/// The directory of the stream of `schema_hash` on `topic` in the domain of this process.
#[allow(dead_code, reason = "each test binary uses only some of the shared helpers")]
pub(crate) fn stream_directory(topic: &str, schema_hash: u64) -> std::path::PathBuf {
    let name = hypha_shm::stream_service_name(topic, schema_hash);
    let key = hypha_msgdef::md5::md5_hex(name.as_bytes());
    hypha_shm::domain::directory().expect("the domain").join("streams").join(key)
}

#[allow(dead_code, reason = "each test binary uses only some of the shared helpers")]
pub(crate) mod two_schemas;

/// The log capture of the unit tests: see the file.
#[allow(dead_code, reason = "each test binary uses only some of the shared helpers")]
#[path = "../../src/test_log.rs"]
pub(crate) mod test_log;
