//! Field overrides of a ROS 1 payload, applied to its bytes against a runtime schema.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use hypha_sdk::codec::CodecError;

use hypha_sdk::reflect::scalar::{encode_scalar, integer_width, parse_value};
use hypha_sdk::reflect::{MessageSchema, WalkEvent, walk};

/// One override of a field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Override {
    /// Replace the value with this text, parsed against the field type when applied.
    Value(String),
    /// Set and then clear these bits of an integer.
    Bits {
        /// Bits forced to 1.
        set: u64,
        /// Bits forced to 0.
        clear: u64,
    },
}

/// One scalar of a payload: its path, type and bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    /// `a.b`, `arr[3].c`, `data[2]`.
    pub path: String,
    /// The builtin type.
    pub type_name: String,
    /// The full wire encoding in the payload.
    pub span: Range<usize>,
}

/// What [`apply`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PatchReport {
    /// Overrides written.
    pub applied: usize,
    /// Overrides not written, with the reason, by path.
    pub failed: Vec<(String, String)>,
}

/// The reason given for an override whose path the message does not hold.
pub const NO_SUCH_FIELD: &str = "<no such field in this message>";

/// The scalars of `bytes` as a `root` message, in wire order. With `want`, only
/// the paths it names. Byte arrays are read-only and give no slot.
///
/// # Errors
/// Returns the reason when the payload does not match the schema: a read fails,
/// bytes are left over, or a type is not defined.
pub fn index_slots(
    schema: &mut MessageSchema,
    root: &str,
    bytes: &[u8],
    want: Option<&BTreeSet<String>>,
) -> Result<Vec<Slot>, String> {
    let mut slots = Vec::new();
    let mut path: Vec<String> = Vec::new();
    let mut unresolved: Option<String> = None;
    let consumed = walk(schema, root, bytes, &mut |event| match event {
        WalkEvent::Enter { field } => path.push(field.name.clone()),
        WalkEvent::Element { index } => {
            if path.last().is_some_and(|last| last.starts_with('[')) {
                path.pop();
            }
            path.push(format!("[{index}]"));
        }
        WalkEvent::ArrayEnd => {
            if path.last().is_some_and(|last| last.starts_with('[')) {
                path.pop();
            }
        }
        WalkEvent::Leave => {
            path.pop();
        }
        WalkEvent::Scalar { type_name, span } => {
            let joined = join_path(&path);
            if want.is_none_or(|want| want.contains(&joined)) {
                slots.push(Slot { path: joined, type_name: type_name.to_owned(), span });
            }
        }
        WalkEvent::Unresolved { type_name } => {
            unresolved.get_or_insert_with(|| format!("type {type_name} is not defined"));
        }
        WalkEvent::Bytes { .. } | WalkEvent::ArrayStart { .. } => {}
    })
    .map_err(|cause: CodecError| format!("payload does not match the schema: {cause}"))?;
    if let Some(reason) = unresolved {
        return Err(reason);
    }
    if consumed != bytes.len() {
        return Err(format!(
            "payload does not match the schema: {} bytes left over",
            bytes.len().saturating_sub(consumed)
        ));
    }
    Ok(slots)
}

fn join_path(parts: &[String]) -> String {
    let mut joined = String::new();
    for part in parts {
        if !joined.is_empty() && !part.starts_with('[') {
            joined.push('.');
        }
        joined.push_str(part);
    }
    joined
}

/// Writes `input` with `overrides` applied into `out`.
///
/// An override that cannot be applied (a path the message does not hold, a value
/// that does not parse, bits on a non-integer) is listed in the report, and its
/// field keeps its input bytes; the others still apply.
///
/// # Errors
/// Returns the reason when the payload does not match the schema. `out` is then not
/// a message, and the caller forwards `input` unchanged.
pub fn apply(
    schema: &mut MessageSchema,
    root: &str,
    input: &[u8],
    overrides: &BTreeMap<String, Override>,
    out: &mut Vec<u8>,
) -> Result<PatchReport, String> {
    let want: BTreeSet<String> = overrides.keys().cloned().collect();
    let slots = index_slots(schema, root, input, Some(&want))?;
    let mut report = PatchReport::default();
    out.clear();
    let mut cursor = 0;
    for slot in &slots {
        let original = input.get(slot.span.clone()).ok_or("slot outside the payload")?;
        out.extend_from_slice(input.get(cursor..slot.span.start).ok_or("slots out of order")?);
        cursor = slot.span.end;
        let Some(wanted) = overrides.get(&slot.path) else {
            out.extend_from_slice(original);
            continue;
        };
        match patched(&slot.type_name, original, wanted) {
            Ok(bytes) => {
                out.extend_from_slice(&bytes);
                report.applied = report.applied.saturating_add(1);
            }
            Err(reason) => {
                out.extend_from_slice(original);
                report.failed.push((slot.path.clone(), reason));
            }
        }
    }
    out.extend_from_slice(input.get(cursor..).ok_or("slots out of order")?);
    for path in overrides.keys() {
        if !slots.iter().any(|slot| &slot.path == path) {
            report.failed.push((path.clone(), NO_SUCH_FIELD.to_owned()));
        }
    }
    Ok(report)
}

/// The new encoding of one field.
fn patched(type_name: &str, original: &[u8], wanted: &Override) -> Result<Vec<u8>, String> {
    match wanted {
        Override::Value(text) => encode_scalar(type_name, &parse_value(type_name, text)?),
        Override::Bits { set, clear } => {
            let width = integer_width(type_name)
                .ok_or_else(|| format!("bits apply to integers, not {type_name}"))?;
            let bits = u32::try_from(width.saturating_mul(8)).unwrap_or(64);
            let outside = (set | clear).checked_shr(bits).unwrap_or(0);
            if outside != 0 {
                return Err(format!("bits beyond the {bits} bits of {type_name}"));
            }
            if original.len() != width {
                return Err(format!("{type_name} field holds {} bytes", original.len()));
            }
            let mut raw = [0_u8; 8];
            raw.get_mut(..width).ok_or("bad width")?.copy_from_slice(original);
            let next = (u64::from_le_bytes(raw) | set) & !clear;
            Ok(next.to_le_bytes().get(..width).ok_or("bad width")?.to_vec())
        }
    }
}
