//! The operating-system calls of hypha, each behind a safe function; every `unsafe` one is here.
//!
//! - [`signal`]: the SIGINT and SIGTERM handlers that stop the process's nodes, and the
//!   SIGBUS handler that names a full `/dev/shm`.
//! - [`map_read_only`]: a read-only memory map of a file, for a recording larger than memory.
//! - [`set_parent_death_signal`]: a child that gets a signal when its parent dies.
//! - [`set_scheduling`]: a child's nice value, and on Linux its policy and CPU set (#369).
//! - [`process_lives`]: whether a process exists, for the run a test domain names.
//! - [`shm`]: the shared memory of the native transport `hypha_shm`: mappings, atomic and
//!   slot views, pre-allocation (Linux).
//! - [`poll`]: the timed wait of a `WaitSet` on its wake-up socket (Linux).
//!
//! Only `hypha_node` and `hypha_shm` depend on this crate. Each `unsafe` block does one operation.

mod liveness;
mod map;
#[cfg(target_os = "linux")]
pub mod poll;
mod process;
pub mod shm;
pub mod signal;

pub use liveness::process_lives;
pub use map::{ReadOnlyMap, map_read_only};
#[cfg(target_os = "linux")]
pub use process::set_parent_death_signal;
pub use process::{Policy, Scheduling, set_scheduling};
