//! A route's translation plan, compiled once from the route and its ROS schema.
//!
//! Receive (`execute_rx`): a fieldbus dataset to the ROS 1 bytes of one message. The
//! dataset's size and integrity check come first; nothing is written for a refused one.
//! Every mapped ROS field sits at a precomputed constant byte offset, so RX walks a flat
//! operation list with direct copy / byte-swap fast paths for matching unscaled scalars.
//!
//! Transmit (`execute_tx`): the ROS 1 bytes of one message to a dataset. The `RosProgram`
//! walks the message and hands each mapped value to its dataset field. The dataset is
//! zeroed, the fields are written, and the CRC, if any, is computed last.
//!
//! Neither allocates.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::Range;

use hypha_msgdef::spec::{FieldType, Multiplicity};
use hypha_wire::crc32::crc32_parts;

use crate::error::{ConfigError, TranslateError, invalid};
use crate::field::{Endianness, FieldCodec, Num, ScalarType, copy_swapped};
use crate::manifest::{
    Integrity, Route, RouteField, check_alive, check_alive_type, check_layout, crc_ranges,
};
use crate::ros::{RosProgram, Slots, packed_fields};
use crate::schema::RosSchema;
use hypha_cycle::port_limits::limit_nanos;
use hypha_cycle::{InputVerdict, Supervision, SupervisionLimits, beyond_limit, elapsed_since};

/// How one mapped field of a received dataset reaches the ROS 1 message.
#[derive(Debug, Clone, Copy)]
enum TransferMode {
    /// Identical non-bool whole scalar, unscaled, matching byte order (or 1-byte): raw copy.
    DirectCopy(usize),
    /// Identical non-bool whole scalar, unscaled, big-endian (2, 4 or 8 bytes): byte swap.
    DirectSwap(usize),
    /// Bit field, non-unit scale, bool normalization/check, or cross-type conversion.
    General,
}

/// One precompiled receive transfer to a constant ROS byte offset.
#[derive(Debug, Clone, Copy)]
struct TransferOp {
    ros_offset: usize,
    ros_scalar: ScalarType,
    slot: usize,
    codec: FieldCodec,
    mode: TransferMode,
}

/// Precomputed ranges of one CRC-32 of a dataset: the route's `[routes.integrity]`, or an
/// inline `##@CRC fcs32` field of its message, which covers the bytes before its slot.
///
/// `fcs32` is the standard IEEE 802.3 CRC-32, the FCS-32 of RFC 1662 (PPP in HDLC-like
/// framing); its parameters and check value are in [`hypha_wire::crc32`].
#[derive(Debug, Clone)]
struct CrcPlan {
    crc_range: Range<usize>,
    first: Range<usize>,
    second: Range<usize>,
    byte_order: Endianness,
}

impl CrcPlan {
    /// The CRC of `dataset` as its bytes on the wire.
    fn bytes(&self, dataset: &[u8]) -> [u8; 4] {
        let first = dataset.get(self.first.clone()).unwrap_or_default();
        let second = dataset.get(self.second.clone()).unwrap_or_default();
        let crc = crc32_parts(&[first, second]);
        match self.byte_order {
            Endianness::Little => crc.to_le_bytes(),
            Endianness::Big => crc.to_be_bytes(),
        }
    }

    /// The CRC value that `bytes` hold on the wire.
    const fn value(&self, bytes: [u8; 4]) -> u32 {
        match self.byte_order {
            Endianness::Little => u32::from_le_bytes(bytes),
            Endianness::Big => u32::from_be_bytes(bytes),
        }
    }

    /// Whether `dataset` carries the CRC of its bytes.
    fn holds(&self, dataset: &[u8]) -> bool {
        dataset.get(self.crc_range.clone()) == Some(self.bytes(dataset).as_slice())
    }

    /// The two values of a CRC that does not hold.
    fn mismatch(&self, dataset: &[u8]) -> Option<CrcMismatch> {
        let computed = self.bytes(dataset);
        let carried: [u8; 4] = dataset.get(self.crc_range.clone())?.try_into().ok()?;
        (computed != carried)
            .then(|| CrcMismatch { computed: self.value(computed), received: self.value(carried) })
    }

    /// Write the CRC of `dataset` into it.
    fn seal(&self, dataset: &mut [u8]) -> Result<(), TranslateError> {
        let bytes = self.bytes(dataset);
        let slot = dataset.get_mut(self.crc_range.clone()).ok_or(TranslateError::Integrity)?;
        slot.copy_from_slice(&bytes);
        Ok(())
    }
}

/// The two CRC values of a dataset whose integrity check failed, for a diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrcMismatch {
    /// The CRC computed over the covered bytes.
    pub computed: u32,
    /// The CRC the dataset carries.
    pub received: u32,
}

/// What the supervision says about a bus input: the cycle's verdict and the stagnation and
/// late flags, the same three a cycle input's capture reports.
///
/// The verdict is `NeverArrived` while no message was accepted, `Stale` when the last
/// accepted message is older than `silence_ms`, else `Usable`. `late` is set exactly when the
/// verdict is `Stale`: an input that never arrived is not late. `stagnant` is set when the
/// alive field kept one value for longer than `stagnation_ms`; it is judged apart from the
/// verdict, so a silent input can be stagnant too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Health {
    /// The freshness of the newest accepted message.
    pub verdict: InputVerdict,
    /// The alive field is stagnant.
    pub stagnant: bool,
    /// The newest accepted message is older than `silence_ms`.
    pub late: bool,
}

impl Health {
    /// No message was accepted yet.
    pub const WAITING: Self =
        Self { verdict: InputVerdict::NeverArrived, stagnant: false, late: false };

    /// Every check holds: the verdict is `Usable` and the alive field moves.
    #[must_use]
    pub const fn usable(&self) -> bool {
        matches!(self.verdict, InputVerdict::Usable) && !self.stagnant
    }
}

/// The range of a supervision limit, as a refusal says it.
pub const LIMIT_RANGE: &str = "a supervision limit is 0 (no check) or 1 ms to one hour";

/// The supervision of a route's bus input: the cycle's one supervisor
/// ([`hypha_cycle::Supervision`]), told of each accepted message. Silence counts from the
/// last arrival.
#[derive(Debug, Clone)]
struct InputSupervision {
    supervision: Supervision,
    last_arrival: Option<i64>,
    /// The messages accepted, which tell the supervisor that one arrived.
    accepted: u64,
}

impl InputSupervision {
    const fn new(limits: SupervisionLimits) -> Self {
        Self { supervision: Supervision::new(limits), last_arrival: None, accepted: 0 }
    }

    /// One message accepted at `now`, with the alive field's value.
    fn observe(&mut self, now: i64, alive: Option<Num>) {
        self.accepted = self.accepted.wrapping_add(1);
        self.last_arrival = Some(now);
        self.supervision.on_capture(now, self.accepted, false);
        if let Some(value) = alive {
            self.supervision.on_alive(alive_bits(value));
        }
    }

    /// The health at `now`.
    fn health(&self, now: i64) -> Health {
        let Some(arrival) = self.last_arrival else {
            return Health::WAITING;
        };
        let silence = self.supervision.limits().silence_nanos;
        let silent =
            elapsed_since(arrival, now).is_some_and(|elapsed| beyond_limit(elapsed, silence));
        Health {
            verdict: if silent { InputVerdict::Stale } else { InputVerdict::Usable },
            stagnant: self.supervision.stagnant_at(now),
            late: silent,
        }
    }
}

/// The alive field's value as the bits the supervisor compares: one route's field has one
/// type, so equal bits are an unchanged value.
const fn alive_bits(value: Num) -> u64 {
    match value {
        Num::Unsigned(value) => value,
        Num::Signed(value) => value.cast_unsigned(),
        Num::Float(value) => value.to_bits(),
    }
}

/// The compiled plan of one route, with the supervision state of its bus input.
#[derive(Debug, Clone)]
pub struct Plan {
    schema: RosSchema,
    ros: RosProgram,
    ops: Vec<TransferOp>,
    written_len: usize,
    fields: Vec<FieldCodec>,
    order: Endianness,
    dataset_size: usize,
    min_len: Option<usize>,
    /// The dataset's CRCs in the order they are sealed: the message's own, then the
    /// route's, which may cover it.
    crcs: Vec<CrcPlan>,
    alive_field: Option<usize>,
    supervisor: InputSupervision,
}

impl Plan {
    /// The plan of `route` over the message type `schema`. The route's supervision judges the
    /// input of [`Plan::execute_tx`].
    ///
    /// # Errors
    /// [`ConfigError`] when the schema's type is not the route's, a field's path is not a
    /// number field of the message, or a limit is neither 0 nor 1 ms to one hour.
    pub fn compile(route: &Route, schema: RosSchema) -> Result<Self, ConfigError> {
        let context = format!("route `{}`", route.name);
        let limit = |millis: u32| {
            limit_nanos(i64::from(millis))
                .ok_or_else(|| invalid(format!("{context}: {LIMIT_RANGE}, not {millis} ms")))
        };
        let limits = SupervisionLimits {
            silence_nanos: limit(route.supervision.silence_ms)?,
            stagnation_nanos: limit(route.supervision.stagnation_ms)?,
        };
        if !route.msg_type.is_empty() && schema.data_type != route.msg_type {
            return Err(invalid(format!(
                "{context}: the topic carries {}, the route names {}",
                schema.data_type, route.msg_type
            )));
        }
        let resolved = resolve_route_fields(route, &schema, &context)?;
        let route_fields = resolved.fields;
        let dataset_size = resolved.dataset_size;
        let alive_field = resolved.alive_field;
        let message_crc = message_crc_plan(route, &schema, &route_fields, dataset_size, &context)?;
        let mut crcs: Vec<CrcPlan> = message_crc.into_iter().collect();
        if let Integrity::Fcs32 { crc_offset, coverage, byte_order } = route.integrity {
            let (crc_range, [first, second]) = crc_ranges(dataset_size, crc_offset, coverage)
                .ok_or_else(|| invalid(format!("{context}: invalid CRC")))?;
            // The message CRC covers every byte before its field: sealing the route's CRC
            // there afterwards would break it.
            if crcs.iter().any(|message| crc_range.start < message.crc_range.start) {
                return Err(invalid(format!(
                    "{context}: the CRC at byte {crc_offset} lies before the `##@CRC` field, \
                     which covers it"
                )));
            }
            crcs.push(CrcPlan { crc_range, first, second, byte_order });
        }
        let mapped: BTreeMap<String, usize> = route_fields
            .iter()
            .enumerate()
            .map(|(index, field)| (field.msg.clone(), index))
            .collect();
        let ros = RosProgram::compile(&schema, &mapped).map_err(|error| error.within(&context))?;
        let fields: Vec<FieldCodec> = route_fields.iter().map(|field| field.codec).collect();
        let raw_ops: Vec<TransferOp> = ros
            .rx_leaves()
            .into_iter()
            .filter_map(|(ros_offset, ros_scalar, slot)| {
                let codec = *fields.get(slot)?;
                let mode = transfer_mode(codec, ros_scalar, route.endianness);
                Some(TransferOp { ros_offset, ros_scalar, slot, codec, mode })
            })
            .collect();
        // The supervision compares the message's value, which `scale` may round to one raw value.
        let alive_op = raw_ops.iter().find(|op| Some(op.slot) == alive_field);
        if let Some((name, op)) = route.alive_field.as_deref().zip(alive_op) {
            check_alive_type(name, op.ros_scalar)
                .map_err(|reason| invalid(format!("{context}: {reason}")))?;
        }
        let ops = coalesce_ops(raw_ops);
        let written_len = ros.written_len();
        Ok(Self {
            schema,
            ros,
            ops,
            written_len,
            fields,
            order: route.endianness,
            dataset_size,
            min_len: route.min_len,
            crcs,
            alive_field,
            supervisor: InputSupervision::new(limits),
        })
    }

    /// The ROS type the plan translates.
    #[must_use]
    pub fn schema(&self) -> &RosSchema {
        &self.schema
    }

    /// The bytes of each message [`Plan::execute_rx`] writes.
    #[must_use]
    pub fn message_len(&self) -> usize {
        self.written_len
    }

    /// The bytes of the dataset.
    #[must_use]
    pub fn dataset_size(&self) -> usize {
        self.dataset_size
    }

    /// The dataset of `received`: exactly the dataset size, or at least the route's
    /// `min_len`, of which the first dataset-size bytes are read.
    #[inline]
    fn dataset<'a>(&self, received: &'a [u8]) -> Result<&'a [u8], TranslateError> {
        let expected = self.min_len.unwrap_or(self.dataset_size);
        let fits = match self.min_len {
            Some(min_len) => received.len() >= min_len,
            None => received.len() == self.dataset_size,
        };
        let refused = TranslateError::SizeMismatch { expected, actual: received.len() };
        if fits { received.get(..self.dataset_size).ok_or(refused) } else { Err(refused) }
    }

    /// The values of the first CRC of `received` that fails: what
    /// [`TranslateError::Integrity`] of [`Plan::execute_rx`] does not carry. `None` for a
    /// route with no CRC, a dataset of the wrong size, and CRCs that hold.
    #[must_use]
    pub fn crc_mismatch(&self, received: &[u8]) -> Option<CrcMismatch> {
        let dataset = self.dataset(received).ok()?;
        self.crcs.iter().find_map(|crc| crc.mismatch(dataset))
    }

    /// Translate the fieldbus bytes `received` into the ROS 1 message `out`. Returns the
    /// bytes written, [`Plan::message_len`].
    ///
    /// # Errors
    /// [`TranslateError::SizeMismatch`] for a dataset of the wrong size,
    /// [`TranslateError::Integrity`] for a failed CRC, [`TranslateError::OutOfRange`] for
    /// a value the ROS field cannot hold, and [`TranslateError::OutputTooSmall`].
    pub fn execute_rx(&self, received: &[u8], out: &mut [u8]) -> Result<usize, TranslateError> {
        let dataset = self.dataset(received)?;
        if !self.crcs.iter().all(|crc| crc.holds(dataset)) {
            return Err(TranslateError::Integrity);
        }
        let needed = TranslateError::OutputTooSmall { needed: self.written_len };
        let message = out.get_mut(..self.written_len).ok_or(needed)?;
        message.fill(0);
        for op in &self.ops {
            match op.mode {
                TransferMode::DirectCopy(width) => {
                    let src = slice_at(dataset, op.codec.offset, width)?;
                    let dst = slice_mut_at(message, op.ros_offset, width)?;
                    dst.copy_from_slice(src);
                }
                TransferMode::DirectSwap(width) => {
                    let src = slice_at(dataset, op.codec.offset, width)?;
                    let dst = slice_mut_at(message, op.ros_offset, width)?;
                    copy_swapped(src, dst)?;
                }
                TransferMode::General => {
                    let value = op.codec.read(dataset, self.order)?;
                    let ros_codec = FieldCodec {
                        offset: op.ros_offset,
                        scalar: op.ros_scalar,
                        bits: None,
                        scale: 1.0,
                    };
                    ros_codec.write(message, Endianness::Little, value, op.slot)?;
                }
            }
        }
        Ok(self.written_len)
    }

    /// Translate the ROS 1 message `message` into the dataset `out`, at `now_nanos` on the
    /// caller's scheduling clock, which never steps back and which [`Plan::health`] reads
    /// too. Returns the bytes written, the dataset size.
    ///
    /// # Errors
    /// [`TranslateError::Truncated`] or [`TranslateError::TrailingBytes`] for a message
    /// that is not one of the type, [`TranslateError::OutOfRange`] for a value the
    /// dataset field cannot hold, and [`TranslateError::OutputTooSmall`]. A refused
    /// message does not count as an arrival.
    pub fn execute_tx(
        &mut self,
        message: &[u8],
        out: &mut [u8],
        now_nanos: i64,
    ) -> Result<usize, TranslateError> {
        let needed = TranslateError::OutputTooSmall { needed: self.dataset_size };
        let dataset = out.get_mut(..self.dataset_size).ok_or(needed)?;
        dataset.fill(0);
        let mut writer = DatasetWriter {
            fields: &self.fields,
            dataset,
            order: self.order,
            alive_field: self.alive_field,
            alive: None,
        };
        self.ros.read(message, &mut writer)?;
        let alive = writer.alive;
        for crc in &self.crcs {
            crc.seal(dataset)?;
        }
        self.supervisor.observe(now_nanos, alive);
        Ok(self.dataset_size)
    }

    /// The health of the bus input at `now_nanos`, as [`Plan::execute_tx`] saw it.
    #[must_use]
    pub fn health(&self, now_nanos: i64) -> Health {
        self.supervisor.health(now_nanos)
    }
}

/// Compiles an inline message checksum for the root of an auto-packed route.
fn message_crc_plan(
    route: &Route,
    schema: &RosSchema,
    fields: &[RouteField],
    dataset_size: usize,
    context: &str,
) -> Result<Option<CrcPlan>, ConfigError> {
    let root = schema.root();
    let root_spec = schema
        .specs()
        .get(root)
        .ok_or_else(|| invalid(format!("{context}: the root schema is missing")))?;
    if schema.specs().values().any(|spec| &spec.type_name != root && spec.crc.is_some()) {
        return Err(invalid(format!("{context}: `##@CRC` in a nested message is not supported")));
    }
    let Some(crc) = &root_spec.crc else {
        return Ok(None);
    };
    if crc.function != "fcs32" {
        return Err(invalid(format!(
            "{context}: unsupported `##@CRC` function `{}` (only `fcs32` is supported)",
            crc.function
        )));
    }
    if !route.fields.is_empty() {
        return Err(invalid(format!("{context}: `##@CRC` requires an auto-packed route")));
    }
    let field = root_spec
        .fields
        .get(crc.field_index)
        .ok_or_else(|| invalid(format!("{context}: the `##@CRC` field index is invalid")))?;
    if field.field_type != FieldType::UInt32 || field.multiplicity != Multiplicity::Unit {
        return Err(invalid(format!(
            "{context}: `##@CRC fcs32` must annotate a scalar `uint32` field"
        )));
    }
    let mapped =
        fields.iter().find(|route_field| route_field.msg == field.name).ok_or_else(|| {
            invalid(format!(
                "{context}: the `##@CRC` field `{}` is not in the packed dataset",
                field.name
            ))
        })?;
    if mapped.codec.offset == 0 {
        return Err(invalid(format!(
            "{context}: the `##@CRC` field `{}` is the first of the dataset, so it covers no byte",
            field.name
        )));
    }
    let end = mapped
        .codec
        .offset
        .checked_add(4)
        .filter(|end| *end <= dataset_size)
        .ok_or_else(|| invalid(format!("{context}: the `##@CRC` field is out of bounds")))?;
    Ok(Some(CrcPlan {
        crc_range: mapped.codec.offset..end,
        first: 0..mapped.codec.offset,
        second: 0..0,
        byte_order: route.endianness,
    }))
}

struct ResolvedFields<'a> {
    fields: Cow<'a, [RouteField]>,
    dataset_size: usize,
    alive_field: Option<usize>,
}

/// The fields of `route`: the ones it lists, or every number of `schema` byte-packed.
fn resolve_route_fields<'a>(
    route: &'a Route,
    schema: &RosSchema,
    context: &str,
) -> Result<ResolvedFields<'a>, ConfigError> {
    let refused = |reason: String| invalid(format!("{context}: {reason}"));
    let (fields, dataset_size) = if route.fields.is_empty() {
        let (fields, packed) = packed_fields(schema).map_err(|error| error.within(context))?;
        let size = if route.dataset_size == 0 { packed } else { route.dataset_size };
        if size < packed {
            return Err(refused(format!(
                "dataset_size {size} is below the {packed}-byte auto-packed layout"
            )));
        }
        check_layout(&fields, route.endianness, size, route.integrity).map_err(refused)?;
        (Cow::Owned(fields), size)
    } else {
        (Cow::Borrowed(route.fields.as_slice()), route.dataset_size)
    };
    let alive_field = route
        .alive_field
        .as_deref()
        .map(|name| check_alive(&fields, name, route.direction))
        .transpose()
        .map_err(refused)?;
    Ok(ResolvedFields { fields, dataset_size, alive_field })
}

/// Merge adjacent `DirectCopy` operations that are contiguous in both the ROS message and
/// the fieldbus dataset.
fn coalesce_ops(ops: Vec<TransferOp>) -> Vec<TransferOp> {
    let mut merged: Vec<TransferOp> = Vec::with_capacity(ops.len());
    for op in ops {
        if let TransferMode::DirectCopy(width) = op.mode
            && let Some(prev) = merged.last_mut()
            && let TransferMode::DirectCopy(prev_width) = &mut prev.mode
            && prev.ros_offset.checked_add(*prev_width) == Some(op.ros_offset)
            && prev.codec.offset.checked_add(*prev_width) == Some(op.codec.offset)
        {
            *prev_width = prev_width.saturating_add(width);
            continue;
        }
        merged.push(op);
    }
    merged
}

fn transfer_mode(codec: FieldCodec, ros_scalar: ScalarType, order: Endianness) -> TransferMode {
    if codec.bits.is_some()
        || !codec.is_unscaled()
        || codec.scalar != ros_scalar
        || ros_scalar == ScalarType::Bool
    {
        return TransferMode::General;
    }
    let width = ros_scalar.width();
    if width == 1 || order == Endianness::Little {
        TransferMode::DirectCopy(width)
    } else {
        TransferMode::DirectSwap(width)
    }
}

#[inline]
fn slice_at(bytes: &[u8], offset: usize, len: usize) -> Result<&[u8], TranslateError> {
    let end = offset.checked_add(len).ok_or(TranslateError::Truncated)?;
    bytes.get(offset..end).ok_or(TranslateError::Truncated)
}

#[inline]
fn slice_mut_at(bytes: &mut [u8], offset: usize, len: usize) -> Result<&mut [u8], TranslateError> {
    let end = offset.checked_add(len).ok_or(TranslateError::Truncated)?;
    bytes.get_mut(offset..end).ok_or(TranslateError::Truncated)
}

struct DatasetWriter<'a> {
    fields: &'a [FieldCodec],
    dataset: &'a mut [u8],
    order: Endianness,
    alive_field: Option<usize>,
    alive: Option<Num>,
}

impl Slots for DatasetWriter<'_> {
    #[inline]
    fn take(&mut self, slot: usize, value: Num) -> Result<(), TranslateError> {
        let field = self.fields.get(slot).ok_or(TranslateError::OutOfRange { field: slot })?;
        field.write(self.dataset, self.order, value, slot)?;
        if self.alive_field == Some(slot) {
            self.alive = Some(value);
        }
        Ok(())
    }
}
