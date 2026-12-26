//! The hypha client API: a thin, safe layer over the runtime's safe Rust functions
//! (`hypha_node::safe`), the same functions the C ABI wraps. This crate contains no
//! `unsafe` code.
//!
//! A process must use one SDK: never load the C++ SDK's `libhypha_ffi` and link
//! this crate in the same process.
//!
//! # Writing a node
//!
//! ```no_run
//! use hypha_sdk::BusNode;
//!
//! let bus = BusNode::new("demo_node")?;
//! let mut readings = bus.subscribe_raw("/readings", 1)?;
//!
//! loop {
//!     while let Some(sample) = readings.try_receive()? {
//!         println!("{} bytes", sample.bytes().map_or(0, <[u8]>::len));
//!     }
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Raw receive
//!
//! A raw subscriber owns each received transport sample until it drops it.
//!
//! ```no_run
//! use hypha_sdk::{BusNode, ReceivedSample, SubscriberOptions};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let bus = BusNode::new("loan_node")?;
//! let mut input = bus.subscribe_raw_with_options(
//!     "/camera/image",
//!     SubscriberOptions::default().keeping(2),
//! )?;
//! let sample: Option<ReceivedSample> = input.try_receive()?;
//! if let Some(sample) = sample {
//!     if let Some(payload) = sample.bytes() {
//!         println!("{} bytes", payload.len());
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Waking on a sample
//!
//! ```no_run
//! use hypha_sdk::{BusNode, PublisherOptions, SubscriberOptions};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let bus = BusNode::new("event_node")?;
//! let mut output = bus.publish_raw_configured(
//!     "/scan",
//!     "std_msgs/String",
//!     "example-md5",
//!     "",
//!     PublisherOptions::default(),
//! )?;
//! let mut input = bus.subscribe_raw_with_options(
//!     "/scan",
//!     SubscriberOptions::default().keeping(4),
//! )?;
//!
//! if !output.publish(b"scan") {
//!     eprintln!("the transport refused the sample");
//! }
//! // This subscriber is attached to no WaitSet, so it is read by hand. The
//! // framework creates no thread; nothing drains it behind this loop.
//! while bus.ok() {
//!     if let Some(sample) = input.try_receive()? {
//!         assert_eq!(sample.bytes(), Some(b"scan".as_slice()));
//!         break;
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!

#![forbid(unsafe_code)]

pub(crate) use hypha_node::safe::locked;

/// `hypha clean`: removing the shared memory of the bus domains nobody uses.
pub mod clean {
    pub use hypha_node::clean::{
        CleanOutcome, CleanReport, DomainSelection, KeepReason, KeptDomain, RemovedDomain, clean,
        domain_label, domain_shared_memory,
    };
}
pub mod clock;
/// How a node's lifecycle ends: the exit code of a failed start-up or run, the same as the C++
/// `runNode` gives (#703).
pub mod lifecycle {
    pub use hypha_node::safe::{
        Error as RunError, Exit, Failure, HyphaConfig, LifecyclePhase as Phase, Outcome,
        config_check_unread, lifecycle_end as end,
    };
}
/// The acknowledgement rules of a lockstep `/clock`, shared with the clock driver.
pub use hypha_replay::rules::clock_barrier;
pub(crate) mod ffi;
/// The log engine of the process: one line under a module name, at a level. The engine
/// applies the node's `[log]` settings. [`LogFiles`](log::LogFiles) reads the log file of a node.
pub mod log {
    pub use hypha_node::safe::{
        LogEntry as Entry, LogFiles, LogLevel as Level, log_report as report,
    };
}
mod follow;
pub mod health;
pub mod host_usage;
mod loan;
mod options;
pub mod proc_usage;
mod raw;
pub mod reflect;
pub mod schema;
mod status;
pub mod waitset;

pub use hypha_node::safe::{pool_size, port_bytes};

/// A count, size or time as `f64` for a displayed statistic. Above 2^53 the
/// value rounds; no display needs it exact.
#[must_use]
#[expect(clippy::cast_precision_loss, reason = "a displayed statistic; above 2^53 it rounds")]
pub fn approx_f64(value: u64) -> f64 {
    value as f64
}

/// The operating-system calls a tool needs that only `unsafe` code can make, reached
/// through `hypha_sys` by `hypha_node`.
pub mod sys {
    pub use hypha_node::safe::{
        FilesystemSpace, Policy, Scheduling, filesystem_space, set_scheduling,
    };
    #[cfg(target_os = "linux")]
    pub use hypha_node::safe::{process_cpu_time, set_parent_death_signal};
}

pub use follow::{
    FollowError, Listing, ListingFeed, ListingWork, Refusal, StreamFollower, StreamKey,
    StreamListings, StreamSelector,
};
pub use hypha_node::safe::{CheckId, Freshness, SetLevel, StateLevel};
pub use loan::{
    RawSample, RawSubscriber, ReceiveError, ReceivedSample, SampleIdentity, StreamSubscribeError,
    SubscriberState,
};
pub use options::{PayloadCapacity, PublisherOptions, SubscriberOptions};
pub use raw::{
    BusNode, DiagnosticsReport, GraphWatch, NodeInfo, RawPublisher, StateReport, TopicInfo, domain,
    is_cli_node_name, list_nodes, topic_matches_pattern,
};
pub use schema::{ResolvedSchema, SCHEMA_RETRY_INTERVAL, SchemaError, SchemaIdentityCache};
pub use waitset::{AttachmentId, Delivery, RunResult, StopReason, WaitSet};

/// What a publisher's pool reserves, and how many loans a publisher holds by default.
pub use hypha_node::safe::PUBLISHER_LOANED_SAMPLES as DEFAULT_LOANED_SAMPLES;
pub use hypha_node::safe::codec;
pub use hypha_node::safe::crc32c;
pub use hypha_node::safe::message;
pub use hypha_node::safe::msgdef;
pub use hypha_node::safe::msgdef::md5;
/// The standard message types (`std_msgs`, `geometry_msgs`, ..., `hypha_msgs`).
pub use hypha_node::safe::msgs;
/// The parameter-file loader a node uses: includes, `${NAME}`, duplicate refusal.
pub use hypha_node::safe::parameters;
/// The one stream shape of every topic: the publishers and subscribers a topic admits, the
/// deepest queue a subscriber may ask for, the queue a depth of 0 keeps, the bytes a queue
/// holds in one port and the queue that leaves ([`effective_queue`]), and the most loans.
pub use hypha_node::safe::{
    DEFAULT_QUEUE, MAX_LOANED_SAMPLES, MAX_PUBLISHERS, MAX_QUEUE, MAX_QUEUE_BYTES, MAX_SUBSCRIBERS,
    effective_queue,
};
pub use hypha_node::safe::{PoolSize, PortBytes};
pub use hypha_node::safe::{RosDuration, RosTime};
pub use hypha_node::safe::{is_valid_md5, schema_hash_from_md5};
