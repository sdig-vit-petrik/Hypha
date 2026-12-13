//! The tests of `chunk`.

use std::path::{Path, PathBuf};

use hypha_core::port::PortError;

use super::{ChunkShape, Placement, RegionFile, SlotChunk, port_of_name, slot_chunk_path};
use crate::layout::slot_size;
use crate::test_log::{install, logged};

fn stream_directory(label: &str) -> PathBuf {
    let directory = Path::new(crate::domain::SHARED_MEMORY_ROOT)
        .join(format!("hypha_shm_chunk_{label}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("create");
    directory
}

/// The names of the files in `directory`.
fn files_in(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(directory)
        .expect("list")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn shape(slots: usize, slot_size: usize) -> ChunkShape {
    ChunkShape { serial: 4, base: 8, slots, slot_size, max_payload: 8 }
}

/// A chunk is made whole under a temporary name and renamed to `p<port>.s<serial>`; its
/// slots start after the 64-byte header, and no temporary stays.
#[test]
fn a_chunk_is_placed_whole_and_its_slots_follow_the_header() {
    let directory = stream_directory("placed");
    let made = SlotChunk::make(&directory, 7, shape(3, slot_size(8))).expect("make");
    let chunk = made.expect("a stream");
    let path = slot_chunk_path(&directory, 7, 4);
    assert_eq!(std::fs::metadata(&path).expect("placed").len(), 64 + 3 * 64);
    assert_eq!(files_in(&directory), ["p7.s4"], "the chunk alone, no temporary");
    let mut slot = chunk.pool.slot_mut(0).expect("slot 0");
    slot.as_mut_bytes().fill(0xAB);
    drop(slot);
    let view = super::ChunkView::open(&directory, 7, 4).expect("open").expect("present");
    assert_eq!(view.slot_bytes(8).map(|bytes| bytes[0]), Some(0xAB), "global index 8");
    assert!(view.slot_bytes(7).is_none() && view.slot_bytes(11).is_none());
    std::fs::remove_dir_all(directory).expect("remove");
}

/// A chunk of a size the file system cannot hold is refused as a resource limit, with the
/// stream in the reason, and no file stays.
#[test]
fn a_chunk_of_an_impossible_size_is_refused_and_leaves_no_file() {
    install();
    let directory = stream_directory("impossible");
    let refused = SlotChunk::make(&directory, 5, shape(usize::MAX / 128, 64)).expect_err("too big");
    assert_eq!(refused.error, PortError::ResourceLimit);
    assert!(refused.reason.contains(&directory.display().to_string()), "{}", refused.reason);
    assert!(files_in(&directory).is_empty());
    let _logged: PortError = refused.into();
    assert!(logged(log::Level::Error, "cannot size a port file"));
    std::fs::remove_dir_all(directory).expect("remove");
}

/// A stream removed under a chunk gives `None`: its files went with it.
#[test]
fn a_chunk_of_a_removed_stream_is_none() {
    let directory = stream_directory("removed");
    std::fs::remove_dir_all(&directory).expect("remove");
    assert!(SlotChunk::make(&directory, 1, shape(1, 64)).expect("no refusal").is_none());
}

/// The names a reclaim reads: the port of a slot chunk, a region and a temporary.
#[test]
fn each_file_of_a_port_names_its_port() {
    assert_eq!(port_of_name("p12.s3"), Some(12));
    assert_eq!(port_of_name("p12.g63-9"), Some(12));
    assert_eq!(port_of_name("t12-7.new"), Some(12));
    for other in ["p12", "p12.x3", "p12.g3", "p12.gx-1", "p12.s", "t12.new", "t12-x.new", "ctl"] {
        assert_eq!(port_of_name(other), None, "{other}");
    }
}

/// A placement that is refused a rename unlinks every file it placed and every temporary:
/// a reader unit is placed whole or not at all.
#[test]
fn a_refused_rename_leaves_no_file_of_the_unit() {
    let directory = stream_directory("unit");
    let region = RegionFile::prepare(&directory, 3, 0, 1).expect("region").expect("stream");
    let chunk = SlotChunk::prepare(&directory, 3, shape(2, 64)).expect("chunk").expect("stream");
    super::refuse_place_after(1);
    let mut placement = Placement::default();
    assert!(placement.place(region).expect("the region is placed").is_some());
    assert!(placement.place(chunk).is_err(), "the chunk's rename is refused");
    drop(placement);
    assert!(files_in(&directory).is_empty(), "no file stays");
    std::fs::remove_dir_all(directory).expect("remove");
}

/// A slot chunk whose header says it has no slot is another build's or a faulty peer's.
#[test]
fn a_chunk_of_no_slot_is_refused_as_corrupt() {
    use std::os::unix::fs::FileExt as _;
    install();
    let directory = stream_directory("empty");
    let chunk = SlotChunk::make(&directory, 7, shape(3, 64)).expect("make").expect("stream");
    let path = slot_chunk_path(&directory, 7, 4);
    let file = std::fs::OpenOptions::new().write(true).open(&path).expect("open");
    let at = u64::try_from(8 * crate::layout::chunk::SLOTS).expect("an offset");
    file.write_all_at(&0_u64.to_le_bytes(), at).expect("write");
    let refused = super::ChunkView::open(&directory, 7, 4).expect_err("no slot");
    assert_eq!(refused.error, PortError::Backend(crate::control::BACKEND_CORRUPTED));
    assert!(refused.text.contains("has another layout"), "{}", refused.text);
    drop(chunk);
    std::fs::remove_dir_all(directory).expect("remove");
}

/// The refusals of a file operation, by its error: a full volume or quota, no memory, a
/// refused lock (`EAGAIN`) or no descriptor (`EMFILE`, `ENFILE`) is a resource limit,
/// anything else a backend error; a subscriber that cannot open or map a file gets a
/// resource limit for the same causes but a full volume, and a backend error otherwise.
#[test]
fn a_file_error_is_classified_by_its_kind_and_its_code() {
    use std::io::{Error, ErrorKind};
    let limit = PortError::ResourceLimit;
    let backend = PortError::Backend(crate::registry::BACKEND_REGISTRY);
    let rows: [(Error, PortError, PortError); 8] = [
        (Error::from(ErrorKind::StorageFull), limit, backend),
        (Error::from(ErrorKind::QuotaExceeded), limit, backend),
        (Error::from(ErrorKind::OutOfMemory), limit, limit),
        (Error::from(ErrorKind::WouldBlock), limit, limit),
        (Error::from_raw_os_error(24), limit, limit),
        (Error::from_raw_os_error(23), limit, limit),
        (Error::from_raw_os_error(13), backend, backend),
        (Error::from(ErrorKind::Other), backend, backend),
    ];
    for (cause, made, expected) in rows {
        let refused = super::Refused::of("cannot do it", &cause);
        assert_eq!(refused.error, made, "{cause}");
        assert!(refused.reason.starts_with("cannot do it: "), "{}", refused.reason);
        let view = super::ViewError::quiet(Path::new("/f"), &cause);
        assert_eq!(view.error, expected, "{cause}");
        assert!(view.text.starts_with("/f: "), "{}", view.text);
    }
}

/// A chunk that ends at the last index of the port's index space opens; one that passes it
/// is another layout.
#[test]
fn a_chunk_may_end_at_the_last_index_and_not_past_it() {
    use crate::layout::INDEX_SPACE;
    let directory = stream_directory("edge");
    for (serial, base, opens) in [(5, INDEX_SPACE - 2, true), (6, INDEX_SPACE - 1, false)] {
        let shape = ChunkShape { serial, base, slots: 2, slot_size: 64, max_payload: 8 };
        let _chunk = SlotChunk::make(&directory, 9, shape).expect("make").expect("a stream");
        let opened = super::ChunkView::open(&directory, 9, serial);
        assert_eq!(opened.is_ok(), opens, "base {base}");
    }
    std::fs::remove_dir_all(directory).expect("remove");
}
