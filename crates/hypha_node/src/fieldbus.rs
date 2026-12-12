//! The fieldbus gateway's core on a node: a route manifest read from its file, and a
//! route's plan compiled against the schema of a live stream on the bus. The logic is in
//! `hypha_fieldbus`; this module does the file and bus I/O and lends the manifest and the
//! plan to the caller as `hypha_fieldbus` values, which live as long as their handle.

use std::path::Path;

pub use hypha_fieldbus::field::{Endianness, ScalarType};
pub use hypha_fieldbus::manifest::{Direction, EndpointParam, RouteField};
use hypha_fieldbus::{ConfigError, RosSchema, TranslateError};
pub use hypha_fieldbus::{Health, Manifest, Plan, Route};

use crate::last_error::refuse;
use crate::node::HyphaNode;
use crate::status::Error;

/// A loaded route manifest.
#[derive(Debug)]
pub struct HyphaFieldbusManifest {
    manifest: Manifest,
}

/// A route's compiled plan, with the supervision state of its bus input.
#[derive(Debug)]
pub struct HyphaFieldbusPlan {
    plan: Plan,
}

fn config_error(error: &ConfigError) -> Error {
    refuse(Error::InvalidArgument, &format!("fieldbus: {error}"))
}

/// Read and check the manifest at `path`.
///
/// # Errors
/// `NotAvailable` when the file cannot be read, `InvalidArgument` when it is not a valid
/// manifest; the reason is in `last_error`.
pub fn fieldbus_manifest_load(path: &str) -> Result<HyphaFieldbusManifest, Error> {
    let file = Path::new(path);
    let text = std::fs::read_to_string(file)
        .map_err(|error| refuse(Error::NotAvailable, &format!("fieldbus: {path}: {error}")))?;
    let manifest =
        hypha_fieldbus::parse_manifest(&text).map_err(|error| config_error(&error.within(path)))?;
    Ok(HyphaFieldbusManifest { manifest })
}

/// The manifest-wide settings, and the routes, of `manifest`.
#[must_use]
pub const fn fieldbus_manifest_info(manifest: &HyphaFieldbusManifest) -> &Manifest {
    &manifest.manifest
}

/// Route `route` of `manifest`.
///
/// # Errors
/// `InvalidArgument` for an index past the last route.
pub fn fieldbus_route_info(
    manifest: &HyphaFieldbusManifest,
    route: usize,
) -> Result<&Route, Error> {
    manifest.manifest.routes.get(route).ok_or(Error::InvalidArgument)
}

/// Endpoint parameter `param` of route `route` of `manifest`: its key and value.
///
/// # Errors
/// `InvalidArgument` for an index past the last route or parameter.
pub fn fieldbus_endpoint_param_info(
    manifest: &HyphaFieldbusManifest,
    route: usize,
    param: usize,
) -> Result<&(String, EndpointParam), Error> {
    fieldbus_route_info(manifest, route)?.endpoint.params.get(param).ok_or(Error::InvalidArgument)
}

/// Field `field` of route `route` of `manifest`.
///
/// # Errors
/// `InvalidArgument` for an index past the last route or field.
pub fn fieldbus_field_info(
    manifest: &HyphaFieldbusManifest,
    route: usize,
    field: usize,
) -> Result<&RouteField, Error> {
    fieldbus_route_info(manifest, route)?.fields.get(field).ok_or(Error::InvalidArgument)
}

/// Compile route `route` of `manifest` on `node` against the retained schema record of
/// the topic's live stream.
///
/// # Errors
/// `InvalidArgument` for an index past the last route or a route its schema refuses,
/// `InvalidSchema` for a topic of two schemas or a record that does not verify,
/// `NotAvailable` when no live stream has opened the topic yet, and `InvalidState` inside
/// a `WaitSet` run. The reason is in `last_error`.
pub fn fieldbus_plan_compile(
    node: &HyphaNode,
    manifest: &HyphaFieldbusManifest,
    route: usize,
) -> Result<HyphaFieldbusPlan, Error> {
    if crate::waitset::in_dispatch() {
        return Err(Error::InvalidState);
    }
    let route = fieldbus_route_info(manifest, route)?;
    let Some(schema) = live_schema(node, route)? else {
        return Err(refuse(
            Error::NotAvailable,
            &format!("fieldbus: route `{}`: no live stream on {} yet", route.name, route.shm_topic),
        ));
    };
    let supervision = manifest.manifest.supervision;
    Plan::compile(route, schema, supervision.silence_ms, supervision.stagnation_ms)
        .map(|plan| HyphaFieldbusPlan { plan })
        .map_err(|error| config_error(&error))
}

/// The schema of the one stream of the route's topic, `None` when the topic has none.
fn live_schema(node: &HyphaNode, route: &Route) -> Result<Option<RosSchema>, Error> {
    let mut hashes = Vec::new();
    crate::node_discovery::list_service_ports(node, &mut |port| {
        let is_topic = port.name.to_bytes() == route.shm_topic.as_bytes();
        if is_topic && port.schema_hash != 0 && !hashes.contains(&port.schema_hash) {
            hashes.push(port.schema_hash);
        }
    })?;
    let topic = &route.shm_topic;
    match hashes.as_slice() {
        [] => Ok(None),
        [hash] => match crate::schema::schema_resolve_hash_now(node, topic, *hash) {
            Ok(identity) => {
                RosSchema::from_record(&identity.data_type, &identity.md5, &identity.definition)
                    .map(Some)
                    .map_err(|error| {
                        refuse(Error::InvalidSchema, &format!("fieldbus: {topic}: {error}"))
                    })
            }
            Err(Error::NotAvailable) => Ok(None),
            Err(error) => Err(error),
        },
        _ => Err(refuse(
            Error::InvalidSchema,
            &format!("fieldbus: {topic} carries {} schemas", hashes.len()),
        )),
    }
}

/// The compiled `plan`: its ROS type and sizes.
#[must_use]
pub const fn fieldbus_plan_info(plan: &HyphaFieldbusPlan) -> &Plan {
    &plan.plan
}

/// The status of a refused translation. No log line: a bridge counts its refusals.
const fn translate_error(error: TranslateError) -> Error {
    match error {
        TranslateError::SizeMismatch { .. }
        | TranslateError::Truncated
        | TranslateError::TrailingBytes
        | TranslateError::OutOfRange { .. } => Error::InvalidFrame,
        TranslateError::Integrity => Error::CorruptPayload,
        TranslateError::OutputTooSmall { .. } => Error::TooLarge,
    }
}

/// Translate the fieldbus bytes `received` into one ROS 1 message in `out`.
///
/// # Errors
/// `InvalidFrame` for a dataset of the wrong size or a value out of range,
/// `CorruptPayload` for a failed integrity check, `TooLarge` when `out` is smaller than
/// the message.
pub fn fieldbus_execute_rx(
    plan: &HyphaFieldbusPlan,
    received: &[u8],
    out: &mut [u8],
) -> Result<usize, Error> {
    plan.plan.execute_rx(received, out).map_err(translate_error)
}

/// Translate the ROS 1 message `message` into the dataset `out`, and count it as an
/// arrival of the route's bus input at the framework clock's now.
///
/// # Errors
/// `InvalidFrame` for a message that is not one of the type or holds a value out of
/// range, `TooLarge` when `out` is smaller than the dataset.
pub fn fieldbus_execute_tx(
    plan: &mut HyphaFieldbusPlan,
    message: &[u8],
    out: &mut [u8],
) -> Result<usize, Error> {
    let now = crate::clock::clock_now_nanos();
    plan.plan.execute_tx(message, out, now).map_err(translate_error)
}

/// The health of the route's bus input at the framework clock's now.
#[must_use]
pub fn fieldbus_plan_health(plan: &HyphaFieldbusPlan) -> Health {
    plan.plan.health(crate::clock::clock_now_nanos())
}
