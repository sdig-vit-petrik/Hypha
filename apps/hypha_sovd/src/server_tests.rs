use std::io;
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

/// A client that takes one write and is gone at its flush, so a stream ends after it.
#[derive(Default)]
struct OneWrite(Vec<u8>);

impl Write for OneWrite {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Err(io::ErrorKind::BrokenPipe.into())
    }
}

/// The ids of the events a stream resumed after `after` writes first.
fn resumed(shared: &Shared, after: u64) -> Vec<String> {
    let mut client = OneWrite::default();
    stream(&mut client, shared, Some(after));
    let text = String::from_utf8(client.0).unwrap_or_default();
    text.lines().filter_map(|line| line.strip_prefix("id: ")).map(str::to_owned).collect()
}

#[test]
fn a_stream_resumes_after_the_id_it_names_or_from_the_oldest_kept_event() {
    let dir = scratch("stream");
    let shared = server(&dir, 3);
    assert_eq!(resumed(&shared, 1), ["2", "3"]);
    assert_eq!(resumed(&shared, 0), ["1", "2", "3"]);
    assert_eq!(resumed(&shared, 99), ["1", "2", "3"], "an id of an earlier start");
    assert_eq!(resumed(&shared, u64::MAX), ["1", "2", "3"]);
    let _ = std::fs::remove_dir_all(&dir);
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
fn a_memory_that_cannot_be_written_is_a_fault_until_a_write_succeeds() {
    let dir = scratch("unwritable");
    let shared = Shared::open("car".into(), Memory::new(&dir), "boot", at(0));
    let own = |shared: &Shared| {
        let state = shared.lock();
        state.faults.records().find(|r| r.app == OWN_APP).map(|r| (r.code.clone(), r.active))
    };
    {
        let mut state = shared.lock();
        shared.save_due(&mut state, true, at(1));
    }
    assert_eq!(own(&shared), Some((MEMORY.into(), true)), "no directory to write into");

    std::fs::create_dir_all(&dir).ok();
    {
        let mut state = shared.lock();
        shared.save_due(&mut state, true, at(2));
    }
    assert_eq!(own(&shared), Some((MEMORY.into(), false)), "the write went through");
    let loaded = Memory::new(&dir).load();
    assert_eq!(loaded.records.iter().map(|r| r.code.as_str()).collect::<Vec<_>>(), [MEMORY]);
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

/// One request to `serve` on a port of its own, and the answer: its head in lower case, its body.
fn exchange(request: &str) -> (String, String) {
    use std::io::Read as _;
    let dir = scratch(&format!("cors_{}", request.len()));
    let shared = server(&dir, 0);
    let http = Arc::new(tiny_http::Server::http("127.0.0.1:0").expect("a port"));
    let port = http.server_addr().to_ip().expect("an IP address").port();
    let serving = {
        let (http, shared) = (Arc::clone(&http), Arc::clone(&shared));
        std::thread::spawn(move || serve(&http, &shared, |_| at(0)))
    };
    let mut client = std::net::TcpStream::connect(("127.0.0.1", port)).expect("a connection");
    client.write_all(request.as_bytes()).expect("the request is sent");
    let mut answer = String::new();
    client.read_to_string(&mut answer).expect("an answer");
    http.unblock();
    serving.join().expect("the server thread ends");
    let (head, body) = answer.split_once("\r\n\r\n").expect("a head and a body");
    (head.to_lowercase(), body.to_owned())
}

/// `tiny_http` keeps a thread on an open connection and can leave a new one without any (#987).
#[test]
fn an_answer_is_whole_and_tells_the_client_to_close_the_connection() {
    let ask = |method: &str, path: &str| {
        exchange(&format!(
            "{method} /api/v1{path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"
        ))
    };
    for (method, path, status) in [
        ("GET", "/health", "200 ok"),
        ("GET", "/apps/none", "404 not found"),
        ("GET", "/none", "501 not implemented"),
        ("PUT", "/apps/gnss/status/restart", "404 not found"),
        ("HEAD", "/health", "501 not implemented"),
        ("DELETE", "/faults", "204 no content"),
        ("OPTIONS", "/faults", "204 no content"),
    ] {
        let (head, body) = ask(method, path);
        assert!(head.starts_with(&format!("http/1.1 {status}\r\n")), "{method} {path}: {head}");
        assert_eq!(head.matches("connection: close").count(), 1, "{method} {path}: {head}");
        let length = head.split("content-length: ").nth(1).and_then(|l| l.lines().next());
        match (method, status) {
            (_, "204 no content") => assert_eq!((length, body.as_str()), (None, ""), "{method}"),
            ("HEAD", _) => assert_eq!(body, "", "a HEAD has no body"),
            _ => assert_eq!(length, Some(body.len().to_string().as_str()), "{method} {path}"),
        }
    }
}

#[test]
fn a_page_of_any_origin_may_read_the_answers_and_send_its_preflight() {
    let (get, _) = exchange(
        "GET /api/v1/health HTTP/1.1\r\nHost: x\r\nOrigin: http://ui:3000\r\nConnection: close\r\n\r\n",
    );
    assert!(get.starts_with("http/1.1 200"), "{get}");
    assert!(get.contains("access-control-allow-origin: *"), "{get}");
    let (preflight, _) = exchange(
        "OPTIONS /api/v1/faults HTTP/1.1\r\nHost: x\r\nOrigin: http://ui:3000\r\n\
         Access-Control-Request-Method: PUT\r\nAccess-Control-Request-Headers: x-a\r\n\
         Connection: close\r\n\r\n",
    );
    assert!(preflight.starts_with("http/1.1 204"), "{preflight}");
    assert!(preflight.contains("access-control-allow-origin: *"), "{preflight}");
    assert!(
        preflight.contains("access-control-allow-methods: get, put, post, delete, options"),
        "{preflight}"
    );
    assert!(preflight.contains("access-control-allow-headers: x-a"), "{preflight}");
}

#[test]
fn a_reply_warns_when_the_server_failed_and_not_for_what_it_does_not_offer() {
    for (status, acts, level) in [
        (200, false, Level::Trace),
        (204, true, Level::Info),
        (404, false, Level::Debug),
        (501, false, Level::Debug),
        (503, false, Level::Debug),
        (503, true, Level::Warn),
        (500, false, Level::Warn),
    ] {
        assert_eq!(reply_level(status, acts), level, "{status} {acts}");
    }
}
