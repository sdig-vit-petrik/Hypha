//! A SIGTERM that a thread other than the waiting one takes rings every enrolled bell, so
//! the waiter's wait, which has no limit, ends. On macOS the handler only counts the ring
//! (no wake call is documented as async-signal-safe) and the wait ends at its poll limit.
//! One test per file: a second stop signal ends the process.

use std::sync::Arc;

use hypha_sys::bell::{BellTable, Waited, bell_table_bytes};

#[test]
#[cfg_attr(miri, ignore = "the bell maps a file, which Miri cannot")]
fn a_stop_signal_rings_the_bell_of_a_wait_on_another_thread() {
    let path = std::env::temp_dir().join(format!("hypha_sys_bell_stop_{}", std::process::id()));
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)
        .expect("create");
    let bytes = bell_table_bytes(1).expect("size");
    file.set_len(u64::try_from(bytes).expect("size")).expect("resize");
    let table = Arc::new(BellTable::map(&file, 1).expect("map"));
    let enrolled = table.enroll_for_stop(0).expect("enroll");
    hypha_sys::signal::install();

    let seen = table.current(0).expect("slot 0");
    let waiter = {
        let table = Arc::clone(&table);
        std::thread::spawn(move || table.wait(0, seen, None).expect("wait"))
    };
    // SAFETY: `raise` takes a signal number and touches no memory of ours; the installed
    // handler runs on this thread and only records the stop and rings the enrolled bells.
    let raised = unsafe { libc::raise(libc::SIGTERM) };
    assert_eq!(raised, 0);
    let ended = waiter.join().expect("waiter");
    if cfg!(target_os = "linux") {
        assert_eq!(ended, Waited::Rung);
    } else {
        assert!(matches!(ended, Waited::Rung | Waited::TimedOut), "ended with {ended:?}");
    }
    assert_ne!(table.current(0), Some(seen), "the handler counted its ring");
    assert!(hypha_sys::signal::stop_requested());
    drop(enrolled);
    std::fs::remove_file(path).expect("remove");
}
