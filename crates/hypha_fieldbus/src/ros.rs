//! The ROS 1 side of a translation plan: a program over a runtime schema that finds the
//! mapped fields in a message's wire bytes, or writes a message whose unmapped fields are
//! empty.
//!
//! The program is compiled once from the schema and the mapped field paths. A path is
//! dotted (`pose.position.x`); an element of a fixed array is `name[i]`; the two halves
//! of a `time` or `duration` are `name.secs` and `name.nsecs`. A field inside a variable
//! array or a string cannot be mapped. Running a program allocates nothing; every read is
//! bounds-checked, and a count that runs past the input is refused.
//!
//! Written messages are fixed: every unmapped number is 0, every string and variable array
//! is empty.

use std::collections::{BTreeMap, BTreeSet};

use hypha_msgdef::spec::{Field, FieldType, Multiplicity};

use crate::error::{ConfigError, TranslateError, invalid};
use crate::field::{FieldCodec, Num, ScalarType};
use crate::manifest::{MAX_DATASET_SIZE, RouteField};
use crate::schema::RosSchema;

/// One step of a program, in wire order.
#[derive(Debug, Clone, PartialEq)]
enum Step {
    /// Bytes nothing maps: skipped on read, zero on write.
    Fixed(usize),
    /// A mapped number, the route's field `slot`.
    Leaf { scalar: ScalarType, slot: usize },
    /// A `string`: skipped on read, empty on write.
    Text,
    /// A variable array of `elem`-byte elements: skipped on read, empty on write.
    SeqFixed { elem: usize },
    /// A variable array of variable elements: skipped on read, empty on write.
    SeqVar { body: Vec<Step> },
    /// A fixed array of variable elements: `body` `count` times.
    Repeat { count: usize, body: Vec<Step> },
}

/// The compiled ROS side of one route.
#[derive(Debug, Clone, PartialEq)]
pub struct RosProgram {
    steps: Vec<Step>,
    written_len: usize,
}

/// The fields of a program's input or output.
pub(crate) trait Slots {
    /// The value of the route's field `slot`, read from a message.
    fn take(&mut self, slot: usize, value: Num) -> Result<(), TranslateError>;
}

impl RosProgram {
    /// The program of `schema` with each path of `mapped` bound to its slot.
    ///
    /// # Errors
    /// [`ConfigError::Invalid`] naming a path the message does not have, or one that
    /// names a string, a nested message, an array or a field inside a variable array.
    pub fn compile(
        schema: &RosSchema,
        mapped: &BTreeMap<String, usize>,
    ) -> Result<Self, ConfigError> {
        let mut compiler =
            Compiler { schema, mapped: Some(mapped), include_padding: false, bound: Vec::new() };
        let steps = compiler.message(schema.root().full().as_str(), "", 1)?;
        let used: BTreeSet<&str> = compiler.bound.iter().map(|(path, _)| path.as_str()).collect();
        if let Some(unused) = mapped.keys().find(|path| !used.contains(path.as_str())) {
            return Err(invalid(format!(
                "{} has no number field `{unused}` outside a string or variable array",
                schema.data_type
            )));
        }
        let steps = coalesce(steps);
        let written_len = written_len(&steps)
            .ok_or_else(|| invalid(format!("{} is too large", schema.data_type)))?;
        Ok(Self { steps, written_len })
    }

    /// The bytes of every message this program writes.
    #[must_use]
    pub fn written_len(&self) -> usize {
        self.written_len
    }

    /// Precomputed `(ros_offset, ros_scalar, slot)` of every mapped field in a written
    /// message (where every string and variable array is empty).
    #[must_use]
    pub(crate) fn rx_leaves(&self) -> Vec<(usize, ScalarType, usize)> {
        let mut leaves = Vec::new();
        let _ = collect_rx_leaves(&self.steps, 0, &mut leaves);
        leaves
    }

    /// Read `message`, handing each mapped value to `slots`. The message must end where
    /// the schema ends.
    #[inline]
    pub(crate) fn read<S: Slots>(
        &self,
        message: &[u8],
        slots: &mut S,
    ) -> Result<(), TranslateError> {
        let end = read_steps(&self.steps, message, 0, slots)?;
        if end == message.len() { Ok(()) } else { Err(TranslateError::TrailingBytes) }
    }
}

/// The one walk over a schema. With `mapped` it binds the listed paths to their slots;
/// without, it binds every number in wire order, the layout of an auto-packed route.
struct Compiler<'a> {
    schema: &'a RosSchema,
    mapped: Option<&'a BTreeMap<String, usize>>,
    /// Private padding contributes to an auto-packed dataset, not to ROS wire offsets.
    include_padding: bool,
    /// The paths bound so far and their ROS types, in wire order.
    bound: Vec<(String, ScalarType)>,
}

/// Why an auto-packed route refuses `path`, which is `what`.
fn not_packable(path: &str, what: &str) -> ConfigError {
    invalid(format!(
        "`{path}` is {what}: auto-packed routes require fixed-size messages; list explicit `[[routes.fields]]` to map selected fields"
    ))
}

impl Compiler<'_> {
    /// The steps of the message `type_name`, its fields' paths under `prefix`.
    fn message(
        &mut self,
        type_name: &str,
        prefix: &str,
        depth: usize,
    ) -> Result<Vec<Step>, ConfigError> {
        if depth > crate::schema::MAX_DEPTH {
            return Err(invalid(format!("{type_name} nests too deep")));
        }
        let (package, name) = type_name.split_once('/').unwrap_or_default();
        let spec = self
            .schema
            .specs()
            .get(&hypha_msgdef::spec::TypeName::new(package, name))
            .ok_or_else(|| invalid(format!("{type_name} is not in the schema")))?;
        let mut steps = Vec::new();
        for field_index in 0..=spec.fields.len() {
            if self.include_padding {
                for padding in
                    spec.padding.iter().filter(|padding| padding.after_fields == field_index)
                {
                    let path = format!("{prefix}{}", padding.field.name);
                    let len = fixed_field_len(self.schema, &padding.field, &path, depth)?;
                    steps.push(Step::Fixed(len));
                }
            }
            if let Some(field) = spec.fields.get(field_index) {
                let path = format!("{prefix}{}", field.name);
                steps.extend(self.field(field, &path, depth)?);
            }
        }
        if self.include_padding
            && spec.padding.iter().any(|padding| padding.after_fields > spec.fields.len())
        {
            return Err(invalid(format!("{type_name} has padding after its last field")));
        }
        Ok(steps)
    }

    /// True when a mapped path is `path` or lies under it.
    fn reaches(&self, path: &str) -> bool {
        self.mapped.is_none_or(|mapped| {
            mapped.keys().any(|key| {
                key == path
                    || key.strip_prefix(path).is_some_and(|rest| rest.starts_with(['.', '[']))
            })
        })
    }

    /// The step of the number `scalar` at `path`: a leaf when the path is bound.
    fn number(&mut self, path: &str, scalar: ScalarType) -> Step {
        let slot = match self.mapped {
            Some(mapped) => mapped.get(path).copied(),
            None => Some(self.bound.len()),
        };
        match slot {
            Some(slot) => {
                self.bound.push((path.to_owned(), scalar));
                Step::Leaf { scalar, slot }
            }
            None => Step::Fixed(scalar.width()),
        }
    }

    /// The steps of one value of `field_type` at `path`.
    fn value(
        &mut self,
        field_type: &FieldType,
        path: &str,
        depth: usize,
    ) -> Result<Vec<Step>, ConfigError> {
        if let Some(scalar) = scalar_of(field_type) {
            return Ok(vec![self.number(path, scalar)]);
        }
        match field_type {
            FieldType::Text if self.mapped.is_none() => Err(not_packable(path, "a string")),
            FieldType::Text => Ok(vec![Step::Text]),
            FieldType::Time | FieldType::Duration => {
                let half =
                    if *field_type == FieldType::Time { ScalarType::U32 } else { ScalarType::I32 };
                Ok(["secs", "nsecs"]
                    .map(|part| self.number(&format!("{path}.{part}"), half))
                    .into())
            }
            FieldType::Message(nested) => {
                self.message(&nested.full(), &format!("{path}."), depth.saturating_add(1))
            }
            _ => Err(invalid(format!("`{path}` has no ROS wire type"))),
        }
    }

    /// The steps of `field` at `path`, with its multiplicity.
    fn field(&mut self, field: &Field, path: &str, depth: usize) -> Result<Vec<Step>, ConfigError> {
        match field.multiplicity {
            Multiplicity::Unit => self.value(&field.field_type, path, depth),
            Multiplicity::Fixed(count) if self.reaches(path) => {
                let mut steps = Vec::new();
                for index in 0..count {
                    steps.extend(self.value(
                        &field.field_type,
                        &format!("{path}[{index}]"),
                        depth,
                    )?);
                    // Each number takes a byte or more: stop a huge array early.
                    if self.mapped.is_none() && self.bound.len() > MAX_DATASET_SIZE {
                        return Err(invalid(format!(
                            "`{path}` packs to more than {MAX_DATASET_SIZE} bytes"
                        )));
                    }
                }
                Ok(steps)
            }
            Multiplicity::Fixed(count) => {
                let body = coalesce(self.value(&field.field_type, path, depth)?);
                Ok(match fixed_len(&body) {
                    Some(elem) => vec![Step::Fixed(
                        elem.checked_mul(count)
                            .ok_or_else(|| invalid(format!("`{path}` is too large")))?,
                    )],
                    None => vec![Step::Repeat { count, body }],
                })
            }
            Multiplicity::Variable => {
                if self.mapped.is_none() {
                    return Err(not_packable(path, "a variable array"));
                }
                if self.reaches(path) {
                    return Err(invalid(format!(
                        "`{path}` is a variable array: it cannot be mapped"
                    )));
                }
                let body = coalesce(self.value(&field.field_type, path, depth)?);
                Ok(vec![match fixed_len(&body) {
                    Some(elem) => Step::SeqFixed { elem },
                    None => Step::SeqVar { body },
                }])
            }
        }
    }
}

/// The byte-packed fields of an auto-packed route: every number of a fixed-size schema in
/// wire order, and the bytes they take. Refuses strings, variable arrays and empty messages.
pub(crate) fn packed_fields(schema: &RosSchema) -> Result<(Vec<RouteField>, usize), ConfigError> {
    let mut compiler = Compiler { schema, mapped: None, include_padding: true, bound: Vec::new() };
    let steps = compiler.message(schema.root().full().as_str(), "", 1)?;
    if compiler.bound.is_empty() {
        return Err(invalid(format!("{} has no fields to pack", schema.data_type)));
    }
    let mut fields = Vec::with_capacity(compiler.bound.len());
    let offset = collect_packed_fields(&steps, &compiler.bound, &mut fields, 0)?;
    if offset > MAX_DATASET_SIZE {
        return Err(invalid(format!(
            "{} packs to {offset} bytes, above {MAX_DATASET_SIZE}",
            schema.data_type
        )));
    }
    Ok((fields, offset))
}

/// Resolves each numeric leaf to a dataset field; fixed steps reserve private padding.
fn collect_packed_fields(
    steps: &[Step],
    bound: &[(String, ScalarType)],
    fields: &mut Vec<RouteField>,
    mut offset: usize,
) -> Result<usize, ConfigError> {
    for step in steps {
        offset = match step {
            Step::Fixed(len) => offset
                .checked_add(*len)
                .ok_or_else(|| invalid("auto-packed dataset is too large"))?,
            Step::Leaf { scalar, slot } => {
                let (msg, expected_scalar) =
                    bound.get(*slot).ok_or_else(|| invalid("auto-packed field slot is missing"))?;
                if *expected_scalar != *scalar {
                    return Err(invalid("auto-packed field slot has the wrong type"));
                }
                fields.push(RouteField {
                    msg: msg.clone(),
                    codec: FieldCodec { offset, scalar: *scalar, bits: None, scale: 1.0 },
                    address: None,
                });
                offset
                    .checked_add(scalar.width())
                    .ok_or_else(|| invalid("auto-packed dataset is too large"))?
            }
            Step::Repeat { count, body } => {
                for _ in 0..*count {
                    offset = collect_packed_fields(body, bound, fields, offset)?;
                }
                offset
            }
            Step::Text | Step::SeqFixed { .. } | Step::SeqVar { .. } => {
                return Err(invalid("auto-packed dataset contains a variable-length field"));
            }
        };
    }
    Ok(offset)
}

/// The fixed byte length of a private field, including fixed nested messages.
fn fixed_field_len(
    schema: &RosSchema,
    field: &Field,
    path: &str,
    depth: usize,
) -> Result<usize, ConfigError> {
    let value_len = match scalar_of(&field.field_type) {
        Some(scalar) => scalar.width(),
        None => match &field.field_type {
            FieldType::Time | FieldType::Duration => 8,
            FieldType::Message(nested) => fixed_message_len(
                schema,
                &nested.full(),
                &format!("{path}."),
                depth.saturating_add(1),
            )?,
            FieldType::Text => return Err(not_packable(path, "a string")),
            _ => return Err(invalid(format!("`{path}` has no fixed ROS wire size"))),
        },
    };
    match field.multiplicity {
        Multiplicity::Unit => Ok(value_len),
        Multiplicity::Fixed(count) => {
            value_len.checked_mul(count).ok_or_else(|| invalid(format!("`{path}` is too large")))
        }
        Multiplicity::Variable => Err(not_packable(path, "a variable array")),
    }
}

/// The fixed ROS wire length of a nested message, with its private padding.
fn fixed_message_len(
    schema: &RosSchema,
    type_name: &str,
    prefix: &str,
    depth: usize,
) -> Result<usize, ConfigError> {
    if depth > crate::schema::MAX_DEPTH {
        return Err(invalid(format!("{type_name} nests too deep")));
    }
    let (package, name) = type_name.split_once('/').unwrap_or_default();
    let spec = schema
        .specs()
        .get(&hypha_msgdef::spec::TypeName::new(package, name))
        .ok_or_else(|| invalid(format!("{type_name} is not in the schema")))?;
    let mut len = 0_usize;
    for field_index in 0..=spec.fields.len() {
        for padding in spec.padding.iter().filter(|padding| padding.after_fields == field_index) {
            let path = format!("{prefix}{}", padding.field.name);
            let field_len = fixed_field_len(schema, &padding.field, &path, depth)?;
            len = len
                .checked_add(field_len)
                .ok_or_else(|| invalid(format!("{type_name} is too large")))?;
        }
        if let Some(field) = spec.fields.get(field_index) {
            let path = format!("{prefix}{}", field.name);
            let field_len = fixed_field_len(schema, field, &path, depth)?;
            len = len
                .checked_add(field_len)
                .ok_or_else(|| invalid(format!("{type_name} is too large")))?;
        }
    }
    if spec.padding.iter().any(|padding| padding.after_fields > spec.fields.len()) {
        return Err(invalid(format!("{type_name} has padding after its last field")));
    }
    Ok(len)
}

/// The scalar of a built-in number type, `None` for the others.
fn scalar_of(field_type: &FieldType) -> Option<ScalarType> {
    Some(match field_type {
        FieldType::Bool => ScalarType::Bool,
        FieldType::Byte | FieldType::Int8 => ScalarType::I8,
        FieldType::Char | FieldType::UInt8 => ScalarType::U8,
        FieldType::Int16 => ScalarType::I16,
        FieldType::UInt16 => ScalarType::U16,
        FieldType::Int32 => ScalarType::I32,
        FieldType::UInt32 => ScalarType::U32,
        FieldType::Int64 => ScalarType::I64,
        FieldType::UInt64 => ScalarType::U64,
        FieldType::Float32 => ScalarType::F32,
        FieldType::Float64 => ScalarType::F64,
        _ => return None,
    })
}

/// Adjacent fixed runs merged into one.
fn coalesce(steps: Vec<Step>) -> Vec<Step> {
    let mut merged: Vec<Step> = Vec::with_capacity(steps.len());
    for step in steps {
        match (merged.last_mut(), step) {
            (Some(Step::Fixed(run)), Step::Fixed(more)) => *run = run.saturating_add(more),
            (_, Step::Fixed(0)) => {}
            (_, step) => merged.push(step),
        }
    }
    merged
}

/// The bytes of `steps` when every one is fixed and unmapped, `None` otherwise.
fn fixed_len(steps: &[Step]) -> Option<usize> {
    steps.iter().try_fold(0_usize, |total, step| match step {
        Step::Fixed(len) => total.checked_add(*len),
        _ => None,
    })
}

/// The bytes `steps` write: every string and variable array empty.
fn written_len(steps: &[Step]) -> Option<usize> {
    steps.iter().try_fold(0_usize, |total, step| {
        let len = match step {
            Step::Fixed(len) => *len,
            Step::Leaf { scalar, .. } => scalar.width(),
            Step::Text | Step::SeqFixed { .. } | Step::SeqVar { .. } => 4,
            Step::Repeat { count, body } => written_len(body)?.checked_mul(*count)?,
        };
        total.checked_add(len)
    })
}

/// The `u32` count at `at`, and the position after it.
fn count_at(message: &[u8], at: usize) -> Result<(usize, usize), TranslateError> {
    let end = at.checked_add(4).ok_or(TranslateError::Truncated)?;
    let bytes = message.get(at..end).ok_or(TranslateError::Truncated)?;
    let mut word = [0_u8; 4];
    word.copy_from_slice(bytes);
    let count = usize::try_from(u32::from_le_bytes(word)).map_err(|_| TranslateError::Truncated)?;
    Ok((count, end))
}

/// `at` moved `len` bytes on, refused past the end of `message`.
fn skip(message: &[u8], at: usize, len: usize) -> Result<usize, TranslateError> {
    let end = at.checked_add(len).ok_or(TranslateError::Truncated)?;
    if end <= message.len() { Ok(end) } else { Err(TranslateError::Truncated) }
}

fn collect_rx_leaves(
    steps: &[Step],
    mut at: usize,
    out: &mut Vec<(usize, ScalarType, usize)>,
) -> usize {
    for step in steps {
        at = match step {
            Step::Leaf { scalar, slot } => {
                out.push((at, *scalar, *slot));
                at.saturating_add(scalar.width())
            }
            Step::Fixed(len) => at.saturating_add(*len),
            Step::Text | Step::SeqFixed { .. } | Step::SeqVar { .. } => at.saturating_add(4),
            Step::Repeat { count, body } => {
                for _ in 0..*count {
                    at = collect_rx_leaves(body, at, out);
                }
                at
            }
        };
    }
    at
}

fn read_steps<S: Slots>(
    steps: &[Step],
    message: &[u8],
    mut at: usize,
    slots: &mut S,
) -> Result<usize, TranslateError> {
    for step in steps {
        at = match step {
            Step::Fixed(len) => skip(message, at, *len)?,
            Step::Leaf { scalar, slot } => {
                let end = skip(message, at, scalar.width())?;
                let slice = message.get(at..end).ok_or(TranslateError::Truncated)?;
                slots.take(*slot, crate::field::read_ros_scalar(*scalar, slice)?)?;
                end
            }
            Step::Text => {
                let (len, after) = count_at(message, at)?;
                skip(message, after, len)?
            }
            Step::SeqFixed { elem } => {
                let (count, after) = count_at(message, at)?;
                skip(message, after, count.checked_mul(*elem).ok_or(TranslateError::Truncated)?)?
            }
            Step::SeqVar { body } => {
                let (count, mut after) = count_at(message, at)?;
                // A variable element holds at least one 4-byte count, so a count past a
                // quarter of the remaining bytes cannot be real.
                if count > message.len().saturating_sub(after) / 4 {
                    return Err(TranslateError::Truncated);
                }
                for _ in 0..count {
                    after = read_steps(body, message, after, slots)?;
                }
                after
            }
            Step::Repeat { count, body } => {
                for _ in 0..*count {
                    at = read_steps(body, message, at, slots)?;
                }
                at
            }
        };
    }
    Ok(at)
}
