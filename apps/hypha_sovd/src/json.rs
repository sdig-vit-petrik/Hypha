//! The JSON the server writes. It reads none: step 1 takes no request body.

use std::fmt::{self, Display, Write};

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
    /// A string.
    Str(String),
    /// An array.
    Arr(Vec<Json>),
    /// An object, its keys in the order given.
    Obj(Vec<(&'static str, Json)>),
}

/// A string value.
#[must_use]
pub fn s(text: impl Into<String>) -> Json {
    Json::Str(text.into())
}

/// An object of `pairs`.
#[must_use]
pub fn obj<const N: usize>(pairs: [(&'static str, Json); N]) -> Json {
    Json::Obj(pairs.into())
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
            Json::Null => out.write_str("null"),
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
        ]);
        let expected =
            r#"{"a":"q\"\\\n\u0001é","b":[-1,true,null],"c":1.500000000,"d":-0.000000005,"e":{}}"#;
        assert_eq!(value.to_string(), expected);
    }
}
