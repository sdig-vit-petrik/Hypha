use std::path::PathBuf;

use super::*;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hypha_sovd_server_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn at(since_boot_nanos: u64) -> Stamp {
    Stamp { boot: 1, since_boot_nanos, utc_nanos: 0 }
}

/// A server over an empty memory in `dir`, with `events` faults confirmed, one event each.
fn server(dir: &std::path::Path, events: u64) -> Arc<Shared> {
    std::fs::create_dir_all(dir).ok();
    let shared = Shared::open("car".into(), Memory::new(dir), "boot", at(0));
    for n in 1..=events {
        let mut state = shared.lock();
        let fault = Failing {
            code: format!("CHECK:c{n}"),
            name: String::new(),
            severity: Severity::Warn,
            message: String::new(),
        };
        let changes = state.faults.confirm("app", &fault, at(n));
        shared.apply(&mut state, changes, at(n));
    }
    shared
}

#[test]
fn an_answer_to_a_read_given_up_does_not_answer_the_next_read() {
    let dir = scratch("read");
    let shared = server(&dir, 0);
    let answer = |text: &str| (200, s(text));
    let asking = {
        let shared = Arc::clone(&shared);
        std::thread::spawn(move || shared.ask_read("/b".into()))
    };
    let (ticket, topic) = loop {
        match shared.take_read() {
            Some(read) => break read,
            None => std::thread::yield_now(),
        }
    };
    assert_eq!(topic, "/b");
    shared.answer_read(ticket - 1, answer("of the read before"));
    shared.answer_read(ticket, answer("of /b"));
    assert_eq!(asking.join().ok(), Some(answer("of /b")));
    let _ = std::fs::remove_dir_all(&dir);
}
