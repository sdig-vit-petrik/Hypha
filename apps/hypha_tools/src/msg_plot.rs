//! Flat, comma-separated rows for `hypha topic echo -p`.
//!
//! One message becomes one row. A nested field gets the name `outer.inner`, an
//! array element the name `field0`, `field1`, and so on, and a `time` or
//! `duration` the two columns `field.secs` and `field.nsecs`.
use hypha_sdk::reflect::scalar::{ScalarValue, byte_scalar};
use hypha_sdk::reflect::{MessageSchema, Value, read_tree};

/// One column of a row: the flattened field name and the printed value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlotColumn {
    /// Flattened field name.
    pub name: String,
    /// Printed value.
    pub value: String,
}

/// Flattens one wire payload into columns.
///
/// # Errors
/// Returns the reason, as text, when the type is not defined, the payload is
/// shorter than the schema needs, or the definition nests deeper than
/// `MAX_NESTING_DEPTH`. A caller writes no row in that case.
pub fn plot_values(
    type_name: &str,
    schema: &mut MessageSchema,
    bytes: &[u8],
) -> Result<Vec<PlotColumn>, String> {
    let tree = read_tree(schema, type_name, bytes)?;
    let mut columns = Vec::new();
    flatten(&mut columns, "", &tree);
    Ok(columns)
}

/// The header line: `%time` and the column names.
#[must_use]
pub fn plot_header(columns: &[PlotColumn]) -> String {
    let names: Vec<&str> = columns.iter().map(|column| column.name.as_str()).collect();
    format!("%time,{}", names.join(","))
}

/// One row: the publish time in nanoseconds and the column values.
#[must_use]
pub fn plot_row(stamp_nanos: u64, columns: &[PlotColumn]) -> String {
    let values: Vec<&str> = columns.iter().map(|column| column.value.as_str()).collect();
    format!("{stamp_nanos},{}", values.join(","))
}

/// Flattens `value`, named `name`: a nested field is `outer.inner`, an element `field0`.
fn flatten(columns: &mut Vec<PlotColumn>, name: &str, value: &Value) {
    match value {
        Value::Scalar(_, scalar) => {
            for (suffix, text) in cells(scalar) {
                columns.push(PlotColumn { name: format!("{name}{suffix}"), value: text });
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                flatten(columns, &format!("{name}{index}"), item);
            }
        }
        Value::Bytes(type_name, bytes) => {
            for (index, byte) in bytes.iter().enumerate() {
                let element = Value::Scalar(type_name, byte_scalar(type_name, *byte));
                flatten(columns, &format!("{name}{index}"), &element);
            }
        }
        Value::Message(fields) => {
            for (field, inner) in fields {
                let named = if name.is_empty() { field.clone() } else { format!("{name}.{field}") };
                flatten(columns, &named, inner);
            }
        }
    }
}

/// The columns of one scalar, each with the suffix of its name: a `time` or `duration`
/// is two.
fn cells(scalar: &ScalarValue) -> Vec<(&'static str, String)> {
    let one = |text: String| vec![("", text)];
    match scalar {
        ScalarValue::Bool(flag) => one(u8::from(*flag).to_string()),
        ScalarValue::Int(number) => one(number.to_string()),
        ScalarValue::UInt(number) => one(number.to_string()),
        ScalarValue::Float(number) => one(float_text(*number)),
        ScalarValue::Text(bytes) => one(String::from_utf8_lossy(bytes).into_owned()),
        ScalarValue::Time(secs, nsecs) => {
            vec![(".secs", secs.to_string()), (".nsecs", nsecs.to_string())]
        }
        ScalarValue::Duration(secs, nsecs) => {
            vec![(".secs", secs.to_string()), (".nsecs", nsecs.to_string())]
        }
    }
}

/// Shortest text that reads back to the same value; `nan` and `inf` as Octave reads them.
fn float_text(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_owned();
    }
    if value.is_infinite() {
        return if value.is_sign_negative() { "-inf" } else { "inf" }.to_owned();
    }
    value.to_string()
}
