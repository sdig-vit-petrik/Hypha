//! The shared-memory transport this build runs on: the native `hypha_shm` on Linux,
//! `hypha_iceoryx2` on other systems. The rest of the crate names the backend only here.

#[cfg(target_os = "linux")]
pub(crate) use hypha_shm::{
    GraphWatch, Listener, Loan, MAX_BORROWED_SAMPLES, Publisher, Sample, Subscriber, Transport,
    domain, failed_notifications, host_resources, invalid_record_count, list_nodes, qos, waitset,
};

/// The paths every process of a domain must share, for messages that name them.
#[cfg(target_os = "linux")]
pub(crate) const SHARED_PATHS: &str = "/dev/shm is";

/// The paths every process of a domain must share, for messages that name them.
#[cfg(not(target_os = "linux"))]
pub(crate) const SHARED_PATHS: &str = "both /dev/shm and /tmp/iceoryx2 are";

#[cfg(not(target_os = "linux"))]
pub(crate) use hypha_iceoryx2::{
    GraphWatch, Iox2Listener as Listener, Iox2Loan as Loan, Iox2Publisher as Publisher,
    Iox2Sample as Sample, Iox2Subscriber as Subscriber, Iox2Transport as Transport,
    MAX_BORROWED_SAMPLES, domain, failed_notifications, host_resources, invalid_record_count,
    list_nodes, qos,
};

/// The caller-owned `WaitSet` of the backend.
#[cfg(not(target_os = "linux"))]
pub(crate) mod waitset {
    pub(crate) use hypha_iceoryx2::waitset::{
        Dispatcher, EventOutcome, Iox2WaitSet as WaitSet, Progression, StopHandle, Trigger,
    };
}
