//! The route manifest: a TOML file of `[cycle]`, `[supervision]` and `[[routes]]`.
//!
//! The keys are listed in `docs/gateway.md`. Every key is checked: an unknown key, a
//! missing required key, a value of the wrong type, a field outside its dataset, two
//! fields on one bit and an integrity table that does not fit are each refused with the
//! route and the key named.

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr};

use toml::{Table, Value};

use crate::error::{ConfigError, invalid};
use crate::field::{BitRange, Endianness, FieldCodec, ScalarType};

/// The whole manifest.
#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    /// The bridge's cycle rate, `[cycle] rate_hz`.
    pub rate_hz: u32,
    /// The supervision of the routes' bus inputs, `[supervision]`.
    pub supervision: Supervision,
    /// The `.msg` search directories as written, relative to the manifest's directory.
    pub msg_paths: Vec<String>,
    /// The routes, in file order.
    pub routes: Vec<Route>,
}

/// The limits on an outgoing route's bus input. Zero turns a check off.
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

/// The fieldbus end of a route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    /// A UDP datagram: received on `ip:port` (in), sent to it (out).
    Udp {
        /// The address, unicast or multicast.
        ip: String,
        /// The port.
        port: u16,
        /// The least datagram length accepted, `None` for exactly the dataset size.
        min_len: Option<usize>,
    },
    /// A TRDP process-data telegram.
    Trdp {
        /// The telegram's `ComId`.
        com_id: u32,
        /// The source (in) or destination (out) address.
        ip: String,
        /// The telegram's cycle in milliseconds.
        period_ms: u32,
    },
    /// The Object Dictionary of a `CANopen` node. Each field names its entry.
    CanOpen {
        /// The node id, 1 to 127.
        node_id: u8,
    },
}

/// An Object Dictionary entry, `0xIIII:SS` in the manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OdAddress {
    /// The index.
    pub index: u16,
    /// The subindex.
    pub subindex: u8,
}

/// One field of a route.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteField {
    /// The ROS field path it maps to.
    pub msg: String,
    /// Where it sits in the dataset and how it converts.
    pub codec: FieldCodec,
    /// The Object Dictionary entry of a `CANopen` route's field.
    pub od: Option<OdAddress>,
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
    /// The ROS type of the topic, `package/Name`.
    pub msg_type: String,
    /// The queue depth of the bus endpoint.
    pub qos_depth: usize,
    /// The fieldbus end.
    pub endpoint: Endpoint,
    /// The byte order of the dataset's fields.
    pub endianness: Endianness,
    /// The dataset's bytes.
    pub dataset_size: usize,
    /// The index of the field whose value must change, `alive_field`.
    pub alive_field: Option<usize>,
    /// The fields, in file order.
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
/// [`ConfigError::Invalid`] naming the first key that is wrong.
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
            let supervision = Supervision {
                silence_ms: supervision_keys.integer("silence_ms", 0)?.unwrap_or(0),
                stagnation_ms: supervision_keys.integer("stagnation_ms", 0)?.unwrap_or(0),
            };
            supervision_keys.finish()?;
            supervision
        }
    };
    let msg_paths = match keys.get("msg_paths") {
        None => Vec::new(),
        Some(Value::Array(paths)) => paths
            .iter()
            .map(|path| path.as_str().map(String::from))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| keys.fail("`msg_paths` must be a list of strings"))?,
        Some(_) => return Err(keys.fail("`msg_paths` must be a list of strings")),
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
        let route = parse_route(table, index)?;
        if !names.insert(route.name.clone()) {
            return Err(invalid(format!("route `{}` is named twice", route.name)));
        }
        parsed.push(route);
    }
    if parsed.is_empty() {
        return Err(invalid("manifest: `[[routes]]` must hold at least one route"));
    }
    Ok(Manifest { rate_hz, supervision, msg_paths, routes: parsed })
}

fn parse_route(table: &Table, index: usize) -> Result<Route, ConfigError> {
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
    let msg_type = keys.required_string("msg_type")?.to_owned();
    let qos_depth = keys.integer("qos_depth", 1)?.unwrap_or(4);
    let endpoint_table =
        keys.table("endpoint")?.ok_or_else(|| keys.fail("`endpoint` is required"))?;
    let endpoint = parse_endpoint(endpoint_table, &name)?;
    let is_canopen = matches!(endpoint, Endpoint::CanOpen { .. });
    let endianness = match keys.string("endianness")? {
        None if is_canopen => Endianness::Little,
        None | Some("be") => Endianness::Big,
        Some("le") => Endianness::Little,
        Some(other) => {
            return Err(keys.fail(format!("`endianness` must be `be` or `le`, not `{other}`")));
        }
    };
    if is_canopen && endianness == Endianness::Big {
        return Err(keys.fail("a CANopen route is little-endian"));
    }
    let declared_size: Option<usize> = keys.integer("dataset_size", 1)?;
    let field_tables = match keys.get("fields") {
        Some(Value::Array(fields)) if !fields.is_empty() => fields,
        _ => return Err(keys.fail("`[[routes.fields]]` must hold at least one field")),
    };
    let mut fields = Vec::with_capacity(field_tables.len());
    let mut packed = 0_usize;
    for (field_index, field) in field_tables.iter().enumerate() {
        let field_table = field.as_table().ok_or_else(|| keys.fail("a field must be a table"))?;
        let context = format!("route `{name}` field {field_index}");
        let parsed = parse_field(field_table, &context, is_canopen, packed)?;
        packed = packed.saturating_add(parsed.codec.scalar.width());
        fields.push(parsed);
    }
    let dataset_size =
        resolve_dataset_size(is_canopen, declared_size, packed).map_err(|r| keys.fail(r))?;
    let integrity = match keys.table("integrity")? {
        None => Integrity::None,
        Some(table) => parse_integrity(table, &name)?,
    };
    if is_canopen && integrity != Integrity::None {
        return Err(keys.fail("a CANopen route has no dataset integrity check"));
    }
    check_layout(&fields, endianness, dataset_size, integrity)
        .map_err(|reason| invalid(format!("route `{name}`: {reason}")))?;
    let alive_field = match keys.string("alive_field")? {
        None => None,
        Some(alive) => {
            Some(check_alive(&fields, alive, direction).map_err(|reason| keys.fail(reason))?)
        }
    };
    if let Endpoint::Udp { min_len: Some(min_len), .. } = endpoint {
        if direction != Direction::In {
            return Err(keys.fail("`min_len` needs `direction = \"in\"`"));
        }
        if min_len < dataset_size {
            return Err(keys
                .fail(format!("`min_len` = {min_len} is below `dataset_size` = {dataset_size}")));
        }
    }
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
        alive_field,
        fields,
        integrity,
    })
}

fn resolve_dataset_size(
    is_canopen: bool,
    declared_size: Option<usize>,
    packed: usize,
) -> Result<usize, String> {
    match (is_canopen, declared_size) {
        (true, None) if packed <= MAX_DATASET_SIZE => Ok(packed),
        (true, None) => {
            Err(format!("the packed CANopen dataset ({packed} bytes) is above {MAX_DATASET_SIZE}"))
        }
        (true, Some(_)) => {
            Err(String::from("a CANopen route's dataset is its fields: drop `dataset_size`"))
        }
        (false, Some(size)) if size <= MAX_DATASET_SIZE => Ok(size),
        (false, Some(size)) => Err(format!("`dataset_size` = {size} is above {MAX_DATASET_SIZE}")),
        (false, None) => Err(String::from("`dataset_size` is required")),
    }
}

fn check_alive(fields: &[RouteField], alive: &str, direction: Direction) -> Result<usize, String> {
    if direction != Direction::Out {
        return Err(String::from(
            "`alive_field` supervises a bus input: it needs `direction = \"out\"`",
        ));
    }
    let index = fields
        .iter()
        .position(|field| field.msg == alive)
        .ok_or_else(|| format!("`alive_field` = `{alive}` is not a field of the route"))?;
    let scalar = fields.get(index).map(|field| field.codec.scalar);
    if scalar.is_some_and(|scalar| scalar.is_float() || scalar == ScalarType::Bool) {
        return Err(format!("`alive_field` = `{alive}` must be an integer field"));
    }
    Ok(index)
}

fn parse_endpoint(table: &Table, route: &str) -> Result<Endpoint, ConfigError> {
    let mut keys = Keys::new(table, format!("route `{route}` endpoint"));
    let endpoint = match keys.required_string("kind")? {
        "udp" => Endpoint::Udp {
            ip: ipv4_address(&mut keys)?,
            port: keys.required_integer("port", 1)?,
            min_len: keys.integer("min_len", 1)?,
        },
        "trdp" => Endpoint::Trdp {
            com_id: keys.required_integer("com_id", 0)?,
            ip: address(&mut keys)?,
            period_ms: keys.required_integer("period_ms", 1)?,
        },
        "canopen" => {
            let node_id: u8 = keys.required_integer("node_id", 1)?;
            if node_id > 127 {
                return Err(keys.fail("`node_id` must be 1 to 127"));
            }
            Endpoint::CanOpen { node_id }
        }
        other => {
            return Err(
                keys.fail(format!("`kind` must be `udp`, `trdp` or `canopen`, not `{other}`"))
            );
        }
    };
    keys.finish()?;
    Ok(endpoint)
}

fn ipv4_address(keys: &mut Keys<'_>) -> Result<String, ConfigError> {
    let ip = keys.required_string("ip")?;
    ip.parse::<Ipv4Addr>()
        .map_err(|_| keys.fail(format!("`ip` = `{ip}` is not an IPv4 address")))?;
    Ok(ip.to_owned())
}

fn address(keys: &mut Keys<'_>) -> Result<String, ConfigError> {
    let ip = keys.required_string("ip")?;
    ip.parse::<IpAddr>().map_err(|_| keys.fail(format!("`ip` = `{ip}` is not an address")))?;
    Ok(ip.to_owned())
}

fn parse_field(
    table: &Table,
    context: &str,
    is_canopen: bool,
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
        (bit, Some(bits)) if !scalar.is_float() && !is_canopen => {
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
        _ => return Err(keys.fail("a float field or a CANopen entry has no bit range")),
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
    let (offset, od) = if is_canopen {
        if keys.get("offset").is_some() {
            return Err(keys.fail("a CANopen field names `od`, not `offset`"));
        }
        let od = keys.required_string("od")?;
        (
            packed,
            Some(
                parse_od(od)
                    .ok_or_else(|| keys.fail(format!("`od` = `{od}` is not `0xIIII:SS`")))?,
            ),
        )
    } else {
        (keys.required_integer("offset", 0)?, None)
    };
    keys.finish()?;
    Ok(RouteField { msg, codec: FieldCodec { offset, scalar, bits: bit_range, scale }, od })
}

#[expect(clippy::cast_precision_loss, reason = "a scale is a small number")]
fn int_to_f64(value: i64) -> f64 {
    value as f64
}

/// `0xIIII:SS` as an address.
fn parse_od(text: &str) -> Option<OdAddress> {
    let (index, subindex) = text.split_once(':')?;
    let index = u16::from_str_radix(index.strip_prefix("0x")?, 16).ok()?;
    let subindex = subindex.strip_prefix("0x").unwrap_or(subindex);
    Some(OdAddress { index, subindex: u8::from_str_radix(subindex, 16).ok()? })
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
fn check_layout(
    fields: &[RouteField],
    order: Endianness,
    dataset_size: usize,
    integrity: Integrity,
) -> Result<(), String> {
    let mut owner: Vec<[Option<usize>; 8]> = vec![[None; 8]; dataset_size];
    let mut msgs = BTreeSet::new();
    let mut ods = BTreeSet::new();
    for (index, field) in fields.iter().enumerate() {
        if !msgs.insert(field.msg.as_str()) {
            return Err(format!("field {index} maps `{}` a second time", field.msg));
        }
        if let Some(od) = field.od
            && !ods.insert((od.index, od.subindex))
        {
            return Err(format!(
                "field {index} (`{}`) reuses CANopen entry `0x{:04X}:{:02X}`",
                field.msg, od.index, od.subindex
            ));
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
            let slot = owner
                .get_mut(byte)
                .and_then(|bits| bits.get_mut(usize::try_from(value_bit % 8).unwrap_or(0)));
            match slot {
                Some(Some(other)) => {
                    return Err(format!(
                        "field {index} (`{}`) and field {other} share byte {byte}",
                        field.msg
                    ));
                }
                Some(slot) => *slot = Some(index),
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
        let on_crc = owner.get(crc).into_iter().flatten().flatten().flatten().next();
        if let Some(field) = on_crc {
            return Err(format!("field {field} lies on the CRC"));
        }
    }
    Ok(())
}
