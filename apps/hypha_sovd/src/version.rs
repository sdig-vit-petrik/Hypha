//! What software runs: the GNU build id of a node's executable, read from its ELF notes.

use std::fmt::Write as _;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// The hypha version of this server.
pub(crate) const HYPHA_VERSION: &str = env!("CARGO_PKG_VERSION");
/// The C ABI revision the server was built with.
pub(crate) const ABI_REVISION: &str = include_str!("../../../abi.revision");

const PT_NOTE: u32 = 4;
const NT_GNU_BUILD_ID: u32 = 3;
/// The most note bytes read from one segment.
const MAX_NOTES: u64 = 4096;

/// The build id of the 64-bit little-endian ELF file at `path`, in hex; `None` when the file
/// cannot be read or has none.
#[must_use]
pub fn build_id(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let mut header = [0_u8; 64];
    file.read_exact(&mut header).ok()?;
    if header[..4] != *b"\x7fELF" || header[4] != 2 || header[5] != 1 {
        return None;
    }
    let phoff = u64::from_le_bytes(header[0x20..0x28].try_into().ok()?);
    let phentsize = u64::from(u16::from_le_bytes(header[0x36..0x38].try_into().ok()?));
    let phnum = u64::from(u16::from_le_bytes(header[0x38..0x3a].try_into().ok()?));
    for n in 0..phnum {
        let mut entry = [0_u8; 56];
        file.seek(SeekFrom::Start(phoff.checked_add(n.checked_mul(phentsize)?)?)).ok()?;
        file.read_exact(&mut entry).ok()?;
        if u32::from_le_bytes(entry[..4].try_into().ok()?) != PT_NOTE {
            continue;
        }
        let offset = u64::from_le_bytes(entry[8..16].try_into().ok()?);
        let size = u64::from_le_bytes(entry[32..40].try_into().ok()?).min(MAX_NOTES);
        let mut notes = vec![0_u8; usize::try_from(size).ok()?];
        file.seek(SeekFrom::Start(offset)).ok()?;
        file.read_exact(&mut notes).ok()?;
        if let Some(id) = gnu_build_id(&notes) {
            return Some(id);
        }
    }
    None
}

/// The build id in a run of ELF notes, in hex.
fn gnu_build_id(mut notes: &[u8]) -> Option<String> {
    let word =
        |bytes: &[u8], at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    while notes.len() >= 12 {
        let name_len = usize::try_from(word(notes, 0)?).ok()?;
        let desc_len = usize::try_from(word(notes, 4)?).ok()?;
        let kind = word(notes, 8)?;
        let desc_at = 12 + name_len.next_multiple_of(4);
        let desc = notes.get(desc_at..desc_at + desc_len)?;
        if kind == NT_GNU_BUILD_ID && notes.get(12..12 + name_len) == Some(b"GNU\0") {
            return Some(desc.iter().fold(String::new(), |mut hex, byte| {
                let _ = write!(hex, "{byte:02x}");
                hex
            }));
        }
        notes = notes.get(desc_at + desc_len.next_multiple_of(4)..)?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_build_id_note_is_found_after_another_note() {
        let mut notes = Vec::new();
        for (name, kind, desc) in
            [(&b"ABC\0"[..], 1_u32, &[9_u8; 5][..]), (b"GNU\0", 3, &[0xab, 0x01])]
        {
            notes.extend_from_slice(&u32::try_from(name.len()).unwrap_or(0).to_le_bytes());
            notes.extend_from_slice(&u32::try_from(desc.len()).unwrap_or(0).to_le_bytes());
            notes.extend_from_slice(&kind.to_le_bytes());
            notes.extend_from_slice(name);
            notes.extend_from_slice(desc);
            notes.resize(notes.len().next_multiple_of(4), 0);
        }
        assert_eq!(gnu_build_id(&notes).as_deref(), Some("ab01"));
        assert_eq!(gnu_build_id(&notes[..20]), None);
    }

    #[test]
    fn a_file_that_is_not_elf_has_no_build_id() {
        assert_eq!(build_id(Path::new("/dev/null")), None);
        assert_eq!(
            build_id(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml").as_path()),
            None
        );
    }
}
