//! The native shared-memory transport of hypha on Linux and macOS (`docs/architecture/shm-transport.md`).
//!
//! [`Transport`] is one session of one node. A stream is one topic name and one schema;
//! [`stream_service_name`] names it. Each stream has a control segment with its name and
//! port tables, and each publisher port its chunks: slot chunks of payload slots, and region
//! chunks that hold one safely-overflowing ring and hold bitset per subscriber slot. A port
//! grows by adding a chunk and shrinks by releasing one; mapped memory never moves. A
//! subscriber maps a publisher's slot chunks read-only and its own region alone writable. A
//! `WaitSet` sleeps on a futex word (macOS: `os_sync_wait_on_address`), its slot of the domain's
//! one bell table.
//!
//! The domain lives in `/dev/shm/hypha-<domain>/` (`/dev/shm/hypha/` for the domain
//! without a name); on macOS under `/tmp`, in plain files. A node or an endpoint comes and goes
//! under one `flock`. A send and a receive never wait for that lock, but for one case: a wildcard
//! subscriber takes it to join a stream created after it. This crate creates no thread and
//! forbids `unsafe`: the mappings and the futex wait are in `hypha_sys`.
//!
//! # Backend error codes
//!
//! [`PortError::Backend`](hypha_core::port::PortError::Backend) carries a code from this
//! crate:
//!
//! | Code | Call that failed | Usual cause |
//! |------|------------------|-------------|
//! | 0 | a file of the domain could not be opened, read, written or mapped | no permission on `/dev/shm`, or it is full |
//! | 3 | a schema record could not be written, or the session's steady clock read a time below zero | no permission on `/dev/shm`, or it is full |
//! | 20 | the registry lock was held by another process for 2 s | a frozen process of the domain |
//! | 22 | a control segment or a chunk is not of this build | another hypha build, or a stale domain: `hypha clean` |
//! | 32 | a `WaitSet` or a `GraphWatch` got no bell | 512 bells in the domain, or 256 in the process |
//! | 34 | a `WaitSet`'s wait failed | an internal kernel failure |
//! | 41 | the dead run of the node's own name could not be reclaimed | `hypha clean` with the domain stopped |
//!
//! Every send wakes the `WaitSet`s of its subscribers. A wildcard subscriber is polled.

#![deny(clippy::as_conversions)]

mod layout;
mod masks;
mod ring;

/// The atomics of the lock-free parts, `ring` and `masks`. The loom test
/// (`tests/loom.rs`) compiles those two modules again with loom's atomics in place of
/// these.
mod atomic {
    pub(crate) use core::sync::atomic::{AtomicU64, Ordering};
}

pub(crate) use hypha_core::locked;

mod chunk;
mod control;
mod discovery;
pub mod domain;
pub mod host_resources;
mod publisher;
pub mod qos;
mod registry;
mod schema;
mod shm_capacity;
mod subscriber;
mod transport;
pub mod waitset;
mod wake;

#[cfg(test)]
mod fault_tests;

pub use hypha_core::port::stream::stream_service_name;

pub use crate::discovery::{DiscoveredNode, DiscoveredService, list_nodes};
pub use crate::domain::MAX_BORROWED_SAMPLES;
pub use crate::publisher::{Loan, Publisher};
pub use crate::qos::PortBytes;
pub use crate::schema::{
    RecordedStream, invalid_record_count, lookup_schema, schema_file_path, topic_records,
};
pub use crate::subscriber::{Sample, Subscriber};
pub use crate::transport::{GraphWatch, Steady, Transport};
pub use crate::waitset::{
    Dispatcher, EventOutcome, Listener, Pace, Progression, StopHandle, Trigger, WaitSet,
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

#[cfg(test)]
mod test_log;
