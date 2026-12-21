//! The JSON the server writes. It reads none: step 1 takes no request body.

use std::borrow::Cow;
use std::fmt::{self, Display, Write};

use hypha_sdk::reflect::Value;
use hypha_sdk::reflect::scalar::ScalarValue;

/// A JSON value.
#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    /// `null`.
    Null,
    /// `true` or `false`.
    Bool(bool),
    /// An integer.
    Int(i64),
    /// Nanoseconds written as seconds with nine decimals, exactly.
    Seconds(i64),
    /// A number of a message; one that is not finite is written `null`.
    Number(f64),
    /// A string.
    Str(String),
    /// An array.
    Arr(Vec<Json>),
    /// An object, its keys in the order given.
    Obj(Vec<(Cow<'static, str>, Json)>),
}

/// A string value.
#[must_use]
pub fn s(text: impl Into<String>) -> Json {
    Json::Str(text.into())
}

/// An object of `pairs`.
#[must_use]
pub fn obj<const N: usize>(pairs: [(&'static str, Json); N]) -> Json {
    Json::Obj(pairs.into_iter().map(|(key, value)| (Cow::Borrowed(key), value)).collect())
}

impl Display for Json {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Json::Bool(value) => write!(out, "{value}"),
            Json::Int(value) => write!(out, "{value}"),
            Json::Seconds(nanos) => {
                let sign = if *nanos < 0 { "-" } else { "" };
                let (whole, part) =
                    (nanos.unsigned_abs() / 1_000_000_000, nanos.unsigned_abs() % 1_000_000_000);
                write!(out, "{sign}{whole}.{part:09}")
            }
            Json::Number(value) if value.is_finite() => write!(out, "{value}"),
            Json::Null | Json::Number(_) => out.write_str("null"),
            Json::Str(text) => quoted(out, text),
            Json::Arr(items) => {
                out.write_char('[')?;
                for (n, item) in items.iter().enumerate() {
                    if n > 0 {
                        out.write_char(',')?;
                    }
                    write!(out, "{item}")?;
                }
                out.write_char(']')
            }
            Json::Obj(pairs) => {
                out.write_char('{')?;
                for (n, (key, value)) in pairs.iter().enumerate() {
                    if n > 0 {
                        out.write_char(',')?;
                    }
                    quoted(out, key)?;
                    write!(out, ":{value}")?;
                }
                out.write_char('}')
            }
        }
    }
}

fn quoted(out: &mut fmt::Formatter<'_>, text: &str) -> fmt::Result {
    out.write_char('"')?;
    for c in text.chars() {
        match c {
            '"' => out.write_str("\\\"")?,
            '\\' => out.write_str("\\\\")?,
            '\n' => out.write_str("\\n")?,
            '\r' => out.write_str("\\r")?,
            '\t' => out.write_str("\\t")?,
            c if u32::from(c) < 0x20 => write!(out, "\\u{:04x}", u32::from(c))?,
            c => out.write_char(c)?,
        }
    }
    out.write_char('"')
}

/// A message read by `hypha_sdk::reflect` as JSON: a message is an object, an array of bytes
/// an array of numbers, a time or duration `{"sec", "nsec"}`, text that is not UTF-8 is
/// written lossily.
#[must_use]
pub fn from_value(value: &Value) -> Json {
    match value {
        Value::Scalar(_, scalar) => from_scalar(scalar),
        Value::Array(items) => Json::Arr(items.iter().map(from_value).collect()),
        Value::Bytes(_, bytes) => {
            Json::Arr(bytes.iter().map(|b| Json::Int(i64::from(*b))).collect())
        }
        Value::Message(fields) => {
            Json::Obj(fields.iter().map(|(name, v)| (name.clone().into(), from_value(v))).collect())
        }
    }
}

fn from_scalar(scalar: &ScalarValue) -> Json {
    match scalar {
        ScalarValue::Bool(value) => Json::Bool(*value),
        ScalarValue::Int(value) => Json::Int(*value),
        ScalarValue::UInt(value) => {
            i64::try_from(*value).map_or_else(|_| s(value.to_string()), Json::Int)
        }
        ScalarValue::Float(value) => Json::Number(*value),
        ScalarValue::Text(bytes) => s(String::from_utf8_lossy(bytes)),
        ScalarValue::Time(sec, nsec) => Json::Obj(vec![
            ("sec".into(), Json::Int(i64::from(*sec))),
            ("nsec".into(), Json::Int(i64::from(*nsec))),
        ]),
        ScalarValue::Duration(sec, nsec) => Json::Obj(vec![
            ("sec".into(), Json::Int(i64::from(*sec))),
            ("nsec".into(), Json::Int(i64::from(*nsec))),
        ]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_written_as_json() {
        let value = obj([
            ("a", s("q\"\\\n\u{1}é")),
            ("b", Json::Arr(vec![Json::Int(-1), Json::Bool(true), Json::Null])),
            ("c", Json::Seconds(1_500_000_000)),
            ("d", Json::Seconds(-5)),
            ("e", Json::Obj(Vec::new())),
            ("f", Json::Number(f64::NAN)),
            ("g", Json::Number(0.25)),
        ]);
        let expected = r#"{"a":"q\"\\\n\u0001é","b":[-1,true,null],"c":1.500000000,"d":-0.000000005,"e":{},"f":null,"g":0.25}"#;
        assert_eq!(value.to_string(), expected);
    }

    #[test]
    fn a_message_is_written_as_an_object() {
        let value = Value::Message(vec![
            ("x".into(), Value::Scalar("float64", ScalarValue::Float(1.5))),
            ("n".into(), Value::Scalar("uint64", ScalarValue::UInt(u64::MAX))),
            ("t".into(), Value::Scalar("time", ScalarValue::Time(2, 3))),
            ("b".into(), Value::Bytes("uint8", vec![1, 2])),
            (
                "a".into(),
                Value::Array(vec![Value::Scalar("string", ScalarValue::Text(b"hi".to_vec()))]),
            ),
        ]);
        let expected =
            r#"{"x":1.5,"n":"18446744073709551615","t":{"sec":2,"nsec":3},"b":[1,2],"a":["hi"]}"#;
        assert_eq!(from_value(&value).to_string(), expected);
    }
}
