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

#[test]
fn the_last_time_and_message_of_a_fault_that_still_fails_are_written_when_due() {
    let dir = scratch("standing");
    let shared = server(&dir, 0);
    let fix = |message: &str| Failing {
        code: "CHECK:gnss/fix".into(),
        name: String::new(),
        severity: Severity::Error,
        message: message.into(),
    };
    {
        let mut state = shared.lock();
        shared.report(&mut state, "gnss", &[fix("3 satellites")], at(1));
        shared.report(&mut state, "gnss", &[fix("3 satellites")], at(2));
        shared.report(&mut state, "gnss", &[fix("no satellite")], at(3));
        shared.save_due(&mut state, true, at(3));
    }
    let written: Vec<_> =
        Memory::new(&dir).load().records.into_iter().map(|r| (r.last, r.message)).collect();
    assert_eq!(written, [(at(3), "no satellite".to_owned())]);
    let _ = std::fs::remove_dir_all(&dir);
}
