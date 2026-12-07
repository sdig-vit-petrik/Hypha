//! The operating-system calls of hypha, each behind a safe function; every `unsafe` one is here.
//!
//! - [`signal`]: the SIGINT and SIGTERM handlers that stop the process's nodes, and the
//!   SIGBUS handler that names a full `/dev/shm`.
//! - [`map_read_only`]: a read-only memory map of a file, for a recording larger than memory.
//! - [`set_parent_death_signal`]: a child that gets a signal when its parent dies.
//! - [`set_scheduling`]: a child's nice value, and on Linux its policy and CPU set (#369).
//! - [`lock_memory`]: `mlockall` of this process, for a node that must meet no page fault.
//! - [`fail_stop`]: log a broken invariant and abort, the defined safe reaction.
//! - [`process_lives`]: whether a process exists, for the run a test domain names.
//! - [`monotonic_nanos`]: the host's monotonic clock; on Linux `MonotonicTimer`, a
//!   `timerfd` that expires at a time on it.
//! - [`file_status`], [`send_without_waiting`], `open_append_without_waiting` (Linux):
//!   how the console writes standard error without blocking.
//! - [`filesystem_space`]: the free space of `/dev/shm`.
//! - [`open_file_limit`], [`set_open_file_limit`], [`effective_uid`]: what the transport
//!   checks before it opens services.
//! - [`shm`]: the shared memory of the native transport `hypha_shm`: mappings, atomic and
//!   slot views, pre-allocation (Linux).
//! - [`poll`]: the timed wait of a `WaitSet` on its wake-up socket (Linux).
//!
//! `hypha_time`, `hypha_log`, `hypha_iceoryx2`, `hypha_shm` and `hypha_node` depend on this
//! crate. Each `unsafe` block does one operation.

mod clock;
mod file;
mod liveness;
mod map;
#[cfg(target_os = "linux")]
pub mod poll;
mod process;
mod resources;
pub mod shm;
pub mod signal;

#[cfg(target_os = "linux")]
pub use clock::MonotonicTimer;
pub use clock::monotonic_nanos;
#[cfg(target_os = "linux")]
pub use file::open_append_without_waiting;
pub use file::{
    FileIdentity, FileKind, FileStatus, FilesystemSpace, file_status, filesystem_space,
    send_without_waiting,
};
pub use liveness::process_lives;
pub use map::{ReadOnlyMap, map_read_only};
#[cfg(target_os = "linux")]
pub use process::set_parent_death_signal;
pub use process::{Policy, Scheduling, fail_stop, lock_memory, set_scheduling};
pub use resources::{Limit, effective_uid, open_file_limit, set_open_file_limit};
