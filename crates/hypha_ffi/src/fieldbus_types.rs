//! The `#[repr(C)]` views of the fieldbus gateway, and their conversions from the
//! `hypha_fieldbus` values `hypha_node::fieldbus` lends. The text of each view (`name`,
//! `name_len`, ...) points into the manifest or the plan that gave it, is not
//! NUL-terminated, and lives as long as that handle.

use std::os::raw::c_char;

use hypha_node::fieldbus::{
    Direction, Endianness, EndpointParam, Health, Manifest, Plan, Route, RouteField, ScalarType,
};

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

/// A string as the pointer and length of a view.
fn text(value: &str) -> (*const c_char, usize) {
    (value.as_ptr().cast(), value.len())
}

impl From<Direction> for HyphaFieldbusDirection {
    fn from(direction: Direction) -> Self {
        match direction {
            Direction::In => Self::In,
            Direction::Out => Self::Out,
        }
    }
}

impl From<Endianness> for HyphaFieldbusEndianness {
    fn from(endianness: Endianness) -> Self {
        match endianness {
            Endianness::Big => Self::Big,
            Endianness::Little => Self::Little,
        }
    }
}

impl From<ScalarType> for HyphaFieldbusScalar {
    fn from(scalar: ScalarType) -> Self {
        match scalar {
            ScalarType::Bool => Self::Bool,
            ScalarType::U8 => Self::U8,
            ScalarType::U16 => Self::U16,
            ScalarType::U32 => Self::U32,
            ScalarType::U64 => Self::U64,
            ScalarType::I8 => Self::I8,
            ScalarType::I16 => Self::I16,
            ScalarType::I32 => Self::I32,
            ScalarType::I64 => Self::I64,
            ScalarType::F32 => Self::F32,
            ScalarType::F64 => Self::F64,
        }
    }
}

impl From<Health> for HyphaFieldbusHealth {
    fn from(health: Health) -> Self {
        match health {
            Health::Fresh => Self::Fresh,
            Health::Waiting => Self::Waiting,
            Health::Silent => Self::Silent,
            Health::Stagnant => Self::Stagnant,
        }
    }
}

impl From<&Manifest> for HyphaFieldbusManifestInfo {
    fn from(manifest: &Manifest) -> Self {
        Self {
            rate_hz: manifest.rate_hz,
            silence_ms: manifest.supervision.silence_ms,
            stagnation_ms: manifest.supervision.stagnation_ms,
            route_count: manifest.routes.len(),
        }
    }
}

impl From<&Route> for HyphaFieldbusRouteInfo {
    fn from(route: &Route) -> Self {
        let (name, name_len) = text(&route.name);
        let (shm_topic, shm_topic_len) = text(&route.shm_topic);
        let (msg_type, msg_type_len) = text(&route.msg_type);
        let (endpoint_kind, endpoint_kind_len) = text(&route.endpoint.kind);
        Self {
            name,
            name_len,
            shm_topic,
            shm_topic_len,
            msg_type,
            msg_type_len,
            direction: route.direction.into(),
            qos_depth: route.qos_depth,
            endianness: route.endianness.into(),
            endpoint_kind,
            endpoint_kind_len,
            endpoint_param_count: route.endpoint.params.len(),
            dataset_size: route.dataset_size,
            min_len: route.min_len.unwrap_or(0),
            field_count: route.fields.len(),
        }
    }
}

impl From<&(String, EndpointParam)> for HyphaFieldbusEndpointParamInfo {
    fn from((key, value): &(String, EndpointParam)) -> Self {
        let (key, key_len) = text(key);
        let mut info = Self {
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
        info
    }
}

impl From<&RouteField> for HyphaFieldbusFieldInfo {
    fn from(field: &RouteField) -> Self {
        let (msg, msg_len) = text(&field.msg);
        let (address, address_len) = field.address.as_deref().map_or((std::ptr::null(), 0), text);
        let codec = field.codec;
        let (bit, bits) = codec.bits.map_or((0, 0), |range| (range.bit, range.bits));
        Self {
            msg,
            msg_len,
            offset: codec.offset,
            size: codec.scalar.width(),
            scalar: codec.scalar.into(),
            bit,
            bits,
            address,
            address_len,
        }
    }
}

impl From<&Plan> for HyphaFieldbusPlanInfo {
    fn from(plan: &Plan) -> Self {
        let schema = plan.schema();
        let (data_type, data_type_len) = text(&schema.data_type);
        let (md5, md5_len) = text(&schema.md5);
        let (definition, definition_len) = text(&schema.definition);
        Self {
            data_type,
            data_type_len,
            md5,
            md5_len,
            definition,
            definition_len,
            message_len: plan.message_len(),
            dataset_size: plan.dataset_size(),
        }
    }
}
