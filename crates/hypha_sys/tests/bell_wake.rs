//! A ring through one mapping of a bell table wakes a thread that waits on another.

use std::sync::Arc;

use hypha_sys::bell::{BellTable, Waited, bell_table_bytes};

#[test]
#[cfg_attr(miri, ignore = "the bell maps a file, which Miri cannot")]
fn a_ring_from_another_mapping_wakes_a_waiting_thread() {
    let path = std::env::temp_dir().join(format!("hypha_sys_bell_wake_{}", std::process::id()));
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)
        .expect("create");
    let bytes = bell_table_bytes(1).expect("size");
    file.set_len(u64::try_from(bytes).expect("size")).expect("resize");
    let waiter = Arc::new(BellTable::map(&file, 1).expect("map"));
    let sender = BellTable::map(&file, 1).expect("map the same file again");
    let seen = waiter.current(0).expect("slot 0");
    let thread = {
        let waiter = Arc::clone(&waiter);
        std::thread::spawn(move || waiter.wait(0, seen, None).expect("wait"))
    };
    sender.ring(0).expect("ring");
    assert_eq!(thread.join().expect("waiter"), Waited::Rung);
    std::fs::remove_file(path).expect("remove");
}
