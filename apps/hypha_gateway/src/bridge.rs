//! What every bridge shares: the transport-agnostic [`Bridge`] trait, the routes that wait
//! for their schema, and the checks a gateway reports to `~/state`.

use hypha_fieldbus::Route;

use crate::endpoints::{EndpointManager, RouteId};
use crate::health::{Check, Level};
use crate::{Cause, Refused};

/// The longest name of a reported check, in bytes.
const MAX_CHECK_NAME_LEN: usize = 128;
/// The most checks one report holds.
const MAX_REPORTED_CHECKS: usize = 64;

/// The fieldbus side of the routes of one `endpoint.kind`. Implement it for any transport.
/// One thread calls it, and each call gets the endpoint manager for its duration.
pub trait Bridge {
    /// The `endpoint.kind` this bridge handles, such as `udp`. Routes of that kind go here.
    fn kind(&self) -> &str;

    /// Open the fieldbus side of `route` and add it to `endpoints`.
    ///
    /// # Errors
    /// [`Cause::NotReady`] while the route's schema is not on the bus: the gateway asks
    /// again. Any other cause ends the gateway.
    fn add(
        &mut self,
        endpoints: &mut EndpointManager<'_>,
        route: &Route,
    ) -> Result<RouteId, Refused>;

    /// Close the fieldbus side of a route and remove it. False for an unknown id.
    fn remove(&mut self, endpoints: &mut EndpointManager<'_>, id: RouteId) -> bool;

    /// One cycle: fieldbus input to the bus, then bus input to the fieldbus. It must not
    /// block: a bridge over a blocking stack runs its own I/O thread.
    fn cycle(&mut self, endpoints: &mut EndpointManager<'_>);

    /// The bridge's health now: its link, its stack, its recent errors. Called off the
    /// cycle, about once a second.
    fn health(&mut self) -> Check;
}

/// Builds one bridge. The gateway calls it once per life: again after simulated time went
/// back.
pub type BridgeFactory = Box<dyn Fn() -> Result<Box<dyn Bridge>, Refused>>;

/// A route that waits for a peer to publish its schema, and the bridge that takes it.
#[derive(Debug, Clone, Copy)]
pub struct Pending<'manifest> {
    /// The bridge's place among the gateway's bridges.
    pub bridge: usize,
    /// The route.
    pub route: &'manifest Route,
}

/// Try to add each route of `pending` to its bridge. A route whose schema is not on the bus
/// yet stays in `pending`. Returns the number of routes newly bound.
///
/// # Errors
/// The first refusal that is not [`Cause::NotReady`].
pub fn bind_pending(
    bridges: &mut [Box<dyn Bridge>],
    endpoints: &mut EndpointManager<'_>,
    pending: &mut Vec<Pending<'_>>,
) -> Result<usize, Refused> {
    let mut bound = 0_usize;
    let mut refusal = None;
    pending.retain(|item| {
        if refusal.is_some() {
            return true;
        }
        let Some(bridge) = bridges.get_mut(item.bridge) else {
            return false;
        };
        match bridge.add(endpoints, item.route) {
            Ok(_) => {
                bound = bound.saturating_add(1);
                false
            }
            Err(refused) => {
                if refused.cause != Cause::NotReady {
                    refusal = Some(refused);
                }
                true
            }
        }
    });
    refusal.map_or(Ok(bound), Err)
}

/// The checks a gateway reports: the routes' supervision, the cycle's overruns, the routes
/// that wait for a schema, and one check per bridge. `missed_cycles` counts the cycles
/// missed since the last report.
pub fn collect_health(
    endpoints: &EndpointManager<'_>,
    bridges: &mut [Box<dyn Bridge>],
    missed_cycles: u64,
    pending: &[Pending<'_>],
) -> Vec<Check> {
    let mut checks = vec![endpoints.supervision_health()];
    checks.push(if missed_cycles == 0 {
        Check::new("gateway/cycle", Level::Ok, "ok (missed=0)")
    } else {
        Check::new("gateway/cycle", Level::Warn, format!("overrun (missed={missed_cycles})"))
    });
    if !pending.is_empty() {
        let names: Vec<&str> = pending.iter().map(|item| item.route.name.as_str()).collect();
        let message = format!("awaiting schema: {}", names.join(", "));
        checks.push(Check::new("gateway/pending", Level::Warn, message));
    }
    for bridge in bridges {
        if checks.len() >= MAX_REPORTED_CHECKS {
            break;
        }
        let mut check = bridge.health();
        if check.name.is_empty() {
            check.name = format!("bridge/{}", bridge.kind());
        }
        if check.name.len() > MAX_CHECK_NAME_LEN {
            let end = (0..=MAX_CHECK_NAME_LEN)
                .rev()
                .find(|&at| check.name.is_char_boundary(at))
                .unwrap_or(0);
            check.name.truncate(end);
        }
        checks.push(check);
    }
    checks
}
