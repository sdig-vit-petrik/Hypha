//! Supervision of one input binding: the silence and stagnation limits, their
//! declaration rules and their attach into the cycle. The silence limit is the
//! binding's only age limit.

use hypha_cycle::SupervisionLimits;
use hypha_cycle::port_limits::{Declared, Port, PortError, supervise};

use super::registration::CycleStep;
use super::state::CycleId;
use super::types::HyphaSupervisionLimits;
use crate::node::HyphaNode;
use crate::status::Error;

/// What one input's supervision binding reads besides the port name and the node's parameter
/// table: the checks the code declares for the port.
///
/// `silence_ms` is required on an enabled input, advisory or not, unless `unsupervised`
/// is set, and refused with it; `silence_ms = 0` is an input with no time limit, as the
/// tag is. `stagnation_ms` is read when `check_stagnation` is set. A limit is 1 ms to one
/// hour. A key the request does not allow and a limit out of range are `InvalidArgument`;
/// a declared limit that is missing is `NotAvailable`.
#[derive(Debug, Clone, Copy)]
pub struct HyphaInputSupervisionRequest {
    /// The port is tagged `unsupervised`: it runs without `silence_ms`.
    pub unsupervised: bool,
    /// The port reads `stagnation_ms` (it has an alive counter).
    pub check_stagnation: bool,
    /// The port reads its topic from the table, so a `topic` key is allowed.
    pub takes_topic: bool,
}

/// Reads and attaches the supervision of `port_name` on binding `binding_index` of
/// `cycle`: the attached limits, `None` when nothing is attached, or a refusal with its reason.
///
/// # Errors
/// The refusal and the text that names its cause.
pub fn cycle_bind_input_supervision(
    set: &crate::waitset::HyphaWaitSet,
    cycle: CycleId,
    session: &HyphaNode,
    request: &HyphaInputSupervisionRequest,
    port_name: &str,
    binding_index: u32,
) -> Result<Option<HyphaSupervisionLimits>, (Error, String)> {
    let cycle = set.cycle(cycle).map_err(|status| (status, String::new()))?;
    let mut registration = cycle.configurable().map_err(|status| (status, String::new()))?;
    let registration: &mut CycleStep = &mut registration;
    let input = registration
        .inputs
        .get(binding_index as usize)
        .ok_or((Error::InvalidArgument, String::new()))?;
    let enabled = input.history.is_some();
    let declared =
        Declared { unsupervised: request.unsupervised, stagnation: request.check_stagnation };
    if port_name.is_empty() {
        return unnamed_port(declared, enabled);
    }
    if let Some(name) = registration.port_names.get_mut(binding_index as usize) {
        port_name.clone_into(name);
    }
    let entry = format!("ports.inputs.{port_name}");
    let port = Port { parameters: &session.parameters, entry: &entry };
    let limits = supervise(port, declared, request.takes_topic, enabled).map_err(refusal)?;
    let has_limit = limits.silence_nanos != 0 || declared.stagnation;
    let attach_limits = has_limit && enabled;
    if !attach_limits {
        return Ok(None);
    }
    // The input exists, is wired and has a nonzero limit: the checks above ensure all three.
    let index = binding_index as usize;
    registration
        .runtime
        .set_supervision(index, limits)
        .map_err(|status| (Error::from(status), String::new()))?;
    Ok(Some(HyphaSupervisionLimits::from(limits)))
}

/// The rule for a port without a table: it reads no key, so an enabled input, advisory
/// or not, has no time limit and must say so with the tag `unsupervised`.
fn unnamed_port(
    declared: Declared,
    enabled: bool,
) -> Result<Option<HyphaSupervisionLimits>, (Error, String)> {
    if declared.stagnation {
        return Err((Error::InvalidArgument, "supervision needs a named port".to_owned()));
    }
    let needs_tag = enabled && !declared.unsupervised;
    if needs_tag {
        return Err((
            Error::InvalidArgument,
            "an input without a table has no time limit and needs the tag hypha::unsupervised"
                .to_owned(),
        ));
    }
    Ok(None)
}

impl From<SupervisionLimits> for HyphaSupervisionLimits {
    /// The port table reads a limit of one hour at most, so it fits an `i64`; a larger
    /// value saturates rather than wraps.
    fn from(limits: SupervisionLimits) -> Self {
        Self {
            silence_nanos: i64::try_from(limits.silence_nanos).unwrap_or(i64::MAX),
            stagnation_nanos: i64::try_from(limits.stagnation_nanos).unwrap_or(i64::MAX),
        }
    }
}

/// The status and the detail text that a refused port table reports.
fn refusal(error: PortError) -> (Error, String) {
    let status = match error {
        PortError::Missing(_) => Error::NotAvailable,
        PortError::Invalid(_) => Error::InvalidArgument,
    };
    (status, error.message().to_owned())
}
