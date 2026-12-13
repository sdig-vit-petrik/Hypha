//! The core of the fieldbus gateway: route manifests, runtime ROS 1 schemas, and the
//! translation plans between fieldbus datasets and ROS 1 messages.
//!
//! No I/O: the caller reads files and talks to the bus (`hypha_node`, or the gateway in
//! `apps/hypha_gateway`), and the bridges own sockets and fieldbus drivers. The C ABI
//! reaches this crate through `hypha_node::safe`.
//!
//! # Module map
//! - `manifest`: the TOML route manifest and its checks
//! - `schema`: a route's ROS type, from a live stream's schema record
//! - `field`: one dataset field: container, bit range, byte order, scale
//! - `ros`: the ROS 1 side of a plan, compiled from the schema
//! - `plan`: the compiled plan of a route, receive and transmit, the `Fcs32` check, and
//!   the supervision of an outgoing route's bus input by `hypha_cycle`'s supervisor

pub mod error;
pub mod field;
pub mod manifest;
pub mod plan;
pub mod ros;
pub mod schema;

pub use error::{ConfigError, TranslateError};
/// The freshness verdict of [`Health`]: the cycle's own.
pub use hypha_cycle::InputVerdict;
pub use manifest::{Manifest, Route, parse_manifest};
pub use plan::{Health, Plan};
pub use schema::RosSchema;
