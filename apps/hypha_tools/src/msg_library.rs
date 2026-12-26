//! ROS 1 message definitions read from `.msg` files, for tools that work offline.
//!
//! A message path is a directory of packages: `<path>/<package>/<Name>.msg`, as hypha
//! installs them in `share/hypha/msg`, or `<path>/<package>/msg/<Name>.msg`, as a ROS
//! package keeps them. A type is looked up in the paths in order; the first file wins.
//! A tool that is on the bus takes the type of a topic from its streams ([`types_on_topic`]).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use hypha_sdk::BusNode;
use hypha_sdk::msgdef::parse::parse_message;
use hypha_sdk::msgdef::resolve::{SpecSet, definition_text_with_padding, message_identity};
use hypha_sdk::msgdef::spec::TypeName;

/// What a recording needs of one type: its full ROS 1 definition and its MD5.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// `package/Name`.
    pub type_name: String,
    /// The definition with every type it names, as `rosmsg` prints it, with the `##@Padding`
    /// and `##@CRC` lines of the file: the text a generated message carries.
    pub definition: String,
    /// The ROS 1 MD5 of the type.
    pub md5: String,
}

/// The message definitions of a set of message paths, loaded as they are asked for.
#[derive(Debug, Default)]
pub struct MessageLibrary {
    paths: Vec<PathBuf>,
    specs: SpecSet,
    resolved: BTreeMap<String, Resolved>,
}

/// The ROS 1 name of a ROS 2 message type: `sensor_msgs/msg/Imu` is `sensor_msgs/Imu`.
/// `None` for a service, an action or a name of another form.
#[must_use]
pub fn ros1_type_of(ros2_type: &str) -> Option<TypeName> {
    let mut parts = ros2_type.split('/');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(package), Some("msg"), Some(name), None)
            if !package.is_empty() && !name.is_empty() =>
        {
            Some(TypeName::new(package, name))
        }
        _ => None,
    }
}

impl MessageLibrary {
    /// A library that looks types up in `paths`, in order.
    #[must_use]
    pub fn new(paths: Vec<PathBuf>) -> Self {
        Self { paths, specs: SpecSet::new(), resolved: BTreeMap::new() }
    }

    /// The parsed definitions loaded so far: those of every type resolved and every type
    /// they name.
    #[must_use]
    pub fn specs(&self) -> &SpecSet {
        &self.specs
    }

    /// The definition and MD5 of `type_name`, loading it and every type it names.
    ///
    /// # Errors
    /// Text that names the type that has no file in any path, a file that does not
    /// parse, or a definition that does not resolve.
    pub fn resolve(&mut self, type_name: &TypeName) -> Result<Resolved, String> {
        let full = type_name.full();
        if let Some(resolved) = self.resolved.get(&full) {
            return Ok(resolved.clone());
        }
        let mut pending = vec![type_name.clone()];
        while let Some(next) = pending.pop() {
            if self.specs.get(&next).is_some() {
                continue;
            }
            let path = self
                .find(&next)
                .ok_or_else(|| format!("no definition of {} in the message paths", next.full()))?;
            let text = std::fs::read_to_string(&path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            let spec = parse_message(next.clone(), &text)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            pending.extend(spec.dependencies());
            self.specs.insert(spec);
        }
        let definition = definition_text_with_padding(&self.specs, type_name)
            .map_err(|error| format!("{full}: {error}"))?;
        let md5 =
            message_identity(&self.specs, type_name).map_err(|error| format!("{full}: {error}"))?;
        let resolved = Resolved { type_name: full.clone(), definition, md5 };
        self.resolved.insert(full, resolved.clone());
        Ok(resolved)
    }

    /// The file of `type_name` in the first path that has one.
    fn find(&self, type_name: &TypeName) -> Option<PathBuf> {
        let file = format!("{}.msg", type_name.name);
        self.paths.iter().find_map(|path| {
            let package = path.join(&type_name.package);
            [package.join(&file), package.join("msg").join(&file)]
                .into_iter()
                .find(|candidate| candidate.is_file())
        })
    }
}

/// The message path of an installed SDK, beside the tool: `<prefix>/share/hypha/msg`
/// when the tool is `<prefix>/bin/hypha`. `None` when there is none.
#[must_use]
pub fn installed_message_path(executable: &Path) -> Option<PathBuf> {
    let prefix = executable.parent()?.parent()?;
    let path = prefix.join("share").join("hypha").join("msg");
    path.is_dir().then_some(path)
}

/// The types of the streams of `topic` on the bus, a publisher's or a subscriber's, each once;
/// only those named `wanted` when it is given.
///
/// # Errors
/// The text of a listing or a schema lookup that failed.
pub fn types_on_topic(
    bus: &BusNode,
    topic: &str,
    wanted: Option<&str>,
) -> Result<Vec<Resolved>, String> {
    let mut types: Vec<Resolved> = Vec::new();
    for stream in bus.list_topics()?.iter().filter(|stream| stream.name == topic) {
        let schema = bus
            .resolve_schema_hash_now(topic, stream.schema_hash)
            .map_err(|cause| format!("schema lookup failed for '{topic}': {cause}"))?;
        let Some(schema) = schema else { continue };
        let named = wanted.is_none_or(|wanted| wanted == schema.data_type);
        if named && !types.iter().any(|known| known.md5 == schema.md5) {
            types.push(Resolved {
                type_name: schema.data_type,
                definition: schema.definition,
                md5: schema.md5,
            });
        }
    }
    Ok(types)
}

/// The type `full` (`package/Name`) from `paths`, then from the messages installed beside the
/// tool.
///
/// # Errors
/// The text that names what is wrong with the name, or the type that no path holds.
pub fn type_in_paths(full: &str, mut paths: Vec<PathBuf>) -> Result<Resolved, String> {
    let type_name = full
        .split_once('/')
        .filter(|(package, name)| !package.is_empty() && !name.is_empty() && !name.contains('/'))
        .map(|(package, name)| TypeName::new(package, name))
        .ok_or_else(|| format!("{full} is not a package/Name type"))?;
    paths.extend(std::env::current_exe().ok().and_then(|exe| installed_message_path(&exe)));
    MessageLibrary::new(paths).resolve(&type_name).map_err(|cause| cause.to_string())
}

#[cfg(test)]
mod tests {
    use super::{MessageLibrary, TypeName};

    /// A gateway route is compiled from the definition of its live stream. `hypha topic pub`
    /// opens a stream with the definition resolved here: without the annotations, the route
    /// ran with no padding and no checksum, and published a corrupted dataset.
    #[test]
    fn a_resolved_definition_keeps_the_wire_annotations() {
        let root = std::env::temp_dir().join(format!("hypha_msg_library_{}", std::process::id()));
        let package = root.join("crc_msgs");
        std::fs::create_dir_all(&package).expect("a message path");
        std::fs::write(
            package.join("Sealed.msg"),
            "uint8 id\n##@Padding uint8 reserve\n##@CRC fcs32\nuint32 crc\n",
        )
        .expect("a message file");
        let resolved =
            MessageLibrary::new(vec![root.clone()]).resolve(&TypeName::new("crc_msgs", "Sealed"));
        std::fs::remove_dir_all(&root).expect("the message path goes");
        let definition = resolved.expect("the type resolves").definition;
        for annotation in ["##@Padding uint8 reserve", "##@CRC fcs32"] {
            assert!(definition.contains(annotation), "{definition}");
        }
    }
}
