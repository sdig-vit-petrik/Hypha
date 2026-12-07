//! Fixtures of the fieldbus core tests: the example manifests, and schemas built from
//! live-style ROS definitions via `RosSchema::from_record`.

#![allow(dead_code, reason = "each test file uses a part of the fixtures")]
#![allow(clippy::panic, reason = "a fixture that cannot be built is a test failure")]

use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use hypha_fieldbus::{ConfigError, Manifest, Plan, RosSchema, Route, parse_manifest};
use hypha_msgdef::parse::parse_message;
use hypha_msgdef::resolve::{SpecSet, definition_text, message_identity};
use hypha_msgdef::spec::TypeName;

const DOOR_STATUS: &str = "\
std_msgs/Header header
uint16 door_id
bool open
float32 speed_kmh
uint32 life_sign
";

const DOOR_COMMAND: &str = "\
uint16 door_id
bool release
uint32 life_sign
";

/// The repository's root.
pub(crate) fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn msg_source(type_name: &TypeName) -> Option<String> {
    match type_name.full().as_str() {
        "train_msgs/DoorStatus" => Some(String::from(DOOR_STATUS)),
        "train_msgs/DoorCommand" => Some(String::from(DOOR_COMMAND)),
        _ => {
            let file = format!("{}.msg", type_name.name);
            let pkg = root().join("crates/hypha_msgs/msg").join(&type_name.package);
            [pkg.join("msg").join(&file), pkg.join(file)]
                .into_iter()
                .find_map(|path| std::fs::read_to_string(path).ok())
        }
    }
}

/// The schema of `data_type`, assembled as a stream's retained record and verified with
/// [`RosSchema::from_record`].
pub(crate) fn schema(data_type: &str) -> Result<RosSchema, ConfigError> {
    let (pkg, name) =
        data_type.split_once('/').ok_or_else(|| ConfigError::new("expected `package/Name`"))?;
    let root = TypeName::new(pkg, name);
    let mut specs = SpecSet::new();
    let mut seen = BTreeSet::from([root.clone()]);
    let mut pending = VecDeque::from([root.clone()]);
    while let Some(next) = pending.pop_front() {
        let text = msg_source(&next)
            .ok_or_else(|| ConfigError::new(format!("no fixture for {}", next.full())))?;
        let spec = parse_message(next, &text)
            .map_err(|error| ConfigError::new(format!("{data_type}: {error}")))?;
        for dep in spec.dependencies() {
            if seen.insert(dep.clone()) {
                pending.push_back(dep);
            }
        }
        specs.insert(spec);
    }
    let definition = definition_text(&specs, &root)
        .map_err(|error| ConfigError::new(format!("{data_type}: {error:?}")))?;
    let md5 = message_identity(&specs, &root)
        .map_err(|error| ConfigError::new(format!("{data_type}: {error:?}")))?;
    RosSchema::from_record(data_type, &md5, &definition)
}

/// A single-type schema built from an inline definition text (may carry `##@Padding` /
/// `##@CRC` annotations).
pub(crate) fn inline_schema(data_type: &str, definition: &str) -> RosSchema {
    let (pkg, name) = data_type.split_once('/').unwrap_or_else(|| panic!("bad type {data_type}"));
    let root = TypeName::new(pkg, name);
    let mut specs = SpecSet::new();
    let spec = parse_message(root.clone(), definition).unwrap_or_else(|error| panic!("{error}"));
    specs.insert(spec);
    let md5 = message_identity(&specs, &root).unwrap_or_else(|error| panic!("{error:?}"));
    RosSchema::from_record(data_type, &md5, definition).unwrap_or_else(|error| panic!("{error}"))
}

/// The example manifest `examples/gateway/<name>.toml`.
pub(crate) fn example(name: &str) -> Manifest {
    let path = root().join(format!("examples/gateway/{name}.toml"));
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    parse_manifest(&text).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// The one route of a manifest made of `[cycle]`, a `[supervision]` that lets an `out`
/// route load, and `route`, a `[[routes]]` table.
pub(crate) fn route(route: &str) -> Route {
    let text = format!("[cycle]\nrate_hz = 10\n\n[supervision]\nsilence_ms = 1000\n\n{route}");
    let mut manifest = parse_manifest(&text).unwrap_or_else(|error| panic!("{error}\n{text}"));
    manifest.routes.remove(0)
}

/// The plan of `route`, its type built from the test fixtures.
pub(crate) fn plan(route: &Route) -> Plan {
    let schema = schema(&route.msg_type).unwrap_or_else(|error| panic!("{error}"));
    Plan::compile(route, schema, 0, 0).unwrap_or_else(|error| panic!("{error}"))
}
