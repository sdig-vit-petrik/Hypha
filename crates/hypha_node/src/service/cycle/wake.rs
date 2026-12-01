//! The wake of a cycle's servers (#456): a request sets a flag that the `WaitSet` holds, and a
//! step on host time polls only a server whose flag is set or that holds a request.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{CycleServer, CycleServices};
use crate::status::Error;

impl CycleServices {
    /// Open the request listener of each server of the bus and return it with the flag the
    /// `WaitSet` sets for it. The flag starts set, so requests queued before the run are
    /// read by the first step.
    pub(crate) fn open_wakes(
        &mut self,
    ) -> Result<Vec<(hypha_iceoryx2::Iox2Listener, Arc<AtomicBool>)>, Error> {
        let mut wakes = Vec::new();
        for server in &mut self.servers {
            let Some(listener) = server.core.open_listener()? else {
                continue;
            };
            let flag = Arc::new(AtomicBool::new(true));
            server.wake = Some(Arc::clone(&flag));
            wakes.push((listener, flag));
        }
        Ok(wakes)
    }
}

impl CycleServer {
    /// Whether a step polls the server: a replay step always; a step on host time when a
    /// request came since the last poll (the wake, which a poll clears) or the server holds
    /// a request, whose client may have left.
    pub(super) fn is_due(&self, replay: bool) -> bool {
        let Some(wake) = self.wake.as_ref().filter(|_| !replay) else {
            return true;
        };
        wake.swap(false, Ordering::AcqRel) || !self.queued.is_empty() || self.core.holds_requests()
    }
}
