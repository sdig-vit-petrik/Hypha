//! The fault memory on disk: one file with a CRC-32C, written whole, with the previous file kept.
//!
//! A write goes to `faults.tmp`, is synced, the current file becomes `faults.prev`, the new
//! one becomes `faults`, and the directory is synced. A start takes the newest file that
//! verifies, by its generation; a crash between the two renames leaves `faults.tmp` as the
//! newest. The memory never guesses a record: a file that does not verify is kept as it is.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::fault::{Record, Severity, Stamp};

const MAGIC: &[u8; 4] = b"HSFM";
const VERSION: u16 = 1;
const CURRENT: &str = "faults";
const PREVIOUS: &str = "faults.prev";
const TEMPORARY: &str = "faults.tmp";

/// What the memory holds besides the records.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Header {
    /// Counts the writes; the newest file that verifies wins.
    pub generation: u64,
    /// The boot number of the last start.
    pub boot: u32,
    /// The kernel's id of that boot, to tell a new boot from a restart of the server.
    pub boot_id: String,
    /// Records dropped because the memory was full.
    pub lost: u64,
}

/// The memory as read at start.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Loaded {
    /// The header and records of the file taken; empty when none verifies.
    pub header: Header,
    /// The records.
    pub records: Vec<Record>,
    /// Why the current file was not taken, when it exists and does not verify: the server
    /// reports this as a fault of its own.
    pub problem: Option<String>,
}

/// The fault memory in `dir`.
#[derive(Debug)]
pub struct Memory {
    dir: PathBuf,
}

impl Memory {
    /// The memory in `dir`, which must exist.
    #[must_use]
    pub fn new(dir: &Path) -> Self {
        Self { dir: dir.to_owned() }
    }

    /// Read the newest file that verifies.
    #[must_use]
    pub fn load(&self) -> Loaded {
        let mut best: Option<(Header, Vec<Record>)> = None;
        let mut problem = None;
        for name in [CURRENT, TEMPORARY, PREVIOUS] {
            let bytes = match fs::read(self.dir.join(name)) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => {
                    problem.get_or_insert_with(|| format!("{name}: {error}"));
                    continue;
                }
            };
            match decode(&bytes) {
                Ok(found) if best.as_ref().is_none_or(|b| found.0.generation > b.0.generation) => {
                    best = Some(found);
                }
                Err(why) if name == CURRENT => problem = Some(format!("{name}: {why}")),
                Ok(_) | Err(_) => {}
            }
        }
        let (header, records) = best.unwrap_or_default();
        Loaded { header, records, problem }
    }

    /// Write `records` under `header` whole, keeping the file before as the previous one.
    ///
    /// # Errors
    /// The file could not be written, synced or renamed.
    pub fn save<'a>(
        &self,
        header: &Header,
        records: impl Iterator<Item = &'a Record>,
    ) -> io::Result<()> {
        let temporary = self.dir.join(TEMPORARY);
        let mut file = File::create(&temporary)?;
        file.write_all(&encode(header, records))?;
        file.sync_all()?;
        let current = self.dir.join(CURRENT);
        if current.exists() {
            fs::rename(&current, self.dir.join(PREVIOUS))?;
        }
        fs::rename(&temporary, &current)?;
        File::open(&self.dir)?.sync_all()
    }
}

/// The bytes of a file: magic, version, header, records, then the CRC-32C of all before it.
#[must_use]
pub fn encode<'a>(header: &Header, records: impl Iterator<Item = &'a Record>) -> Vec<u8> {
    let records: Vec<_> = records.collect();
    let mut out = Vec::with_capacity(64 + records.len() * 128);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&header.generation.to_le_bytes());
    out.extend_from_slice(&header.boot.to_le_bytes());
    put_text(&mut out, &header.boot_id);
    out.extend_from_slice(&header.lost.to_le_bytes());
    out.extend_from_slice(&u32::try_from(records.len()).unwrap_or(u32::MAX).to_le_bytes());
    for record in records {
        put_text(&mut out, &record.app);
        put_text(&mut out, &record.code);
        put_text(&mut out, &record.name);
        out.push(record.severity as u8);
        out.extend_from_slice(&record.count.to_le_bytes());
        for stamp in [record.first, record.last] {
            out.extend_from_slice(&stamp.boot.to_le_bytes());
            out.extend_from_slice(&stamp.since_boot_nanos.to_le_bytes());
            out.extend_from_slice(&stamp.utc_nanos.to_le_bytes());
        }
        put_text(&mut out, &record.message);
    }
    let crc = hypha_sdk::crc32c(&out);
    out.extend_from_slice(&crc.to_le_bytes());
    out
}

/// The header and records of a file's bytes, or why they do not verify.
///
/// # Errors
/// A short file, a wrong CRC, magic or version, or a field that does not decode.
pub fn decode(bytes: &[u8]) -> Result<(Header, Vec<Record>), String> {
    let (body, crc) = bytes.split_at_checked(bytes.len().saturating_sub(4)).ok_or("empty")?;
    let crc = u32::from_le_bytes(crc.try_into().map_err(|_| "shorter than its CRC")?);
    if hypha_sdk::crc32c(body) != crc {
        return Err("CRC does not match".into());
    }
    let mut read = Reader(body);
    if read.take(4)? != MAGIC {
        return Err("not a fault memory".into());
    }
    let version = u16::from_le_bytes(read.array()?);
    if version != VERSION {
        return Err(format!("format version {version}, this server reads {VERSION}"));
    }
    let header = Header {
        generation: u64::from_le_bytes(read.array()?),
        boot: u32::from_le_bytes(read.array()?),
        boot_id: read.text()?,
        lost: u64::from_le_bytes(read.array()?),
    };
    let count = u32::from_le_bytes(read.array()?);
    let mut records = Vec::new();
    for _ in 0..count {
        let (app, code, name) = (read.text()?, read.text()?, read.text()?);
        let severity = match read.take(1)?[0] {
            1 => Severity::Warn,
            2 => Severity::Error,
            other => return Err(format!("severity {other}")),
        };
        let count = u32::from_le_bytes(read.array()?);
        let mut stamps = [Stamp::default(); 2];
        for stamp in &mut stamps {
            stamp.boot = u32::from_le_bytes(read.array()?);
            stamp.since_boot_nanos = u64::from_le_bytes(read.array()?);
            stamp.utc_nanos = i64::from_le_bytes(read.array()?);
        }
        let [first, last] = stamps;
        let message = read.text()?;
        let active = false;
        records.push(Record { app, code, name, severity, active, count, first, last, message });
    }
    if !read.0.is_empty() {
        return Err("bytes after the last record".into());
    }
    Ok((header, records))
}

/// `text` behind its length. A text over what the length holds is cut at a character
/// boundary, so that the file still decodes.
fn put_text(out: &mut Vec<u8>, text: &str) {
    let longest = usize::from(u16::MAX).min(text.len());
    let end = (0..=longest).rev().find(|&at| text.is_char_boundary(at)).unwrap_or(0);
    out.extend_from_slice(&u16::try_from(end).unwrap_or(u16::MAX).to_le_bytes());
    out.extend_from_slice(&text.as_bytes()[..end]);
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], String> {
        let (head, rest) = self.0.split_at_checked(len).ok_or("cut short")?;
        self.0 = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], String> {
        self.take(N)?.try_into().map_err(|_| "cut short".into())
    }

    fn text(&mut self) -> Result<String, String> {
        let len = u16::from_le_bytes(self.array()?);
        let bytes = self.take(usize::from(len))?;
        String::from_utf8(bytes.to_vec()).map_err(|_| "text is not UTF-8".into())
    }
}

#[cfg(test)]
#[path = "memory_tests.rs"]
mod tests;
