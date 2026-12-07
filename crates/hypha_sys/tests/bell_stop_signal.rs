//! A SIGTERM that a thread other than the waiting one takes rings every enrolled bell, so
//! the waiter's wait, which has no limit, ends. One test per file: a second stop signal ends
//! the process.
#![cfg(target_os = "linux")]
#![expect(clippy::expect_used, reason = "a failed setup is a test failure")]

use std::sync::Arc;

use hypha_sys::bell::{Bell, Waited};

#[test]
fn a_stop_signal_rings_the_bell_of_a_wait_on_another_thread() {
    let path = std::env::temp_dir().join(format!("hypha_sys_bell_stop_{}", std::process::id()));
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)
        .expect("create");
    file.set_len(hypha_sys::shm::page_size()).expect("size");
    let mut bell = Bell::map(&file).expect("map");
    bell.enroll_for_stop().expect("enroll");
    let bell = Arc::new(bell);
    hypha_sys::signal::install();

    let seen = bell.current();
    let waiter = {
        let bell = Arc::clone(&bell);
        std::thread::spawn(move || bell.wait(seen, None).expect("wait"))
    };
    // SAFETY: `raise` takes a signal number and touches no memory of ours; the installed
    // handler runs on this thread and only records the stop and rings the enrolled bells.
    let raised = unsafe { libc::raise(libc::SIGTERM) };
    assert_eq!(raised, 0);
    assert_eq!(waiter.join().expect("waiter"), Waited::Rung);
    assert!(hypha_sys::signal::stop_requested());
    drop(bell);
    std::fs::remove_file(path).expect("remove");
}
