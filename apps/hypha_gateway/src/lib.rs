//! The fieldbus gateway core in Rust (#847), over the Rust SDK and `hypha_fieldbus`.
//!
//! Every translation rule is in `hypha_fieldbus`. This crate does the file and bus I/O
//! of a gateway node and keeps the state of its routes.
//!
//! # Module map
//! - `route`: the manifest file, a route's live schema, and its compiled plan
//! - `endpoints`: one bus endpoint and one plan per route, with its counters
//! - `params`: the strict reader of a route's `[routes.endpoint]` parameters
//! - `health`: one check of the gateway's health report
//! - `bridge`: the `Bridge` trait, the routes that wait for a schema, the health report
//! - `run`: a gateway node's life, `run_gateway`
//! - `diagnostics`: the route statuses on `~/diagnostics` and the log of refused inputs
//! - `plugin`: the C boundary, `include/hypha_gateway/plugin.h`
//! - `udp`, `trdp`, `can`: the built-in bridges; TRDP and CANopen run over a driver trait

pub mod bridge;
pub mod can;
pub mod diagnostics;
pub mod endpoints;
pub mod health;
pub mod params;
#[expect(unsafe_code, reason = "the C boundary turns raw pointers from C into Rust values")]
pub mod plugin;
pub mod route;
pub mod run;
pub mod trdp;
pub mod udp;

use std::fmt;

/// Why the gateway refused a manifest, a route or an endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// The manifest or the route is wrong. A restart does not help.
    Config,
    /// No live stream has opened the route's topic yet. The route waits.
    NotReady,
    /// The bus or the operating system refused. A restart may help.
    Backend,
}

/// A refusal: its cause and the reason, which names the route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    /// What kind of refusal this is.
    pub cause: Cause,
    /// The reason, for the log.
    pub reason: String,
}

impl Refused {
    /// A refusal of `cause` with `reason`.
    pub fn new(cause: Cause, reason: impl Into<String>) -> Self {
        Self { cause, reason: reason.into() }
    }

    /// A refusal of `route`: "route `name`: reason".
    #[must_use]
    pub fn of_route(route: &hypha_fieldbus::Route, cause: Cause, reason: &str) -> Self {
        Self::new(cause, format!("route `{}`: {reason}", route.name))
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.reason)
    }
}

impl std::error::Error for Refused {}
