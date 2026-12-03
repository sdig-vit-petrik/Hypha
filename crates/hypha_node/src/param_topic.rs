//! An endpoint's topic from its `[ports.inputs.<name>]` or `[ports.outputs.<name>]` table.

//!
//! `hypha_param_topic` reads `ports.inputs.<name>.topic` (`HYPHA_PORT_INPUT`) or
//! `ports.outputs.<name>.topic` (`HYPHA_PORT_OUTPUT`). `rule` decides what an unset or
//! empty topic means:
//!
//! | `rule` | No topic | `topic = ""` |
//! |---|---|---|
//! | `HYPHA_PORT_TOPIC_REQUIRED` | `NotAvailable` | `InvalidArgument`, logged |
//! | `HYPHA_PORT_TOPIC_OPTIONAL` | `Ok`, length 0 | `Ok`, length 0 |
//!
//! Length 0 tells the SDK to open a disabled endpoint. A `~/` name is returned as written.
//! An input may name a subscription pattern (`/*/state`, `/robot/**`; a `*` is a whole
//! segment): it follows every topic that matches when it is created (#359). An output names
//! one topic.
//! Returns `TooLarge` when `out_capacity` is too small; `out_len` then holds the length.
//!

use hypha_support::parameters::ParamValue;

use crate::node::HyphaNode;
use crate::status::Error;

/// The port is a subscribing endpoint: its topic is in the `[ports.inputs.<name>]` table.
pub const HYPHA_PORT_INPUT: u32 = 0;
/// The port is a publishing endpoint: its topic is in the `[ports.outputs.<name>]` table.
pub const HYPHA_PORT_OUTPUT: u32 = 1;

/// The topic must be set and non-empty: the endpoint cannot be switched off.
pub const HYPHA_PORT_TOPIC_REQUIRED: u32 = 0;
/// An unset topic or `topic = ""` gives a disabled endpoint.
pub const HYPHA_PORT_TOPIC_OPTIONAL: u32 = 1;

/// What an unset or empty topic means for one endpoint.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TopicRule {
    Required,
    Optional,
}

impl TopicRule {
    fn from_code(code: u32) -> Option<Self> {
        match code {
            HYPHA_PORT_TOPIC_REQUIRED => Some(Self::Required),
            HYPHA_PORT_TOPIC_OPTIONAL => Some(Self::Optional),
            _ => None,
        }
    }
}

/// The table of the parameter file that holds the topics of one port direction.
pub(crate) fn table_of(direction: u32) -> Option<&'static str> {
    match direction {
        HYPHA_PORT_INPUT => Some("inputs"),
        HYPHA_PORT_OUTPUT => Some("outputs"),
        _ => None,
    }
}

/// The topic of the port entry `entry`, or `None` when none is set or it is switched off.
fn resolve_in(
    parameters: &hypha_support::parameters::Parameters,
    entry: &str,
    rule: TopicRule,
    pattern_allowed: bool,
) -> Result<Option<String>, Error> {
    let key = format!("{entry}.topic");
    if parameters.has(entry) {
        return Err(crate::last_error::refuse(
            Error::InvalidArgument,
            &format!("the entry {entry} must be a table with a `topic` key"),
        ));
    }
    let configured = match parameters.value(&key) {
        Some(ParamValue::Text(text)) => Some(text.clone()),
        Some(_) => {
            return Err(crate::last_error::refuse(
                Error::InvalidSchema,
                &format!("the parameter {key} must be a topic name in text"),
            ));
        }
        None => None,
    };
    let switched_off = configured.as_deref() == Some("");
    if switched_off {
        if rule == TopicRule::Required {
            log::error!(target: "hypha", "hypha: the port {entry} is required; {key} must not be empty");
            return Err(Error::InvalidArgument);
        }
        return Ok(None);
    }
    let Some(topic) = configured else {
        return if rule == TopicRule::Optional { Ok(None) } else { Err(Error::NotAvailable) };
    };
    let pattern =
        pattern_allowed && topic.contains('*') && hypha_core::port::is_valid_topic_pattern(&topic);
    if !pattern && !hypha_core::port::is_valid_topic_name(&topic) {
        let too_long = topic.trim_start_matches('/').len() > hypha_core::port::MAX_TOPIC_NAME_BYTES;
        let reason = if too_long {
            format!(": longer than {} bytes after its '/'", hypha_core::port::MAX_TOPIC_NAME_BYTES)
        } else {
            String::new()
        };
        return Err(crate::last_error::refuse(
            Error::InvalidTopic,
            &format!("the topic '{topic}' of {key} is not a valid topic name{reason}"),
        ));
    }
    Ok(Some(topic))
}

/// Whether an optional port in `parameters` is enabled, by the exact rule of [`param_topic`].
/// Returns `InvalidSchema` for a non-text `topic`, `InvalidArgument` for a plain-value entry,
/// `InvalidTopic` for an invalid topic name.
#[cfg(feature = "services")]
pub(crate) fn optional_enabled(
    parameters: &hypha_support::parameters::Parameters,
    direction: u32,
    name: &str,
) -> Result<bool, Error> {
    let table = table_of(direction).ok_or(Error::InvalidArgument)?;
    let entry = format!("ports.{table}.{name}");
    Ok(resolve_in(parameters, &entry, TopicRule::Optional, direction == HYPHA_PORT_INPUT)?
        .is_some())
}

/// The topic of the port `name` of `node`, checked against `rule`. An empty result is a disabled optional port.
///
/// # Errors
/// `InvalidArgument` for an empty name, an unknown direction or rule, or a malformed
/// entry; `NotAvailable` for a required port with no topic; `InvalidTopic` for an
/// invalid topic name, or a pattern of an output port.
pub fn param_topic(
    node: &HyphaNode,
    direction: u32,
    name: &str,
    rule: u32,
) -> Result<String, Error> {
    if name.is_empty() {
        return Err(Error::InvalidArgument);
    }
    let table = table_of(direction).ok_or(Error::InvalidArgument)?;
    let entry = format!("ports.{table}.{name}");
    let rule = TopicRule::from_code(rule).ok_or(Error::InvalidArgument)?;
    let resolved = resolve_in(&node.parameters, &entry, rule, direction == HYPHA_PORT_INPUT)
        .map_err(|err| if err == Error::InvalidSchema { Error::InvalidArgument } else { err })?;
    Ok(resolved.unwrap_or_default())
}
