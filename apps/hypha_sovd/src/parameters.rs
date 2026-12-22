//! The parameters of a running node: those of the file its process was started with. `/proc`
//! tells the file, the directory and the environment, so the node does nothing for it.

use std::env::VarError;
use std::ffi::OsStr;
use std::fs::Metadata;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hypha_sdk::parameters::Parameters;

/// The parameters of a node, as its file sets them.
#[derive(Debug, PartialEq)]
pub struct NodeParameters {
    /// The values, loaded as the node loads them.
    pub values: Parameters,
    /// Whether a file of them changed after the process started, so that the node may use
    /// other values.
    pub changed: bool,
}

impl NodeParameters {
    /// The parameters of the process whose directory in `/proc` is `process` and that runs
    /// for `uptime`.
    ///
    /// # Errors
    /// Why they are not known: the process names no parameter file, the server may not read
    /// the process, the file does not load, or the node sees another file under its name.
    pub fn read(process: &Path, uptime: Duration) -> Result<Self, String> {
        let unread = |name: &str, error: std::io::Error| {
            format!("the server cannot read {}: {error}", process.join(name).display())
        };
        let bytes = |name| std::fs::read(process.join(name)).map_err(|error| unread(name, error));
        let command = bytes("cmdline")?;
        let file = file_argument(&command)?;
        let environment = bytes("environ")?;
        let directory =
            std::fs::read_link(process.join("cwd")).map_err(|error| unread("cwd", error))?;
        let variable = |name: &str| variable(&environment, name);
        let values = Parameters::from_toml_file_with(&directory.join(file), variable)
            .map_err(|error| error.to_string())?;
        // Looked at after the load, so that a change during it counts as one.
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        let mut changed = false;
        for file in values.files() {
            let here = std::fs::metadata(file).ok();
            let there = file.strip_prefix("/").unwrap_or(file);
            let there = std::fs::metadata(process.join("root").join(there)).ok();
            let Some(seen) = here.filter(|here| there.is_some_and(|there| same_file(here, &there)))
            else {
                return Err(format!("the node may see another file as {}", file.display()));
            };
            changed |= changed_since_start(changed_at(&seen), now, uptime);
        }
        Ok(Self { values, changed })
    }
}

/// The one argument of a command line of `/proc`, which `runNode` takes as the parameter file.
fn file_argument(command: &[u8]) -> Result<&Path, String> {
    let command = command.strip_suffix(b"\0").unwrap_or(command);
    let mut arguments = command.split(|byte| *byte == 0).skip(1);
    match (arguments.next(), arguments.next()) {
        (None, _) => Err("the node was started without a parameter file".to_owned()),
        (Some(file), None) if file.ends_with(b".toml") => Ok(Path::new(OsStr::from_bytes(file))),
        _ => Err("the arguments of the node are not one parameter file".to_owned()),
    }
}

/// The variable `name` of an environment of `/proc`, as `std::env::var` gives it.
fn variable(environment: &[u8], name: &str) -> Result<String, VarError> {
    let value = environment
        .split(|byte| *byte == 0)
        .find_map(|pair| pair.strip_prefix(name.as_bytes())?.strip_prefix(b"="))
        .ok_or(VarError::NotPresent)?;
    String::from_utf8(value.to_vec())
        .map_err(|_| VarError::NotUnicode(OsStr::from_bytes(value).to_owned()))
}

/// The UTC time of the last change of the content, the name or the owner of a file. Unlike
/// the time of the content, no copy sets it back.
fn changed_at(file: &Metadata) -> Duration {
    let seconds = u64::try_from(file.ctime()).unwrap_or_default();
    Duration::new(seconds, u32::try_from(file.ctime_nsec()).unwrap_or_default())
}

/// Whether a file of `changed_at` changed while a process ran that has the age `uptime` at
/// `now`, all in UTC. A time after `now` is of an earlier boot: this one has not set its
/// clock yet.
fn changed_since_start(changed_at: Duration, now: Duration, uptime: Duration) -> bool {
    now.saturating_sub(uptime) < changed_at && changed_at <= now
}

/// Whether both are one file. A node in a container may have another file of the same name.
fn same_file(one: &Metadata, other: &Metadata) -> bool {
    (one.dev(), one.ino()) == (other.dev(), other.ino())
}

#[cfg(test)]
#[path = "parameters_tests.rs"]
mod tests;
