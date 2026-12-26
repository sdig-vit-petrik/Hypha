//! The shared-memory transport this build runs on: the native `hypha_shm`, on Linux and macOS.
//! The rest of the crate names the backend only here.

pub use hypha_shm::ResolvedSchema;
pub(crate) use hypha_shm::{
    GraphWatch, Listener, Loan, MAX_BORROWED_SAMPLES, Publisher, Sample, Steady, Subscriber,
    Transport, domain, host_resources, list_nodes, qos, waitset,
};

/// The paths every process of a domain must share, for messages that name them.
#[cfg(target_os = "linux")]
pub(crate) const SHARED_PATHS: &str = "/dev/shm is";

/// The paths every process of a domain must share, for messages that name them.
#[cfg(target_os = "macos")]
pub(crate) const SHARED_PATHS: &str = "/tmp is";
