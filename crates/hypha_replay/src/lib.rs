//! Simulated time on `/clock`, the replay lockstep and the `/clock` driver of hypha nodes.
//!
//! [`Replay`] is a [`TimelineSource`] of `hypha_node`: a process creates its nodes with
//! [`source`], and they can then follow `/clock`, report their replay progress, step cycles
//! on the epoch grid and drive `/clock` for a simulator. A node created with another source
//! runs on host time alone. This crate reaches the bus only through the framework
//! endpoints of `hypha_node::timeline`.

#![forbid(unsafe_code)]

mod driver;
#[cfg(feature = "testing")]
pub mod executor;
mod grid;
mod progress;
mod restart;
pub mod rules;
mod timeline;

use std::time::Duration;

use hypha_node::cycle::{Cycle, DriverSetup};
use hypha_node::status::Error;
use hypha_node::timeline::{CycleClock, NodeSetup, TimeMode, Timeline, TimelineSource};
use hypha_node::waitset::HyphaWaitSet;

/// The timeline source that follows `/clock`: a node is on simulated time when
/// `HYPHA_USE_SIM_TIME` asks for it, in the lockstep unless `HYPHA_OPEN_LOOP` is set.
pub struct Replay;

impl TimelineSource for Replay {
    fn mode(&self) -> Result<TimeMode, Error> {
        timeline::requested()
    }

    fn open(&self, mode: TimeMode, setup: &NodeSetup<'_>) -> Result<Box<dyn Timeline>, Error> {
        Ok(Box::new(timeline::SimTimeline::open(mode, setup)?))
    }

    fn grid_clock(&self, cadence: hypha_time::Cadence) -> Result<Box<dyn CycleClock>, Error> {
        Ok(Box::new(grid::GridClock::new(cadence)))
    }

    fn driver_clock(
        &self,
        set: &HyphaWaitSet,
        cycle: &Cycle,
        setup: &DriverSetup,
    ) -> Result<(Box<dyn CycleClock>, Duration), Error> {
        let clock = driver::DriverClock::open(set, cycle, setup)?;
        Ok((Box::new(clock), driver::ACK_POLL_INTERVAL))
    }
}

/// The timeline source of a node that follows `/clock` and replays: pass it to
/// `hypha_node::node::node_create`.
#[must_use]
pub fn source() -> &'static dyn TimelineSource {
    &Replay
}

pub(crate) use hypha_core::locked;
