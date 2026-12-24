use super::*;
use crate::fault::{Record, Severity, Stamp};

fn record(code: &str) -> Record {
    let at = Stamp { boot: 2, since_boot_nanos: 5, utc_nanos: -7 };
    Record {
        app: "gnss".into(),
        code: code.into(),
        name: "GNSS receiver holds a position fix".into(),
        severity: Severity::Error,
        active: false,
        count: 3,
        first: at,
        last: Stamp { since_boot_nanos: 9, ..at },
        message: "only 3 satellites in view".into(),
    }
}

fn header(generation: u64) -> Header {
    Header { generation, boot: 2, boot_id: "abc".into(), lost: 1 }
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hypha_sovd_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).ok();
    dir
}

#[test]
fn a_file_decodes_to_what_was_encoded() {
    let records = [record("CHECK:a"), record("CHECK:b")];
    let bytes = encode(&header(4), records.iter());
    assert_eq!(decode(&bytes), Ok((header(4), records.to_vec())));
}

#[test]
fn a_text_over_its_length_field_is_cut_at_a_character_and_still_decodes() {
    let mut long = record("CHECK:a");
    long.message = "é".repeat(usize::from(u16::MAX));
    let decoded = decode(&encode(&header(1), [long.clone()].iter()));
    let kept = decoded.map(|(_, records)| records[0].message.clone());
    assert_eq!(kept.as_deref(), Ok(&long.message[..usize::from(u16::MAX) - 1]));
}

#[test]
fn a_file_cut_or_flipped_at_any_byte_does_not_verify() {
    let bytes = encode(&header(1), [record("CHECK:a")].iter());
    for len in 0..bytes.len() {
        assert!(decode(&bytes[..len]).is_err(), "cut at {len}");
    }
    for at in 0..bytes.len() {
        let mut flipped = bytes.clone();
        flipped[at] ^= 0x10;
        assert!(decode(&flipped).is_err(), "flipped at {at}");
    }
}

#[test]
fn save_keeps_the_previous_file_and_load_takes_the_newest() {
    let dir = scratch("save");
    let memory = Memory::new(&dir);
    assert_eq!(memory.load(), Loaded::default());
    memory.save(&header(1), [record("CHECK:a")].iter()).ok();
    memory.save(&header(2), [record("CHECK:b")].iter()).ok();
    let loaded = memory.load();
    assert_eq!((loaded.header.generation, loaded.records[0].code.as_str()), (2, "CHECK:b"));
    assert_eq!(loaded.problem, None);
    assert!(dir.join(PREVIOUS).exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_current_file_cut_at_any_byte_starts_on_the_previous_one_and_says_so() {
    let dir = scratch("cut");
    let memory = Memory::new(&dir);
    memory.save(&header(1), [record("CHECK:a")].iter()).ok();
    memory.save(&header(2), [record("CHECK:b")].iter()).ok();
    let whole = fs::read(dir.join(CURRENT)).unwrap_or_default();
    for len in 0..whole.len() {
        fs::write(dir.join(CURRENT), &whole[..len]).ok();
        let loaded = memory.load();
        assert_eq!(loaded.header.generation, 1, "cut at {len}");
        assert!(loaded.problem.is_some(), "cut at {len}");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_crash_between_the_renames_starts_on_the_new_file() {
    let dir = scratch("crash");
    let memory = Memory::new(&dir);
    memory.save(&header(1), [record("CHECK:a")].iter()).ok();
    fs::rename(dir.join(CURRENT), dir.join(PREVIOUS)).ok();
    fs::write(dir.join(TEMPORARY), encode(&header(2), [record("CHECK:b")].iter())).ok();
    let loaded = memory.load();
    assert_eq!((loaded.header.generation, loaded.problem), (2, None));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn no_file_that_verifies_is_an_empty_memory_with_a_problem() {
    let dir = scratch("none");
    fs::write(dir.join(CURRENT), b"garbage").ok();
    let loaded = Memory::new(&dir).load();
    assert_eq!((loaded.records.len(), loaded.problem.is_some()), (0, true));
    assert!(dir.join(CURRENT).exists(), "the bad file is kept");
    let _ = fs::remove_dir_all(&dir);
}
