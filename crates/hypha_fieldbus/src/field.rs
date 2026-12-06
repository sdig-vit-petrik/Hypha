//! One field of a fieldbus dataset: where its bits sit, and how a value goes in and out.
//!
//! A field reads its container, the bytes of its type at its offset, in the route's byte
//! order. A bit field takes `bits` bits of the container, counted from bit `bit` of the
//! container's value (bit 0 the least significant). A signed bit field is sign-extended.
//! The value read is multiplied by the field's `scale`; on the way out it is divided by it.

use crate::error::TranslateError;

/// The type of a fieldbus field's container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalarType {
    /// One byte, 0 false and anything else true. Written as 0 or 1.
    Bool,
    /// An unsigned 8-bit integer.
    U8,
    /// An unsigned 16-bit integer.
    U16,
    /// An unsigned 32-bit integer.
    U32,
    /// An unsigned 64-bit integer.
    U64,
    /// A signed 8-bit integer.
    I8,
    /// A signed 16-bit integer.
    I16,
    /// A signed 32-bit integer.
    I32,
    /// A signed 64-bit integer.
    I64,
    /// An IEEE-754 32-bit float.
    F32,
    /// An IEEE-754 64-bit float.
    F64,
}

/// The manifest spelling of each type, in the order of its C ABI code.
const NAMES: [(ScalarType, &str); 11] = [
    (ScalarType::Bool, "bool"),
    (ScalarType::U8, "u8"),
    (ScalarType::U16, "u16"),
    (ScalarType::U32, "u32"),
    (ScalarType::U64, "u64"),
    (ScalarType::I8, "i8"),
    (ScalarType::I16, "i16"),
    (ScalarType::I32, "i32"),
    (ScalarType::I64, "i64"),
    (ScalarType::F32, "f32"),
    (ScalarType::F64, "f64"),
];

impl ScalarType {
    /// The type of a manifest spelling, such as `u16`.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        NAMES.iter().find(|(_, spelled)| *spelled == name).map(|(scalar, _)| *scalar)
    }

    /// The manifest spelling.
    #[must_use]
    pub fn name(self) -> &'static str {
        NAMES.iter().find(|(scalar, _)| *scalar == self).map_or("", |(_, name)| name)
    }

    /// The bytes of the container.
    #[must_use]
    pub const fn width(self) -> usize {
        match self {
            Self::Bool | Self::U8 | Self::I8 => 1,
            Self::U16 | Self::I16 => 2,
            Self::U32 | Self::I32 | Self::F32 => 4,
            Self::U64 | Self::I64 | Self::F64 => 8,
        }
    }

    /// True for the signed integer types.
    #[must_use]
    pub const fn is_signed(self) -> bool {
        matches!(self, Self::I8 | Self::I16 | Self::I32 | Self::I64)
    }

    /// True for the float types.
    #[must_use]
    pub const fn is_float(self) -> bool {
        matches!(self, Self::F32 | Self::F64)
    }
}

/// The byte order of a dataset's multi-byte fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endianness {
    /// Most significant byte first, network order.
    Big,
    /// Least significant byte first.
    Little,
}

/// A bit field inside a container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BitRange {
    /// The first bit, 0 the least significant bit of the container's value.
    pub bit: u32,
    /// The width in bits, 1 or more.
    pub bits: u32,
}

/// A value on its way between a fieldbus field and a ROS field.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Num {
    /// An unsigned integer or a boolean (0 or 1).
    Unsigned(u64),
    /// A signed integer.
    Signed(i64),
    /// A float.
    Float(f64),
}

impl Num {
    /// The value as a float.
    #[must_use]
    #[expect(clippy::cast_precision_loss, reason = "a float target takes the nearest value")]
    pub fn as_f64(self) -> f64 {
        match self {
            Self::Unsigned(value) => value as f64,
            Self::Signed(value) => value as f64,
            Self::Float(value) => value,
        }
    }

    /// The value as an integer in `[min, max]`; a float is rounded to the nearest. `None`
    /// for a value outside the range, or a float that is not finite.
    #[must_use]
    pub fn as_integer(self, min: i128, max: i128) -> Option<i128> {
        let value = match self {
            Self::Unsigned(value) => i128::from(value),
            Self::Signed(value) => i128::from(value),
            Self::Float(value) => float_to_i128(value)?,
        };
        (min..=max).contains(&value).then_some(value)
    }
}

/// `value` rounded to the nearest integer, when it is finite and within the range of `i64`
/// or `u64`.
#[expect(clippy::cast_possible_truncation, reason = "the range is checked before the cast")]
fn float_to_i128(value: f64) -> Option<i128> {
    const LIMIT: f64 = 18_446_744_073_709_551_616.0; // 2^64
    let rounded = value.round();
    (rounded.is_finite() && rounded.abs() < LIMIT).then_some(rounded as i128)
}

/// One field of a dataset, as a translation plan reads and writes it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FieldCodec {
    /// The first byte of the container.
    pub offset: usize,
    /// The container's type.
    pub scalar: ScalarType,
    /// The bit field inside the container, `None` for the whole container.
    pub bits: Option<BitRange>,
    /// The factor from the raw value to the ROS value.
    pub scale: f64,
}

impl FieldCodec {
    /// The container's bytes in `dataset`.
    fn container<'a>(&self, dataset: &'a [u8]) -> Result<&'a [u8], TranslateError> {
        let end = self.offset.checked_add(self.scalar.width()).ok_or(TranslateError::Truncated)?;
        dataset.get(self.offset..end).ok_or(TranslateError::Truncated)
    }

    /// True when the field carries the default identity scale (`1.0`).
    #[inline]
    pub(crate) fn is_unscaled(&self) -> bool {
        self.scale.to_bits() == 1.0_f64.to_bits()
    }

    /// The value of the field in `dataset`, scaled.
    ///
    /// # Errors
    /// [`TranslateError::Truncated`] when the container is not inside `dataset`.
    #[inline]
    pub fn read(&self, dataset: &[u8], order: Endianness) -> Result<Num, TranslateError> {
        let raw = load(self.container(dataset)?, order);
        let value = match self.bits {
            Some(range) => {
                let field = (raw >> range.bit) & mask(range.bits);
                if self.scalar.is_signed() {
                    Num::Signed(sign_extend(field, range.bits))
                } else {
                    Num::Unsigned(field)
                }
            }
            None => whole(self.scalar, raw),
        };
        Ok(if self.is_unscaled() { value } else { Num::Float(value.as_f64() * self.scale) })
    }

    /// Write `value`, divided by the scale, into the field in `dataset`. The bits outside a
    /// bit field keep their value.
    ///
    /// # Errors
    /// [`TranslateError::Truncated`] when the container is not inside `dataset`, and
    /// [`TranslateError::OutOfRange`] when the value does not fit the field.
    #[inline]
    pub fn write(
        &self,
        dataset: &mut [u8],
        order: Endianness,
        value: Num,
        field_index: usize,
    ) -> Result<(), TranslateError> {
        let value =
            if self.is_unscaled() { value } else { Num::Float(value.as_f64() / self.scale) };
        let out_of_range = TranslateError::OutOfRange { field: field_index };
        let raw = match self.bits {
            Some(range) => {
                let (min, max) = bit_range_limits(self.scalar.is_signed(), range.bits);
                let fitted = value.as_integer(min, max).ok_or(out_of_range)?;
                #[expect(clippy::cast_possible_truncation, reason = "masked to the field width")]
                #[expect(clippy::cast_sign_loss, reason = "two's complement, masked")]
                let bits = (fitted as u64) & mask(range.bits);
                let container = load(self.container(dataset)?, order);
                (container & !(mask(range.bits) << range.bit)) | (bits << range.bit)
            }
            None => encode_whole(self.scalar, value).ok_or(out_of_range)?,
        };
        let end = self.offset.checked_add(self.scalar.width()).ok_or(TranslateError::Truncated)?;
        let slot = dataset.get_mut(self.offset..end).ok_or(TranslateError::Truncated)?;
        store(slot, order, raw);
        Ok(())
    }
}

/// The value of a whole container.
#[expect(clippy::cast_possible_truncation, reason = "the container holds only `width` bytes")]
#[expect(clippy::cast_possible_wrap, reason = "two's complement reinterpretation")]
fn whole(scalar: ScalarType, raw: u64) -> Num {
    match scalar {
        ScalarType::Bool => Num::Unsigned(u64::from(raw != 0)),
        ScalarType::U8 | ScalarType::U16 | ScalarType::U32 | ScalarType::U64 => Num::Unsigned(raw),
        ScalarType::I8 => Num::Signed(i64::from(raw as u8 as i8)),
        ScalarType::I16 => Num::Signed(i64::from(raw as u16 as i16)),
        ScalarType::I32 => Num::Signed(i64::from(raw as u32 as i32)),
        ScalarType::I64 => Num::Signed(raw as i64),
        ScalarType::F32 => Num::Float(f64::from(f32::from_bits(raw as u32))),
        ScalarType::F64 => Num::Float(f64::from_bits(raw)),
    }
}

/// The raw container bits of `value` as a whole `scalar`, `None` when it does not fit.
#[expect(clippy::cast_possible_truncation, reason = "the range is checked first")]
#[expect(clippy::cast_sign_loss, reason = "two's complement, masked to the width")]
fn encode_whole(scalar: ScalarType, value: Num) -> Option<u64> {
    let width_bits = u32::try_from(scalar.width()).ok()?.checked_mul(8)?;
    match scalar {
        ScalarType::Bool => match value.as_integer(0, 1)? {
            0 => Some(0),
            _ => Some(1),
        },
        ScalarType::F32 => {
            let float = value.as_f64();
            let narrowed = float as f32;
            (float.is_finite() == narrowed.is_finite()).then_some(u64::from(narrowed.to_bits()))
        }
        ScalarType::F64 => Some(value.as_f64().to_bits()),
        _ => {
            let (min, max) = bit_range_limits(scalar.is_signed(), width_bits);
            Some((value.as_integer(min, max)? as u64) & mask(width_bits))
        }
    }
}

/// The smallest and largest value of a `bits`-wide field.
fn bit_range_limits(signed: bool, bits: u32) -> (i128, i128) {
    let span = 1_i128.checked_shl(bits).unwrap_or(i128::MAX);
    if signed {
        let half = span / 2;
        (half.saturating_neg(), half.saturating_sub(1))
    } else {
        (0, span.saturating_sub(1))
    }
}

/// The low `bits` bits set.
fn mask(bits: u32) -> u64 {
    1_u64.checked_shl(bits).map_or(u64::MAX, |bit| bit.wrapping_sub(1))
}

/// `value`, a `bits`-wide two's complement number, as an `i64`.
#[expect(clippy::cast_possible_wrap, reason = "two's complement reinterpretation")]
fn sign_extend(value: u64, bits: u32) -> i64 {
    let unused = 64_u32.saturating_sub(bits);
    ((value << unused) as i64) >> unused
}

/// The container bytes as an integer.
#[inline]
fn load(bytes: &[u8], order: Endianness) -> u64 {
    match (bytes, order) {
        (&[b0], _) => u64::from(b0),
        (&[b0, b1], Endianness::Big) => u64::from(u16::from_be_bytes([b0, b1])),
        (&[b0, b1], Endianness::Little) => u64::from(u16::from_le_bytes([b0, b1])),
        (&[b0, b1, b2, b3], Endianness::Big) => u64::from(u32::from_be_bytes([b0, b1, b2, b3])),
        (&[b0, b1, b2, b3], Endianness::Little) => u64::from(u32::from_le_bytes([b0, b1, b2, b3])),
        (&[b0, b1, b2, b3, b4, b5, b6, b7], Endianness::Big) => {
            u64::from_be_bytes([b0, b1, b2, b3, b4, b5, b6, b7])
        }
        (&[b0, b1, b2, b3, b4, b5, b6, b7], Endianness::Little) => {
            u64::from_le_bytes([b0, b1, b2, b3, b4, b5, b6, b7])
        }
        (_, Endianness::Big) => bytes.iter().fold(0, |acc, &byte| (acc << 8) | u64::from(byte)),
        (_, Endianness::Little) => {
            bytes.iter().rev().fold(0, |acc, &byte| (acc << 8) | u64::from(byte))
        }
    }
}

/// `value` into the container bytes.
#[inline]
#[expect(clippy::cast_possible_truncation, reason = "width matches the integer cast")]
fn store(slot: &mut [u8], order: Endianness, value: u64) {
    match (slot.len(), order) {
        (1, _) => slot.copy_from_slice(&[value as u8]),
        (2, Endianness::Big) => slot.copy_from_slice(&(value as u16).to_be_bytes()),
        (2, Endianness::Little) => slot.copy_from_slice(&(value as u16).to_le_bytes()),
        (4, Endianness::Big) => slot.copy_from_slice(&(value as u32).to_be_bytes()),
        (4, Endianness::Little) => slot.copy_from_slice(&(value as u32).to_le_bytes()),
        (8, Endianness::Big) => slot.copy_from_slice(&value.to_be_bytes()),
        (8, Endianness::Little) => slot.copy_from_slice(&value.to_le_bytes()),
        (width, _) => {
            let little = value.to_le_bytes();
            for (index, byte) in slot.iter_mut().enumerate() {
                let position = match order {
                    Endianness::Little => index,
                    Endianness::Big => width.saturating_sub(index).saturating_sub(1),
                };
                *byte = little.get(position).copied().unwrap_or(0);
            }
        }
    }
}

/// Copy a 2-, 4- or 8-byte scalar reversing its byte order (big <-> little endian).
#[inline]
pub(crate) fn copy_swapped(src: &[u8], dst: &mut [u8]) -> Result<(), TranslateError> {
    match (src, dst.len()) {
        (&[b0, b1], 2) => dst.copy_from_slice(&[b1, b0]),
        (&[b0, b1, b2, b3], 4) => dst.copy_from_slice(&[b3, b2, b1, b0]),
        (&[b0, b1, b2, b3, b4, b5, b6, b7], 8) => {
            dst.copy_from_slice(&[b7, b6, b5, b4, b3, b2, b1, b0]);
        }
        _ => return Err(TranslateError::Truncated),
    }
    Ok(())
}

/// Read a whole little-endian ROS scalar directly as [`Num`].
#[inline]
pub(crate) fn read_ros_scalar(scalar: ScalarType, bytes: &[u8]) -> Result<Num, TranslateError> {
    if bytes.len() != scalar.width() {
        return Err(TranslateError::Truncated);
    }
    Ok(whole(scalar, load(bytes, Endianness::Little)))
}

#[cfg(test)]
mod tests {
    use super::{BitRange, Endianness, FieldCodec, Num, ScalarType, TranslateError};

    fn codec(
        offset: usize,
        scalar: ScalarType,
        bits: Option<(u32, u32)>,
        scale: f64,
    ) -> FieldCodec {
        FieldCodec { offset, scalar, bits: bits.map(|(bit, bits)| BitRange { bit, bits }), scale }
    }

    #[test]
    fn every_type_round_trips_in_both_orders() {
        let cases = [
            (ScalarType::Bool, Num::Unsigned(1)),
            (ScalarType::U8, Num::Unsigned(200)),
            (ScalarType::U16, Num::Unsigned(0xBEEF)),
            (ScalarType::U32, Num::Unsigned(0xDEAD_BEEF)),
            (ScalarType::U64, Num::Unsigned(u64::MAX)),
            (ScalarType::I8, Num::Signed(-100)),
            (ScalarType::I16, Num::Signed(-30_000)),
            (ScalarType::I32, Num::Signed(-2_000_000_000)),
            (ScalarType::I64, Num::Signed(i64::MIN)),
            (ScalarType::F32, Num::Float(1.5)),
            (ScalarType::F64, Num::Float(-2.25e300)),
        ];
        for order in [Endianness::Big, Endianness::Little] {
            for (scalar, value) in cases {
                let field = codec(1, scalar, None, 1.0);
                let mut dataset = [0_u8; 10];
                assert_eq!(field.write(&mut dataset, order, value, 0), Ok(()));
                assert_eq!(field.read(&dataset, order), Ok(value), "{scalar:?} {order:?}");
            }
        }
    }

    #[test]
    fn byte_order_places_the_most_significant_byte() {
        let field = codec(0, ScalarType::U16, None, 1.0);
        let mut dataset = [0_u8; 2];
        assert_eq!(field.write(&mut dataset, Endianness::Big, Num::Unsigned(0x1234), 0), Ok(()));
        assert_eq!(dataset, [0x12, 0x34]);
        assert_eq!(field.write(&mut dataset, Endianness::Little, Num::Unsigned(0x1234), 0), Ok(()));
        assert_eq!(dataset, [0x34, 0x12]);
    }

    #[test]
    fn a_bit_field_keeps_its_neighbours_and_sign_extends() {
        let low = codec(0, ScalarType::U8, Some((0, 1)), 1.0);
        let high = codec(0, ScalarType::I8, Some((4, 4)), 1.0);
        let mut dataset = [0b0000_0110_u8];
        assert_eq!(low.write(&mut dataset, Endianness::Big, Num::Unsigned(1), 0), Ok(()));
        assert_eq!(high.write(&mut dataset, Endianness::Big, Num::Signed(-2), 1), Ok(()));
        assert_eq!(dataset, [0b1110_0111]);
        assert_eq!(high.read(&dataset, Endianness::Big), Ok(Num::Signed(-2)));
        assert_eq!(low.read(&dataset, Endianness::Big), Ok(Num::Unsigned(1)));
        let out = high.write(&mut dataset, Endianness::Big, Num::Signed(8), 1);
        assert_eq!(out, Err(TranslateError::OutOfRange { field: 1 }));
    }

    #[test]
    fn a_bit_field_spans_the_bytes_of_its_container_in_route_order() {
        let field = codec(0, ScalarType::U16, Some((4, 8)), 1.0);
        let mut big = [0_u8; 2];
        assert_eq!(field.write(&mut big, Endianness::Big, Num::Unsigned(0xAB), 0), Ok(()));
        assert_eq!(big, [0x0A, 0xB0]);
        let mut little = [0_u8; 2];
        assert_eq!(field.write(&mut little, Endianness::Little, Num::Unsigned(0xAB), 0), Ok(()));
        assert_eq!(little, [0xB0, 0x0A]);
    }

    #[test]
    fn a_scale_applies_on_read_and_is_undone_on_write() {
        let field = codec(0, ScalarType::U8, None, 0.5);
        let mut dataset = [0_u8];
        assert_eq!(field.write(&mut dataset, Endianness::Big, Num::Float(60.0), 0), Ok(()));
        assert_eq!(dataset, [120]);
        assert_eq!(field.read(&dataset, Endianness::Big), Ok(Num::Float(60.0)));
        let too_big = field.write(&mut dataset, Endianness::Big, Num::Float(200.0), 3);
        assert_eq!(too_big, Err(TranslateError::OutOfRange { field: 3 }));
    }

    #[test]
    fn a_value_outside_its_type_or_dataset_is_refused() {
        let mut dataset = [0_u8; 2];
        let u8_field = codec(0, ScalarType::U8, None, 1.0);
        let refused = [Num::Signed(-1), Num::Unsigned(256), Num::Float(f64::NAN)];
        for value in refused {
            let out = u8_field.write(&mut dataset, Endianness::Big, value, 0);
            assert_eq!(out, Err(TranslateError::OutOfRange { field: 0 }), "{value:?}");
        }
        let bool_field = codec(0, ScalarType::Bool, None, 1.0);
        let out = bool_field.write(&mut dataset, Endianness::Big, Num::Unsigned(2), 0);
        assert_eq!(out, Err(TranslateError::OutOfRange { field: 0 }));
        let past_end = codec(1, ScalarType::U16, None, 1.0);
        assert_eq!(past_end.read(&dataset, Endianness::Big), Err(TranslateError::Truncated));
        let f32_field = codec(0, ScalarType::F32, None, 1.0);
        let mut wide = [0_u8; 4];
        let out = f32_field.write(&mut wide, Endianness::Big, Num::Float(1e300), 2);
        assert_eq!(out, Err(TranslateError::OutOfRange { field: 2 }));
    }

    #[test]
    fn a_nonzero_byte_reads_as_true() {
        let field = codec(0, ScalarType::Bool, None, 1.0);
        assert_eq!(field.read(&[7], Endianness::Big), Ok(Num::Unsigned(1)));
        assert_eq!(ScalarType::parse("i16"), Some(ScalarType::I16));
        assert_eq!(ScalarType::I16.name(), "i16");
        assert_eq!(ScalarType::parse("int16"), None);
    }
}
