//! The shape of one parsed message definition.
//!
//! `byte` and `char` are kept apart from `int8` and `uint8`: the identity hashes the
//! type names as written.

/// The deepest message nesting a walker over a definition follows, with the root
/// message counted as level 1.
///
/// A definition that nests deeper, or recurses through itself, is refused.
pub const MAX_NESTING_DEPTH: usize = 64;

/// The most message instances a definition may expand to: the root, plus for each
/// message field its count times the instances of its type (a fixed array counts
/// its length, a variable one counts 1, its wire count being bounded by the bytes).
///
/// A definition past it is refused, so every walker is bounded.
pub const MAX_EXPANDED_MESSAGES: u64 = 65_536;

/// A message type, named by its package and its own name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TypeName {
    /// The package the type belongs to, such as `std_msgs`.
    pub package: String,
    /// The type's own name, such as `Header`.
    pub name: String,
}

impl TypeName {
    /// A type name from its two parts.
    #[must_use]
    pub fn new(package: &str, name: &str) -> Self {
        Self { package: String::from(package), name: String::from(name) }
    }

    /// Splits `package/Name` at its first `/`, if both parts are non-empty.
    pub(crate) fn parse(full_name: &str) -> Option<Self> {
        let (package, name) =
            full_name.split_once('/').filter(|(p, n)| !p.is_empty() && !n.is_empty())?;
        Some(Self::new(package, name))
    }

    /// The full name, `package/Name`.
    #[must_use]
    pub fn full(&self) -> String {
        format!("{}/{}", self.package, self.name)
    }
}

/// What one value of a field holds.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FieldType {
    /// One byte, `0` or `1`.
    Bool,
    /// A deprecated spelling of a signed byte, as in ROS 1 (`byte` is `int8`).
    Byte,
    /// A deprecated spelling of an unsigned byte, as in ROS 1 (`char` is `uint8`).
    Char,
    /// A signed 8-bit integer.
    Int8,
    /// An unsigned 8-bit integer.
    UInt8,
    /// A signed 16-bit integer.
    Int16,
    /// An unsigned 16-bit integer.
    UInt16,
    /// A signed 32-bit integer.
    Int32,
    /// An unsigned 32-bit integer.
    UInt32,
    /// A signed 64-bit integer.
    Int64,
    /// An unsigned 64-bit integer.
    UInt64,
    /// A 32-bit float.
    Float32,
    /// A 64-bit float.
    Float64,
    /// A length-prefixed byte string.
    Text,
    /// A point in time: two unsigned 32-bit values.
    Time,
    /// A span of time: two signed 32-bit values.
    Duration,
    /// Another message, named in full.
    Message(TypeName),
}

/// What a type is, apart from its width.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// `bool`.
    Bool,
    /// A signed integer: `byte`, `int8` to `int64`.
    Signed,
    /// An unsigned integer: `char`, `uint8` to `uint64`.
    Unsigned,
    /// An IEEE-754 float: `float32`, `float64`.
    Float,
    /// A length-prefixed byte string.
    Text,
    /// A point in time.
    Time,
    /// A span of time.
    Duration,
    /// Another message.
    Message,
}

impl Kind {
    /// True for an integer or a float.
    #[must_use]
    pub const fn is_number(self) -> bool {
        matches!(self, Self::Signed | Self::Unsigned | Self::Float)
    }
}

/// One builtin type: the one place its name, width and kind are written.
struct Builtin {
    field_type: FieldType,
    name: &'static str,
    /// Another spelling the parser reads as this type (ROS 2's `builtin_interfaces`).
    alias: Option<&'static str>,
    /// Bytes on the wire when constant, `None` for a string.
    width: Option<usize>,
    kind: Kind,
}

const fn builtin(
    field_type: FieldType,
    name: &'static str,
    width: Option<usize>,
    kind: Kind,
) -> Builtin {
    Builtin { field_type, name, alias: None, width, kind }
}

const fn aliased(
    field_type: FieldType,
    name: &'static str,
    alias: &'static str,
    kind: Kind,
) -> Builtin {
    Builtin { field_type, name, alias: Some(alias), width: Some(8), kind }
}

static BUILTINS: [Builtin; 16] = [
    builtin(FieldType::Bool, "bool", Some(1), Kind::Bool),
    builtin(FieldType::Byte, "byte", Some(1), Kind::Signed),
    builtin(FieldType::Char, "char", Some(1), Kind::Unsigned),
    builtin(FieldType::Int8, "int8", Some(1), Kind::Signed),
    builtin(FieldType::UInt8, "uint8", Some(1), Kind::Unsigned),
    builtin(FieldType::Int16, "int16", Some(2), Kind::Signed),
    builtin(FieldType::UInt16, "uint16", Some(2), Kind::Unsigned),
    builtin(FieldType::Int32, "int32", Some(4), Kind::Signed),
    builtin(FieldType::UInt32, "uint32", Some(4), Kind::Unsigned),
    builtin(FieldType::Int64, "int64", Some(8), Kind::Signed),
    builtin(FieldType::UInt64, "uint64", Some(8), Kind::Unsigned),
    builtin(FieldType::Float32, "float32", Some(4), Kind::Float),
    builtin(FieldType::Float64, "float64", Some(8), Kind::Float),
    builtin(FieldType::Text, "string", None, Kind::Text),
    aliased(FieldType::Time, "time", "builtin_interfaces/Time", Kind::Time),
    aliased(FieldType::Duration, "duration", "builtin_interfaces/Duration", Kind::Duration),
];

/// The names of the builtin types as they appear in definition text.
pub fn builtin_names() -> impl Iterator<Item = &'static str> {
    BUILTINS.iter().map(|row| row.name)
}

impl FieldType {
    fn builtin(&self) -> Option<&'static Builtin> {
        BUILTINS.iter().find(|row| row.field_type == *self)
    }

    /// The builtin type a name stands for, in its own spelling or its alias.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        let row = BUILTINS.iter().find(|row| row.name == name || row.alias == Some(name))?;
        Some(row.field_type.clone())
    }

    /// The name of a builtin type, `None` for a message.
    #[must_use]
    pub fn builtin_name(&self) -> Option<&'static str> {
        self.builtin().map(|row| row.name)
    }

    /// What kind of type this is.
    #[must_use]
    pub fn kind(&self) -> Kind {
        self.builtin().map_or(Kind::Message, |row| row.kind)
    }

    /// Bytes one value occupies on the wire when that is constant: `None` for a
    /// string and for a message.
    #[must_use]
    pub fn width(&self) -> Option<usize> {
        self.builtin().and_then(|row| row.width)
    }

    /// The type name as it appears in definition text.
    #[must_use]
    pub fn render(&self) -> String {
        match self {
            Self::Message(name) => name.full(),
            builtin => builtin.builtin_name().unwrap_or_default().to_owned(),
        }
    }

    /// True when the type is built in, so it carries no identity of its own.
    #[must_use]
    pub const fn is_builtin(&self) -> bool {
        !matches!(self, Self::Message(_))
    }
}

/// How many values a field holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Multiplicity {
    /// Exactly one value, written with no brackets.
    Unit,
    /// A fixed count, written `[n]`. The count never crosses the wire.
    Fixed(usize),
    /// Any count, written `[]`. A `u32` count precedes the values.
    Variable,
}

impl Multiplicity {
    /// The bracket suffix as it appears in definition text.
    #[must_use]
    pub fn render(self) -> String {
        match self {
            Self::Unit => String::new(),
            Self::Variable => String::from("[]"),
            Self::Fixed(count) => format!("[{count}]"),
        }
    }
}

/// One field of a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    /// The field's type.
    pub field_type: FieldType,
    /// How many values it holds.
    pub multiplicity: Multiplicity,
    /// The field's name.
    pub name: String,
}

impl Field {
    /// The type and brackets as they appear in definition text, such as
    /// `float64[3]`.
    #[must_use]
    pub fn render_type(&self) -> String {
        format!("{}{}", self.field_type.render(), self.multiplicity.render())
    }
}

/// One private fixed-layout field carried by a message definition annotation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Padding {
    /// The private field's type and name.
    pub field: Field,
    /// The number of ROS fields preceding this private field.
    pub after_fields: usize,
}

/// A serializer directive that recalculates one message field as a checksum.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Crc {
    /// The inline message checksum function, such as `fcs32`.
    pub function: String,
    /// The index of the checksum field in `MessageSpec::fields`.
    pub field_index: usize,
}

/// One named constant of a message.
///
/// A constant never crosses the wire. It takes part in the identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Constant {
    /// The constant's type. Always built in.
    pub constant_type: FieldType,
    /// The constant's name.
    pub name: String,
    /// The value, kept as written.
    pub value: String,
}

/// One parsed message definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageSpec {
    /// The type this definition describes.
    pub type_name: TypeName,
    /// The constants, in the order they were written.
    pub constants: Vec<Constant>,
    /// The fields, in the order they were written. Wire order follows this.
    pub fields: Vec<Field>,
    /// Private fields declared by `##@Padding`, kept separate from ROS fields and identity.
    pub padding: Vec<Padding>,
    /// The optional checksum directive, kept separate from ROS fields and identity.
    pub crc: Option<Crc>,
}

impl MessageSpec {
    /// Every message type this definition names directly, in field order.
    ///
    /// A type that appears twice is returned twice.
    #[must_use]
    pub fn dependencies(&self) -> Vec<TypeName> {
        let nested = self.fields.iter().filter_map(|field| match &field.field_type {
            FieldType::Message(name) => Some(name.clone()),
            _ => None,
        });
        nested.collect()
    }
}

/// The request and response parsed from one ROS 1 service definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceSpec {
    /// The service type, such as `demo_msgs/Compute`.
    pub type_name: TypeName,
    /// The fields before the `---` separator.
    pub request: MessageSpec,
    /// The fields after the `---` separator.
    pub response: MessageSpec,
}

#[cfg(test)]
mod tests {
    use super::{BUILTINS, FieldType, Kind, aliased, builtin, builtin_names};

    /// The table's constructors run at compile time; here they run once more at run time.
    #[test]
    fn a_builtin_row_holds_its_name_alias_and_width() {
        let plain = builtin(FieldType::Int16, "int16", Some(2), Kind::Signed);
        assert_eq!((plain.name, plain.alias, plain.width), ("int16", None, Some(2)));
        let time = aliased(FieldType::Time, "time", "builtin_interfaces/Time", Kind::Time);
        assert_eq!(
            (time.name, time.alias, time.width),
            ("time", Some("builtin_interfaces/Time"), Some(8))
        );
        let names: Vec<&str> = builtin_names().collect();
        assert_eq!(names.len(), BUILTINS.len());
        assert!(names.contains(&"duration") && names.contains(&"string"), "{names:?}");
    }
}
