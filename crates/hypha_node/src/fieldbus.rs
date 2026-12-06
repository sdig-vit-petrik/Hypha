//! The fieldbus gateway's core on a node: a route manifest read from its file, and a
//! route's plan compiled against the schema of a live stream or of the manifest's `.msg`
//! search path. The logic is in `hypha_fieldbus`; this module does the file and bus I/O
//! and gives the C ABI its plain views.
//!
//! The text of each view (`name`, `name_len`, ...) points into the manifest or the plan
//! that gave it, is not NUL-terminated, and lives as long as that handle.

use std::os::raw::c_char;
use std::path::{Path, PathBuf};

use hypha_fieldbus::field::{Endianness, ScalarType};
use hypha_fieldbus::manifest::{Direction, EndpointParam};
use hypha_fieldbus::schema::msg_file_candidates;
use hypha_fieldbus::{ConfigError, Health, Manifest, Plan, RosSchema, Route, TranslateError};

use crate::last_error::refuse;
use crate::node::HyphaNode;
use crate::status::Error;

/// A loaded route manifest.
#[derive(Debug)]
pub struct HyphaFieldbusManifest {
    manifest: Manifest,
    /// The directory the manifest's relative `msg_paths` start from.
    base: PathBuf,
}

/// A route's compiled plan, with the supervision state of its bus input.
#[derive(Debug)]
pub struct HyphaFieldbusPlan {
    plan: Plan,
}

/// Which way a route carries data.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HyphaFieldbusDirection {
    /// From the fieldbus to a bus topic: the bridge publishes.
    In = 0,
    /// From a bus topic to the fieldbus: the bridge subscribes.
    Out = 1,
}

/// The byte order of a dataset's multi-byte fields.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HyphaFieldbusEndianness {
    /// Most significant byte first.
    Big = 0,
    /// Least significant byte first.
    Little = 1,
}

/// The type of one parameter in a route's `[routes.endpoint]` table.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HyphaFieldbusParamKind {
    /// `string_value` / `string_value_len`.
    String = 0,
    /// `int_value`.
    Integer = 1,
    /// `float_value`.
    Float = 2,
    /// `bool_value` (0 or 1).
    Bool = 3,
}

/// The container type of a dataset field.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HyphaFieldbusScalar {
    /// One byte, 0 false.
    Bool = 0,
    /// `uint8_t`.
    U8 = 1,
    /// `uint16_t`.
    U16 = 2,
    /// `uint32_t`.
    U32 = 3,
    /// `uint64_t`.
    U64 = 4,
    /// `int8_t`.
    I8 = 5,
    /// `int16_t`.
    I16 = 6,
    /// `int32_t`.
    I32 = 7,
    /// `int64_t`.
    I64 = 8,
    /// `float`.
    F32 = 9,
    /// `double`.
    F64 = 10,
}

/// The health of an outgoing route's bus input.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HyphaFieldbusHealth {
    /// Every check holds.
    Fresh = 0,
    /// No message was accepted yet.
    Waiting = 1,
    /// The last accepted message is older than `silence_ms`.
    Silent = 2,
    /// The alive field kept one value for longer than `stagnation_ms`.
    Stagnant = 3,
}

/// The manifest-wide settings.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HyphaFieldbusManifestInfo {
    /// `[cycle] rate_hz`.
    pub rate_hz: u32,
    /// `[supervision] silence_ms`, 0 when off.
    pub silence_ms: u32,
    /// `[supervision] stagnation_ms`, 0 when off.
    pub stagnation_ms: u32,
    /// The routes, indexed from 0.
    pub route_count: usize,
}

/// One route's settings, transport-agnostic. Endpoint parameters are read by index with
/// `hypha_fieldbus_endpoint_param_info`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HyphaFieldbusRouteInfo {
    /// The route's name.
    pub name: *const c_char,
    /// The bytes of `name`.
    pub name_len: usize,
    /// The bus topic.
    pub shm_topic: *const c_char,
    /// The bytes of `shm_topic`.
    pub shm_topic_len: usize,
    /// The ROS type, `package/Name`.
    pub msg_type: *const c_char,
    /// The bytes of `msg_type`.
    pub msg_type_len: usize,
    /// Which way the route carries data.
    pub direction: HyphaFieldbusDirection,
    /// The queue depth of the bus endpoint.
    pub qos_depth: usize,
    /// The byte order of the dataset's multi-byte scalars.
    pub endianness: HyphaFieldbusEndianness,
    /// The opaque transport kind (`endpoint.kind`).
    pub endpoint_kind: *const c_char,
    /// The bytes of `endpoint_kind`.
    pub endpoint_kind_len: usize,
    /// The parameters in `endpoint`, indexed from 0.
    pub endpoint_param_count: usize,
    /// The dataset's bytes as the manifest gives them: 0 for an auto-packed route (no
    /// `[[routes.fields]]`), whose size the schema sets. The size of every route is
    /// `HyphaFieldbusPlanInfo::dataset_size`.
    pub dataset_size: usize,
    /// The least incoming payload length, 0 for exactly `dataset_size`.
    pub min_len: usize,
    /// The fields the manifest lists, indexed from 0: none for an auto-packed route.
    pub field_count: usize,
}

/// One scalar parameter from a route's `[routes.endpoint]` table. Fields of the other
/// kinds are zero or null.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HyphaFieldbusEndpointParamInfo {
    /// The parameter key.
    pub key: *const c_char,
    /// The bytes of `key`.
    pub key_len: usize,
    /// Which value field is active.
    pub kind: HyphaFieldbusParamKind,
    /// Active when `kind == String`.
    pub string_value: *const c_char,
    /// The bytes of `string_value`.
    pub string_value_len: usize,
    /// Active when `kind == Integer`.
    pub int_value: i64,
    /// Active when `kind == Float`.
    pub float_value: f64,
    /// Active when `kind == Bool` (0 or 1).
    pub bool_value: u8,
}

/// One field of a route.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HyphaFieldbusFieldInfo {
    /// The ROS field path.
    pub msg: *const c_char,
    /// The bytes of `msg`.
    pub msg_len: usize,
    /// The first byte of the container in the dataset.
    pub offset: usize,
    /// The bytes of the container.
    pub size: usize,
    /// The container's type.
    pub scalar: HyphaFieldbusScalar,
    /// The first bit of a bit field.
    pub bit: u32,
    /// The width of a bit field, 0 for the whole container.
    pub bits: u32,
    /// The opaque transport-specific address string, null when absent.
    pub address: *const c_char,
    /// The bytes of `address`, 0 when absent.
    pub address_len: usize,
}

/// A compiled plan's ROS type and sizes.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HyphaFieldbusPlanInfo {
    /// The type name.
    pub data_type: *const c_char,
    /// The bytes of `data_type`.
    pub data_type_len: usize,
    /// The MD5 identity.
    pub md5: *const c_char,
    /// The bytes of `md5`.
    pub md5_len: usize,
    /// The canonical definition.
    pub definition: *const c_char,
    /// The bytes of `definition`.
    pub definition_len: usize,
    /// The bytes of each message `execute_rx` writes.
    pub message_len: usize,
    /// The bytes of the dataset.
    pub dataset_size: usize,
}

fn text(value: &str) -> (*const c_char, usize) {
    (value.as_ptr().cast(), value.len())
}

fn config_error(error: &ConfigError) -> Error {
    let status = match error {
        ConfigError::NotFound(_) => Error::NotAvailable,
        ConfigError::Invalid(_) => Error::InvalidArgument,
    };
    refuse(status, &format!("fieldbus: {error}"))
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
    let base = file.parent().map(Path::to_path_buf).unwrap_or_default();
    Ok(HyphaFieldbusManifest { manifest, base })
}

/// The manifest-wide settings of `manifest`.
#[must_use]
pub fn fieldbus_manifest_info(manifest: &HyphaFieldbusManifest) -> HyphaFieldbusManifestInfo {
    let inner = &manifest.manifest;
    HyphaFieldbusManifestInfo {
        rate_hz: inner.rate_hz,
        silence_ms: inner.supervision.silence_ms,
        stagnation_ms: inner.supervision.stagnation_ms,
        route_count: inner.routes.len(),
    }
}

fn route_at(manifest: &HyphaFieldbusManifest, route: usize) -> Result<&Route, Error> {
    manifest.manifest.routes.get(route).ok_or(Error::InvalidArgument)
}

/// The settings of route `route` of `manifest`.
///
/// # Errors
/// `InvalidArgument` for an index past the last route.
pub fn fieldbus_route_info(
    manifest: &HyphaFieldbusManifest,
    route: usize,
) -> Result<HyphaFieldbusRouteInfo, Error> {
    let route = route_at(manifest, route)?;
    let (name, name_len) = text(&route.name);
    let (shm_topic, shm_topic_len) = text(&route.shm_topic);
    let (msg_type, msg_type_len) = text(&route.msg_type);
    let (endpoint_kind, endpoint_kind_len) = text(&route.endpoint.kind);
    Ok(HyphaFieldbusRouteInfo {
        name,
        name_len,
        shm_topic,
        shm_topic_len,
        msg_type,
        msg_type_len,
        direction: match route.direction {
            Direction::In => HyphaFieldbusDirection::In,
            Direction::Out => HyphaFieldbusDirection::Out,
        },
        qos_depth: route.qos_depth,
        endianness: match route.endianness {
            Endianness::Big => HyphaFieldbusEndianness::Big,
            Endianness::Little => HyphaFieldbusEndianness::Little,
        },
        endpoint_kind,
        endpoint_kind_len,
        endpoint_param_count: route.endpoint.params.len(),
        dataset_size: route.dataset_size,
        min_len: route.min_len.unwrap_or(0),
        field_count: route.fields.len(),
    })
}

/// Endpoint parameter `param` of route `route` of `manifest`.
///
/// # Errors
/// `InvalidArgument` for an index past the last route or parameter.
pub fn fieldbus_endpoint_param_info(
    manifest: &HyphaFieldbusManifest,
    route: usize,
    param: usize,
) -> Result<HyphaFieldbusEndpointParamInfo, Error> {
    let (key, value) =
        route_at(manifest, route)?.endpoint.params.get(param).ok_or(Error::InvalidArgument)?;
    let (key, key_len) = text(key);
    let mut info = HyphaFieldbusEndpointParamInfo {
        key,
        key_len,
        kind: HyphaFieldbusParamKind::String,
        string_value: std::ptr::null(),
        string_value_len: 0,
        int_value: 0,
        float_value: 0.0,
        bool_value: 0,
    };
    match value {
        EndpointParam::String(value) => {
            (info.string_value, info.string_value_len) = text(value);
        }
        EndpointParam::Integer(value) => {
            info.kind = HyphaFieldbusParamKind::Integer;
            info.int_value = *value;
        }
        EndpointParam::Float(value) => {
            info.kind = HyphaFieldbusParamKind::Float;
            info.float_value = *value;
        }
        EndpointParam::Bool(value) => {
            info.kind = HyphaFieldbusParamKind::Bool;
            info.bool_value = u8::from(*value);
        }
    }
    Ok(info)
}

/// Field `field` of route `route` of `manifest`.
///
/// # Errors
/// `InvalidArgument` for an index past the last route or field.
pub fn fieldbus_field_info(
    manifest: &HyphaFieldbusManifest,
    route: usize,
    field: usize,
) -> Result<HyphaFieldbusFieldInfo, Error> {
    let field = route_at(manifest, route)?.fields.get(field).ok_or(Error::InvalidArgument)?;
    let (msg, msg_len) = text(&field.msg);
    let (address, address_len) = field.address.as_deref().map_or((std::ptr::null(), 0), text);
    let codec = field.codec;
    let bits = codec.bits.unwrap_or(hypha_fieldbus::field::BitRange { bit: 0, bits: 0 });
    Ok(HyphaFieldbusFieldInfo {
        msg,
        msg_len,
        offset: codec.offset,
        size: codec.scalar.width(),
        scalar: scalar_code(codec.scalar),
        bit: bits.bit,
        bits: bits.bits,
        address,
        address_len,
    })
}

const fn scalar_code(scalar: ScalarType) -> HyphaFieldbusScalar {
    match scalar {
        ScalarType::Bool => HyphaFieldbusScalar::Bool,
        ScalarType::U8 => HyphaFieldbusScalar::U8,
        ScalarType::U16 => HyphaFieldbusScalar::U16,
        ScalarType::U32 => HyphaFieldbusScalar::U32,
        ScalarType::U64 => HyphaFieldbusScalar::U64,
        ScalarType::I8 => HyphaFieldbusScalar::I8,
        ScalarType::I16 => HyphaFieldbusScalar::I16,
        ScalarType::I32 => HyphaFieldbusScalar::I32,
        ScalarType::I64 => HyphaFieldbusScalar::I64,
        ScalarType::F32 => HyphaFieldbusScalar::F32,
        ScalarType::F64 => HyphaFieldbusScalar::F64,
    }
}

/// Compile route `route` of `manifest` on `node`. The schema comes from the retained
/// record of the topic's stream when one exists, otherwise from the manifest's `.msg`
/// search path.
///
/// # Errors
/// `InvalidArgument` for an index past the last route, a route its schema refuses or a
/// `.msg` file that cannot be read,
/// `InvalidSchema` for a topic of two schemas or a record that does not verify,
/// `NotAvailable` for a type with no stream and no file, and `InvalidState` inside a
/// `WaitSet` run. The reason is in `last_error`.
pub fn fieldbus_plan_compile(
    node: &HyphaNode,
    manifest: &HyphaFieldbusManifest,
    route: usize,
) -> Result<HyphaFieldbusPlan, Error> {
    if crate::waitset::in_dispatch() {
        return Err(Error::InvalidState);
    }
    let route = route_at(manifest, route)?;
    let context = format!("route `{}`", route.name);
    let schema = match live_schema(node, route)? {
        Some(schema) => schema,
        None if route.msg_type.is_empty() => {
            return Err(refuse(
                Error::NotAvailable,
                &format!(
                    "fieldbus: {context}: no live stream on {} yet (no `msg_type` configured)",
                    route.shm_topic
                ),
            ));
        }
        None => RosSchema::load(&route.msg_type, &mut |type_name| {
            let dirs = manifest.manifest.msg_paths.iter().map(|dir| manifest.base.join(dir));
            for path in dirs.flat_map(|dir| msg_file_candidates(&dir, type_name)) {
                match std::fs::read_to_string(&path) {
                    Ok(text) => return Ok(Some(text)),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        return Err(ConfigError::Invalid(format!("{}: {error}", path.display())));
                    }
                }
            }
            Ok(hypha_msgs::msg_source(&type_name.full()).map(str::to_owned))
        })
        .map_err(|error| config_error(&error.within(&context)))?,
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

/// The ROS type and sizes of `plan`.
#[must_use]
pub fn fieldbus_plan_info(plan: &HyphaFieldbusPlan) -> HyphaFieldbusPlanInfo {
    let schema = plan.plan.schema();
    let (data_type, data_type_len) = text(&schema.data_type);
    let (md5, md5_len) = text(&schema.md5);
    let (definition, definition_len) = text(&schema.definition);
    HyphaFieldbusPlanInfo {
        data_type,
        data_type_len,
        md5,
        md5_len,
        definition,
        definition_len,
        message_len: plan.plan.message_len(),
        dataset_size: plan.plan.dataset_size(),
    }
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
pub fn fieldbus_plan_health(plan: &HyphaFieldbusPlan) -> HyphaFieldbusHealth {
    match plan.plan.health(crate::clock::clock_now_nanos()) {
        Health::Fresh => HyphaFieldbusHealth::Fresh,
        Health::Waiting => HyphaFieldbusHealth::Waiting,
        Health::Silent => HyphaFieldbusHealth::Silent,
        Health::Stagnant => HyphaFieldbusHealth::Stagnant,
    }
}
