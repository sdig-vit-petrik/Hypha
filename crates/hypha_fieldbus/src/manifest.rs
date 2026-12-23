//! The route manifest: a TOML file of `[cycle]`, `[supervision]` and `[[routes]]`.
//!
//! The manifest is transport-agnostic: each route's `endpoint` carries an opaque `kind`
//! string and scalar parameters that the matching bridge validates, and each field may
//! carry an opaque `address` string for transports that address entries by name or id.
//!
//! The keys are listed in `docs/gateway.md`. Every structural key is checked: an unknown
//! key, a missing required key, a value of the wrong type, a field outside its dataset,
//! two fields on one bit and an integrity table that does not fit are each refused with
//! the route and the key named.

use std::collections::BTreeSet;

use toml::{Table, Value};

use crate::error::{ConfigError, invalid};
use crate::field::{BitRange, Endianness, FieldCodec, ScalarType};

/// The whole manifest.
#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    /// The bridge's cycle rate, `[cycle] rate_hz`.
    pub rate_hz: u32,
    /// The routes, in file order.
    pub routes: Vec<Route>,
}

/// The limits on an outgoing route's bus input: the route's own `silence_ms` and
/// `stagnation_ms`, else those of `[supervision]`. Zero is no check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Supervision {
    /// The longest gap between two samples, in milliseconds.
    pub silence_ms: u32,
    /// The longest time the route's alive field may keep one value, in milliseconds.
    pub stagnation_ms: u32,
}

/// Which way a route carries data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// From the fieldbus to a bus topic: the bridge publishes.
    In,
    /// From a bus topic to the fieldbus: the bridge subscribes.
    Out,
}

/// One scalar parameter of a route's `[routes.endpoint]` table.
#[derive(Debug, Clone, PartialEq)]
pub enum EndpointParam {
    /// A UTF-8 string.
    String(String),
    /// A 64-bit signed integer.
    Integer(i64),
    /// A finite 64-bit float.
    Float(f64),
    /// A boolean.
    Bool(bool),
}

/// The fieldbus end of a route: an opaque transport `kind` and its scalar parameters.
#[derive(Debug, Clone, PartialEq)]
pub struct Endpoint {
    /// The transport name that selects the bridge (e.g. `"udp"`, `"trdp"`, `"canopen"`, or
    /// any custom bridge name).
    pub kind: String,
    /// The transport-specific parameters from the `endpoint` table, sorted by key.
    pub params: Vec<(String, EndpointParam)>,
}

/// One field of a route.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteField {
    /// The ROS field path it maps to.
    pub msg: String,
    /// Where it sits in the dataset and how it converts.
    pub codec: FieldCodec,
    /// An optional transport-specific address string (e.g. `"0x2000:01"` for `CANopen`).
    pub address: Option<String>,
}

/// The bytes a CRC covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coverage {
    /// The bytes before the CRC.
    BeforeCrc,
    /// The bytes after the CRC.
    AfterCrc,
    /// Every byte but the CRC's own.
    AllExceptCrc,
}

/// The integrity check of a route's dataset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Integrity {
    /// None: the bytes pass as they are, a safety trailer included.
    None,
    /// An IEEE 802.3 CRC-32 at `crc_offset`.
    Fcs32 {
        /// The first byte of the CRC.
        crc_offset: usize,
        /// The bytes it covers.
        coverage: Coverage,
        /// The byte order of the CRC on the wire.
        byte_order: Endianness,
    },
}

/// One route.
#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    /// The route's name, unique in the manifest.
    pub name: String,
    /// Which way it carries data.
    pub direction: Direction,
    /// The bus topic.
    pub shm_topic: String,
    /// The ROS type of the topic, `package/Name`, or empty to discover from a live stream.
    pub msg_type: String,
    /// The queue depth of the bus endpoint.
    pub qos_depth: usize,
    /// The fieldbus end.
    pub endpoint: Endpoint,
    /// The byte order of the dataset's fields.
    pub endianness: Endianness,
    /// The dataset's bytes, or 0 when `fields` is empty and the size comes from the schema.
    pub dataset_size: usize,
    /// The least incoming payload length accepted, `None` for exactly `dataset_size`.
    pub min_len: Option<usize>,
    /// The name of the field whose value must change, `alive_field`.
    pub alive_field: Option<String>,
    /// The limits on the route's bus input. Zero for an incoming route, which has none.
    pub supervision: Supervision,
    /// The fields, in file order; empty means auto-pack every field of the ROS schema.
    pub fields: Vec<RouteField>,
    /// The dataset's integrity check.
    pub integrity: Integrity,
}

/// The largest dataset a route takes: a jumbo datagram.
pub const MAX_DATASET_SIZE: usize = 65_507;

/// The highest cycle rate: one nanosecond per cycle.
pub const MAX_RATE_HZ: u32 = 1_000_000_000;

/// The keys of one table, each taken once; the rest are refused by [`Keys::finish`].
struct Keys<'a> {
    table: &'a Table,
    context: String,
    taken: BTreeSet<&'static str>,
}

impl<'a> Keys<'a> {
    fn new(table: &'a Table, context: impl Into<String>) -> Self {
        Self { table, context: context.into(), taken: BTreeSet::new() }
    }

    fn fail(&self, reason: impl std::fmt::Display) -> ConfigError {
        invalid(format!("{}: {reason}", self.context))
    }

    fn get(&mut self, key: &'static str) -> Option<&'a Value> {
        self.taken.insert(key);
        self.table.get(key)
    }

    fn string(&mut self, key: &'static str) -> Result<Option<&'a str>, ConfigError> {
        match self.get(key) {
            None => Ok(None),
            Some(Value::String(text)) => Ok(Some(text)),
            Some(_) => Err(self.fail(format!("`{key}` must be a string"))),
        }
    }

    fn required_string(&mut self, key: &'static str) -> Result<&'a str, ConfigError> {
        self.string(key)?.ok_or_else(|| self.fail(format!("`{key}` is required")))
    }

    fn integer<T: TryFrom<i64>>(
        &mut self,
        key: &'static str,
        min: i64,
    ) -> Result<Option<T>, ConfigError> {
        match self.get(key) {
            None => Ok(None),
            Some(Value::Integer(number)) if *number >= min => T::try_from(*number)
                .map(Some)
                .map_err(|_| self.fail(format!("`{key}` = {number} is too large"))),
            Some(_) => Err(self.fail(format!("`{key}` must be an integer of at least {min}"))),
        }
    }

    fn required_integer<T: TryFrom<i64>>(
        &mut self,
        key: &'static str,
        min: i64,
    ) -> Result<T, ConfigError> {
        self.integer(key, min)?.ok_or_else(|| self.fail(format!("`{key}` is required")))
    }

    fn table(&mut self, key: &'static str) -> Result<Option<&'a Table>, ConfigError> {
        match self.get(key) {
            None => Ok(None),
            Some(Value::Table(table)) => Ok(Some(table)),
            Some(_) => Err(self.fail(format!("`{key}` must be a table"))),
        }
    }

    fn finish(self) -> Result<(), ConfigError> {
        match self.table.keys().find(|key| !self.taken.contains(key.as_str())) {
            Some(unknown) => Err(self.fail(format!("unknown key `{unknown}`"))),
            None => Ok(()),
        }
    }
}

/// The manifest of `text`.
///
/// # Errors
/// [`ConfigError`] naming the first key that is wrong.
pub fn parse_manifest(text: &str) -> Result<Manifest, ConfigError> {
    let root: Table = text.parse().map_err(|error| invalid(format!("not TOML: {error}")))?;
    let mut keys = Keys::new(&root, "manifest");
    let cycle = keys.table("cycle")?.ok_or_else(|| keys.fail("`[cycle]` is required"))?;
    let mut cycle_keys = Keys::new(cycle, "[cycle]");
    let rate_hz: u32 = cycle_keys.required_integer("rate_hz", 1)?;
    if rate_hz > MAX_RATE_HZ {
        return Err(cycle_keys.fail(format!("`rate_hz` = {rate_hz} is above {MAX_RATE_HZ}")));
    }
    cycle_keys.finish()?;
    let supervision = match keys.table("supervision")? {
        None => Supervision::default(),
        Some(table) => {
            let mut supervision_keys = Keys::new(table, "[supervision]");
            let supervision = parse_limits(&mut supervision_keys, Supervision::default())?;
            supervision_keys.finish()?;
            supervision
        }
    };
    let Some(Value::Array(routes)) = keys.get("routes") else {
        return Err(keys.fail("`[[routes]]` must hold at least one route"));
    };
    keys.finish()?;
    let mut names = BTreeSet::new();
    let mut parsed = Vec::with_capacity(routes.len());
    for (index, route) in routes.iter().enumerate() {
        let table =
            route.as_table().ok_or_else(|| invalid(format!("route {index} must be a table")))?;
        let route = parse_route(table, index, supervision)?;
        if !names.insert(route.name.clone()) {
            return Err(invalid(format!("route `{}` is named twice", route.name)));
        }
        parsed.push(route);
    }
    if parsed.is_empty() {
        return Err(invalid("manifest: `[[routes]]` must hold at least one route"));
    }
    Ok(Manifest { rate_hz, routes: parsed })
}

/// The supervision limits `keys` holds; an absent one is that of `defaults`.
fn parse_limits(keys: &mut Keys<'_>, defaults: Supervision) -> Result<Supervision, ConfigError> {
    let mut limit = |key: &'static str, default: u32| -> Result<u32, ConfigError> {
        let millis = keys.integer(key, 0)?.unwrap_or(default);
        if hypha_cycle::port_limits::limit_nanos(i64::from(millis)).is_none() {
            let range = crate::plan::LIMIT_RANGE;
            return Err(keys.fail(format!("`{key}` = {millis}: {range}")));
        }
        Ok(millis)
    };
    Ok(Supervision {
        silence_ms: limit("silence_ms", defaults.silence_ms)?,
        stagnation_ms: limit("stagnation_ms", defaults.stagnation_ms)?,
    })
}

/// The supervision of a route's bus input. A limit that would check nothing is refused, and
/// so is an input that nothing checks.
fn parse_supervision(
    keys: &mut Keys<'_>,
    direction: Direction,
    has_alive_field: bool,
    defaults: Supervision,
) -> Result<Supervision, ConfigError> {
    if direction == Direction::In {
        for key in ["silence_ms", "stagnation_ms"] {
            if keys.get(key).is_some() {
                return Err(keys.fail(format!(
                    "`{key}` supervises a bus input: it needs `direction = \"out\"`"
                )));
            }
        }
        return Ok(Supervision::default());
    }
    let limits = parse_limits(keys, defaults)?;
    // An outgoing route sends its last dataset each cycle. Without a silence limit a dead
    // publisher's last value would go out for ever.
    if limits.silence_ms == 0 {
        return Err(keys.fail(
            "an `out` route needs `silence_ms` above 0, in the route or in `[supervision]`",
        ));
    }
    if has_alive_field && limits.stagnation_ms == 0 {
        return Err(keys.fail(
            "`alive_field` needs `stagnation_ms` above 0, in the route or in `[supervision]`",
        ));
    }
    if !has_alive_field && keys.get("stagnation_ms").is_some() {
        return Err(keys.fail("`stagnation_ms` needs an `alive_field`"));
    }
    Ok(limits)
}

fn parse_route(table: &Table, index: usize, defaults: Supervision) -> Result<Route, ConfigError> {
    let name = match table.get("name") {
        Some(Value::String(name)) if !name.is_empty() => name.clone(),
        _ => return Err(invalid(format!("route {index}: `name` is required"))),
    };
    let mut keys = Keys::new(table, format!("route `{name}`"));
    keys.get("name");
    let direction = match keys.required_string("direction")? {
        "in" => Direction::In,
        "out" => Direction::Out,
        "bidirectional" => {
            return Err(
                keys.fail("`bidirectional` is not supported: write one `in` and one `out` route")
            );
        }
        other => return Err(keys.fail(format!("`direction` must be `in` or `out`, not `{other}`"))),
    };
    let shm_topic = keys.required_string("shm_topic")?.to_owned();
    if shm_topic.is_empty() {
        return Err(keys.fail("`shm_topic` must not be empty"));
    }
    let msg_type = match keys.string("msg_type")? {
        None => String::new(),
        Some(name) if !name.is_empty() => name.to_owned(),
        Some(_) => return Err(keys.fail("`msg_type` must not be empty")),
    };
    let qos_depth = keys.integer("qos_depth", 0)?.unwrap_or(0);
    let endpoint_table =
        keys.table("endpoint")?.ok_or_else(|| keys.fail("`endpoint` is required"))?;
    let endpoint = parse_endpoint(endpoint_table, &name)?;
    let endianness = match keys.string("endianness")? {
        None | Some("be") => Endianness::Big,
        Some("le") => Endianness::Little,
        Some(other) => {
            return Err(keys.fail(format!("`endianness` must be `be` or `le`, not `{other}`")));
        }
    };
    let declared_size: Option<usize> = keys.integer("dataset_size", 1)?;
    let packed_layout = declared_size.is_none();
    let min_len: Option<usize> = keys.integer("min_len", 1)?;
    let mut fields = Vec::new();
    let mut packed = 0_usize;
    match keys.get("fields") {
        None => {}
        Some(Value::Array(field_tables)) if !field_tables.is_empty() => {
            fields.reserve(field_tables.len());
            for (field_index, field) in field_tables.iter().enumerate() {
                let field_table =
                    field.as_table().ok_or_else(|| keys.fail("a field must be a table"))?;
                let context = format!("route `{name}` field {field_index}");
                let parsed = parse_field(field_table, &context, packed_layout, packed)?;
                packed = packed.saturating_add(parsed.codec.scalar.width());
                fields.push(parsed);
            }
        }
        Some(_) => return Err(keys.fail("`[[routes.fields]]` must hold at least one field")),
    }
    let dataset_size =
        resolve_dataset_size(declared_size, packed).map_err(|reason| keys.fail(reason))?;
    let integrity = match keys.table("integrity")? {
        None => Integrity::None,
        Some(table) => parse_integrity(table, &name)?,
    };
    if packed_layout && integrity != Integrity::None {
        return Err(keys.fail("a packed route without `dataset_size` has no integrity check"));
    }
    if let Some(min_len) = min_len {
        check_min_len(min_len, dataset_size, direction, packed_layout)
            .map_err(|reason| keys.fail(reason))?;
    }
    if !fields.is_empty() || !packed_layout {
        check_layout(&fields, endianness, dataset_size, integrity)
            .map_err(|reason| invalid(format!("route `{name}`: {reason}")))?;
    }
    let alive_field = parse_alive_field(&mut keys, &fields, direction)?;
    let supervision = parse_supervision(&mut keys, direction, alive_field.is_some(), defaults)?;
    keys.finish()?;
    Ok(Route {
        name,
        direction,
        shm_topic,
        msg_type,
        qos_depth,
        endpoint,
        endianness,
        dataset_size,
        min_len,
        alive_field,
        supervision,
        fields,
        integrity,
    })
}

fn parse_alive_field(
    keys: &mut Keys<'_>,
    fields: &[RouteField],
    direction: Direction,
) -> Result<Option<String>, ConfigError> {
    let Some(alive) = keys.string("alive_field")? else {
        return Ok(None);
    };
    if fields.is_empty() {
        if direction != Direction::Out {
            return Err(
                keys.fail("`alive_field` supervises a bus input: it needs `direction = \"out\"`")
            );
        }
        if alive.is_empty() {
            return Err(keys.fail("`alive_field` must not be empty"));
        }
    } else {
        let _ = check_alive(fields, alive, direction).map_err(|reason| keys.fail(reason))?;
    }
    Ok(Some(alive.to_owned()))
}

fn resolve_dataset_size(declared_size: Option<usize>, packed: usize) -> Result<usize, String> {
    let size = declared_size.unwrap_or(packed);
    if size > MAX_DATASET_SIZE {
        return Err(format!("`dataset_size` = {size} is above {MAX_DATASET_SIZE}"));
    }
    Ok(size)
}

fn check_min_len(
    min_len: usize,
    dataset_size: usize,
    direction: Direction,
    packed_layout: bool,
) -> Result<(), String> {
    if packed_layout {
        return Err(String::from("`min_len` requires `dataset_size`"));
    }
    if direction != Direction::In {
        return Err(String::from("`min_len` needs `direction = \"in\"`"));
    }
    if min_len < dataset_size {
        return Err(format!("`min_len` = {min_len} is below `dataset_size` = {dataset_size}"));
    }
    if min_len > MAX_DATASET_SIZE {
        return Err(format!("`min_len` = {min_len} is above {MAX_DATASET_SIZE}"));
    }
    Ok(())
}

pub(crate) fn check_alive(
    fields: &[RouteField],
    alive: &str,
    direction: Direction,
) -> Result<usize, String> {
    if direction != Direction::Out {
        return Err(String::from(
            "`alive_field` supervises a bus input: it needs `direction = \"out\"`",
        ));
    }
    let index = fields
        .iter()
        .position(|field| field.msg == alive)
        .ok_or_else(|| format!("`alive_field` = `{alive}` is not a field of the route"))?;
    if let Some(field) = fields.get(index) {
        check_alive_type(alive, field.codec.scalar)?;
    }
    Ok(index)
}

pub(crate) fn check_alive_type(alive: &str, scalar: ScalarType) -> Result<(), String> {
    if scalar.is_float() || scalar == ScalarType::Bool {
        return Err(format!("`alive_field` = `{alive}` must be an integer field"));
    }
    Ok(())
}

fn parse_endpoint(table: &Table, route: &str) -> Result<Endpoint, ConfigError> {
    let context = format!("route `{route}` endpoint");
    let kind = match table.get("kind") {
        Some(Value::String(kind)) if !kind.is_empty() => kind.clone(),
        Some(Value::String(_)) => {
            return Err(invalid(format!("{context}: `kind` must not be empty")));
        }
        Some(_) => return Err(invalid(format!("{context}: `kind` must be a string"))),
        None => return Err(invalid(format!("{context}: `kind` is required"))),
    };
    let mut params = Vec::with_capacity(table.len().saturating_sub(1));
    for (key, value) in table {
        if key == "kind" {
            continue;
        }
        let param = match value {
            Value::String(text) => EndpointParam::String(text.clone()),
            Value::Integer(number) => EndpointParam::Integer(*number),
            Value::Float(number) if number.is_finite() => EndpointParam::Float(*number),
            Value::Float(_) => {
                return Err(invalid(format!("{context}: `{key}` must be a finite number")));
            }
            Value::Boolean(flag) => EndpointParam::Bool(*flag),
            _ => {
                return Err(invalid(format!(
                    "{context}: `{key}` must be a string, integer, float or boolean"
                )));
            }
        };
        params.push((key.clone(), param));
    }
    Ok(Endpoint { kind, params })
}

fn parse_field(
    table: &Table,
    context: &str,
    packed_layout: bool,
    packed: usize,
) -> Result<RouteField, ConfigError> {
    let mut keys = Keys::new(table, context);
    let msg = keys.required_string("msg")?.to_owned();
    let type_name = keys.required_string("type")?;
    let scalar = ScalarType::parse(type_name).ok_or_else(|| {
        keys.fail(format!("`type` = `{type_name}` is not one of bool, u8..u64, i8..i64, f32, f64"))
    })?;
    let bit: Option<u32> = keys.integer("bit", 0)?;
    let bits: Option<u32> = keys.integer("bits", 1)?;
    let bit_range = match (bit, bits) {
        (None, None) => None,
        (bit, Some(bits)) if !scalar.is_float() && !packed_layout => {
            if scalar == ScalarType::Bool && bits != 1 {
                return Err(keys.fail("a `bool` bit field must have `bits = 1`"));
            }
            let bit = bit.unwrap_or(0);
            let width = u32::try_from(scalar.width().saturating_mul(8)).unwrap_or(u32::MAX);
            if bit.saturating_add(bits) > width {
                return Err(keys.fail(format!(
                    "bits {bit}..{} lie outside the {type_name} container",
                    bit.saturating_add(bits)
                )));
            }
            Some(BitRange { bit, bits })
        }
        (Some(_), None) => return Err(keys.fail("`bit` needs `bits`")),
        _ => return Err(keys.fail("a float field or a packed route has no bit range")),
    };
    let scale = match keys.get("scale") {
        None => 1.0,
        Some(value) => {
            let scale = value.as_float().or_else(|| value.as_integer().map(int_to_f64));
            match scale {
                Some(scale) if scale.is_finite() && scale != 0.0 && scalar != ScalarType::Bool => {
                    scale
                }
                _ => {
                    return Err(
                        keys.fail("`scale` must be a finite non-zero number on a number field")
                    );
                }
            }
        }
    };
    let address = match keys.string("address")? {
        None => None,
        Some("") => return Err(keys.fail("`address` must not be empty")),
        Some(text) => Some(text.to_owned()),
    };
    let offset = if packed_layout {
        if keys.get("offset").is_some() {
            return Err(keys.fail("a packed route without `dataset_size` takes no `offset`"));
        }
        packed
    } else {
        keys.required_integer("offset", 0)?
    };
    keys.finish()?;
    Ok(RouteField { msg, codec: FieldCodec { offset, scalar, bits: bit_range, scale }, address })
}

#[expect(clippy::cast_precision_loss, reason = "a scale is a small number")]
fn int_to_f64(value: i64) -> f64 {
    value as f64
}

fn parse_integrity(table: &Table, route: &str) -> Result<Integrity, ConfigError> {
    let mut keys = Keys::new(table, format!("route `{route}` integrity"));
    let integrity = match keys.required_string("kind")? {
        "none" => Integrity::None,
        "fcs32" => {
            let crc_offset = keys.required_integer("crc_offset", 0)?;
            let coverage = match keys.required_string("coverage")? {
                "before_crc" => Coverage::BeforeCrc,
                "after_crc" => Coverage::AfterCrc,
                "all_except_crc" => Coverage::AllExceptCrc,
                other => {
                    return Err(keys.fail(format!(
                        "`coverage` = `{other}` is not before_crc, after_crc or all_except_crc"
                    )));
                }
            };
            let byte_order = match keys.string("byte_order")? {
                None | Some("le") => Endianness::Little,
                Some("be") => Endianness::Big,
                Some(other) => {
                    return Err(keys.fail(format!("`byte_order` = `{other}` is not `be` or `le`")));
                }
            };
            Integrity::Fcs32 { crc_offset, coverage, byte_order }
        }
        "sdtv2" => {
            return Err(keys.fail(
                "`sdtv2` is not supported yet: it needs reference vectors and safety requirements (#633). Use `none` to pass the trailer through",
            ));
        }
        other => return Err(keys.fail(format!("`kind` = `{other}` is not none, fcs32 or sdtv2"))),
    };
    keys.finish()?;
    Ok(integrity)
}

/// The bytes of the CRC, and the range of the dataset it covers.
pub(crate) fn crc_ranges(
    dataset_size: usize,
    crc_offset: usize,
    coverage: Coverage,
) -> Option<(std::ops::Range<usize>, [std::ops::Range<usize>; 2])> {
    let crc_end = crc_offset.checked_add(4).filter(|end| *end <= dataset_size)?;
    let before = 0..crc_offset;
    let after = crc_end..dataset_size;
    let covered = match coverage {
        Coverage::BeforeCrc => [before, 0..0],
        Coverage::AfterCrc => [after, 0..0],
        Coverage::AllExceptCrc => [before, after],
    };
    Some((crc_offset..crc_end, covered))
}

/// Refuses a field outside the dataset, two fields on one bit, a field on the CRC, and a
/// CRC outside the dataset or over nothing.
pub(crate) fn check_layout(
    fields: &[RouteField],
    order: Endianness,
    dataset_size: usize,
    integrity: Integrity,
) -> Result<(), String> {
    // One byte of `taken` per dataset byte, one bit per bit a field holds.
    let mut taken = vec![0_u8; dataset_size];
    let mut msgs = BTreeSet::new();
    for (index, field) in fields.iter().enumerate() {
        if !msgs.insert(field.msg.as_str()) {
            return Err(format!("field {index} maps `{}` a second time", field.msg));
        }
        let codec = field.codec;
        let width = codec.scalar.width();
        let end = codec.offset.checked_add(width).filter(|end| *end <= dataset_size);
        if end.is_none() {
            return Err(format!(
                "field {index} (`{}`) ends past the {dataset_size}-byte dataset",
                field.msg
            ));
        }
        let range = codec.bits.unwrap_or(BitRange {
            bit: 0,
            bits: u32::try_from(width.saturating_mul(8)).unwrap_or(0),
        });
        for value_bit in range.bit..range.bit.saturating_add(range.bits) {
            let byte_in_value = usize::try_from(value_bit / 8).unwrap_or(0);
            let byte_in_container = match order {
                Endianness::Big => width.saturating_sub(1).saturating_sub(byte_in_value),
                Endianness::Little => byte_in_value,
            };
            let byte = codec.offset.saturating_add(byte_in_container);
            let bit = 1_u8.checked_shl(value_bit % 8).unwrap_or(0);
            match taken.get_mut(byte) {
                Some(bits) if *bits & bit != 0 => {
                    return Err(format!(
                        "field {index} (`{}`) and an earlier field share byte {byte}",
                        field.msg
                    ));
                }
                Some(bits) => *bits |= bit,
                None => return Err(format!("field {index} lies outside the dataset")),
            }
        }
    }
    if let Integrity::Fcs32 { crc_offset, coverage, .. } = integrity {
        let (crc, covered) = crc_ranges(dataset_size, crc_offset, coverage).ok_or_else(|| {
            format!("the CRC at byte {crc_offset} ends past the {dataset_size}-byte dataset")
        })?;
        if covered.iter().all(std::ops::Range::is_empty) {
            return Err(String::from("the CRC covers no byte"));
        }
        if taken.get(crc).is_some_and(|bytes| bytes.iter().any(|bits| *bits != 0)) {
            return Err(format!("a field lies on the CRC at byte {crc_offset}"));
        }
    }
    Ok(())
}
