//! The builtin scalar types of ROS 1: their values, wire encoding, text parsing and
//! text printing. Every tool reads and writes a builtin through here, so a rule for
//! `time`, `char` or a range lives once.

use std::fmt::Write as _;

use crate::codec::{CodecError, Reader};
use crate::msgdef::spec::{FieldType, Kind};

/// One builtin value, decoded.
#[derive(Debug, Clone, PartialEq)]
pub enum ScalarValue {
    /// `bool`.
    Bool(bool),
    /// `int8`, `byte`, `int16`, `int32`, `int64`.
    Int(i64),
    /// `uint8`, `char`, `uint16`, `uint32`, `uint64`.
    UInt(u64),
    /// `float32`, `float64`.
    Float(f64),
    /// `string`, as bytes: a ROS string need not be UTF-8.
    Text(Vec<u8>),
    /// `time`: seconds and nanoseconds.
    Time(u32, u32),
    /// `duration`: seconds and nanoseconds, both carrying the sign.
    Duration(i32, i32),
}

/// The base a number is shown in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Radix {
    /// Decimal.
    Dec,
    /// `0x` hexadecimal.
    Hex,
    /// `0b` binary.
    Bin,
}

/// Byte width of an integer type, or `None` for any other type.
#[must_use]
pub fn integer_width(type_name: &str) -> Option<usize> {
    let field_type = FieldType::from_name(type_name)?;
    matches!(field_type.kind(), Kind::Signed | Kind::Unsigned).then(|| field_type.width()).flatten()
}

/// Byte width of a builtin on the wire, `None` for a `string`, which has a length
/// prefix, and for any other type.
#[must_use]
pub fn fixed_width(type_name: &str) -> Option<usize> {
    FieldType::from_name(type_name)?.width()
}

/// The value of one byte of a one-byte builtin: `bool`, `byte`, `int8`, `uint8` or
/// `char`. Any other type reads as unsigned.
#[must_use]
pub fn byte_scalar(type_name: &str, byte: u8) -> ScalarValue {
    let field_type = FieldType::from_name(type_name).filter(|ty| ty.width() == Some(1));
    match field_type.map(|ty| ty.kind()) {
        Some(Kind::Bool) => ScalarValue::Bool(byte != 0),
        Some(Kind::Signed) => ScalarValue::Int(i8::from_le_bytes([byte]).into()),
        _ => ScalarValue::UInt(byte.into()),
    }
}

fn is_signed(type_name: &str) -> bool {
    FieldType::from_name(type_name).is_some_and(|field_type| field_type.kind() == Kind::Signed)
}

/// Decodes one builtin value from its full wire encoding.
///
/// # Errors
/// Returns the reason when `wire` is not one value of `type_name`.
pub fn read_scalar(type_name: &str, wire: &[u8]) -> Result<ScalarValue, String> {
    let mut reader = Reader::new(wire);
    let failed = |cause: CodecError| format!("{type_name}: {cause}");
    let value = match type_name {
        "bool" | "int8" | "byte" | "uint8" | "char" => {
            byte_scalar(type_name, reader.read_u8().map_err(failed)?)
        }
        "int16" => ScalarValue::Int(reader.read_i16().map_err(failed)?.into()),
        "uint16" => ScalarValue::UInt(reader.read_u16().map_err(failed)?.into()),
        "int32" => ScalarValue::Int(reader.read_i32().map_err(failed)?.into()),
        "uint32" => ScalarValue::UInt(reader.read_u32().map_err(failed)?.into()),
        "int64" => ScalarValue::Int(reader.read_i64().map_err(failed)?),
        "uint64" => ScalarValue::UInt(reader.read_u64().map_err(failed)?),
        "float32" => ScalarValue::Float(reader.read_f32().map_err(failed)?.into()),
        "float64" => ScalarValue::Float(reader.read_f64().map_err(failed)?),
        "string" => ScalarValue::Text(reader.read_string().map_err(failed)?.to_vec()),
        "time" => {
            let (sec, nsec) = reader.read_time().map_err(failed)?;
            ScalarValue::Time(sec, nsec)
        }
        "duration" => {
            let (sec, nsec) = reader.read_duration().map_err(failed)?;
            ScalarValue::Duration(sec, nsec)
        }
        _ => return Err(format!("{type_name} is not a builtin type")),
    };
    if !reader.is_empty() {
        return Err(format!("{type_name}: {} bytes left over", reader.remaining()));
    }
    Ok(value)
}

/// Parses override text against `type_name`. Integers take an optional `-`, then
/// `0x`, `0b` or decimal digits; time and duration take `sec.fraction`; a string
/// takes `\xNN` and `\\` escapes.
///
/// # Errors
/// Returns the reason, naming the type, when the text is not a value of it.
pub fn parse_value(type_name: &str, text: &str) -> Result<ScalarValue, String> {
    let text = if type_name == "string" { text } else { text.trim() };
    let refused = |why: &str| format!("'{text}' is not a {type_name}: {why}");
    match type_name {
        "bool" => match text {
            "true" | "1" => Ok(ScalarValue::Bool(true)),
            "false" | "0" => Ok(ScalarValue::Bool(false)),
            _ => Err(refused("expected true or false")),
        },
        "float32" | "float64" => {
            let value: f64 = text.parse().map_err(|_| refused("not a number"))?;
            let too_large =
                type_name == "float32" && value.is_finite() && value.abs() > f64::from(f32::MAX);
            if too_large {
                return Err(refused("out of range"));
            }
            Ok(ScalarValue::Float(value))
        }
        "string" => unescape(text).map(ScalarValue::Text).map_err(|why| refused(&why)),
        "time" => {
            let (negative, sec, nsec) =
                parse_sec_nsec(text).ok_or_else(|| refused("expected sec.nsec"))?;
            if negative {
                return Err(refused("a time is not negative"));
            }
            let sec = u32::try_from(sec).map_err(|_| refused("out of range"))?;
            Ok(ScalarValue::Time(sec, nsec))
        }
        "duration" => {
            let (negative, sec, nsec) =
                parse_sec_nsec(text).ok_or_else(|| refused("expected sec.nsec"))?;
            let sec = i32::try_from(sec).map_err(|_| refused("out of range"))?;
            let nsec = i32::try_from(nsec).map_err(|_| refused("out of range"))?;
            if negative {
                Ok(ScalarValue::Duration(sec.saturating_neg(), nsec.saturating_neg()))
            } else {
                Ok(ScalarValue::Duration(sec, nsec))
            }
        }
        _ => {
            let width = integer_width(type_name).ok_or_else(|| refused("unknown type"))?;
            let value = parse_integer(text).ok_or_else(|| refused("not an integer"))?;
            integer_value(type_name, width, value).ok_or_else(|| refused("out of range"))
        }
    }
}

/// An optional `-`, then `0x`/`0b`/decimal digits.
fn parse_integer(text: &str) -> Option<i128> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let lower = digits.to_ascii_lowercase();
    let magnitude = if let Some(hex) = lower.strip_prefix("0x") {
        u64::from_str_radix(hex, 16).ok()?
    } else if let Some(bin) = lower.strip_prefix("0b") {
        u64::from_str_radix(bin, 2).ok()?
    } else {
        lower.parse::<u64>().ok()?
    };
    let magnitude = i128::from(magnitude);
    Some(if negative { magnitude.checked_neg()? } else { magnitude })
}

/// `value` as a value of the integer type, or `None` when it does not fit.
fn integer_value(type_name: &str, width: usize, value: i128) -> Option<ScalarValue> {
    let bits = u32::try_from(width.checked_mul(8)?).ok()?;
    if is_signed(type_name) {
        let limit = 1_i128.checked_shl(bits.checked_sub(1)?)?;
        let fits = value >= limit.checked_neg()? && value < limit;
        fits.then(|| i64::try_from(value).ok().map(ScalarValue::Int)).flatten()
    } else {
        let limit = 1_i128.checked_shl(bits)?;
        let fits = value >= 0 && value < limit;
        fits.then(|| u64::try_from(value).ok().map(ScalarValue::UInt)).flatten()
    }
}

/// `[-]sec[.fraction]` with up to 9 fraction digits: sign, seconds, nanoseconds.
fn parse_sec_nsec(text: &str) -> Option<(bool, u64, u32)> {
    let (negative, body) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (sec_text, fraction) = body.split_once('.').unwrap_or((body, ""));
    let digits_only = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if sec_text.is_empty() || fraction.len() > 9 || !digits_only(sec_text) || !digits_only(fraction)
    {
        return None;
    }
    let sec = sec_text.parse().ok()?;
    let padded = format!("{fraction:0<9}");
    let nsec = padded.parse().ok()?;
    Some((negative, sec, nsec))
}

fn unescape(text: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        rest = tail;
        if byte != b'\\' {
            bytes.push(byte);
            continue;
        }
        match rest {
            [b'\\', tail @ ..] => {
                bytes.push(b'\\');
                rest = tail;
            }
            [b'x', high, low, tail @ ..] => {
                let pair = [*high, *low];
                let hex = std::str::from_utf8(&pair).map_err(|_| "bad \\x escape".to_owned())?;
                bytes.push(u8::from_str_radix(hex, 16).map_err(|_| "bad \\x escape".to_owned())?);
                rest = tail;
            }
            _ => return Err("an escape is \\\\ or \\xNN".to_owned()),
        }
    }
    Ok(bytes)
}

/// Encodes one value as `type_name`, in the full wire encoding.
///
/// # Errors
/// Returns the reason when the value is not of that type or does not fit it.
pub fn encode_scalar(type_name: &str, value: &ScalarValue) -> Result<Vec<u8>, String> {
    let mismatch = || format!("{value:?} is not a {type_name}");
    match (type_name, value) {
        ("bool", ScalarValue::Bool(flag)) => Ok(vec![u8::from(*flag)]),
        ("float32", ScalarValue::Float(number)) => {
            if number.is_finite() && number.abs() > f64::from(f32::MAX) {
                return Err(format!("{number} is out of range for float32"));
            }
            // The range is checked above; the narrowing rounds to the nearest float32.
            #[expect(
                clippy::cast_possible_truncation,
                reason = "a float32 field is written as f32: the narrowing is the field's own type"
            )]
            let narrow = *number as f32;
            Ok(narrow.to_le_bytes().to_vec())
        }
        ("float64", ScalarValue::Float(number)) => Ok(number.to_le_bytes().to_vec()),
        ("string", ScalarValue::Text(bytes)) => {
            let length = u32::try_from(bytes.len()).map_err(|_| "string too long".to_owned())?;
            let mut wire = length.to_le_bytes().to_vec();
            wire.extend_from_slice(bytes);
            Ok(wire)
        }
        ("time", ScalarValue::Time(sec, nsec)) => {
            Ok([sec.to_le_bytes(), nsec.to_le_bytes()].concat())
        }
        ("duration", ScalarValue::Duration(sec, nsec)) => {
            Ok([sec.to_le_bytes(), nsec.to_le_bytes()].concat())
        }
        (_, ScalarValue::Int(_) | ScalarValue::UInt(_)) => {
            let width = integer_width(type_name).ok_or_else(mismatch)?;
            let wide = match value {
                ScalarValue::Int(number) => i128::from(*number),
                ScalarValue::UInt(number) => i128::from(*number),
                _ => return Err(mismatch()),
            };
            integer_value(type_name, width, wide)
                .ok_or_else(|| format!("{wide} is out of range for {type_name}"))?;
            let bytes = wide.to_le_bytes();
            Ok(bytes.get(..width).ok_or_else(mismatch)?.to_vec())
        }
        _ => Err(mismatch()),
    }
}

/// Shows a value: integers in `radix`, floats with 6 significant digits, strings
/// with `\xNN` for bytes that are not printable ASCII, time as `sec.nnnnnnnnn`.
#[must_use]
pub fn format_value(value: &ScalarValue, radix: Radix) -> String {
    match value {
        ScalarValue::Bool(flag) => flag.to_string(),
        ScalarValue::Int(number) => {
            let sign = if *number < 0 { "-" } else { "" };
            format!("{sign}{}", format_magnitude(number.unsigned_abs(), radix))
        }
        ScalarValue::UInt(number) => format_magnitude(*number, radix),
        ScalarValue::Float(number) => format_significant(*number),
        ScalarValue::Text(bytes) => escape(bytes),
        ScalarValue::Time(sec, nsec) => format!("{sec}.{nsec:09}"),
        ScalarValue::Duration(sec, nsec) => {
            let sign = if *sec < 0 || *nsec < 0 { "-" } else { "" };
            format!("{sign}{}.{:09}", sec.unsigned_abs(), nsec.unsigned_abs())
        }
    }
}

fn format_magnitude(number: u64, radix: Radix) -> String {
    match radix {
        Radix::Dec => number.to_string(),
        Radix::Hex => format!("{number:#x}"),
        Radix::Bin => format!("{number:#b}"),
    }
}

/// A string's bytes as text: printable ASCII as is, `\\` for a backslash and
/// `\xNN` for every other byte. [`parse_value`] reads it back.
#[must_use]
pub fn escape(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len());
    for &byte in bytes {
        match byte {
            b'\\' => text.push_str("\\\\"),
            b' '..=b'~' => text.push(char::from(byte)),
            _ => {
                let _ = write!(text, "\\x{byte:02X}");
            }
        }
    }
    text
}

/// Formats `value` the way a stream with 6 significant digits and default
/// (neither fixed nor scientific) float formatting would: whichever of
/// fixed-point or scientific notation is shorter for the magnitude, trailing
/// zeros dropped, and a signed two-digit exponent in scientific form.
#[must_use]
pub fn format_significant(value: f64) -> String {
    let significant_digits: usize = 6;

    if value.is_nan() {
        return "nan".to_string();
    }
    if value.is_infinite() {
        return if value.is_sign_negative() { "-inf" } else { "inf" }.to_string();
    }
    if value == 0.0 {
        return if value.is_sign_negative() { "-0" } else { "0" }.to_string();
    }

    let fractional_digits = significant_digits.saturating_sub(1);
    let scientific = format!("{value:.fractional_digits$e}");
    let Some((mantissa, exponent_text)) = scientific.split_once('e') else {
        return scientific;
    };
    let Ok(exponent) = exponent_text.parse::<i32>() else {
        return scientific;
    };

    let use_fixed_point =
        exponent >= -4 && exponent < i32::try_from(significant_digits).unwrap_or(i32::MAX);
    if use_fixed_point {
        let shift = exponent.unsigned_abs() as usize;
        let decimals = if exponent >= 0 {
            fractional_digits.saturating_sub(shift)
        } else {
            fractional_digits.saturating_add(shift)
        };
        strip_trailing_zeros(&format!("{value:.decimals$}"))
    } else {
        let sign = if exponent < 0 { '-' } else { '+' };
        format!("{}e{sign}{:02}", strip_trailing_zeros(mantissa), exponent.abs())
    }
}

fn strip_trailing_zeros(text: &str) -> String {
    if !text.contains('.') {
        return text.to_string();
    }
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// The value a builtin takes when a message leaves it out, as in ROS.
#[must_use]
pub fn zero_scalar(type_name: &str) -> ScalarValue {
    match type_name {
        "bool" => ScalarValue::Bool(false),
        "string" => ScalarValue::Text(Vec::new()),
        "float32" | "float64" => ScalarValue::Float(0.0),
        "time" => ScalarValue::Time(0, 0),
        "duration" => ScalarValue::Duration(0, 0),
        _ => ScalarValue::Int(0),
    }
}

/// A `time` or `duration` from whole seconds and nanoseconds.
///
/// # Errors
/// Returns the reason, naming the part, when one does not fit the type.
pub fn stamp_value(type_name: &str, secs: i64, nsecs: i64) -> Result<ScalarValue, String> {
    let range = |name: &str| format!("{name} is out of range for a {type_name}");
    if type_name == "time" {
        Ok(ScalarValue::Time(
            u32::try_from(secs).map_err(|_| range("secs"))?,
            u32::try_from(nsecs).map_err(|_| range("nsecs"))?,
        ))
    } else {
        Ok(ScalarValue::Duration(
            i32::try_from(secs).map_err(|_| range("secs"))?,
            i32::try_from(nsecs).map_err(|_| range("nsecs"))?,
        ))
    }
}
