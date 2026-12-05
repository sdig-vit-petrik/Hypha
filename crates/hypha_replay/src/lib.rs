//! Simulated time on `/clock`, the replay lockstep and the `/clock` driver of hypha nodes.
//!
//! [`Replay`] is a [`TimelineSource`] of `hypha_node`: a process [`install`]s it before
//! its first node, and its nodes can then follow `/clock`, report their replay progress,
//! step cycles on the epoch grid and drive `/clock` for a simulator. A process without it
//! runs on host time alone. This crate reaches the bus only through the framework
//! endpoints of `hypha_node::timeline`.

#![forbid(unsafe_code)]

mod driver;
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

    fn grid_clock(&self, timer: hypha_core::timer::Timer) -> Result<Box<dyn CycleClock>, Error> {
        Ok(Box::new(grid::GridClock::new(timer)))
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

/// Make [`Replay`] the timeline source of this process. Call it before the first node;
/// see [`hypha_node::timeline::install`].
pub fn install() {
    hypha_node::timeline::install(&Replay);
}

/// Lock `mutex`, taking the value of a poisoned one: a panic elsewhere leaves the
/// progress state as consistent as each field.
fn locked<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
