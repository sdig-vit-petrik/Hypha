//! The native shared-memory transport of hypha on Linux (`docs/design/shm-transport.md`).
//!
//! [`Transport`] is one session of one node. A stream is one topic name and one schema;
//! [`stream_service_name`] names it. Each stream has a control segment with its policy
//! stamp and port tables, and each publisher port a segment of its own: slot masks, one
//! safely-overflowing ring per subscriber slot, and the payload slots. A subscriber maps a
//! publisher's payload read-only. A `WaitSet` sleeps on a futex word in a bell file of its own.
//!
//! The domain lives in `/dev/shm/hypha-<domain>/` (`/dev/shm/hypha/` for the domain
//! without a name). Every change of its tables is made under one `flock`; no lock is taken
//! on the data path. This crate creates no thread and forbids `unsafe`: the mappings and
//! the futex wait are in `hypha_sys`.
//!
//! # Backend error codes
//!
//! [`PortError::Backend`](hypha_core::port::PortError::Backend) carries a code from this
//! crate:
//!
//! | Code | Call that failed | Usual cause |
//! |------|------------------|-------------|
//! | 0 | a file of the domain could not be opened, read, written or mapped | no permission on `/dev/shm`, or it is full |
//! | 20 | the registry lock was held by another process for 2 s | a frozen process of the domain |
//! | 22 | a control or publisher segment is not of this build | another hypha build, or a stale domain: `hypha clean` |
//! | 32 | a `WaitSet`'s bell could not be created, locked or mapped | no file descriptor left, `/dev/shm` full, or the id is bound already |
//! | 34 | a `WaitSet`'s wait failed | an internal kernel failure |
//! | 41 | the dead run of the node's own name could not be reclaimed | `hypha clean` with the domain stopped |
//!
//! Every send wakes the `WaitSet`s of its subscribers. A wildcard subscriber is polled.

#![cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "the transport runs on Linux; elsewhere only its pure parts are tested"
    )
)]
mod layout;
mod masks;
mod ring;

/// The atomics of the lock-free parts, `ring` and `masks`. The loom test
/// (`tests/loom.rs`) compiles those two modules again with loom's atomics in place of
/// these.
mod atomic {
    pub(crate) use core::sync::atomic::{AtomicU64, Ordering};
}

/// Read a lock whose holder panicked: the guarded state stays consistent between steps.
/// The crate's one recovery of a poisoned lock (`docs/rust-style.md`, "Locks").
#[cfg(target_os = "linux")]
pub(crate) fn locked<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(target_os = "linux")]
mod control;
#[cfg(target_os = "linux")]
mod discovery;
#[cfg(target_os = "linux")]
pub mod domain;
#[cfg(target_os = "linux")]
pub mod host_resources;
#[cfg(target_os = "linux")]
mod publisher;
#[cfg(target_os = "linux")]
pub mod qos;
#[cfg(target_os = "linux")]
mod registry;
#[cfg(target_os = "linux")]
mod schema;
#[cfg(target_os = "linux")]
mod segment;
#[cfg(target_os = "linux")]
mod shm_capacity;
#[cfg(target_os = "linux")]
mod subscriber;
#[cfg(target_os = "linux")]
mod transport;
#[cfg(target_os = "linux")]
pub mod waitset;
#[cfg(target_os = "linux")]
mod wake;

#[cfg(all(test, target_os = "linux"))]
mod fault_tests;

pub use hypha_core::port::stream::stream_service_name;

#[cfg(target_os = "linux")]
pub use self::linux::*;

#[cfg(target_os = "linux")]
mod linux {
    pub use crate::discovery::{DiscoveredNode, DiscoveredService, list_nodes};
    pub use crate::domain::MAX_BORROWED_SAMPLES;
    pub use crate::publisher::{Loan, Publisher};
    pub use crate::schema::{
        RecordedStream, invalid_record_count, lookup_schema, schema_file_path, topic_records,
    };
    pub use crate::subscriber::{Sample, Subscriber};
    pub use crate::transport::{GraphWatch, Transport};
    pub use crate::waitset::{
        Dispatcher, EventOutcome, Listener, Progression, StopHandle, Trigger, WaitSet,
    };
    pub use crate::wake::failed_notifications;

    // COVERAGE: these two functions are only evaluated by the compiler, in the `const _`
    // assertions below; no test binary calls them, and a type that is not `Send` or `Sync`
    // fails the build instead.
    /// Holds only for a type the compiler accepts as `Send`.
    const fn assert_send<T: Send>() {}
    /// Holds only for a type the compiler accepts as `Sync`.
    const fn assert_sync<T: Sync>() {}

    // An executor worker serves endpoints created on another thread.
    const _: () = assert_send::<Transport>();
    const _: () = assert_sync::<Transport>();
    const _: () = assert_send::<Publisher>();
    const _: () = assert_send::<Subscriber>();
    const _: () = assert_sync::<Subscriber>();
    const _: () = assert_send::<Loan>();
    const _: () = assert_send::<Sample>();
    const _: () = assert_send::<StopHandle>();
    const _: () = assert_sync::<StopHandle>();
}

#[cfg(all(test, target_os = "linux"))]
mod test_log;
