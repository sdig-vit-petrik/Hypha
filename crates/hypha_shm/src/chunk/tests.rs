//! The tests of `chunk`.

use std::path::{Path, PathBuf};

use hypha_core::port::PortError;

use super::{ChunkShape, Placement, RegionFile, SlotChunk, port_of_name, slot_chunk_path};
use crate::layout::{GrowthStatus, slot_size};
use crate::test_log::{install, logged};

fn stream_directory(label: &str) -> PathBuf {
    let directory = Path::new(crate::domain::SHARED_MEMORY_ROOT)
        .join(format!("hypha_shm_chunk_{label}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("create");
    directory
}

/// The names of the files in `directory` but the reservation lock, which a stream directory
/// outside a domain holds (in a domain it is the domain's).
fn files_in(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(directory)
        .expect("list")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name != "reserve.lock")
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
    let made = SlotChunk::make(&directory, 7, shape(3, slot_size(8)), 0).expect("make");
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

/// A chunk larger than the whole volume is refused as a resource limit (`NoSpace`) that can
/// never fit, with the stream in the reason, and no file stays.
#[test]
fn a_chunk_of_an_impossible_size_is_refused_and_leaves_no_file() {
    install();
    let directory = stream_directory("impossible");
    let refused =
        SlotChunk::make(&directory, 5, shape(usize::MAX / 128, 64), 0).expect_err("too big");
    assert_eq!((refused.error, refused.status), (PortError::ResourceLimit, GrowthStatus::NoSpace));
    assert!(refused.never);
    assert!(refused.reason.contains(&directory.display().to_string()), "{}", refused.reason);
    assert!(files_in(&directory).is_empty());
    let _logged: PortError = refused.into();
    assert!(logged(log::Level::Error, "can never fit"));
    std::fs::remove_dir_all(directory).expect("remove");
}

/// A stream removed under a chunk gives `None`: its files went with it.
#[test]
fn a_chunk_of_a_removed_stream_is_none() {
    let directory = stream_directory("removed");
    std::fs::remove_dir_all(&directory).expect("remove");
    assert!(SlotChunk::make(&directory, 1, shape(1, 64), 0).expect("no refusal").is_none());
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
    let held = super::reserve(&directory, &mut 0).expect("the lock").expect("a stream");
    let region = RegionFile::prepare(&directory, 3, 0, 1, &held).expect("region").expect("stream");
    let chunk =
        SlotChunk::prepare(&directory, 3, shape(2, 64), &held).expect("chunk").expect("stream");
    drop(held);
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
    let chunk = SlotChunk::make(&directory, 7, shape(3, 64), 0).expect("make").expect("stream");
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

/// A fake version 2 control group whose process group has `limit` bytes and has used `used`.
pub(crate) fn fake_limit(label: &str, limit: u64, used: u64) -> (String, PathBuf) {
    let root =
        std::env::temp_dir().join(format!("hypha_shm_cgroup_{label}_{}", std::process::id()));
    let group = root.join("node");
    std::fs::create_dir_all(&group).expect("a group");
    std::fs::write(group.join("memory.max"), format!("{limit}\n")).expect("its limit");
    std::fs::write(group.join("memory.current"), format!("{used}\n")).expect("its use");
    ("0::/node\n".to_owned(), root)
}

/// A reservation must fit the memory limit of the process's control group with a margin of
/// an eighth of the limit, at most 16 MiB: past the limit the kernel kills the process
/// instead of refusing. One that cannot fit now is refused as `NoSpace` naming the limit;
/// one larger than the limit less its margin can never fit.
#[test]
fn a_reservation_past_the_memory_limit_and_its_margin_is_refused() {
    assert_eq!(super::memory_margin(64 << 20), 8 << 20);
    assert_eq!(super::memory_margin(1 << 30), 16 << 20);
    let directory = stream_directory("cgroup");
    let limit: u64 = 64 << 20;
    let file = u64::try_from(shape(1, 4 << 20).bytes()).expect("a size");
    // (used, expected): the file and the margin end exactly at the limit, then a byte past.
    let rows =
        [(limit - (8 << 20) - file, None), (limit - (8 << 20) - file + 1, Some(false)), (0, None)];
    for (used, never) in rows {
        super::fake_cgroup(Some(fake_limit("fit", limit, used)));
        let made = SlotChunk::make(&directory, 3, shape(1, 4 << 20), 0);
        match (made, never) {
            (Ok(chunk), None) => assert!(chunk.is_some(), "{used}"),
            (Err(refused), Some(never)) => {
                assert_eq!((refused.status, refused.never), (GrowthStatus::NoSpace, never));
                assert!(
                    refused.reason.contains("does not fit the memory limit of 67108864"),
                    "{}",
                    refused.reason
                );
            }
            (other, _) => panic!("{used}: {other:?}"),
        }
        let _ = std::fs::remove_file(slot_chunk_path(&directory, 3, 4));
    }
    super::fake_cgroup(Some(fake_limit("never", 8 << 20, 0)));
    let refused = SlotChunk::make(&directory, 3, shape(2, 4 << 20), 0).expect_err("larger than it");
    assert!(
        refused.never && refused.reason.contains("can never fit the memory limit"),
        "{}",
        refused.reason
    );
    super::fake_cgroup(None);
    assert!(files_in(&directory).is_empty(), "no file was made");
    std::fs::remove_dir_all(directory).expect("remove");
}

/// The refusals of a file operation, by its error: a full volume or quota is `NoSpace`, no
/// memory or a refused lock (`EAGAIN`) `NoMemory`, no descriptor (`EMFILE`, `ENFILE`)
/// `NoDescriptor`, anything else `Backend`; a subscriber that cannot open or map a file gets
/// a resource limit for the same causes, and a backend error otherwise.
#[test]
fn a_file_error_is_classified_by_its_kind_and_its_code() {
    use std::io::{Error, ErrorKind};
    let rows: [(Error, GrowthStatus, PortError); 8] = [
        (Error::from(ErrorKind::StorageFull), GrowthStatus::NoSpace, PortError::Backend(1)),
        (Error::from(ErrorKind::QuotaExceeded), GrowthStatus::NoSpace, PortError::Backend(1)),
        (Error::from(ErrorKind::OutOfMemory), GrowthStatus::NoMemory, PortError::ResourceLimit),
        (Error::from(ErrorKind::WouldBlock), GrowthStatus::NoMemory, PortError::ResourceLimit),
        (Error::from_raw_os_error(24), GrowthStatus::NoDescriptor, PortError::ResourceLimit),
        (Error::from_raw_os_error(23), GrowthStatus::NoDescriptor, PortError::ResourceLimit),
        (Error::from_raw_os_error(13), GrowthStatus::Backend, PortError::Backend(1)),
        (Error::from(ErrorKind::Other), GrowthStatus::Backend, PortError::Backend(1)),
    ];
    let backend = PortError::Backend(crate::registry::BACKEND_REGISTRY);
    for (cause, status, viewed) in rows {
        let refused = super::Refused::of("cannot do it", &cause);
        assert_eq!(refused.status, status, "{cause}");
        assert!(refused.reason.starts_with("cannot do it: "), "{}", refused.reason);
        let expected = if viewed == PortError::ResourceLimit { viewed } else { backend };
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
        let _chunk = SlotChunk::make(&directory, 9, shape, 0).expect("make").expect("a stream");
        let opened = super::ChunkView::open(&directory, 9, serial);
        assert_eq!(opened.is_ok(), opens, "base {base}");
    }
    std::fs::remove_dir_all(directory).expect("remove");
}

/// The reservation lock is tried once, then once more each millisecond while the tries last:
/// held past them, the reservation is refused as busy (`GrowthStatus::Busy`, never "no room")
/// with no file made; freed while they last, it is made. Counted in tries, not in time.
#[test]
fn a_reservation_tries_the_lock_as_often_as_it_may() {
    let domain = stream_directory("reserve");
    let stream = domain.join("streams").join("key");
    std::fs::create_dir_all(&stream).expect("a stream");
    let other = std::sync::Arc::new(
        crate::registry::open_private(&domain.join("reserve.lock"), true).expect("open"),
    );
    other.lock().expect("another node holds it");
    let tries = || super::LOCK_TRIES.with(std::cell::Cell::get);
    let before = tries();
    let refused = SlotChunk::make(&stream, 3, shape(1, 64), 5).expect_err("busy");
    assert_eq!(tries().wrapping_sub(before), 6, "one try and five more");
    assert_eq!(refused.status, GrowthStatus::Busy);
    assert!(refused.reason.contains("another node of the domain"), "{}", refused.reason);
    assert!(files_in(&stream).is_empty(), "no file was made");
    let holder = std::sync::Arc::clone(&other);
    let mut busy = 0_u32;
    super::BUSY.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move || {
            busy = busy.saturating_add(1);
            if busy == 3 {
                holder.unlock().expect("the holder lets go");
            }
        }));
    });
    let before = tries();
    assert!(SlotChunk::make(&stream, 3, shape(1, 64), 5).expect("made").is_some());
    super::BUSY.with_borrow_mut(Option::take);
    assert_eq!(tries().wrapping_sub(before), 4, "three busy tries, then the lock");
    std::fs::remove_dir_all(domain).expect("remove");
}

/// The bounds of the room check: a file the size of the whole volume fits it, one byte more
/// never does; a file that with its margin reaches the smallest limit exactly fits, one byte
/// more can never fit, and that margin counts, not the bare limit.
#[test]
fn the_room_check_holds_at_its_bounds() {
    let directory = stream_directory("bounds");
    let volume = hypha_sys::filesystem_space(&directory).expect("statvfs").total;
    let size = |bytes: u64| usize::try_from(bytes).expect("a size");
    assert!(super::check_room(&directory, size(volume), None).is_ok(), "the whole volume");
    let past = super::check_room(&directory, size(volume + 1), None).expect_err("past it");
    assert!(past.never);
    let limit: u64 = 64 << 20;
    let margin = super::memory_margin(limit);
    let one = |limit, headroom| hypha_sys::GroupLimit { limit, headroom, group: directory.clone() };
    let groups = |groups: Vec<hypha_sys::GroupLimit>| {
        let smallest = groups.iter().map(|group| group.limit).min().expect("a group");
        Some(hypha_sys::MemoryLimit { groups, smallest })
    };
    let exact = size(limit - margin);
    let fits = super::check_room(&directory, exact, groups(vec![one(limit, limit)]));
    assert!(fits.is_ok(), "exactly the limit");
    let over = super::check_room(&directory, exact + 1, groups(vec![one(limit, limit)]));
    assert!(over.expect_err("past it").never, "a byte past the limit less its margin");
    // The smallest limit of the walk decides `never`, not the group with least headroom.
    let wide = groups(vec![one(1 << 30, 1 << 20), one(limit, 1 << 30)]);
    assert!(super::check_room(&directory, exact + 1, wide).expect_err("past it").never);
    // Each group keeps its own margin: the child has the least headroom and the file fits it
    // with the child's margin of 8 MiB, but not the parent with its margin of 16 MiB.
    let parent = groups(vec![one(64 << 20, 30 << 20), one(1 << 30, 31 << 20)]);
    let refused = super::check_room(&directory, 20 << 20, parent).expect_err("the parent's margin");
    assert!(!refused.never && refused.reason.contains("of 1073741824 bytes"), "{}", refused.reason);
    std::fs::remove_dir_all(directory).expect("remove");
}
