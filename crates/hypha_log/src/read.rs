//! A file sink read back: the newest entries of its file and of its rotated files.
//!
//! The form of a line is that of [`crate::render`]. The reader takes no lock, so the node
//! that writes never waits for it.

use std::fs::File;
use std::io::{self, Read as _, Seek as _, SeekFrom};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use toml::Table;

use crate::LogError;
use crate::config;
use crate::file::numbered;
use crate::level::Level;

/// The most bytes one [`LogFiles::newest`] reads.
const MAX_READ: u64 = 1024 * 1024;
/// The form of the wall time of a line; `0` stands for a digit.
const TIME_FORM: &[u8] = b"0000-00-00T00:00:00.000Z";

/// One entry of a log file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The inode of its file and its offset there: they stay when the file rolls.
    pub place: (u64, u64),
    /// The UTC wall time, as `2026-10-06T12:00:05.123Z`.
    pub time: String,
    /// The level.
    pub level: Level,
    /// The module.
    pub module: String,
    /// The text with its line breaks. Bytes that are not UTF-8 are replaced.
    pub text: String,
}

/// The files of one sink: the one it writes, and those that it rolled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogFiles {
    path: PathBuf,
    rotation_count: u32,
}

impl LogFiles {
    /// The files of the sink with the lowest level in `table`, the `[log]` table of `file`:
    /// it holds the most. `None` when no sink writes.
    ///
    /// # Errors
    ///
    /// `InvalidArgument` for a table that a node refuses too.
    pub fn of(table: &Table, file: &Path) -> Result<Option<Self>, LogError> {
        let sinks = config::parse(table, file)?.sinks.into_iter();
        let fullest = sinks.filter(|sink| sink.level < Level::Off).min_by_key(|sink| sink.level);
        Ok(fullest.map(|sink| Self { path: sink.path, rotation_count: sink.rotation_count }))
    }

    /// The file that the sink writes.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The newest entries that `keep` takes, at most `most`, oldest first. It looks at the
    /// last MiB of the files, so an older entry is not found.
    ///
    /// # Errors
    ///
    /// `NotFound` when none of the files exists, and any other error of reading one.
    pub fn newest(&self, most: usize, keep: impl Fn(&Entry) -> bool) -> io::Result<Vec<Entry>> {
        let mut newest = Vec::new();
        let mut left = MAX_READ;
        // A file that rolls while this reads has two names, one after the other.
        let mut read = Vec::new();
        let rolled = (1..=self.rotation_count).map(|index| numbered(&self.path, index));
        for path in std::iter::once(self.path.clone()).chain(rolled) {
            if left == 0 || newest.len() >= most {
                break;
            }
            let mut file = match open(&path) {
                // A roll moves the file away, and the next line makes a new one.
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                other => other?,
            };
            let status = file.metadata()?;
            if read.contains(&status.ino()) {
                continue;
            }
            read.push(status.ino());
            let start = status.len().saturating_sub(left);
            let length = status.len().saturating_sub(start);
            left = left.saturating_sub(length);
            file.seek(SeekFrom::Start(start))?;
            let mut bytes = Vec::new();
            file.take(length).read_to_end(&mut bytes)?;
            let found = entries(&bytes, status.ino(), start).into_iter().rev();
            newest.extend(found.filter(&keep).take(most.saturating_sub(newest.len())));
        }
        if read.is_empty() {
            return Err(io::ErrorKind::NotFound.into());
        }
        newest.reverse();
        Ok(newest)
    }
}

/// `path` opened to read. Only a regular file: opening a pipe would wait for its writer.
fn open(path: &Path) -> io::Result<File> {
    if !std::fs::metadata(path)?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file"));
    }
    File::open(path)
}

/// The entries of `bytes`, which stand at `start` in the file `inode`, oldest first. Lines
/// before the first prefix are the rest of an entry that begins before `start`. A last line
/// without its end is still being written and is left out.
fn entries(bytes: &[u8], inode: u64, start: u64) -> Vec<Entry> {
    let mut entries: Vec<Entry> = Vec::new();
    let mut offset = start;
    for whole in bytes.split_inclusive(|byte| *byte == b'\n') {
        let Some(line) = whole.strip_suffix(b"\n") else { break };
        if let Some((time, level, module, text)) = prefixed(line) {
            entries.push(Entry {
                place: (inode, offset),
                time: time.to_owned(),
                level,
                module: module.to_owned(),
                text: String::from_utf8_lossy(text).into_owned(),
            });
        } else if let Some(entry) = entries.last_mut() {
            entry.text.push('\n');
            entry.text.push_str(&String::from_utf8_lossy(line));
        }
        offset = offset.saturating_add(whole.len() as u64);
    }
    entries
}

/// The wall time, level, module and text of a line that begins an entry. The simulated time
/// is passed over.
fn prefixed(line: &[u8]) -> Option<(&str, Level, &str, &[u8])> {
    let (time, rest) = field(line)?;
    let is_time = time.len() == TIME_FORM.len()
        && time.bytes().zip(TIME_FORM).all(|(byte, form)| match form {
            b'0' => byte.is_ascii_digit(),
            _ => byte == *form,
        });
    if !is_time {
        return None;
    }
    let (next, after) = field(rest)?;
    let (label, rest) = if next.starts_with("sim ") { field(after)? } else { (next, after) };
    let level = Level::from_name(&label.to_ascii_lowercase())
        .filter(|level| *level < Level::Off && level.label() == label)?;
    let (module, text) = field(rest)?;
    config::valid_module_name(module).then_some((time, level, module, text))
}

/// The text of the `[text] ` that `line` begins with, and what follows it.
fn field(line: &[u8]) -> Option<(&str, &[u8])> {
    let line = line.strip_prefix(b"[")?;
    let end = line.iter().position(|byte| *byte == b']')?;
    let (text, rest) = line.split_at_checked(end)?;
    Some((std::str::from_utf8(text).ok()?, rest.strip_prefix(b"] ")?))
}

#[cfg(test)]
#[path = "read_tests.rs"]
mod tests;
