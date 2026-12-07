//! A ring from one mapping of a bell wakes a thread that waits on another.
#![cfg(target_os = "linux")]
#![expect(clippy::expect_used, reason = "a failed setup is a test failure")]

use std::sync::Arc;

use hypha_sys::bell::{Bell, Waited};

#[test]
fn a_ring_from_another_mapping_wakes_a_waiting_thread() {
    let path = std::env::temp_dir().join(format!("hypha_sys_bell_wake_{}", std::process::id()));
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)
        .expect("create");
    file.set_len(hypha_sys::shm::page_size()).expect("size");
    let waiter = Arc::new(Bell::map(&file).expect("map"));
    let sender = Bell::map(&file).expect("map the same file again");
    let seen = waiter.current();
    let thread = {
        let waiter = Arc::clone(&waiter);
        std::thread::spawn(move || waiter.wait(seen, None).expect("wait"))
    };
    sender.ring().expect("ring");
    assert_eq!(thread.join().expect("waiter"), Waited::Rung);
    std::fs::remove_file(path).expect("remove");
}
