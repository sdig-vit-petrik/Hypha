//! The SOVD diagnostics server of hypha (#822): the fault memory of a vehicle, kept across
//! power-off, and read and cleared by a technician over HTTP.
//!
//! The rules are in `docs/tools/diagnostics.md`. This crate holds the fault engine and its file; the server
//! process reads node reports from the bus and adds no work to the data path (FSR-22).

pub mod api;
mod configurations;
pub mod data;
pub mod fault;
mod http;
pub mod json;
pub mod logs;
pub mod memory;
pub mod observe;
pub mod parameters;
pub mod server;
pub mod system;
pub mod version;
