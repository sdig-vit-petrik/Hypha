//! The ROS 1 schema of a route, resolved at run time with `hypha_msgdef` from the record
//! a live stream retains on the bus.

use hypha_msgdef::definition::parse_definition;
use hypha_msgdef::resolve::{SpecSet, definition_text_with_padding, message_identity};
use hypha_msgdef::spec::{MAX_NESTING_DEPTH, TypeName};

use crate::error::{ConfigError, invalid};

/// A resolved message type: its identity, its definition and its parsed specs.
#[derive(Debug, Clone)]
pub struct RosSchema {
    /// The type name, `package/Name`.
    pub data_type: String,
    /// The MD5 identity, 32 lower-case hexadecimal digits.
    pub md5: String,
    /// The definition text with its `##@Padding` and `##@CRC` lines, as a stream's schema
    /// record carries it. A gateway that opens a stream with it hands the lines on.
    pub definition: String,
    specs: SpecSet,
    root: TypeName,
}

impl RosSchema {
    /// The schema a stream's retained record gives: its definition must hash to `md5`.
    ///
    /// # Errors
    /// [`ConfigError`] when the name, the text or the MD5 do not agree.
    pub fn from_record(data_type: &str, md5: &str, definition: &str) -> Result<Self, ConfigError> {
        let root = type_name(data_type)?;
        let specs = parse_definition(&root, definition)
            .map_err(|error| invalid(format!("the definition of {data_type}: {error}")))?;
        let full = root.full();
        let refused = |error| invalid(format!("{full}: {error:?}"));
        let definition = definition_text_with_padding(&specs, &root).map_err(refused)?;
        let actual_md5 = message_identity(&specs, &root).map_err(refused)?;
        if !actual_md5.eq_ignore_ascii_case(md5) {
            return Err(invalid(format!(
                "the definition of {data_type} hashes to {actual_md5}, not to {md5}"
            )));
        }
        Ok(Self { data_type: full, md5: actual_md5, definition, specs, root })
    }

    /// The parsed specs of the type and every type it reaches.
    #[must_use]
    pub fn specs(&self) -> &SpecSet {
        &self.specs
    }

    /// The root type.
    #[must_use]
    pub fn root(&self) -> &TypeName {
        &self.root
    }
}

/// The type of `package/Name`, refused when either part is empty or not a plain segment.
fn type_name(data_type: &str) -> Result<TypeName, ConfigError> {
    let valid_segment =
        |part: &str| !part.is_empty() && part != "." && part != ".." && !part.contains(['/', '\\']);
    data_type
        .split_once('/')
        .filter(|(package, name)| valid_segment(package) && valid_segment(name))
        .map(|(package, name)| TypeName::new(package, name))
        .ok_or_else(|| invalid(format!("the type `{data_type}` is not `package/Name`")))
}

/// The deepest nesting a schema walker follows: the limit of `hypha_msgdef`.
pub(crate) const MAX_DEPTH: usize = MAX_NESTING_DEPTH;
