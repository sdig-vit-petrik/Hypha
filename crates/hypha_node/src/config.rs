//! Standalone parameter configuration handle and unread-key queries.

use std::path::Path;
use std::sync::Arc;

use hypha_core::parameters::{ParamValue, Parameters};

use crate::status::Error;

/// A loaded parameter configuration, independent of any bus session. Opaque to the caller.
#[derive(Clone)]
pub struct HyphaConfig {
    pub(crate) parameters: Arc<Parameters>,
    pub(crate) parameter_file: Option<std::path::PathBuf>,
}

impl std::ops::Deref for HyphaConfig {
    type Target = Parameters;

    fn deref(&self) -> &Self::Target {
        &self.parameters
    }
}

/// Loads `parameter_file`, or makes an empty configuration for `None`, without
/// joining the bus.
///
/// # Errors
/// `InvalidArgument` when the file cannot be read or parsed, or its `node.name` or `[log]`
/// table is refused.
pub fn config_create(parameter_file: Option<&str>) -> Result<HyphaConfig, Error> {
    // A configuration is loaded before any node exists, so the log line needs the facade.
    hypha_log::install();
    load_config(parameter_file)
}

/// Check the values of `parameters` that the framework reads itself, `node.name` and the
/// `[log]` table, and refuse a bad one.
fn check_framework_values(parameters: &Parameters, file: &Path) -> Result<(), Error> {
    if let Some(name) = crate::node::configured_node_name(parameters)? {
        crate::node::check_node_name(name)?;
    }
    if let Some(table) = parameters.log_table() {
        hypha_log::validate(table, file).map_err(|cause| {
            log::error!(target: "hypha", "hypha: {cause}");
            Error::InvalidArgument
        })?;
    }
    Ok(())
}

/// A new configuration holding the parameters of `parameter_file`, or none when it is
/// absent. A refused file, or a refused `node.name` or `[log]` table in it, is logged and
/// gives `InvalidArgument`.
pub(crate) fn load_config(parameter_file: Option<&str>) -> Result<HyphaConfig, Error> {
    let parameter_file = parameter_file.map(std::path::PathBuf::from);
    let parameters = match &parameter_file {
        None => Parameters::new(),
        Some(path) => {
            let parameters = Parameters::from_toml_file(Path::new(path)).map_err(|cause| {
                log::error!(target: "hypha", "hypha: {cause}");
                Error::InvalidArgument
            })?;
            check_framework_values(&parameters, Path::new(path))?;
            parameters
        }
    };
    Ok(HyphaConfig { parameters: Arc::new(parameters), parameter_file })
}

/// Marks `key_or_prefix`, a key, a table or a list entry, as set on purpose and not read,
/// for `reason`: it and every key under it leave the unread keys. The first call for a key is
/// logged at info. A key `config` does not set is accepted.
///
/// # Errors
/// `InvalidArgument` for an empty key or an empty reason.
pub fn config_ignore(config: &HyphaConfig, key_or_prefix: &str, reason: &str) -> Result<(), Error> {
    if key_or_prefix.is_empty() || reason.is_empty() {
        return Err(Error::InvalidArgument);
    }
    if !config.parameters.ignore(key_or_prefix) {
        return Ok(());
    }
    log::info!(target: "hypha", "hypha: parameter '{key_or_prefix}' is not read on purpose: {reason}");
    Ok(())
}

/// The unread keys of `config` under `prefix` (every key for an empty prefix),
/// joined by `'\n'`. The framework key `node.name` and ignored keys are excluded.
#[must_use]
pub fn config_unread_keys(config: &HyphaConfig, prefix: &str) -> String {
    config.parameters.unread_keys_under(prefix).join("\n")
}

/// Whether every key of `config` was read or ignored: the end of start-up checks it, so a key
/// that is misspelt or in the wrong table stops the node instead of being ignored.
///
/// # Errors
/// A text that begins with `unread parameter(s) in <file>:` and names the unread keys in sorted
/// order, when any key is unread. A key carries the name the node most likely asked for
/// ([`Parameters::meant_by`]) and, when an included file set it, that file. `node.name` and
/// ignored keys are not unread.
pub fn config_check_unread(config: &HyphaConfig) -> Result<(), String> {
    let parameters = &*config.parameters;
    let unread = parameters.unread_keys();
    if unread.is_empty() {
        return Ok(());
    }
    let root = config.parameter_file.as_deref();
    let named: Vec<String> = unread
        .iter()
        .map(|key| {
            let included = parameters
                .file_of(key)
                .filter(|file| Some(*file) != root)
                .map(|file| format!("set in {}", file.display()));
            let meant = parameters.meant_by(key).map(|name| format!("did you mean `{name}`?"));
            let notes: Vec<String> = included.into_iter().chain(meant).collect();
            if notes.is_empty() { key.clone() } else { format!("{key} ({})", notes.join("; ")) }
        })
        .collect();
    let file = root.map_or_else(String::new, |file| format!(" in {}", file.display()));
    Err(format!(
        "unread parameter(s){file}: {}; delete or comment out a key the node does not need",
        named.join(", ")
    ))
}

/// Where `key`, which `config` does not set, is set instead: `found in [height_filter]`,
/// `found at the top level`, or empty text when `key` is set or no scope sets that name.
/// Marks nothing as read.
#[must_use]
pub fn config_key_hint(config: &HyphaConfig, key: &str) -> String {
    config.parameters.key_hint(key).unwrap_or_default()
}

/// The file name that the text parameter `key` holds, resolved against the directory
/// of the file that wrote `key`. Marks `key` read.
///
/// # Errors
/// `InvalidArgument` when `key` names no text value or an empty one, or the result
/// is not UTF-8.
pub fn config_resolve_key(config: &HyphaConfig, key: &str) -> Result<String, Error> {
    let parameters = &*config.parameters;
    let Some(ParamValue::Text(name)) = crate::parameter_parse::scalar_at_key(parameters, key)
    else {
        return Err(Error::InvalidArgument);
    };
    if name.is_empty() {
        return Err(Error::InvalidArgument);
    }
    let resolved = match parameters.origin_of(key) {
        Some(directory) => directory.join(name),
        // COVERAGE: every parameter value comes from a file, and a file records the origin of each of
        // its keys; a value without one would resolve against the working directory.
        None => Path::new(name).to_path_buf(),
    };
    resolved.to_str().map(str::to_owned).ok_or(Error::InvalidArgument)
}

/// The configuration of `node`; it lives as long as `node`.
#[must_use]
pub fn node_config(node: &crate::node::HyphaNode) -> &HyphaConfig {
    &node.parameters
}
