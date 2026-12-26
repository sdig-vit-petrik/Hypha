//! What makes the gateway diagnosable: one `diagnostic_msgs/DiagnosticStatus` per open
//! route and per health check on `~/diagnostics`, and one log line per route for the
//! inputs it refused since the last report.
//!
//! The array is built and sent only while the topic has a subscriber. The counters are
//! always kept, so a subscriber that joins later reads the totals since the start.

use hypha_fieldbus::manifest::{Direction, EndpointParam};
use hypha_fieldbus::{InputVerdict, Route, TranslateError};
use hypha_sdk::msgs::diagnostic_msgs::{DiagnosticStatus, KeyValue};
use hypha_sdk::{BusNode, DiagnosticsReport, log};

use crate::endpoints::{EndpointManager, Refusal, RouteReport};
use crate::health::{Check, Level};

/// The module name of the gateway's log lines.
pub const LOG_MODULE: &str = "gateway";

/// What a refusal of `route` was, in words: the sizes, the field or the two CRC values.
#[must_use]
pub fn describe(refusal: Refusal, route: &Route) -> String {
    let translation = |what: &str, error: TranslateError| match error {
        TranslateError::OutOfRange { field } => match route.fields.get(field) {
            Some(named) => format!("{what}: field `{}` is out of range", named.msg),
            None => format!("{what}: {error}"),
        },
        _ => format!("{what}: {error}"),
    };
    match refusal {
        Refusal::Crc(crc) => format!(
            "CRC mismatch: computed 0x{:08x}, received 0x{:08x}",
            crc.computed, crc.received
        ),
        Refusal::Dataset(error) => translation("dataset", error),
        Refusal::Message(error) => translation("bus message", error),
        Refusal::Receive => "the bus message could not be read".to_owned(),
        Refusal::Publish => "the bus did not take the message".to_owned(),
        Refusal::Fieldbus => "the bridge refused an input of its fieldbus side".to_owned(),
    }
}

/// The fieldbus end of `route` as a hardware id: its kind and its parameters.
fn hardware_id(route: &Route) -> String {
    let mut id = route.endpoint.kind.clone();
    for (key, value) in &route.endpoint.params {
        let value = match value {
            EndpointParam::String(text) => text.clone(),
            EndpointParam::Integer(number) => number.to_string(),
            EndpointParam::Float(number) => number.to_string(),
            EndpointParam::Bool(flag) => flag.to_string(),
        };
        id.push(' ');
        id.push_str(key);
        id.push('=');
        id.push_str(&value);
    }
    id
}

fn pair(key: &str, value: impl ToString) -> KeyValue {
    KeyValue { key: key.to_owned(), value: value.to_string() }
}

/// The status of one route on `node`. `recent` is the inputs it refused since the last
/// report, and `now_nanos` the time on the scheduling clock.
///
/// The level is `STALE` for a silent or stagnant bus input, `WARN` while an outgoing
/// route waits for its first message or the route refused an input since the last
/// report, and `OK` otherwise.
#[must_use]
pub fn route_status(
    node: &str,
    report: &RouteReport<'_>,
    recent: u64,
    now_nanos: i64,
) -> DiagnosticStatus {
    let route = report.route;
    let last = report.refusals.last;
    let (level, message) = match report.input {
        Some(input) if input.verdict == InputVerdict::Stale => {
            (DiagnosticStatus::STALE, "the bus input is silent".to_owned())
        }
        Some(input) if input.stagnant => {
            (DiagnosticStatus::STALE, "the alive field does not change".to_owned())
        }
        input => match last {
            Some((refusal, _)) if recent > 0 => (
                DiagnosticStatus::WARN,
                format!("refused {recent} since the last report; {}", describe(refusal, route)),
            ),
            _ if input.is_some_and(|input| input.verdict == InputVerdict::NeverArrived) => {
                (DiagnosticStatus::WARN, "waiting for a bus message".to_owned())
            }
            _ => (DiagnosticStatus::OK, "ok".to_owned()),
        },
    };
    let direction = match route.direction {
        Direction::In => "in",
        Direction::Out => "out",
    };
    let mut values = vec![
        pair("direction", direction),
        pair("topic", &route.shm_topic),
        pair("forwarded", report.counters.forwarded),
        pair("received", report.counters.received),
        pair("stale", report.counters.stale),
        pair("refused", report.counters.refused),
        pair("refused_size", report.refusals.size),
        pair("refused_crc", report.refusals.crc),
        pair("refused_range", report.refusals.range),
        pair("refused_malformed", report.refusals.malformed),
        pair("refused_bus", report.refusals.bus),
        pair("refused_fieldbus", report.refusals.fieldbus),
    ];
    if let Some((refusal, at_nanos)) = last {
        values.push(pair("last_refusal", describe(refusal, route)));
        let age_ms = now_nanos.saturating_sub(at_nanos).checked_div(1_000_000).unwrap_or(0);
        values.push(pair("last_refusal_age_ms", age_ms));
        if let Refusal::Crc(crc) = refusal {
            values.push(pair("crc_computed", format!("0x{:08x}", crc.computed)));
            values.push(pair("crc_received", format!("0x{:08x}", crc.received)));
        }
    }
    DiagnosticStatus {
        level,
        name: format!("{node}: route {}", route.name),
        message,
        hardware_id: hardware_id(route),
        values,
    }
}

/// A health check of the gateway as a status: the checks of `~/state`, by the same names.
#[must_use]
pub fn check_status(node: &str, check: &Check) -> DiagnosticStatus {
    let level = match check.level {
        Level::Ok => DiagnosticStatus::OK,
        Level::Warn => DiagnosticStatus::WARN,
        Level::Error => DiagnosticStatus::ERROR,
        Level::Stale => DiagnosticStatus::STALE,
    };
    DiagnosticStatus {
        level,
        name: format!("{node}: {}", check.name),
        message: check.message.clone(),
        hardware_id: String::new(),
        values: Vec::new(),
    }
}

/// The diagnostics of a gateway node: its publisher, and the refusals already logged.
pub struct Diagnostics {
    report: DiagnosticsReport,
    node: String,
    /// The refusals of each route at the last report, by route id.
    reported: Vec<u64>,
}

impl Diagnostics {
    /// The diagnostics of `node`, on its `~/diagnostics`.
    ///
    /// # Errors
    /// A message when the bus refuses the publisher.
    pub fn new(node: &BusNode) -> Result<Self, String> {
        Ok(Self {
            report: node.diagnostics_report()?,
            node: node.name().to_owned(),
            reported: Vec::new(),
        })
    }

    /// The inputs each route refused since the last call, with the route's report. One
    /// warning is logged for each route that refused any: a faulty peer at any rate gives
    /// one line per report.
    fn recent<'bus>(
        &mut self,
        endpoints: &'bus EndpointManager<'_>,
    ) -> Vec<(RouteReport<'bus>, u64)> {
        endpoints
            .reports()
            .map(|report| {
                if self.reported.len() <= report.id {
                    self.reported.resize(report.id.saturating_add(1), 0);
                }
                let total = report.counters.refused;
                let recent = self
                    .reported
                    .get_mut(report.id)
                    .map_or(0, |seen| total.saturating_sub(std::mem::replace(seen, total)));
                if let (Some((refusal, _)), true) = (report.refusals.last, recent > 0) {
                    let refusals = report.refusals;
                    log::report(
                        LOG_MODULE,
                        log::Level::Warn,
                        format_args!(
                            "route `{}`: refused {recent} since the last report \
                             (size={} crc={} range={} malformed={} bus={} fieldbus={} in all); \
                             last: {}",
                            report.route.name,
                            refusals.size,
                            refusals.crc,
                            refusals.range,
                            refusals.malformed,
                            refusals.bus,
                            refusals.fieldbus,
                            describe(refusal, report.route),
                        ),
                    );
                }
                (report, recent)
            })
            .collect()
    }

    /// One report: log the new refusals of each route, and publish the status of every
    /// route and of each of `checks` when the topic has a subscriber. Whether nothing
    /// was refused by the transport.
    #[must_use]
    pub fn report(&mut self, endpoints: &EndpointManager<'_>, checks: &[Check]) -> bool {
        let routes = self.recent(endpoints);
        if !self.report.wanted() {
            return true;
        }
        let now_nanos = hypha_sdk::clock::scheduling_now_nanos();
        let status = checks
            .iter()
            .map(|check| check_status(&self.node, check))
            .chain(
                routes
                    .iter()
                    .map(|(report, recent)| route_status(&self.node, report, *recent, now_nanos)),
            )
            .collect();
        self.report.publish(status)
    }
}
