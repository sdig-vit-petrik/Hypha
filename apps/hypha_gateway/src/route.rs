//! A route's way onto the bus: the manifest read from its file, the schema of the live
//! stream of the route's topic, and the plan compiled against it.

use hypha_fieldbus::{Manifest, Plan, RosSchema, Route};
use hypha_sdk::BusNode;
use hypha_sdk::schema::SchemaError;

use crate::{Cause, Refused};

/// Read and check the manifest at `path`.
///
/// # Errors
/// [`Cause::Config`] when the file cannot be read or is not a valid manifest.
pub fn load_manifest(path: &str) -> Result<Manifest, Refused> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| Refused::new(Cause::Config, format!("fieldbus: {path}: {error}")))?;
    hypha_fieldbus::parse_manifest(&text)
        .map_err(|error| Refused::new(Cause::Config, format!("fieldbus: {}", error.within(path))))
}

/// The schema of the one stream of the route's topic, `None` when the topic has no stream
/// or its schema record is not retained yet.
///
/// # Errors
/// [`Cause::Config`] for a topic of two schemas or a record that does not verify,
/// [`Cause::Backend`] when the bus cannot be read.
pub fn live_schema(node: &BusNode, route: &Route) -> Result<Option<RosSchema>, Refused> {
    let topic = &route.shm_topic;
    let streams = node
        .list_topics()
        .map_err(|error| Refused::new(Cause::Backend, format!("fieldbus: {topic}: {error}")))?;
    let mut hashes: Vec<u64> = streams
        .iter()
        .filter(|stream| stream.name == *topic && stream.schema_hash != 0)
        .map(|stream| stream.schema_hash)
        .collect();
    hashes.sort_unstable();
    hashes.dedup();
    let hash = match hashes.as_slice() {
        [] => return Ok(None),
        [hash] => *hash,
        many => {
            return Err(Refused::new(
                Cause::Config,
                format!("fieldbus: {topic} carries {} schemas", many.len()),
            ));
        }
    };
    let record = node.resolve_schema_hash_now(topic, hash).map_err(|error| {
        let cause = match error {
            SchemaError::Backend | SchemaError::Disconnected => Cause::Backend,
            _ => Cause::Config,
        };
        Refused::new(cause, format!("fieldbus: {topic}: {error}"))
    })?;
    record
        .map(|record| {
            RosSchema::from_record(&record.data_type, &record.md5, &record.definition)
                .map_err(|error| Refused::new(Cause::Config, format!("fieldbus: {topic}: {error}")))
        })
        .transpose()
}

/// Compile `route` of `manifest` against the schema of the topic's live stream on `node`.
///
/// # Errors
/// [`Cause::NotReady`] when no live stream has opened the topic yet, [`Cause::Config`] for
/// a route its schema refuses, and the refusals of [`live_schema`].
pub fn compile_plan(node: &BusNode, manifest: &Manifest, route: &Route) -> Result<Plan, Refused> {
    let Some(schema) = live_schema(node, route)? else {
        return Err(Refused::of_route(
            route,
            Cause::NotReady,
            &format!("no live stream on {} yet", route.shm_topic),
        ));
    };
    let limits = manifest.supervision;
    Plan::compile(route, schema, limits.silence_ms, limits.stagnation_ms)
        .map_err(|error| Refused::new(Cause::Config, format!("fieldbus: {error}")))
}
