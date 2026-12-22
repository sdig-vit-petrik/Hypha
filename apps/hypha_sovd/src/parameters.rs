//! The parameters of a running node: those of the file its process was started with. `/proc`
//! tells the file, the directory and the environment, so the node does nothing for it.

use std::env::VarError;
use std::ffi::OsStr;
use std::fmt;
use std::fs::Metadata;
use std::io;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hypha_sdk::parameters::{ParameterLoadError, Parameters};

/// Why an entity shows no parameters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoParameters {
    /// The host has none.
    NotANode,
    /// The node does not run.
    NotRunning,
    /// The node's process id is not its own where the server runs, as in another container.
    NotSeen,
    /// The host has no `/proc`.
    NotLinux,
    /// The age of the process is not known, so a change of its file would not show.
    NoStart,
    /// The server may not read this file of the process.
    Unreadable(PathBuf, io::ErrorKind),
    /// The process has no argument.
    NoFile,
    /// The process has other arguments than one parameter file.
    OtherArguments,
    /// The file does not load.
    Load(ParameterLoadError),
    /// The node may see another file under this name.
    AnotherFile(PathBuf),
}

impl fmt::Display for NoParameters {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotANode => out.write_str("only a node has parameters"),
            Self::NotRunning => out.write_str("the node does not run"),
            Self::NotSeen => out.write_str("the server does not see the process of the node"),
            Self::NotLinux => out.write_str("only Linux tells which file a node was started with"),
            Self::NoStart => out.write_str("the server cannot read when the node started"),
            Self::Unreadable(path, error) => {
                write!(out, "the server cannot read {}: {error}", path.display())
            }
            Self::NoFile => out.write_str("the node was started without a parameter file"),
            Self::OtherArguments => {
                out.write_str("the arguments of the node are not one parameter file")
            }
            Self::Load(error) => error.fmt(out),
            Self::AnotherFile(path) => {
                write!(out, "the node may see another file as {}", path.display())
            }
        }
    }
}

impl std::error::Error for NoParameters {}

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
    pub fn read(process: &Path, uptime: Duration) -> Result<Self, NoParameters> {
        let unreadable = |name: &'static str| {
            move |error: io::Error| NoParameters::Unreadable(process.join(name), error.kind())
        };
        let command = std::fs::read(process.join("cmdline")).map_err(unreadable("cmdline"))?;
        let file = file_argument(&command)?;
        let environment = std::fs::read(process.join("environ")).map_err(unreadable("environ"))?;
        let directory = std::fs::read_link(process.join("cwd")).map_err(unreadable("cwd"))?;
        let variable = |name: &str| variable(&environment, name);
        let values = Parameters::from_toml_file_with(&directory.join(file), variable)
            .map_err(NoParameters::Load)?;
        // Looked at after the load, so that a change during it counts as one.
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        let mut changed = false;
        for file in values.files() {
            let Some(seen) = seen_alike(process, file) else {
                return Err(NoParameters::AnotherFile(file.clone()));
            };
            changed |= changed_since_start(changed_at(&seen), now, uptime);
        }
        Ok(Self { values, changed })
    }
}

/// The one argument of a command line of `/proc`, which `runNode` takes as the parameter file.
fn file_argument(command: &[u8]) -> Result<&Path, NoParameters> {
    let command = command.strip_suffix(b"\0").unwrap_or(command);
    let mut arguments = command.split(|byte| *byte == 0).skip(1);
    match (arguments.next(), arguments.next()) {
        (None, _) => Err(NoParameters::NoFile),
        (Some(file), None) if file.ends_with(b".toml") => Ok(Path::new(OsStr::from_bytes(file))),
        _ => Err(NoParameters::OtherArguments),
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

/// The file or directory at `path`, when `process` sees the same one under that name. A node
/// in a container may have another there.
pub(crate) fn seen_alike(process: &Path, path: &Path) -> Option<Metadata> {
    let here = std::fs::metadata(path).ok()?;
    let there = path.strip_prefix("/").unwrap_or(path);
    let there = std::fs::metadata(process.join("root").join(there)).ok()?;
    ((here.dev(), here.ino()) == (there.dev(), there.ino())).then_some(here)
}

#[cfg(test)]
#[path = "parameters_tests.rs"]
pub(crate) mod tests;
