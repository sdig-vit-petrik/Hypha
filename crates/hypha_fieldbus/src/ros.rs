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
        let mut used = BTreeSet::new();
        let mut compiler = Compiler { schema, mapped, used: &mut used };
        let steps = compiler.message(schema.root().full().as_str(), "", 1)?;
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

    /// True when the message has no strings or variable arrays (every field sits at a fixed
    /// wire offset on both RX and TX).
    #[must_use]
    pub(crate) fn is_fixed(&self) -> bool {
        self.steps.iter().all(|step| matches!(step, Step::Fixed(_) | Step::Leaf { .. }))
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

struct Compiler<'a> {
    schema: &'a RosSchema,
    mapped: &'a BTreeMap<String, usize>,
    used: &'a mut BTreeSet<String>,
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
        for field in &spec.fields {
            let path = format!("{prefix}{}", field.name);
            steps.extend(self.field(field, &path, depth)?);
        }
        Ok(steps)
    }

    /// True when a mapped path is `path` or lies under it.
    fn reaches(&self, path: &str) -> bool {
        self.mapped.keys().any(|key| {
            key == path || key.strip_prefix(path).is_some_and(|rest| rest.starts_with(['.', '[']))
        })
    }

    /// The steps of one value of `field_type` at `path`.
    fn value(
        &mut self,
        field_type: &FieldType,
        path: &str,
        depth: usize,
    ) -> Result<Vec<Step>, ConfigError> {
        if let Some(scalar) = scalar_of(field_type) {
            return Ok(vec![match self.mapped.get(path) {
                Some(&slot) => {
                    self.used.insert(path.to_owned());
                    Step::Leaf { scalar, slot }
                }
                None => Step::Fixed(scalar.width()),
            }]);
        }
        match field_type {
            FieldType::Text => Ok(vec![Step::Text]),
            FieldType::Time | FieldType::Duration => {
                let half =
                    if *field_type == FieldType::Time { ScalarType::U32 } else { ScalarType::I32 };
                let mut steps = Vec::new();
                for part in ["secs", "nsecs"] {
                    let part_path = format!("{path}.{part}");
                    steps.push(match self.mapped.get(&part_path) {
                        Some(&slot) => {
                            self.used.insert(part_path);
                            Step::Leaf { scalar: half, slot }
                        }
                        None => Step::Fixed(4),
                    });
                }
                Ok(steps)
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

/// Derive byte-packed fields in declaration order for every leaf scalar of a fixed-size
/// ROS schema. Refuses strings, variable arrays and empty messages.
pub(crate) fn packed_fields(schema: &RosSchema) -> Result<(Vec<RouteField>, usize), ConfigError> {
    let mut fields = Vec::new();
    let mut offset = 0_usize;
    pack_message(schema, schema.root().full().as_str(), "", 1, &mut offset, &mut fields)?;
    if fields.is_empty() {
        return Err(invalid(format!("{} has no fields to pack", schema.data_type)));
    }
    if offset > MAX_DATASET_SIZE {
        return Err(invalid(format!(
            "{} packs to {offset} bytes, above {MAX_DATASET_SIZE}",
            schema.data_type
        )));
    }
    Ok((fields, offset))
}

fn pack_message(
    schema: &RosSchema,
    type_name: &str,
    prefix: &str,
    depth: usize,
    offset: &mut usize,
    fields: &mut Vec<RouteField>,
) -> Result<(), ConfigError> {
    if depth > crate::schema::MAX_DEPTH {
        return Err(invalid(format!("{type_name} nests too deep")));
    }
    let (package, name) = type_name.split_once('/').unwrap_or_default();
    let spec = schema
        .specs()
        .get(&hypha_msgdef::spec::TypeName::new(package, name))
        .ok_or_else(|| invalid(format!("{type_name} is not in the schema")))?;
    for field in &spec.fields {
        let path = format!("{prefix}{}", field.name);
        match field.multiplicity {
            Multiplicity::Unit => {
                pack_value(schema, &field.field_type, &path, depth, offset, fields)?;
            }
            Multiplicity::Fixed(count) => {
                for index in 0..count {
                    pack_value(
                        schema,
                        &field.field_type,
                        &format!("{path}[{index}]"),
                        depth,
                        offset,
                        fields,
                    )?;
                }
            }
            Multiplicity::Variable => {
                return Err(invalid(format!(
                    "`{path}` is a variable array: auto-packed routes require fixed-size messages; list explicit `[[routes.fields]]` to map selected fields"
                )));
            }
        }
    }
    Ok(())
}

fn pack_value(
    schema: &RosSchema,
    field_type: &FieldType,
    path: &str,
    depth: usize,
    offset: &mut usize,
    fields: &mut Vec<RouteField>,
) -> Result<(), ConfigError> {
    if let Some(scalar) = scalar_of(field_type) {
        let next = offset
            .checked_add(scalar.width())
            .ok_or_else(|| invalid(format!("`{path}` exceeds maximum dataset size")))?;
        fields.push(RouteField {
            msg: path.to_owned(),
            codec: FieldCodec { offset: *offset, scalar, bits: None, scale: 1.0 },
            address: None,
        });
        *offset = next;
        return Ok(());
    }
    match field_type {
        FieldType::Time | FieldType::Duration => {
            let scalar =
                if *field_type == FieldType::Time { ScalarType::U32 } else { ScalarType::I32 };
            for part in ["secs", "nsecs"] {
                let next = offset
                    .checked_add(4)
                    .ok_or_else(|| invalid(format!("`{path}` exceeds maximum dataset size")))?;
                fields.push(RouteField {
                    msg: format!("{path}.{part}"),
                    codec: FieldCodec { offset: *offset, scalar, bits: None, scale: 1.0 },
                    address: None,
                });
                *offset = next;
            }
            Ok(())
        }
        FieldType::Message(nested) => pack_message(
            schema,
            &nested.full(),
            &format!("{path}."),
            depth.saturating_add(1),
            offset,
            fields,
        ),
        FieldType::Text => Err(invalid(format!(
            "`{path}` is a string: auto-packed routes require fixed-size messages; list explicit `[[routes.fields]]` to map selected fields"
        ))),
        _ => Err(invalid(format!("`{path}` has no ROS wire type"))),
    }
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
