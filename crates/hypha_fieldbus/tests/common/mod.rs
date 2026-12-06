//! Fixtures of the fieldbus core tests: the example manifests, and schemas loaded from
//! the example and standard `.msg` directories.

#![allow(dead_code, reason = "each test file uses a part of the fixtures")]
#![allow(clippy::panic, reason = "a fixture that cannot be built is a test failure")]

use std::path::{Path, PathBuf};

use hypha_fieldbus::schema::{RosSchema, msg_file_candidates};
use hypha_fieldbus::{ConfigError, Manifest, Plan, Route, parse_manifest};

/// The repository's root.
pub(crate) fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The search path of the tests: the example messages, then the standard ones.
pub(crate) fn msg_paths() -> Vec<PathBuf> {
    vec![root().join("examples/gateway/msg"), root().join("crates/hypha_msgs/msg")]
}

/// The schema of `data_type` from the `.msg` files of the search path.
pub(crate) fn schema(data_type: &str) -> Result<RosSchema, ConfigError> {
    RosSchema::load(data_type, &mut |type_name| {
        Ok(msg_paths()
            .iter()
            .flat_map(|dir| msg_file_candidates(dir, type_name))
            .find_map(|path| std::fs::read_to_string(path).ok()))
    })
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

/// The plan of `route`, its type loaded from the search path.
pub(crate) fn plan(route: &Route) -> Plan {
    let schema = schema(&route.msg_type).unwrap_or_else(|error| panic!("{error}"));
    Plan::compile(route, schema, 0, 0).unwrap_or_else(|error| panic!("{error}"))
}
