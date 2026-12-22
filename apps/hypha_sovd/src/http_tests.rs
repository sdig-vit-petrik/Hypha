use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;

use super::*;

/// A client that sends `bytes` in pieces of `size`, and then leaves.
struct Pieces<'a> {
    bytes: &'a [u8],
    size: usize,
}

impl Read for Pieces<'_> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        let count = self.size.min(self.bytes.len()).min(into.len());
        let (now, later) = self.bytes.split_at(count);
        into[..count].copy_from_slice(now);
        self.bytes = later;
        Ok(count)
    }
}

#[test]
fn a_head_is_read_in_pieces_of_any_size_and_refused_when_it_breaks_the_protocol() {
    let head = |url: &str, headers: &[(&str, &str)]| {
        let owned = |(name, value): &(&str, &str)| ((*name).to_owned(), value.as_bytes().to_vec());
        let headers = headers.iter().map(owned).collect();
        Ok(Head { method: "GET".into(), url: url.into(), headers })
    };
    let long = format!("GET / HTTP/1.1\r\nX: {}\r\n\r\n", "x".repeat(MAX_HEAD));
    let many = format!("GET / HTTP/1.1\r\n{}\r\n", "X: y\r\n".repeat(MAX_HEADERS + 1));
    let cut = Err(NoHead::Cut(io::ErrorKind::UnexpectedEof));
    for (sent, read) in [
        ("GET / HTTP/1.1\r\n\r\n", head("/", &[])),
        (
            "GET /a?b=c HTTP/1.0\r\nHost: x\r\nA:  b \r\n\r\n",
            head("/a?b=c", &[("Host", "x"), ("A", "b")]),
        ),
        ("GET / HTTP/1.1\r\n\r\nGET /next HTTP/1.1\r\n\r\n", head("/", &[])),
        ("", cut),
        ("GET / HTTP/1.1\r\nHost: x\r\n", Err(NoHead::Cut(io::ErrorKind::UnexpectedEof))),
        ("GET / HTTP/2.0\r\n\r\n", Err(NoHead::Malformed(httparse::Error::Version))),
        ("GET / HTTP/1.1\r\nno colon\r\n\r\n", Err(NoHead::Malformed(httparse::Error::HeaderName))),
        (many.as_str(), Err(NoHead::Malformed(httparse::Error::TooManyHeaders))),
        (long.as_str(), Err(NoHead::TooLong)),
    ] {
        for size in [1, 7, 4096] {
            let mut client = Pieces { bytes: sent.as_bytes(), size };
            assert_eq!(read_head(&mut client), read, "{size} bytes at once of {sent:.60}");
        }
    }
}

#[test]
fn a_header_is_found_in_any_case_and_only_when_it_is_text() {
    let head = Head::parse(b"GET / HTTP/1.1\r\nLast-Event-ID: 7\r\nX: \xff\r\n\r\n");
    let head = head.expect("valid").expect("whole");
    assert_eq!(head.header("last-event-id"), Some("7"));
    assert_eq!(head.header("x"), None);
    assert_eq!(head.header("host"), None);
}

/// A listener, and a client that connects to it.
fn listener() -> (TcpListener, impl Fn() -> TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let address = listener.local_addr().expect("an address");
    (listener, move || TcpStream::connect(address).expect("a connection"))
}

#[test]
fn a_client_is_not_waited_for_after_the_deadline() {
    let (listener, connect) = listener();
    let _client = connect();
    let (stream, _) = listener.accept().expect("a connection");
    let mut late = Timed { stream, deadline: Instant::now() };
    assert_eq!(late.read(&mut [0]).map_err(|e| e.kind()), Err(io::ErrorKind::TimedOut));
    assert_eq!(late.write(&[0]).map_err(|e| e.kind()), Err(io::ErrorKind::TimedOut));
}

#[test]
fn connections_over_the_limit_are_served_as_others_end() {
    let (listener, connect) = listener();
    let (taken, requests) = mpsc::channel();
    let now_and_most = Arc::new((AtomicUsize::new(0), AtomicUsize::new(0)));
    let counts = Arc::clone(&now_and_most);
    std::thread::spawn(move || {
        serve(&listener, move |_request| {
            let (now, most) = &*counts;
            most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            // The place is held until the test drops `end`.
            let (end, ended) = mpsc::channel::<()>();
            let _ = taken.send(end);
            let _ = ended.recv();
            now.fetch_sub(1, Ordering::SeqCst);
        });
    });
    let over = 16;
    let _clients: Vec<_> = (0..MAX_CONNECTIONS + over)
        .map(|_| {
            let mut client = connect();
            client.write_all(b"GET / HTTP/1.1\r\n\r\n").expect("the request is sent");
            client
        })
        .collect();
    let next = || requests.recv().expect("a request");
    let mut held: VecDeque<_> = (0..MAX_CONNECTIONS).map(|_| next()).collect();
    for _ in 0..over {
        held.pop_front();
        held.push_back(next());
    }
    assert_eq!(now_and_most.1.load(Ordering::SeqCst), MAX_CONNECTIONS);
}

/// Without reading the body first, closing would reset the connection.
#[test]
fn a_client_that_sent_a_body_gets_the_whole_answer_and_a_clean_end() {
    let (listener, connect) = listener();
    std::thread::spawn(move || serve(&listener, |request| request.respond(200, "answer", &[])));
    let mut client = connect();
    // In one write, so that the body is there when the server ends.
    let request = format!("PUT / HTTP/1.1\r\nContent-Length: 5000\r\n\r\n{}", "x".repeat(5000));
    client.write_all(request.as_bytes()).expect("it is sent");
    let mut answer = String::new();
    client.read_to_string(&mut answer).expect("a clean end");
    assert!(answer.ends_with("\r\nContent-Length: 6\r\n\r\nanswer"), "{answer}");
}

#[test]
fn a_request_that_breaks_the_protocol_is_answered_400() {
    let (listener, connect) = listener();
    std::thread::spawn(move || serve(&listener, |request| request.respond(200, "", &[])));
    let mut client = connect();
    client.write_all(b"nonsense\r\n\r\n").expect("it is sent");
    let mut answer = String::new();
    client.read_to_string(&mut answer).expect("a clean end");
    assert!(answer.starts_with("HTTP/1.1 400 Bad Request\r\n"), "{answer}");
}
