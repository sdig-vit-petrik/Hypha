//! ROS 1 to hypha migration bridge.
//!
//! The bridge creates same-name routes at runtime from the ROS 1 and hypha graphs.
//! It carries every message body as opaque bytes: none is decoded.

#![deny(unsafe_code)]

pub mod automatic;
mod automatic_runtime;
mod bridged_streams;
mod message;
pub mod publisher_identity;
pub mod ros_graph;
pub mod routing;
mod runtime;

pub mod error;

pub use error::BridgeError;
pub use message::{add_ros_packet_length, strip_ros_packet};
pub use routing::{BridgeMsg, is_latched_topic};
pub use runtime::{BridgeConfig, parse_args, run, run_with_args};
