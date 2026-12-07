//! The schema-driven codec for ROS 1 bytes: a `.msg` definition read at run time, a
//! walk over a payload, a value tree read from and written to bytes, and the `echo`
//! dump. The builtin scalar rules are in [`crate::msg_scalar`].

use std::collections::HashMap;
use std::fmt::Write as FmtWrite;
use std::ops::Range;
use std::sync::Arc;

use hypha_sdk::codec::{CodecError, Reader};
use hypha_sdk::msgdef::definition::parse_definition;
use hypha_sdk::msgdef::resolve::SpecSet;
use hypha_sdk::msgdef::spec::{Field, MAX_NESTING_DEPTH, Multiplicity, TypeName};

use crate::msg_scalar::{ScalarValue, encode_scalar, fixed_width, format_significant, read_scalar};

/// Builtin scalar and primitive types in ROS 1.
pub const BUILTIN_TYPES: &[&str] = &[
    "bool", "byte", "char", "int8", "uint8", "int16", "uint16", "int32", "uint32", "int64",
    "uint64", "float32", "float64", "string", "time", "duration",
];

/// Checks if a type string is a built-in primitive.
#[must_use]
pub fn is_builtin_type(t: &str) -> bool {
    BUILTIN_TYPES.contains(&t)
}

/// A reflected field of a message type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReflectedField {
    /// Builtin type or resolved `package/Type`.
    pub type_name: String,
    /// Field name.
    pub name: String,
    /// Whether this field is an array (fixed or dynamic).
    pub is_array: bool,
    /// Whether this is a fixed-length array `type[N]`.
    pub is_fixed_length: bool,
    /// Length of fixed array if `is_fixed_length` is true.
    pub array_length: usize,
}

/// Parsed message schema: every message of one definition, for nested resolution.
#[derive(Debug, Clone)]
pub struct MessageSchema {
    specs: SpecSet,
    cache: HashMap<String, Arc<[ReflectedField]>>,
}

impl MessageSchema {
    /// Builds a `MessageSchema` from concatenated definition text for a root type.
    ///
    /// # Errors
    ///
    /// Returns the reason when `root_type` is not `package/Type`, or when a
    /// message in the text is not a valid definition.
    pub fn from_definition(root_type: &str, definition_text: &str) -> Result<Self, String> {
        let (package, name) = root_type
            .split_once('/')
            .ok_or_else(|| format!("`{root_type}` is not a `package/Type` name"))?;
        let root = TypeName::new(package, name);
        let specs = parse_definition(&root, definition_text).map_err(|error| error.to_string())?;
        // The decoders walk the definition per message: bound that walk once here.
        hypha_sdk::msgdef::resolve::check_expansion(&specs, &root)
            .map_err(|error| error.to_string())?;
        Ok(Self { specs, cache: HashMap::new() })
    }

    /// Resolves fields for `type_name`.
    pub fn fields_for(&mut self, type_name: &str) -> Option<Arc<[ReflectedField]>> {
        if let Some(fields) = self.cache.get(type_name) {
            return Some(Arc::clone(fields));
        }
        let (package, name) = type_name.split_once('/')?;
        let spec = self.specs.get(&TypeName::new(package, name))?;
        let fields: Arc<[ReflectedField]> = spec.fields.iter().map(reflected_field).collect();
        self.cache.insert(type_name.to_string(), Arc::clone(&fields));
        Some(fields)
    }
}

/// Parsed schemas by `(topic, data_type, md5)` identity, shared by
/// `hypha topic` and `hypha top`.
pub struct SchemaCache {
    tool: &'static str,
    schemas: HashMap<(String, String, String), Result<MessageSchema, String>>,
}

impl SchemaCache {
    /// An empty cache whose reports name `tool`.
    #[must_use]
    pub fn new(tool: &'static str) -> Self {
        Self { tool, schemas: HashMap::new() }
    }

    /// The schema for one identity. `None` while its definition is not known;
    /// `Some(Err)` with the reason when the definition does not parse.
    pub fn get(
        &mut self,
        bus: &hypha_sdk::BusNode,
        topic: &str,
        data_type: &str,
        md5: &str,
    ) -> Option<Result<&mut MessageSchema, &str>> {
        let key = (topic.to_owned(), data_type.to_owned(), md5.to_owned());
        if !self.schemas.contains_key(&key) {
            let definition = match bus.lookup_definition(topic, data_type, md5) {
                Ok(Some(definition)) => definition,
                Ok(None) => return None,
                Err(cause) => {
                    eprintln!("{}: schema lookup failed for '{topic}': {cause}", self.tool);
                    return None;
                }
            };
            if definition.is_empty() {
                return None;
            }
            let schema = MessageSchema::from_definition(data_type, &definition);
            if let Err(cause) = &schema {
                eprintln!(
                    "{}: '{data_type}' on '{topic}' could not be decoded: {cause}",
                    self.tool
                );
            }
            self.schemas.insert(key.clone(), schema);
        }
        Some(self.schemas.get_mut(&key)?.as_mut().map_err(|cause| cause.as_str()))
    }
}

/// The reflected view of one parsed field.
fn reflected_field(field: &Field) -> ReflectedField {
    let (is_fixed_length, array_length) = match field.multiplicity {
        Multiplicity::Fixed(count) => (true, count),
        Multiplicity::Unit | Multiplicity::Variable => (false, 0),
    };
    ReflectedField {
        type_name: field.field_type.render(),
        name: field.name.clone(),
        is_array: field.multiplicity != Multiplicity::Unit,
        is_fixed_length,
        array_length,
    }
}

/// Cap on elements dumped in arrays.
pub const MAX_ARRAY_PRINT_ELEMENTS: usize = 16;

/// Decodes a ROS 1 message payload against `schema` and writes indented output into `out`.
///
/// Returns `false` when the type is unknown or the payload does not match the schema.
pub fn decode_message(
    out: &mut String,
    type_name: &str,
    schema: &mut MessageSchema,
    bytes: &[u8],
) -> bool {
    decode_message_limited(out, type_name, schema, bytes, MAX_ARRAY_PRINT_ELEMENTS)
}

/// Like [`decode_message`], but shows at most `limit` elements of each array.
/// `usize::MAX` shows every element.
pub fn decode_message_limited(
    out: &mut String,
    type_name: &str,
    schema: &mut MessageSchema,
    bytes: &[u8],
    limit: usize,
) -> bool {
    if schema.fields_for(type_name).is_none() {
        let _ = writeln!(out, "<unresolved type {type_name}>");
        return false;
    }
    let walked = {
        let mut printer = Printer { out: &mut *out, bytes, limit, stack: Vec::new() };
        walk(schema, type_name, bytes, &mut |event| printer.on(event))
    };
    match walked {
        Ok(_) => true,
        Err(cause) => {
            let _ = writeln!(out, "<payload does not match the schema: {cause}>");
            false
        }
    }
}

/// One step of [`walk`] over a payload, in wire order.
///
/// Every field is bracketed by `Enter` and `Leave`. An array is bracketed by
/// `ArrayStart` and `ArrayEnd`, and each element starts with `Element`; a byte
/// array (`uint8[]`, `byte[]`, `char[]`) is one `Bytes` instead of elements. A
/// `span` is the full wire encoding: for a `string`, the 4-byte length and the
/// bytes. `prefix` is the 4-byte length of a variable array, empty for a fixed one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalkEvent<'a> {
    /// A field starts.
    Enter {
        /// The field, with its type and multiplicity.
        field: &'a ReflectedField,
    },
    /// Element `index` of the innermost array starts.
    Element {
        /// Zero-based element index.
        index: usize,
    },
    /// The innermost field ends.
    Leave,
    /// A builtin value.
    Scalar {
        /// The builtin type.
        type_name: &'a str,
        /// Its bytes in the payload.
        span: Range<usize>,
    },
    /// The content of a byte array.
    Bytes {
        /// Byte count.
        count: usize,
        /// The bytes in the payload, without the length prefix.
        span: Range<usize>,
    },
    /// An array of `count` elements starts.
    ArrayStart {
        /// Element count.
        count: usize,
        /// True for `type[N]`.
        fixed: bool,
        /// The length prefix in the payload; empty for a fixed array.
        prefix: Range<usize>,
    },
    /// The innermost array ends.
    ArrayEnd,
    /// A message type the schema does not define. Nothing of it was read, so the
    /// offsets after it are not trustworthy.
    Unresolved {
        /// The undefined type.
        type_name: &'a str,
    },
}

/// Walks `bytes` as a `root` message and reports each step to `visit`.
///
/// Returns the number of bytes the message occupies.
///
/// # Errors
/// Returns the codec error at the first read the payload cannot satisfy. The
pub fn walk(
    schema: &mut MessageSchema,
    root: &str,
    bytes: &[u8],
    visit: &mut dyn FnMut(WalkEvent<'_>),
) -> Result<usize, CodecError> {
    let mut reader = Reader::new(bytes);
    walk_message(root, &mut reader, schema, visit, 0)?;
    Ok(reader.position())
}

/// `depth` counts the messages that enclose this one.
fn walk_message(
    type_name: &str,
    reader: &mut Reader<'_>,
    schema: &mut MessageSchema,
    visit: &mut dyn FnMut(WalkEvent<'_>),
    depth: usize,
) -> Result<(), CodecError> {
    if depth >= MAX_NESTING_DEPTH {
        return Err(CodecError::NestingTooDeep { limit: MAX_NESTING_DEPTH });
    }
    let Some(fields) = schema.fields_for(type_name) else {
        visit(WalkEvent::Unresolved { type_name });
        return Ok(());
    };
    let inner = depth.saturating_add(1);
    for field in fields.iter() {
        walk_field(field, reader, schema, visit, inner)?;
    }
    Ok(())
}

fn walk_field(
    field: &ReflectedField,
    reader: &mut Reader<'_>,
    schema: &mut MessageSchema,
    visit: &mut dyn FnMut(WalkEvent<'_>),
    depth: usize,
) -> Result<(), CodecError> {
    visit(WalkEvent::Enter { field });
    let builtin = is_builtin_type(&field.type_name);
    if !field.is_array {
        if builtin {
            let span = scalar_span(&field.type_name, reader)?;
            visit(WalkEvent::Scalar { type_name: &field.type_name, span });
        } else {
            walk_message(&field.type_name, reader, schema, visit, depth)?;
        }
        visit(WalkEvent::Leave);
        return Ok(());
    }

    let start = reader.position();
    let count = if field.is_fixed_length {
        field.array_length
    } else {
        reader.read_array_len_bounded(1)?
    };
    let prefix = start..reader.position();
    visit(WalkEvent::ArrayStart { count, fixed: field.is_fixed_length, prefix });
    if is_byte_array(field) {
        let start = reader.position();
        reader.read_bytes(count)?;
        visit(WalkEvent::Bytes { count, span: start..reader.position() });
    } else if builtin {
        for index in 0..count {
            visit(WalkEvent::Element { index });
            let span = scalar_span(&field.type_name, reader)?;
            visit(WalkEvent::Scalar { type_name: &field.type_name, span });
        }
    } else if schema.fields_for(&field.type_name).is_none() {
        visit(WalkEvent::Unresolved { type_name: &field.type_name });
    } else {
        for index in 0..count {
            visit(WalkEvent::Element { index });
            walk_message(&field.type_name, reader, schema, visit, depth)?;
        }
    }
    visit(WalkEvent::ArrayEnd);
    visit(WalkEvent::Leave);
    Ok(())
}

/// True for `uint8[]`, `byte[]` and `char[]`, which are shown as a size.
#[must_use]
pub fn is_byte_array(field: &ReflectedField) -> bool {
    field.is_array && matches!(field.type_name.as_str(), "uint8" | "byte" | "char")
}

/// Reads one builtin value and returns its bytes in the payload.
fn scalar_span(type_name: &str, reader: &mut Reader<'_>) -> Result<Range<usize>, CodecError> {
    let start = reader.position();
    match type_name {
        "bool" | "byte" | "char" | "int8" | "uint8" => {
            reader.read_u8()?;
        }
        "int16" | "uint16" => {
            reader.read_u16()?;
        }
        "int32" | "uint32" | "float32" => {
            reader.read_u32()?;
        }
        "int64" | "uint64" | "float64" => {
            reader.read_u64()?;
        }
        "string" => {
            reader.read_string()?;
        }
        "time" => {
            reader.read_time()?;
        }
        "duration" => {
            reader.read_duration()?;
        }
        _ => {}
    }
    Ok(start..reader.position())
}

/// Prints one builtin in the `echo` form: `true`, a float at 6 significant digits, a
/// string in quotes, `sec.nsec` for a time.
fn print_scalar(out: &mut String, type_name: &str, wire: &[u8]) {
    let _ = match read_scalar(type_name, wire) {
        Ok(ScalarValue::Bool(flag)) => write!(out, "{flag}"),
        Ok(ScalarValue::Int(number)) => write!(out, "{number}"),
        Ok(ScalarValue::UInt(number)) => write!(out, "{number}"),
        Ok(ScalarValue::Float(number)) => write!(out, "{}", format_significant(number)),
        Ok(ScalarValue::Text(bytes)) => write!(out, "\"{}\"", String::from_utf8_lossy(&bytes)),
        Ok(ScalarValue::Time(sec, nsec)) => write!(out, "{sec}.{nsec}"),
        Ok(ScalarValue::Duration(sec, nsec)) => write!(out, "{sec}.{nsec}"),
        Err(cause) => write!(out, "<{cause}>"),
    };
}

/// What a printer frame is the output of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FrameKind {
    Scalar,
    Message,
    ScalarArray,
    ByteArray,
    MessageArray,
}

/// One open field of the printer.
struct Frame {
    indent: String,
    kind: FrameKind,
    count: usize,
    index: usize,
}

/// Turns [`walk`] events into the indented dump. Elements past
/// `limit` are walked, so later offsets stay right, and not shown.
struct Printer<'o, 'b> {
    out: &'o mut String,
    bytes: &'b [u8],
    limit: usize,
    stack: Vec<Frame>,
}

impl Printer<'_, '_> {
    /// True when a message-array element in `stack[..depth]` is past the cap.
    fn hidden(&self, depth: usize) -> bool {
        self.stack
            .iter()
            .take(depth)
            .any(|frame| frame.kind == FrameKind::MessageArray && frame.index >= self.limit)
    }

    fn child_indent(&self) -> String {
        match self.stack.last() {
            None => String::new(),
            Some(frame) if frame.kind == FrameKind::MessageArray => format!("{}    ", frame.indent),
            Some(frame) => format!("{}  ", frame.indent),
        }
    }

    fn on(&mut self, event: WalkEvent<'_>) {
        let depth = self.stack.len();
        let below = depth.saturating_sub(1);
        match event {
            WalkEvent::Enter { field } => self.enter(field),
            WalkEvent::Leave => {
                if let Some(frame) = self.stack.pop()
                    && frame.kind == FrameKind::Scalar
                    && !self.hidden(self.stack.len())
                {
                    self.out.push('\n');
                }
            }
            WalkEvent::ArrayStart { count, .. } => {
                let hidden = self.hidden(depth);
                let Some(frame) = self.stack.last_mut() else { return };
                frame.count = count;
                if hidden {
                    return;
                }
                match frame.kind {
                    FrameKind::ByteArray => {
                        let _ = writeln!(self.out, " <{count} bytes>");
                    }
                    FrameKind::ScalarArray => self.out.push_str(" ["),
                    FrameKind::MessageArray => self.out.push('\n'),
                    FrameKind::Scalar | FrameKind::Message => {}
                }
            }
            WalkEvent::Element { index } => {
                let hidden = self.hidden(below);
                let Some(frame) = self.stack.last_mut() else { return };
                frame.index = index;
                if hidden || index >= self.limit {
                    return;
                }
                match frame.kind {
                    FrameKind::ScalarArray if index > 0 => self.out.push_str(", "),
                    FrameKind::MessageArray => {
                        let _ = writeln!(self.out, "{}  -", frame.indent);
                    }
                    _ => {}
                }
            }
            WalkEvent::Scalar { type_name, span } => {
                let Some(frame) = self.stack.last() else { return };
                let shown = frame.kind == FrameKind::Scalar || frame.index < self.limit;
                if shown && !self.hidden(below) {
                    print_scalar(self.out, type_name, self.bytes.get(span).unwrap_or_default());
                }
            }
            WalkEvent::Unresolved { type_name } => {
                if self.hidden(depth) {
                    return;
                }
                if let Some(frame) = self.stack.last() {
                    let _ = writeln!(self.out, "{}  <unresolved type {type_name}>", frame.indent);
                }
            }
            WalkEvent::ArrayEnd => {
                if self.hidden(below) {
                    return;
                }
                let Some(frame) = self.stack.last() else { return };
                let count = frame.count;
                let over = count > self.limit;
                match frame.kind {
                    FrameKind::ScalarArray => {
                        if over {
                            let _ = write!(self.out, ", ... ({count} total)");
                        }
                        self.out.push_str("]\n");
                    }
                    FrameKind::MessageArray if over => {
                        let _ = writeln!(self.out, "{}  ... ({count} total)", frame.indent);
                    }
                    _ => {}
                }
            }
            WalkEvent::Bytes { .. } => {}
        }
    }

    fn enter(&mut self, field: &ReflectedField) {
        let indent = self.child_indent();
        let builtin = is_builtin_type(&field.type_name);
        let kind = match (field.is_array, builtin) {
            (false, true) => FrameKind::Scalar,
            (false, false) => FrameKind::Message,
            (true, _) if is_byte_array(field) => FrameKind::ByteArray,
            (true, true) => FrameKind::ScalarArray,
            (true, false) => FrameKind::MessageArray,
        };
        if !self.hidden(self.stack.len()) {
            let _ = match kind {
                FrameKind::Scalar => write!(self.out, "{indent}{}: ", field.name),
                FrameKind::Message => writeln!(self.out, "{indent}{}:", field.name),
                _ => write!(self.out, "{indent}{}:", field.name),
            };
        }
        self.stack.push(Frame { indent, kind, count: 0, index: 0 });
    }
}

/// A message as a tree: what [`read_tree`] reads and [`write_tree`] writes.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// A builtin value, with its builtin type: a `float32` and a `float64` hold the
    /// same [`ScalarValue`] but print apart.
    Scalar(&'static str, ScalarValue),
    /// The elements of an array.
    Array(Vec<Value>),
    /// The elements of an array of a one-byte builtin, held as the bytes themselves.
    Bytes(&'static str, Vec<u8>),
    /// The fields of a message, in schema order.
    Message(Vec<(String, Value)>),
}

/// The static name of a builtin type, `None` for any other type.
#[must_use]
pub fn builtin_name(type_name: &str) -> Option<&'static str> {
    BUILTIN_TYPES.iter().copied().find(|builtin| *builtin == type_name)
}

fn undefined(type_name: &str) -> String {
    format!("the definition holds no type {type_name}")
}

/// One open field of [`read_tree`].
#[derive(Default)]
struct TreeFrame {
    name: String,
    /// The type of the field, for a byte array's elements.
    type_name: String,
    array: bool,
    /// True when the elements of an array are messages.
    messages: bool,
    /// An array's finished elements.
    items: Vec<Value>,
    /// The fields of the message being read: the field's own, or the open element's.
    fields: Vec<(String, Value)>,
    /// A byte array's bytes.
    bytes: Option<Vec<u8>>,
    /// The finished value of a scalar field or of an array.
    value: Option<Value>,
    element_open: bool,
}

impl TreeFrame {
    /// Closes the open element of a message array.
    fn close_element(&mut self) {
        if self.messages && std::mem::take(&mut self.element_open) {
            self.items.push(Value::Message(std::mem::take(&mut self.fields)));
        }
    }
}

/// Reads `bytes` as a `root` message into a tree, one [`Value::Message`].
///
/// # Errors
/// Returns the reason when the type is not defined or the payload does not match
/// the schema.
pub fn read_tree(schema: &mut MessageSchema, root: &str, bytes: &[u8]) -> Result<Value, String> {
    if schema.fields_for(root).is_none() {
        return Err(undefined(root));
    }
    let mut frames = vec![TreeFrame::default()];
    let mut failure: Option<String> = None;
    let mut fail = |reason: String| {
        failure.get_or_insert(reason);
    };
    let wire = |span: Range<usize>| bytes.get(span).unwrap_or_default();
    walk(schema, root, bytes, &mut |event| {
        let Some(top) = frames.last_mut() else { return };
        match event {
            WalkEvent::Enter { field } => frames.push(TreeFrame {
                name: field.name.clone(),
                type_name: field.type_name.clone(),
                array: field.is_array,
                messages: !is_builtin_type(&field.type_name),
                ..TreeFrame::default()
            }),
            WalkEvent::Element { .. } => {
                top.close_element();
                top.element_open = true;
            }
            WalkEvent::Scalar { type_name, span } => {
                match (builtin_name(type_name), read_scalar(type_name, wire(span))) {
                    (Some(tag), Ok(value)) if top.array => {
                        top.items.push(Value::Scalar(tag, value));
                    }
                    (Some(tag), Ok(value)) => top.value = Some(Value::Scalar(tag, value)),
                    (_, Err(cause)) => fail(cause),
                    (None, _) => fail(undefined(type_name)),
                }
            }
            WalkEvent::Bytes { span, .. } => top.bytes = Some(wire(span).to_vec()),
            WalkEvent::ArrayStart { .. } => {}
            WalkEvent::ArrayEnd => {
                top.close_element();
                match (top.bytes.take(), builtin_name(&top.type_name)) {
                    (Some(bytes), Some(tag)) => top.value = Some(Value::Bytes(tag, bytes)),
                    (Some(_), None) => fail(undefined(&top.type_name)),
                    (None, _) => top.value = Some(Value::Array(std::mem::take(&mut top.items))),
                }
            }
            WalkEvent::Leave => {
                if let Some(done) = frames.pop()
                    && let Some(parent) = frames.last_mut()
                {
                    let value = done.value.unwrap_or(Value::Message(done.fields));
                    parent.fields.push((done.name, value));
                }
            }
            WalkEvent::Unresolved { type_name } => fail(undefined(type_name)),
        }
    })
    .map_err(|cause| cause.to_string())?;
    if let Some(reason) = failure {
        return Err(reason);
    }
    match frames.pop() {
        Some(root) if frames.is_empty() => Ok(Value::Message(root.fields)),
        _ => Err("the payload does not match the schema".to_owned()),
    }
}

/// Writes `value` as a `type_name` message of `schema`, appending its ROS 1 bytes to
/// `out`. `value` holds every field of the message once, in any order.
///
/// # Errors
/// Returns the reason, naming the field, when `value` does not fit the message: a
/// field missing, a fixed array of another length, a scalar out of its type's range.
pub fn write_tree(
    schema: &mut MessageSchema,
    type_name: &str,
    value: &Value,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    write_message(schema, type_name, value, "", out)
}

fn join(path: &str, name: &str) -> String {
    if path.is_empty() { name.to_owned() } else { format!("{path}.{name}") }
}

fn write_message(
    schema: &mut MessageSchema,
    type_name: &str,
    value: &Value,
    path: &str,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    let fields = schema.fields_for(type_name).ok_or_else(|| undefined(type_name))?;
    let Value::Message(given) = value else {
        return Err(format!("{path}: a {type_name} is a message of fields"));
    };
    if given.len() != fields.len() {
        return Err(format!(
            "{path}: {type_name} has {} fields, not {}",
            fields.len(),
            given.len()
        ));
    }
    for field in fields.iter() {
        let path = join(path, &field.name);
        let (_, found) = given
            .iter()
            .find(|(name, _)| *name == field.name)
            .ok_or_else(|| format!("{path}: no value"))?;
        write_field(schema, field, found, &path, out)?;
    }
    Ok(())
}

fn write_field(
    schema: &mut MessageSchema,
    field: &ReflectedField,
    value: &Value,
    path: &str,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    if !field.is_array {
        return write_element(schema, &field.type_name, value, path, out);
    }
    let count = match value {
        Value::Array(items) => items.len(),
        Value::Bytes(_, bytes) if fixed_width(&field.type_name) == Some(1) => bytes.len(),
        _ => return Err(format!("{path}: a {}[] is an array", field.type_name)),
    };
    if field.is_fixed_length {
        if count != field.array_length {
            return Err(format!(
                "{path}: a {}[{}] takes {} values, not {count}",
                field.type_name, field.array_length, field.array_length
            ));
        }
    } else {
        let count = u32::try_from(count).map_err(|_| format!("{path}: too long"))?;
        out.extend_from_slice(&count.to_le_bytes());
    }
    match value {
        Value::Bytes(_, bytes) => out.extend_from_slice(bytes),
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                write_element(schema, &field.type_name, item, &format!("{path}[{index}]"), out)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn write_element(
    schema: &mut MessageSchema,
    type_name: &str,
    value: &Value,
    path: &str,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    if !is_builtin_type(type_name) {
        return write_message(schema, type_name, value, path, out);
    }
    let Value::Scalar(_, scalar) = value else {
        return Err(format!("{path}: a {type_name} is a single value"));
    };
    let wire = encode_scalar(type_name, scalar).map_err(|why| format!("{path}: {why}"))?;
    out.extend_from_slice(&wire);
    Ok(())
}
