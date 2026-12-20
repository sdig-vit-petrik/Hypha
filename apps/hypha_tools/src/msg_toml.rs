//! A message as TOML, against a runtime schema: the message that `hypha topic pub`
//! encodes, its template, and the decoding back to TOML.
//!
//! A message is a TOML document whose keys are the message's fields: `data = true`; a
//! nested message is an inline table or dotted keys (`goal = { x = 1.0, y = 2.0 }` or
//! `goal.x = 1.0`), an array a TOML array, an array of messages an array of inline tables,
//! a `time` or `duration` the table `{ secs = 1, nsecs = 500 }`, and a `uint8[]`
//! (`byte[]`, `char[]`) an array of integers or a string of its bytes. The `toml` crate
//! parses the text; a field the text leaves out takes its zero value, as in ROS. A key
//! that is no field, a value of another TOML type than its field's (text for a number, a
//! float for an integer), a number out of its field's range and a fixed array of another
//! length are refused, each naming the field. A decoded message and a template are printed
//! in the same form, a nested message as dotted keys, so either is a message again.

use std::fmt::Write as _;

use toml::{Table, Value};

use hypha_sdk::reflect::scalar::{
    ScalarValue, byte_scalar, integer_width, stamp_value, zero_scalar,
};
use hypha_sdk::reflect::{
    MessageSchema, ReflectedField, Value as Tree, builtin_name, is_builtin_type, is_byte_array,
    read_tree, write_tree,
};

/// Parses `input`, a TOML document; empty text is an empty table.
///
/// # Errors
/// The `toml` crate's reason, with the line and column, when `input` is not TOML.
pub fn parse_request(input: &str) -> Result<Table, String> {
    input.parse::<Table>().map_err(|cause| cause.to_string().trim_end().to_owned())
}

/// Encodes `table` as a `type_name` message of `schema`. A field left out takes its zero
/// value.
///
/// # Errors
/// The reason, naming the field, when the table does not fit the message.
pub fn encode_message(
    schema: &mut MessageSchema,
    type_name: &str,
    table: &Table,
) -> Result<Vec<u8>, String> {
    let tree = Converter { schema: &mut *schema }.message(type_name, Some(table), "")?;
    let mut out = Vec::new();
    write_tree(schema, type_name, &tree, &mut out)?;
    Ok(out)
}

/// Builds the codec's value tree of a message from TOML, field by field of the schema.
struct Converter<'s> {
    schema: &'s mut MessageSchema,
}

impl Converter<'_> {
    /// A message from its table; no table is every field at its zero.
    fn message(
        &mut self,
        type_name: &str,
        table: Option<&Table>,
        path: &str,
    ) -> Result<Tree, String> {
        let fields = self
            .schema
            .fields_for(type_name)
            .ok_or_else(|| format!("the definition holds no type {type_name}"))?;
        if let Some(table) = table {
            for key in table.keys() {
                if !fields.iter().any(|field| &field.name == key) {
                    let names: Vec<&str> = fields.iter().map(|field| field.name.as_str()).collect();
                    let known = if names.is_empty() { "none".to_owned() } else { names.join(", ") };
                    return Err(format!(
                        "{type_name} has no field '{}'; its fields: {known}",
                        joined(path, key)
                    ));
                }
            }
        }
        let mut converted = Vec::with_capacity(fields.len());
        for field in fields.iter() {
            let given = table.and_then(|table| table.get(&field.name));
            let value = self.field(field, given, &joined(path, &field.name))?;
            converted.push((field.name.clone(), value));
        }
        Ok(Tree::Message(converted))
    }

    fn field(
        &mut self,
        field: &ReflectedField,
        value: Option<&Value>,
        path: &str,
    ) -> Result<Tree, String> {
        if !field.is_array {
            return self.element(&field.type_name, value, path);
        }
        let given: Vec<Option<&Value>> = match value {
            Some(Value::Array(items)) => items.iter().map(Some).collect(),
            None if field.is_fixed_length => vec![None; field.array_length],
            None => Vec::new(),
            Some(Value::String(text)) if is_byte_array(field) => {
                // A byte array written as a string: its UTF-8 bytes.
                let tag = builtin_name(&field.type_name)
                    .ok_or_else(|| format!("{} is not a builtin type", field.type_name))?;
                return Ok(Tree::Bytes(tag, text.as_bytes().to_vec()));
            }
            Some(other) => {
                return Err(format!(
                    "{path}: a {}[] is an array, as [1, 2], not {}",
                    field.type_name,
                    kind(other)
                ));
            }
        };
        let mut items = Vec::with_capacity(given.len());
        for (index, item) in given.into_iter().enumerate() {
            items.push(self.element(&field.type_name, item, &format!("{path}[{index}]"))?);
        }
        Ok(Tree::Array(items))
    }

    fn element(
        &mut self,
        type_name: &str,
        value: Option<&Value>,
        path: &str,
    ) -> Result<Tree, String> {
        if !is_builtin_type(type_name) {
            let table = match value {
                None => None,
                Some(Value::Table(table)) => Some(table),
                Some(other) => {
                    return Err(format!(
                        "{}: a {type_name} is a table of its fields, as {{ x = 1.0 }}, not {}",
                        shown(path),
                        kind(other)
                    ));
                }
            };
            return self.message(type_name, table, path);
        }
        let scalar = scalar_of(type_name, value).map_err(|why| format!("{path}: {why}"))?;
        scalar_node(type_name, Ok(scalar))
    }
}

/// A builtin value as a tree leaf.
fn scalar_node(type_name: &str, scalar: Result<ScalarValue, String>) -> Result<Tree, String> {
    let tag =
        builtin_name(type_name).ok_or_else(|| format!("{type_name} is not a builtin type"))?;
    scalar.map(|value| Tree::Scalar(tag, value))
}

/// The value of a builtin field; no value is its zero.
fn scalar_of(type_name: &str, value: Option<&Value>) -> Result<ScalarValue, String> {
    let Some(value) = value else {
        return Ok(zero_scalar(type_name));
    };
    let refused = || format!("expected {}, found {}", expected(type_name), kind(value));
    match (type_name, value) {
        ("bool", Value::Boolean(flag)) => Ok(ScalarValue::Bool(*flag)),
        ("string", Value::String(text)) => Ok(ScalarValue::Text(text.as_bytes().to_vec())),
        ("float32" | "float64", Value::Float(number)) => Ok(ScalarValue::Float(*number)),
        // An integer is an exact float here; beyond 2^53 it rounds, as in ROS.
        #[expect(
            clippy::cast_precision_loss,
            reason = "a TOML integer for a float field converts as ROS does; past 2^53 it rounds"
        )]
        ("float32" | "float64", Value::Integer(number)) => Ok(ScalarValue::Float(*number as f64)),
        ("time" | "duration", Value::Table(table)) => time_of(type_name, table),
        (_, Value::Integer(number)) if integer_width(type_name).is_some() => {
            Ok(ScalarValue::Int(*number))
        }
        _ => Err(refused()),
    }
}

/// A `time` or `duration` from `{ secs = .., nsecs = .. }`; a part left out is 0.
fn time_of(type_name: &str, table: &Table) -> Result<ScalarValue, String> {
    if let Some(key) = table.keys().find(|key| !matches!(key.as_str(), "secs" | "nsecs")) {
        return Err(format!("a {type_name} has secs and nsecs, not '{key}'"));
    }
    let part = |name: &str| match table.get(name) {
        None => Ok(0_i64),
        Some(Value::Integer(number)) => Ok(*number),
        Some(other) => Err(format!("{name}: expected an integer, found {}", kind(other))),
    };
    stamp_value(type_name, part("secs")?, part("nsecs")?)
}

fn expected(type_name: &str) -> String {
    match type_name {
        "bool" => "true or false".to_owned(),
        "string" => "a string in quotes".to_owned(),
        "float32" | "float64" => format!("a number ({type_name})"),
        "time" | "duration" => format!("{{ secs = 0, nsecs = 0 }} ({type_name})"),
        _ => format!("an integer ({type_name})"),
    }
}

/// The TOML type of `value`, with the value, for a refusal.
fn kind(value: &Value) -> String {
    match value {
        Value::String(text) => format!("the string {}", quoted(text)),
        Value::Integer(number) => format!("the integer {number}"),
        Value::Float(number) => format!("the float {}", float_text(*number)),
        Value::Boolean(flag) => format!("the boolean {flag}"),
        Value::Datetime(date) => format!("the date-time {date}"),
        Value::Array(_) => "an array".to_owned(),
        Value::Table(_) => "a table".to_owned(),
    }
}

fn joined(path: &str, name: &str) -> String {
    if path.is_empty() { name.to_owned() } else { format!("{path}.{name}") }
}

fn shown(path: &str) -> &str {
    if path.is_empty() { "the message" } else { path }
}

/// Writes `fields` as TOML lines: a nested message of fields as dotted keys, the rest as
/// `key = value`.
fn write_fields(out: &mut String, prefix: &str, fields: &[(String, Tree)]) {
    for (name, node) in fields {
        let key = format!("{prefix}{name}");
        match node {
            Tree::Message(inner) if !inner.is_empty() => {
                write_fields(out, &format!("{key}."), inner);
            }
            _ => {
                let _ = writeln!(out, "{key} = {}", inline(node));
            }
        }
    }
}

fn inline(node: &Tree) -> String {
    match node {
        Tree::Scalar(type_name, value) => scalar_text(type_name, value),
        Tree::Array(items) => {
            let items: Vec<String> = items.iter().map(inline).collect();
            format!("[{}]", items.join(", "))
        }
        Tree::Bytes(type_name, bytes) => {
            let items: Vec<String> = bytes
                .iter()
                .map(|byte| scalar_text(type_name, &byte_scalar(type_name, *byte)))
                .collect();
            format!("[{}]", items.join(", "))
        }
        Tree::Message(fields) if fields.is_empty() => "{}".to_owned(),
        Tree::Message(fields) => {
            let fields: Vec<String> =
                fields.iter().map(|(name, node)| format!("{name} = {}", inline(node))).collect();
            format!("{{ {} }}", fields.join(", "))
        }
    }
}

/// `text` as a TOML basic string on one line: `"a\"b\n"`.
fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len().saturating_add(2));
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            control if control.is_control() => {
                let _ = write!(out, "\\u{:04X}", u32::from(control));
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// `value` as TOML text: a float with its point (`1.0`), `nan`, `inf`.
fn float_text(value: f64) -> String {
    if value.is_nan() {
        "nan".to_owned()
    } else if value.is_infinite() {
        if value > 0.0 { "inf" } else { "-inf" }.to_owned()
    } else {
        format!("{value:?}")
    }
}

/// `value` of `type_name` as TOML text. A `float32` is shown at its own precision, a
/// string that is not UTF-8 with U+FFFD for its bad bytes.
fn scalar_text(type_name: &str, value: &ScalarValue) -> String {
    match value {
        ScalarValue::Bool(flag) => flag.to_string(),
        ScalarValue::Int(number) => number.to_string(),
        ScalarValue::UInt(number) => number.to_string(),
        // A float32 widened to f64 is exact; narrowing it back loses nothing.
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a float32 field narrows on purpose; one out of range prints as the wider value"
        )]
        ScalarValue::Float(number) if type_name == "float32" => {
            let narrow = *number as f32;
            if narrow.is_finite() { format!("{narrow:?}") } else { float_text(*number) }
        }
        ScalarValue::Float(number) => float_text(*number),
        ScalarValue::Text(bytes) => quoted(&String::from_utf8_lossy(bytes)),
        ScalarValue::Time(secs, nsecs) => format!("{{ secs = {secs}, nsecs = {nsecs} }}"),
        ScalarValue::Duration(secs, nsecs) => format!("{{ secs = {secs}, nsecs = {nsecs} }}"),
    }
}

/// The TOML of a `type_name` message with every field at its zero value, as
/// `hypha topic pub` prints it to start a message from; empty for a message of no fields.
#[must_use]
pub fn template(schema: &mut MessageSchema, type_name: &str) -> String {
    let zero = Converter { schema }.message(type_name, None, "");
    match zero {
        Ok(Tree::Message(fields)) => message_text(&fields),
        _ => String::new(),
    }
}

fn message_text(fields: &[(String, Tree)]) -> String {
    let mut out = String::new();
    write_fields(&mut out, "", fields);
    out
}

/// The `type_name` message in `bytes` as TOML, in the form [`template`] prints; empty for
/// a message of no fields.
///
/// # Errors
/// The reason when `bytes` is not a `type_name` message of `schema`.
pub fn decode_message(
    schema: &mut MessageSchema,
    type_name: &str,
    bytes: &[u8],
) -> Result<String, String> {
    match read_tree(schema, type_name, bytes)? {
        Tree::Message(fields) => Ok(message_text(&fields)),
        _ => Err("the payload does not match the schema".to_owned()),
    }
}
