//! A route's translation plan, compiled once from the route and its ROS schema.
//!
//! Receive (`execute_rx`): a fieldbus dataset to the ROS 1 bytes of one message. The
//! dataset's size and integrity check come first; nothing is written for a refused one.
//! Every mapped ROS field sits at a precomputed constant byte offset, so RX walks a flat
//! operation list with direct copy / byte-swap fast paths for matching unscaled scalars.
//!
//! Transmit (`execute_tx`): the ROS 1 bytes of one message to a dataset. Fixed-size ROS
//! messages use the same flat operation list; variable messages walk the monomorphized
//! `RosProgram`. The dataset is zeroed, the fields are written, and the CRC, if any, is
//! computed last.
//!
//! Neither allocates.

use std::collections::BTreeMap;
use std::ops::Range;

use hypha_wire::crc32::crc32_parts;

use crate::error::{ConfigError, TranslateError};
use crate::field::{Endianness, FieldCodec, Num, ScalarType, copy_swapped, read_ros_scalar};
use crate::manifest::{Integrity, Route, RouteField, check_alive, check_layout, crc_ranges};
use crate::ros::{RosProgram, Slots, packed_fields};
use crate::schema::RosSchema;
use crate::supervision::{Health, Supervisor};

/// How one mapped field transfers between a fieldbus dataset and a ROS 1 message.
#[derive(Debug, Clone, Copy)]
enum TransferMode {
    /// Identical non-bool whole scalar, unscaled, matching byte order (or 1-byte): raw copy.
    DirectCopy(usize),
    /// Identical non-bool whole scalar, unscaled, big-endian (2, 4 or 8 bytes): byte swap.
    DirectSwap(usize),
    /// Bit field, non-unit scale, bool normalization/check, or cross-type conversion.
    General,
}

/// One precompiled field transfer at a constant ROS byte offset.
#[derive(Debug, Clone, Copy)]
struct TransferOp {
    ros_offset: usize,
    ros_scalar: ScalarType,
    slot: usize,
    codec: FieldCodec,
    mode: TransferMode,
}

/// Precomputed ranges of an `Fcs32` integrity check.
#[derive(Debug, Clone)]
struct CrcPlan {
    crc_range: Range<usize>,
    first: Range<usize>,
    second: Range<usize>,
    byte_order: Endianness,
}

/// The compiled plan of one route, with the supervision state of its bus input.
#[derive(Debug, Clone)]
pub struct Plan {
    schema: RosSchema,
    ros: RosProgram,
    ops: Vec<TransferOp>,
    fixed_tx: bool,
    written_len: usize,
    fields: Vec<FieldCodec>,
    order: Endianness,
    dataset_size: usize,
    min_len: Option<usize>,
    crc: Option<CrcPlan>,
    alive_field: Option<usize>,
    supervisor: Supervisor,
}

impl Plan {
    /// The plan of `route` over the message type `schema`. `silence_ms` and
    /// `stagnation_ms` supervise the input of [`Plan::execute_tx`]; zero turns one off.
    ///
    /// # Errors
    /// [`ConfigError::Invalid`] when the schema's type is not the route's, or a field's
    /// path is not a number field of the message.
    pub fn compile(
        route: &Route,
        schema: RosSchema,
        silence_ms: u32,
        stagnation_ms: u32,
    ) -> Result<Self, ConfigError> {
        let context = format!("route `{}`", route.name);
        if !route.msg_type.is_empty() && schema.data_type != route.msg_type {
            return Err(ConfigError::Invalid(format!(
                "{context}: the topic carries {}, the route names {}",
                schema.data_type, route.msg_type
            )));
        }
        let resolved = resolve_route_fields(route, &schema, &context)?;
        let route_fields = resolved.fields;
        let dataset_size = resolved.dataset_size;
        let alive_field = resolved.alive_field;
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
        let ops = coalesce_ops(raw_ops, alive_field);
        let crc = match route.integrity {
            Integrity::None => None,
            Integrity::Fcs32 { crc_offset, coverage, byte_order } => {
                let (crc_range, [first, second]) =
                    crc_ranges(dataset_size, crc_offset, coverage)
                        .ok_or_else(|| ConfigError::Invalid(format!("{context}: invalid CRC")))?;
                Some(CrcPlan { crc_range, first, second, byte_order })
            }
        };
        let fixed_tx = ros.is_fixed();
        let written_len = ros.written_len();
        Ok(Self {
            schema,
            ros,
            ops,
            fixed_tx,
            written_len,
            fields,
            order: route.endianness,
            dataset_size,
            min_len: route.min_len,
            crc,
            alive_field,
            supervisor: Supervisor::new(silence_ms, stagnation_ms, alive_field.is_some()),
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

    /// Translate the fieldbus bytes `received` into the ROS 1 message `out`. Returns the
    /// bytes written, [`Plan::message_len`].
    ///
    /// # Errors
    /// [`TranslateError::SizeMismatch`] for a dataset of the wrong size,
    /// [`TranslateError::Integrity`] for a failed CRC, [`TranslateError::OutOfRange`] for
    /// a value the ROS field cannot hold, and [`TranslateError::OutputTooSmall`].
    pub fn execute_rx(&self, received: &[u8], out: &mut [u8]) -> Result<usize, TranslateError> {
        let dataset = self.dataset(received)?;
        if !self.integrity_holds(dataset) {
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
    /// framework clock, which the supervision of the bus input reads. Returns the bytes
    /// written, the dataset size.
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
        let alive = if self.fixed_tx {
            self.execute_tx_fixed(message, dataset)?
        } else {
            let mut writer = DatasetWriter {
                fields: &self.fields,
                dataset,
                order: self.order,
                alive_field: self.alive_field,
                alive: None,
            };
            self.ros.read(message, &mut writer)?;
            writer.alive
        };
        self.seal(dataset)?;
        self.supervisor.observe(now_nanos, alive);
        Ok(self.dataset_size)
    }

    fn execute_tx_fixed(
        &self,
        message: &[u8],
        dataset: &mut [u8],
    ) -> Result<Option<Num>, TranslateError> {
        match message.len().cmp(&self.written_len) {
            std::cmp::Ordering::Less => return Err(TranslateError::Truncated),
            std::cmp::Ordering::Greater => return Err(TranslateError::TrailingBytes),
            std::cmp::Ordering::Equal => {}
        }
        let mut alive = None;
        for op in &self.ops {
            match op.mode {
                TransferMode::DirectCopy(width) => {
                    let src = slice_at(message, op.ros_offset, width)?;
                    let dst = slice_mut_at(dataset, op.codec.offset, width)?;
                    dst.copy_from_slice(src);
                    if self.alive_field == Some(op.slot) {
                        alive = Some(read_ros_scalar(op.ros_scalar, src)?);
                    }
                }
                TransferMode::DirectSwap(width) => {
                    let src = slice_at(message, op.ros_offset, width)?;
                    let dst = slice_mut_at(dataset, op.codec.offset, width)?;
                    copy_swapped(src, dst)?;
                    if self.alive_field == Some(op.slot) {
                        alive = Some(read_ros_scalar(op.ros_scalar, src)?);
                    }
                }
                TransferMode::General => {
                    let src = slice_at(message, op.ros_offset, op.ros_scalar.width())?;
                    let value = read_ros_scalar(op.ros_scalar, src)?;
                    op.codec.write(dataset, self.order, value, op.slot)?;
                    if self.alive_field == Some(op.slot) {
                        alive = Some(value);
                    }
                }
            }
        }
        Ok(alive)
    }

    /// The health of the bus input at `now_nanos`, as [`Plan::execute_tx`] saw it.
    #[must_use]
    pub fn health(&self, now_nanos: i64) -> Health {
        self.supervisor.health(now_nanos)
    }

    #[inline]
    fn integrity_holds(&self, dataset: &[u8]) -> bool {
        let Some(plan) = &self.crc else {
            return true;
        };
        let Some(stored_bytes) = dataset.get(plan.crc_range.clone()) else {
            return false;
        };
        let Ok(word): Result<[u8; 4], _> = stored_bytes.try_into() else {
            return false;
        };
        let stored = match plan.byte_order {
            Endianness::Little => u32::from_le_bytes(word),
            Endianness::Big => u32::from_be_bytes(word),
        };
        let first = dataset.get(plan.first.clone()).unwrap_or_default();
        let second = dataset.get(plan.second.clone()).unwrap_or_default();
        crc32_parts(&[first, second]) == stored
    }

    /// Write the CRC of `dataset` into it, when the route has one.
    #[inline]
    fn seal(&self, dataset: &mut [u8]) -> Result<(), TranslateError> {
        let Some(plan) = &self.crc else {
            return Ok(());
        };
        let first = dataset.get(plan.first.clone()).unwrap_or_default();
        let second = dataset.get(plan.second.clone()).unwrap_or_default();
        let crc = crc32_parts(&[first, second]);
        let bytes = match plan.byte_order {
            Endianness::Little => crc.to_le_bytes(),
            Endianness::Big => crc.to_be_bytes(),
        };
        let slot = dataset.get_mut(plan.crc_range.clone()).ok_or(TranslateError::Integrity)?;
        slot.copy_from_slice(&bytes);
        Ok(())
    }
}

struct ResolvedFields<'a> {
    fields: std::borrow::Cow<'a, [RouteField]>,
    dataset_size: usize,
    alive_field: Option<usize>,
}

fn resolve_route_fields<'a>(
    route: &'a Route,
    schema: &RosSchema,
    context: &str,
) -> Result<ResolvedFields<'a>, ConfigError> {
    if !route.fields.is_empty() {
        let alive_field = match route.alive_field.as_deref() {
            None => None,
            Some(name) => Some(
                check_alive(&route.fields, name, route.direction)
                    .map_err(|reason| ConfigError::Invalid(format!("{context}: {reason}")))?,
            ),
        };
        return Ok(ResolvedFields {
            fields: std::borrow::Cow::Borrowed(&route.fields),
            dataset_size: route.dataset_size,
            alive_field,
        });
    }
    let (auto_fields, packed_size) =
        packed_fields(schema).map_err(|error| error.within(context))?;
    let dataset_size = if route.dataset_size == 0 { packed_size } else { route.dataset_size };
    check_layout(&auto_fields, route.endianness, dataset_size, route.integrity)
        .map_err(|reason| ConfigError::Invalid(format!("{context}: {reason}")))?;
    let alive_field = match route.alive_field.as_deref() {
        None => None,
        Some(name) => Some(
            check_alive(&auto_fields, name, route.direction)
                .map_err(|reason| ConfigError::Invalid(format!("{context}: {reason}")))?,
        ),
    };
    Ok(ResolvedFields { fields: std::borrow::Cow::Owned(auto_fields), dataset_size, alive_field })
}

/// Merge adjacent `DirectCopy` operations that are contiguous in both the ROS message and
/// the fieldbus dataset (skipping the `alive_field` so TX still inspects it).
fn coalesce_ops(ops: Vec<TransferOp>, alive_field: Option<usize>) -> Vec<TransferOp> {
    let mut merged: Vec<TransferOp> = Vec::with_capacity(ops.len());
    for op in ops {
        if alive_field != Some(op.slot)
            && let TransferMode::DirectCopy(width) = op.mode
            && let Some(prev) = merged.last_mut()
            && alive_field != Some(prev.slot)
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
