//! HTTP/1.1 over `std::net`, as much of it as the server needs: one thread and one request per
//! connection, and a time limit on every wait for a client. A client that stalls holds its own
//! connection only, and not for long (#991).

use std::fmt;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use hypha_sdk::log::Level;

use crate::server::{locked, log};

/// Connections served at once, fault streams included; one more waits until one of them ends.
const MAX_CONNECTIONS: usize = 64;
/// The longest head of a request, in bytes.
const MAX_HEAD: usize = 16 * 1024;
/// The most header lines of a request.
const MAX_HEADERS: usize = 100;
/// How long a client may take to send the head of its request.
const HEAD_WITHIN: Duration = Duration::from_secs(10);
/// How long a client may take to receive an answer, or one write of a stream.
const ANSWER_WITHIN: Duration = Duration::from_secs(10);
/// How long the server reads what a client still sends after its answer.
const REST_WITHIN: Duration = Duration::from_secs(2);
/// The pause after a connection that could not be taken.
const ACCEPT_AGAIN: Duration = Duration::from_millis(100);

/// Every answer lets a browser page of any origin read it (CORS), so the medkit web UI
/// connects from wherever it is served. Whoever reaches the server may read and clear anyway.
const CORS: (&str, &str) = ("Access-Control-Allow-Origin", "*");

/// Hand each request that comes to `listener` to `answer`, on a thread of its own.
pub(crate) fn serve(listener: &TcpListener, answer: impl Fn(Request) + Clone + Send + 'static) {
    let places = Arc::new(Places::default());
    for connection in listener.incoming() {
        let stream = match connection {
            Ok(stream) => stream,
            Err(error) => {
                log(Level::Warn, format_args!("a connection is not taken: {error}"));
                // While the process has no free file descriptor, the next try fails at once too.
                std::thread::sleep(ACCEPT_AGAIN);
                continue;
            }
        };
        let place = Place::wait(&places);
        let answer = answer.clone();
        let serving = std::thread::Builder::new().name("sovd-request".into()).spawn(move || {
            let _place = place;
            if let Some(request) = Request::read(stream) {
                answer(request);
            }
        });
        if let Err(error) = serving {
            log(Level::Warn, format_args!("no thread for a connection: {error}"));
        }
    }
}

/// How many connections are served now.
#[derive(Default)]
struct Places {
    taken: Mutex<usize>,
    freed: Condvar,
}

/// The place of a connection, one of [`MAX_CONNECTIONS`], free again once dropped.
struct Place(Arc<Places>);

impl Place {
    /// Wait for a free place.
    fn wait(places: &Arc<Places>) -> Self {
        let mut taken = places
            .freed
            .wait_while(locked(&places.taken), |taken| *taken >= MAX_CONNECTIONS)
            .unwrap_or_else(PoisonError::into_inner);
        *taken += 1;
        Self(Arc::clone(places))
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        *locked(&self.0.taken) -= 1;
        self.0.freed.notify_one();
    }
}

/// A request, and the client that waits for its answer. Its body, if any, is not read: no
/// route takes one.
pub(crate) struct Request {
    head: Head,
    stream: TcpStream,
}

impl Request {
    /// The request of a new connection, or `None` when no head came that can be read. A head
    /// that breaks the protocol is answered 400.
    fn read(stream: TcpStream) -> Option<Self> {
        let mut client = Timed::new(stream, HEAD_WITHIN);
        match read_head(&mut client) {
            Ok(head) => Some(Self { head, stream: client.stream }),
            Err(reason @ NoHead::Cut(_)) => {
                log(Level::Trace, format_args!("a connection gave no request: {reason}"));
                None
            }
            Err(reason) => {
                log(Level::Debug, format_args!("a request is refused, 400: {reason}"));
                finish(client.stream, &head(400, &[("Content-Length", "0")]));
                None
            }
        }
    }

    /// Such as `GET`.
    pub(crate) fn method(&self) -> &str {
        &self.head.method
    }

    /// The path and the query, as the client sent them.
    pub(crate) fn url(&self) -> &str {
        &self.head.url
    }

    /// The value of the header `name`, in any case, if it is there and is text.
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.head.header(name)
    }

    /// Send the whole answer and end the connection.
    pub(crate) fn respond(self, status: u16, body: &str, headers: &[(&str, &str)]) {
        let length = body.len().to_string();
        let mut headers = headers.to_vec();
        if status != 204 {
            headers.push(("Content-Length", &length));
        }
        let mut answer = head(status, &headers);
        if self.method() != "HEAD" {
            answer.push_str(body);
        }
        finish(self.stream, &answer);
    }

    /// Send the head of an answer that lasts until the connection ends, and give the writer of
    /// its body. A write the client leaves no room for fails after [`ANSWER_WITHIN`].
    pub(crate) fn stream(mut self, headers: &[(&str, &str)]) -> io::Result<impl Write + use<>> {
        self.stream.set_write_timeout(Some(ANSWER_WITHIN))?;
        self.stream.write_all(head(200, headers).as_bytes())?;
        Ok(self.stream)
    }
}

/// The head of an answer. Each connection serves one request, and the client is told so.
fn head(status: u16, headers: &[(&str, &str)]) -> String {
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        // The reason is for people and may be left out (RFC 9112, section 4).
        _ => "",
    };
    let mut head = format!("HTTP/1.1 {status} {reason}\r\n");
    for (name, value) in [CORS, ("Connection", "close")].iter().chain(headers) {
        head.extend([name, ": ", value, "\r\n"]);
    }
    head + "\r\n"
}

/// Send the last bytes of a connection and end it. What the client still sends, such as a
/// body, is read for [`REST_WITHIN`] and dropped: closing on unread bytes resets the
/// connection, and the client could lose its answer.
fn finish(stream: TcpStream, answer: &str) {
    let mut client = Timed::new(stream, ANSWER_WITHIN);
    let sent =
        client.write_all(answer.as_bytes()).and_then(|()| client.stream.shutdown(Shutdown::Write));
    if let Err(error) = sent {
        log(Level::Trace, format_args!("a reply was not sent, the client is gone: {error}"));
        return;
    }
    client.deadline = Instant::now() + REST_WITHIN;
    // The answer is out: how the client ends the connection changes nothing.
    let _ = io::copy(&mut client, &mut io::sink());
}

/// A connection on which every read and write fails after a deadline.
struct Timed {
    stream: TcpStream,
    deadline: Instant,
}

impl Timed {
    fn new(stream: TcpStream, within: Duration) -> Self {
        Self { stream, deadline: Instant::now() + within }
    }

    /// The time left as the timeout of a socket, which cannot be zero.
    fn left(&self) -> io::Result<Option<Duration>> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() { Err(io::ErrorKind::TimedOut.into()) } else { Ok(Some(left)) }
    }
}

impl Read for Timed {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(self.left()?)?;
        self.stream.read(bytes)
    }
}

impl Write for Timed {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(self.left()?)?;
        self.stream.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// The head of a request.
#[derive(Debug, PartialEq, Eq)]
struct Head {
    method: String,
    url: String,
    headers: Vec<(String, Vec<u8>)>,
}

impl Head {
    /// The head at the start of `bytes`, or `None` while it is not whole.
    fn parse(bytes: &[u8]) -> Result<Option<Self>, httparse::Error> {
        let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
        let mut request = httparse::Request::new(&mut headers);
        if request.parse(bytes)?.is_partial() {
            return Ok(None);
        }
        Ok(Some(Self {
            method: request.method.ok_or(httparse::Error::Token)?.to_owned(),
            url: request.path.ok_or(httparse::Error::Token)?.to_owned(),
            headers: request
                .headers
                .iter()
                .map(|header| (header.name.to_owned(), header.value.to_vec()))
                .collect(),
        }))
    }

    fn header(&self, name: &str) -> Option<&str> {
        let (_, value) = self.headers.iter().find(|(own, _)| own.eq_ignore_ascii_case(name))?;
        std::str::from_utf8(value).ok()
    }
}

/// Why a connection gave no request.
#[derive(Debug, PartialEq, Eq)]
enum NoHead {
    /// The client left, stalled or failed before the head was whole.
    Cut(io::ErrorKind),
    /// The head is longer than [`MAX_HEAD`].
    TooLong,
    /// The head is not HTTP/1.
    Malformed(httparse::Error),
}

impl fmt::Display for NoHead {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cut(kind) => write!(f, "{kind}"),
            Self::TooLong => write!(f, "its head is longer than {MAX_HEAD} bytes"),
            Self::Malformed(error) => write!(f, "{error}"),
        }
    }
}

/// Read from `client` until the head of a request is whole.
fn read_head(client: &mut impl Read) -> Result<Head, NoHead> {
    let mut bytes = Vec::new();
    let mut piece = [0; 1024];
    while bytes.len() < MAX_HEAD {
        let count = match client.read(&mut piece) {
            Ok(0) => return Err(NoHead::Cut(io::ErrorKind::UnexpectedEof)),
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(NoHead::Cut(error.kind())),
        };
        bytes.extend_from_slice(&piece[..count]);
        if let Some(head) = Head::parse(&bytes).map_err(NoHead::Malformed)? {
            return Ok(head);
        }
    }
    Err(NoHead::TooLong)
}

#[cfg(test)]
#[path = "http_tests.rs"]
mod tests;
