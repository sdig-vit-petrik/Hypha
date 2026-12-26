//! A gateway node's life: load the manifest, join the bus, build the bridges, bind the
//! routes and run one cycle per `1 / rate_hz` on the framework clock.

use std::time::Duration;

use hypha_fieldbus::Manifest;
use hypha_sdk::lifecycle::{self, Exit, Failure, Outcome, Phase};
use hypha_sdk::{BusNode, CheckId, Freshness, SetLevel, StateLevel, StateReport, WaitSet};

use crate::bridge::{Bridge, BridgeFactory, Pending, bind_pending, collect_health};
use crate::diagnostics::{Diagnostics, LOG_MODULE};
use crate::endpoints::EndpointManager;
use crate::{Cause, Refused};

/// How often the gateway reports its health.
const HEALTH_PERIOD: Duration = Duration::from_secs(1);
/// How long a run lasts while a route waits for its schema, before the gateway asks again.
const BIND_SLICE: Duration = Duration::from_millis(100);

/// One warning of the gateway in the node's log.
fn report(name: &str, reason: &str) {
    hypha_sdk::log::report(
        LOG_MODULE,
        hypha_sdk::log::Level::Warn,
        format_args!("{name}: {reason}"),
    );
}

/// The exit code of `failure` in `phase`, logged with `what` when an error escaped.
fn ended_by(phase: Phase, failure: Failure, what: &str) -> i32 {
    match lifecycle::end(phase, failure, Ok(()), what) {
        Outcome::Exit(exit) => exit.code(),
        // Only a run that ended asks for a restart.
        Outcome::Restart => Exit::Runtime.code(),
    }
}

/// The exit code of a refused bridge or route. A refusal of the bus or the operating system
/// can pass on its own: a supervisor restarts the gateway. Any other is a configuration.
fn refused(phase: Phase, refusal: &Refused) -> i32 {
    let failure = match refusal.cause {
        Cause::Backend => Failure::Exception,
        Cause::Config | Cause::NotReady => Failure::ConfigError,
    };
    ended_by(phase, failure, &refusal.reason)
}

/// Build every bridge of `factories`: each of one kind, and no kind twice.
fn build_bridges(factories: &[BridgeFactory]) -> Result<Vec<Box<dyn Bridge>>, Refused> {
    let mut bridges: Vec<Box<dyn Bridge>> = Vec::with_capacity(factories.len());
    for factory in factories {
        let bridge = factory()?;
        if bridge.kind().is_empty() {
            return Err(Refused::new(Cause::Config, "a bridge returned an empty endpoint kind"));
        }
        if bridges.iter().any(|other| other.kind() == bridge.kind()) {
            let reason = format!("two bridges registered for endpoint kind `{}`", bridge.kind());
            return Err(Refused::new(Cause::Config, reason));
        }
        bridges.push(bridge);
    }
    Ok(bridges)
}

/// What a gateway node reports with: its state, its diagnostics and the checks it declared.
struct Reports {
    state: StateReport,
    diagnostics: Diagnostics,
    /// Each check the gateway reported, by name, with the id its declaration returned.
    declared: Vec<(String, CheckId)>,
}

/// A gateway check that a report did not set for three periods is stale.
const CHECK_SILENCE: Duration = HEALTH_PERIOD.saturating_mul(3);

/// One report of a running gateway: its checks to `~/state`, and its diagnostics.
fn publish_report(
    name: &str,
    node: &BusNode,
    reports: &mut Reports,
    endpoints: &EndpointManager<'_>,
    checks: Vec<crate::health::Check>,
) {
    if !reports.diagnostics.report(endpoints, &checks) {
        report(name, "the diagnostics were not sent");
    }
    let (level, reason) = state_of(&checks);
    if let Err(error) = node.set_state(level, &reason) {
        report(name, &error);
    }
    set_checks(name, node, &mut reports.declared, checks);
    publish_state(name, node, &mut reports.state);
}

/// The state of a gateway with `checks`: degraded by the first check that failed, which the
/// reason names, else ready.
fn state_of(checks: &[crate::health::Check]) -> (StateLevel, String) {
    use crate::health::Level;
    checks
        .iter()
        .find(|check| matches!(check.level, Level::Error | Level::Stale))
        .map_or((StateLevel::Ready, String::new()), |check| {
            (StateLevel::Degraded, format!("{}: {}", check.name, check.message))
        })
}

/// Set the gateway's checks on the node, declaring each name the first time it is reported:
/// a bridge names its checks when it reports them. A `Stale` check of a bridge (its data timed
/// out) is set at `Error`: `STALE` is the framework's verdict on a check not set. A refusal is
/// logged.
fn set_checks(
    name: &str,
    node: &BusNode,
    declared: &mut Vec<(String, CheckId)>,
    checks: Vec<crate::health::Check>,
) {
    use crate::health::Level;
    let silence =
        Freshness::Silence { nanos: i64::try_from(CHECK_SILENCE.as_nanos()).unwrap_or(i64::MAX) };
    for check in checks {
        let known = declared.iter().find(|(known, _)| *known == check.name).map(|(_, id)| *id);
        let id = match known {
            Some(id) => id,
            None => match node.declare_check(&check.name, "gateway health", silence, "") {
                Ok(id) => {
                    declared.push((check.name.clone(), id));
                    id
                }
                Err(error) => {
                    report(name, &error);
                    continue;
                }
            },
        };
        let level = match check.level {
            Level::Ok => SetLevel::Ok,
            Level::Warn => SetLevel::Warn,
            Level::Error | Level::Stale => SetLevel::Error,
        };
        if let Err(error) = node.set_check(id, level, &check.message) {
            report(name, &error);
        }
    }
}

/// Publish the gateway's state on `~/state`. A report that was not sent is logged.
fn publish_state(name: &str, node: &BusNode, state: &mut StateReport) {
    if !state.publish(node) {
        report(name, "the node state was not sent");
    }
}

/// One life of the gateway. `None` when simulated time went back: the caller builds the
/// gateway again in this process.
fn serve_once(
    name: &str,
    manifest_path: &str,
    node_name: &str,
    manifest: &Manifest,
    factories: &[BridgeFactory],
) -> Option<i32> {
    let node = match BusNode::new(node_name) {
        Ok(node) => node,
        Err(error) => return Some(ended_by(Phase::NodeCreation, Failure::Exception, &error)),
    };
    let phase = Phase::Setup;
    let mut endpoints = EndpointManager::new(&node);
    let mut bridges = match build_bridges(factories) {
        Ok(bridges) => bridges,
        Err(refusal) => return Some(refused(phase, &refusal)),
    };
    let mut pending = Vec::new();
    for route in &manifest.routes {
        let kind = &route.endpoint.kind;
        match bridges.iter().position(|bridge| bridge.kind() == kind) {
            Some(bridge) => pending.push(Pending { bridge, route }),
            // Another gateway process may own this route; say so, a typo looks the same.
            None => report(
                name,
                &format!(
                    "route `{}` skipped: no bridge here for endpoint kind `{kind}`",
                    route.name
                ),
            ),
        }
    }
    if pending.is_empty() {
        let what = format!("{manifest_path} has no route for any registered bridge");
        return Some(ended_by(phase, Failure::ConfigError, &what));
    }
    if let Err(refusal) = bind_pending(&mut bridges, &mut endpoints, &mut pending) {
        return Some(refused(phase, &refusal));
    }
    let period = Duration::from_nanos(
        1_000_000_000_u64.checked_div(u64::from(manifest.rate_hz)).unwrap_or(1_000_000_000),
    );
    let timers = WaitSet::new(&node).and_then(|mut waitset| {
        let cycle = waitset.attach_timer(period)?;
        let health = waitset.attach_timer(HEALTH_PERIOD)?;
        let reports = Reports {
            state: node.state_report()?,
            diagnostics: Diagnostics::new(&node)?,
            declared: Vec::new(),
        };
        Ok((waitset, cycle, health, reports))
    });
    let (mut waitset, cycle_timer, health_timer, mut reports) = match timers {
        Ok(timers) => timers,
        Err(error) => return Some(ended_by(phase, Failure::Exception, &error)),
    };
    let phase = Phase::Run;
    // The cycles missed since the last report, so one overrun does not warn for ever.
    let mut missed = 0_u64;
    let checks = collect_health(&endpoints, &mut bridges, 0, &pending);
    publish_report(name, &node, &mut reports, &endpoints, checks);
    let outcome = loop {
        let slice = (!pending.is_empty()).then_some(BIND_SLICE);
        let result = waitset.run_timers(slice, &mut |timer, missed_periods| {
            if timer == cycle_timer {
                missed = missed.saturating_add(missed_periods);
                for bridge in &mut bridges {
                    bridge.cycle(&mut endpoints);
                }
            } else if timer == health_timer {
                let checks = collect_health(&endpoints, &mut bridges, missed, &pending);
                publish_report(name, &node, &mut reports, &endpoints, checks);
                missed = 0;
            }
            Ok(())
        });
        if !result.ok() || !node.ok() || pending.is_empty() {
            if let Some(error) = result.err() {
                report(name, &error);
            }
            break result.ended();
        }
        match bind_pending(&mut bridges, &mut endpoints, &mut pending) {
            Ok(0) => {}
            Ok(_) => {
                let checks = collect_health(&endpoints, &mut bridges, missed, &pending);
                publish_report(name, &node, &mut reports, &endpoints, checks);
                missed = 0;
            }
            Err(refusal) => {
                publish_state(name, &node, &mut reports.state);
                return Some(refused(phase, &refusal));
            }
        }
    };
    publish_state(name, &node, &mut reports.state);
    match outcome {
        Outcome::Exit(exit) => Some(exit.code()),
        Outcome::Restart => None,
    }
}

/// Run a gateway node: `<name> <manifest.toml> [node name]`, with `args` as the process got
/// them, the program first.
///
/// Loads the manifest, joins the bus, builds every bridge of `factories`, binds each route
/// whose `endpoint.kind` a bridge handles, and runs one cycle per `1 / rate_hz` on the
/// framework clock until the node stops. A route whose live schema is not on the bus yet
/// waits until a peer joins. A route of a kind no bridge handles is skipped with one line
/// in the log. Simulated time that goes back ends no process: the node and the bridges are
/// built again from the same manifest.
///
/// Returns the exit code of a node (`hypha_sdk::lifecycle::Exit`): clean after a normal
/// stop, usage for wrong arguments, configuration for a refused manifest, bridge or route,
/// and runtime for a failed run, a failed start of the node, or a refusal of the operating
/// system ([`Cause::Backend`]).
#[must_use]
pub fn run_gateway(args: &[String], name: &str, factories: &[BridgeFactory]) -> i32 {
    let (manifest_path, node_name) = match args {
        [_, manifest] => (manifest, name),
        [_, manifest, node_name] => (manifest, node_name.as_str()),
        _ => {
            eprintln!("usage: {name} <manifest.toml> [node name]");
            return ended_by(Phase::Arguments, Failure::Usage, "");
        }
    };
    if factories.is_empty() {
        return ended_by(Phase::Setup, Failure::ConfigError, "no bridge was registered");
    }
    let manifest = match crate::route::load_manifest(manifest_path) {
        Ok(manifest) => manifest,
        Err(refusal) => {
            return ended_by(Phase::ConfigurationLoading, Failure::ConfigError, &refusal.reason);
        }
    };
    loop {
        if let Some(code) = serve_once(name, manifest_path, node_name, &manifest, factories) {
            return code;
        }
        report(name, "simulated time went back; starting the gateway again in this process");
    }
}
