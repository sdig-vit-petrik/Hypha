//! The ROS 1 schema of a route, resolved at run time with `hypha_msgdef`: from the record
//! a stream retains on the bus, or from `.msg` files on a search path.

use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use hypha_msgdef::definition::parse_definition;
use hypha_msgdef::parse::parse_message;
use hypha_msgdef::resolve::{SpecSet, definition_text, message_identity};
use hypha_msgdef::spec::{MAX_NESTING_DEPTH, TypeName};

use crate::error::{ConfigError, invalid};

/// The most distinct message types one schema loads from files. Past it, the load is
/// refused.
pub const MAX_SCHEMA_TYPES: usize = 1024;

/// A resolved message type: its identity, its canonical definition and its parsed specs.
#[derive(Debug, Clone)]
pub struct RosSchema {
    /// The type name, `package/Name`.
    pub data_type: String,
    /// The MD5 identity, 32 lower-case hexadecimal digits.
    pub md5: String,
    /// The canonical definition text, as a stream's schema record carries it.
    pub definition: String,
    specs: SpecSet,
    root: TypeName,
}

impl RosSchema {
    /// The schema a stream's retained record gives: its definition must hash to `md5`.
    ///
    /// # Errors
    /// [`ConfigError::Invalid`] when the name, the text or the MD5 do not agree.
    pub fn from_record(data_type: &str, md5: &str, definition: &str) -> Result<Self, ConfigError> {
        let root = type_name(data_type)?;
        let specs = parse_definition(&root, definition)
            .map_err(|error| invalid(format!("the definition of {data_type}: {error}")))?;
        let schema = Self::resolved(root, specs)?;
        if !schema.md5.eq_ignore_ascii_case(md5) {
            return Err(invalid(format!(
                "the definition of {data_type} hashes to {}, not to {md5}",
                schema.md5
            )));
        }
        Ok(schema)
    }

    /// The schema of `data_type`, with the text of each `.msg` it reaches from `load`:
    /// `Ok(None)` from `load` means the type has no file, and an error is passed on.
    ///
    /// # Errors
    /// [`ConfigError::NotFound`] when a type has no file, the error of `load`, and
    /// [`ConfigError::Invalid`] when a file does not parse, the types form a cycle or nest
    /// too deep, or the schema reaches more than [`MAX_SCHEMA_TYPES`] types.
    pub fn load(
        data_type: &str,
        load: &mut dyn FnMut(&TypeName) -> Result<Option<String>, ConfigError>,
    ) -> Result<Self, ConfigError> {
        let root = type_name(data_type)?;
        let mut specs = SpecSet::new();
        let mut seen = BTreeSet::from([root.clone()]);
        let mut pending = VecDeque::from([root.clone()]);
        while let Some(next) = pending.pop_front() {
            let full = next.full();
            let text = load(&next)?.ok_or_else(|| {
                ConfigError::NotFound(format!("no .msg file for {full} on the search path"))
            })?;
            let spec = parse_message(next, &text)
                .map_err(|error| invalid(format!("{full}.msg: {error}")))?;
            for dependency in spec.dependencies() {
                if seen.insert(dependency.clone()) {
                    pending.push_back(dependency);
                }
            }
            if seen.len() > MAX_SCHEMA_TYPES {
                return Err(invalid(format!(
                    "{data_type} reaches more than {MAX_SCHEMA_TYPES} message types"
                )));
            }
            specs.insert(spec);
        }
        Self::resolved(root, specs)
    }

    fn resolved(root: TypeName, specs: SpecSet) -> Result<Self, ConfigError> {
        let full = root.full();
        let refused = |error| invalid(format!("{full}: {error:?}"));
        let definition = definition_text(&specs, &root).map_err(refused)?;
        let md5 = message_identity(&specs, &root).map_err(refused)?;
        Ok(Self { data_type: full, md5, definition, specs, root })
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

/// The files that may hold `type_name` under the search directory `dir`, in the order
/// they are tried: `<dir>/<package>/msg/<Name>.msg`, then `<dir>/<package>/<Name>.msg`.
#[must_use]
pub fn msg_file_candidates(dir: &Path, type_name: &TypeName) -> [PathBuf; 2] {
    let file = format!("{}.msg", type_name.name);
    let package = dir.join(&type_name.package);
    [package.join("msg").join(&file), package.join(file)]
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
