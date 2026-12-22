//! The server's shared state and its HTTP side: one thread that takes the requests, and one
//! per request until it is answered, at most [`MAX_ANSWERS`].

use std::collections::VecDeque;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use hypha_sdk::log::Level;

use crate::api::{self, Action, RequestError, View};
use crate::fault::{Change, Failing, Faults, Record, Severity, Stamp};
use crate::json::{Json, obj, s};
use crate::memory::{Header, Memory};
use crate::system::{App, Host};

/// Requests answered at once, fault streams included; one more waits until one of them ends.
const MAX_ANSWERS: usize = 64;
/// Fault streams open at once; one more is answered 503.
const MAX_STREAMS: usize = 4;
/// Events kept for a stream that resumes with `Last-Event-ID`.
const KEPT_EVENTS: usize = 64;
/// The longest a pass waits to be written.
const SAVE_WITHIN: Duration = Duration::from_secs(10);
/// A comment sent on a quiet stream, so that a dead client is found.
const KEEP_ALIVE: Duration = Duration::from_secs(15);
/// The app of the server's own faults.
pub const OWN_APP: &str = "hypha_sovd";
/// The code of a fault memory that cannot be read or written.
const MEMORY: &str = "FAULT_MEMORY";

/// What the bus side writes and the HTTP side reads.
pub struct State {
    /// The host.
    pub host: Host,
    /// Every app seen.
    pub apps: Vec<App>,
    /// The fault engine.
    pub faults: Faults,
    memory: Memory,
    header: Header,
    dirty: bool,
    saved_at: Instant,
    events: VecDeque<(u64, String)>,
    next_event: u64,
}

/// The state and the signal of a new event.
pub struct Shared {
    state: Mutex<State>,
    event: Condvar,
    /// How many requests are being answered.
    answers: Mutex<usize>,
    answered: Condvar,
    streams: AtomicUsize,
    /// Held by the request that reads a topic; the next one waits for it.
    reading: Mutex<()>,
    read: Mutex<ReadSlot>,
    read_done: Condvar,
}

/// One read of a topic at a time, asked by the HTTP side and answered by the bus side.
#[derive(Default)]
struct ReadSlot {
    /// Counts the reads asked, so that an answer to a read the HTTP side gave up is dropped.
    ticket: u64,
    asked: Option<String>,
    answer: Option<ReadAnswer>,
}

/// The answer to a read.
pub type ReadAnswer = Result<Json, RequestError>;

/// How long a technician waits for a topic's sample.
pub const READ_WAIT: Duration = Duration::from_millis(1500);

impl Shared {
    /// The server over `memory`, read at start; a boot of the host with a new `boot_id`
    /// counts one more boot.
    #[must_use]
    pub fn open(host: String, memory: Memory, boot_id: &str, at: Stamp) -> Arc<Self> {
        let loaded = memory.load();
        let mut header = loaded.header;
        if header.boot_id != boot_id {
            header.boot = header.boot.wrapping_add(1);
            boot_id.clone_into(&mut header.boot_id);
        }
        let faults = Faults::restore(loaded.records, header.lost);
        let state = State {
            host: Host { name: host, ..Host::default() },
            apps: Vec::new(),
            faults,
            memory,
            header,
            dirty: true,
            saved_at: Instant::now(),
            events: VecDeque::new(),
            next_event: 1,
        };
        let shared = Arc::new(Self {
            state: Mutex::new(state),
            event: Condvar::new(),
            answers: Mutex::new(0),
            answered: Condvar::new(),
            streams: AtomicUsize::new(0),
            reading: Mutex::new(()),
            read: Mutex::new(ReadSlot::default()),
            read_done: Condvar::new(),
        });
        if let Some(problem) = loaded.problem {
            let mut state = shared.lock();
            let at = Stamp { boot: state.header.boot, ..at };
            let changes = state.faults.confirm(OWN_APP, &memory_fault(problem), at);
            shared.apply(&mut state, changes, at);
        }
        shared
    }

    /// The state, locked.
    pub fn lock(&self) -> MutexGuard<'_, State> {
        locked(&self.state)
    }

    /// The read a technician asked for, taken by the bus side: its ticket and its topic.
    pub fn take_read(&self) -> Option<(u64, String)> {
        let mut slot = locked(&self.read);
        slot.asked.take().map(|topic| (slot.ticket, topic))
    }

    /// The bus side's answer to the read it took with `ticket`. An answer to a read the HTTP
    /// side gave up is dropped, so it never answers the read asked after it.
    pub fn answer_read(&self, ticket: u64, answer: ReadAnswer) {
        let mut slot = locked(&self.read);
        if slot.ticket == ticket {
            slot.answer = Some(answer);
            self.read_done.notify_all();
        }
    }

    /// Ask the bus side for the next sample of `topic` and wait for it, after the reads
    /// asked before.
    fn ask_read(&self, topic: String) -> ReadAnswer {
        let _turn = locked(&self.reading);
        let mut slot = locked(&self.read);
        slot.ticket += 1;
        slot.answer = None;
        slot.asked = Some(topic);
        let (mut slot, _) = self
            .read_done
            .wait_timeout_while(slot, READ_WAIT * 2, |slot| slot.answer.is_none())
            .unwrap_or_else(PoisonError::into_inner);
        slot.asked = None;
        slot.answer.take().unwrap_or_else(|| {
            Err(RequestError::Unavailable("the bus side did not answer".to_owned()))
        })
    }

    /// The boot number of this start.
    pub fn boot(&self) -> u32 {
        self.lock().header.boot
    }

    /// One report of `app` at `at`, with every source of it that fails now: judge it and
    /// record what changed. A fault that still fails moved its last time and message, which
    /// are written when due, as a pass is.
    pub fn report(&self, state: &mut State, app: &str, failing: &[Failing], at: Stamp) {
        let changes = state.faults.report(app, failing, at);
        state.dirty |= state.faults.records().any(|record| record.app == app && record.active);
        self.apply(state, changes, at);
    }

    /// Record `changes` as stream events, and write the memory now when one is urgent.
    fn apply(&self, state: &mut State, changes: Vec<Change>, at: Stamp) {
        if changes.is_empty() {
            return;
        }
        let urgent = changes.iter().any(Change::is_urgent);
        push_events(state, changes, at);
        state.dirty = true;
        if urgent {
            self.save(state, at);
        }
        self.event.notify_all();
    }

    /// Write the memory when a pass waited [`SAVE_WITHIN`], or at once with `now`.
    pub fn save_due(&self, state: &mut State, now: bool, at: Stamp) {
        if state.dirty && (now || state.saved_at.elapsed() >= SAVE_WITHIN) {
            self.save(state, at);
        }
    }

    /// Write the memory. A write that fails is a fault of the server's own, which passes at
    /// the next write that succeeds; that pass is written when due, as any other.
    fn save(&self, state: &mut State, at: Stamp) {
        state.header.generation += 1;
        state.header.lost = state.faults.lost();
        state.saved_at = Instant::now();
        let changes = match state.memory.save(&state.header, state.faults.records()) {
            Ok(()) => {
                log(
                    Level::Debug,
                    format_args!(
                        "the fault memory is written: generation {}, {} records",
                        state.header.generation,
                        state.faults.records().count()
                    ),
                );
                let passed = state.faults.report(OWN_APP, &[], at);
                state.dirty = !passed.is_empty();
                passed
            }
            Err(error) => {
                log(Level::Error, format_args!("the fault memory cannot be written: {error}"));
                let standing = |r: &Record| r.app == OWN_APP && r.code == MEMORY && r.active;
                if state.faults.records().any(standing) {
                    return;
                }
                let fault = memory_fault(format!("cannot be written: {error}"));
                state.faults.confirm(OWN_APP, &fault, at)
            }
        };
        push_events(state, changes, at);
        self.event.notify_all();
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One line in the node's log.
pub fn log(level: Level, line: std::fmt::Arguments<'_>) {
    hypha_sdk::log::report(OWN_APP, level, line);
}

/// Record `changes` as stream events, keeping the last [`KEPT_EVENTS`].
fn push_events(state: &mut State, changes: Vec<Change>, at: Stamp) {
    for change in changes {
        let (kind, level, record) = match &change {
            Change::Confirmed(record) => ("fault_confirmed", Level::Warn, record),
            Change::Passed(record) => ("fault_updated", Level::Info, record),
            Change::Cleared(record) => ("fault_cleared", Level::Info, record),
        };
        let Record { app, code, message, .. } = record;
        log(level, format_args!("{kind}: {app} {code}: {message}"));
        let event = obj([
            ("event_type", s(kind)),
            ("fault", api::fault_item(record)),
            ("timestamp", Json::Seconds(at.utc_nanos)),
        ]);
        let id = state.next_event;
        state.next_event += 1;
        state.events.push_back((id, format!("id: {id}\nevent: {kind}\ndata: {event}\n\n")));
        if state.events.len() > KEPT_EVENTS {
            state.events.pop_front();
        }
    }
}

fn memory_fault(message: String) -> Failing {
    let name = "The fault memory is read and written".to_owned();
    Failing { code: MEMORY.into(), name, severity: Severity::Error, message }
}

/// Every answer lets a browser page of any origin read it (CORS), so the medkit web UI
/// connects from wherever it is served. Whoever reaches the server may read and clear anyway.
const CORS: (&str, &str) = ("Access-Control-Allow-Origin", "*");

/// The head of an answer. Every answer asks the client to close its connection: `tiny_http`
/// gives a thread to a connection until it is closed, and of several that open at once it can
/// leave one to wait for the thread of another (#987). It drops this header from a
/// `tiny_http::Response`, so the server writes its answers itself.
fn head(status: u16, headers: &[(&str, &str)]) -> String {
    let reason = tiny_http::StatusCode(status).default_reason_phrase();
    let mut head = format!("HTTP/1.1 {status} {reason}\r\n");
    for (name, value) in [CORS, ("Connection", "close")].iter().chain(headers) {
        head.extend([name, ": ", value, "\r\n"]);
    }
    head + "\r\n"
}

fn respond(request: tiny_http::Request, status: u16, body: &str, headers: &[(&str, &str)]) {
    let length = body.len().to_string();
    let mut headers = headers.to_vec();
    if status != 204 {
        headers.push(("Content-Length", &length));
    }
    let mut answer = head(status, &headers);
    if *request.method() != tiny_http::Method::Head {
        answer.push_str(body);
    }
    let mut writer = request.into_writer();
    if let Err(error) = writer.write_all(answer.as_bytes()).and_then(|()| writer.flush()) {
        log(Level::Trace, format_args!("a reply was not sent, the client is gone: {error}"));
    }
}

/// The answer to a browser's preflight: any page may send what it asks to. The server refuses
/// every `PUT` and `POST`; they are allowed here so that the page can show the reason.
fn preflight(request: tiny_http::Request) {
    let asked = request
        .headers()
        .iter()
        .find(|h| h.field.equiv("Access-Control-Request-Headers"))
        .map_or_else(|| "*".to_owned(), |h| h.value.as_str().to_owned());
    let headers = [
        ("Access-Control-Allow-Methods", "GET, PUT, POST, DELETE, OPTIONS"),
        ("Access-Control-Allow-Headers", asked.as_str()),
        ("Access-Control-Max-Age", "600"),
    ];
    respond(request, 204, "", &headers);
}

/// Leave to answer one request, one of [`MAX_ANSWERS`], given back once dropped.
struct Leave(Arc<Shared>);

impl Leave {
    /// Wait until fewer than [`MAX_ANSWERS`] requests are being answered.
    fn wait(shared: &Arc<Shared>) -> Self {
        let mut answers = shared
            .answered
            .wait_while(locked(&shared.answers), |answers| *answers >= MAX_ANSWERS)
            .unwrap_or_else(PoisonError::into_inner);
        *answers += 1;
        Self(Arc::clone(shared))
    }
}

impl Drop for Leave {
    fn drop(&mut self) {
        *locked(&self.0.answers) -= 1;
        self.0.answered.notify_one();
    }
}

/// Answer requests on `server` until it is unblocked; `stamp` reads the time of a clear.
///
/// Each request gets a thread of its own, because an answer can wait for its client without
/// end: `tiny_http` reads the rest of an announced body first, sends an answer only after the
/// earlier ones of its connection, and has no timeout. So a client that stalls holds only
/// itself (#991).
pub fn serve(server: &tiny_http::Server, shared: &Arc<Shared>, stamp: fn(u32) -> Stamp) {
    for request in server.incoming_requests() {
        let leave = Leave::wait(shared);
        let answering = std::thread::Builder::new()
            .name("sovd-request".into())
            .spawn(move || answer(request, &leave.0, stamp));
        if let Err(error) = answering {
            log(Level::Warn, format_args!("no thread for a request: {error}"));
        }
    }
}

/// Answer one request; a fault stream returns once its client is gone.
fn answer(request: tiny_http::Request, shared: &Shared, stamp: fn(u32) -> Stamp) {
    let method = request.method().as_str().to_owned();
    let url = request.url().to_owned();
    if method == "OPTIONS" {
        log(Level::Trace, format_args!("{method} {url}: 204"));
        return preflight(request);
    }
    let action = {
        let state = shared.lock();
        let view = View { host: &state.host, apps: &state.apps, faults: &state.faults };
        api::route(&method, &url, &view)
    };
    // A clear and a topic read change or use the bus: they show without being asked for.
    let acts = matches!(action, Action::Clear { .. } | Action::Read(_));
    let (status, body) = match action {
        Action::Reply(status, body) => (status, body),
        Action::Clear { app, code } => {
            let mut state = shared.lock();
            let at = stamp(state.header.boot);
            let changes = state.faults.clear(app.as_deref(), code.as_deref());
            shared.apply(&mut state, changes, at);
            (204, None)
        }
        Action::Stream => return open_stream(request, shared),
        Action::Read(topic) => {
            let (status, body) =
                shared.ask_read(topic).map_or_else(RequestError::answer, |body| (200, body));
            (status, Some(body))
        }
    };
    log(reply_level(status, acts), format_args!("{method} {url}: {status}"));
    let body = body.map(|json| json.to_string()).unwrap_or_default();
    respond(request, status, &body, &[("Content-Type", "application/json")]);
}

/// The level of a reply's line: a failure of the server warns, a request it refused and one
/// that `acts` show by default, and a plain read shows at `trace` only, for a screen polls.
fn reply_level(status: u16, acts: bool) -> Level {
    match status {
        400..=499 | 501 => Level::Debug,
        // Only a read of a topic can fail so; else it is a resource not offered yet.
        503 if !acts => Level::Debug,
        500.. => Level::Warn,
        _ if acts => Level::Info,
        _ => Level::Trace,
    }
}

/// One of the [`MAX_STREAMS`] places for a fault stream, free again once dropped.
struct Place<'a>(&'a AtomicUsize);

impl<'a> Place<'a> {
    /// A free place among `streams`, and how many are taken with it.
    fn take(streams: &'a AtomicUsize) -> Option<(Self, usize)> {
        let one_more = |open: usize| (open < MAX_STREAMS).then_some(open + 1);
        let before = streams.fetch_update(Ordering::AcqRel, Ordering::Acquire, one_more).ok()?;
        Some((Self(streams), before + 1))
    }
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Stream the faults until the client is gone, or answer 503 when [`MAX_STREAMS`] are open.
fn open_stream(request: tiny_http::Request, shared: &Shared) {
    let Some((place, open)) = Place::take(&shared.streams) else {
        log(Level::Warn, format_args!("a fault stream is refused: {MAX_STREAMS} are open"));
        let error = RequestError::Unavailable("too many fault streams".to_owned());
        let (status, body) = error.answer();
        return respond(
            request,
            status,
            &body.to_string(),
            &[("Content-Type", "application/json")],
        );
    };
    let after = request
        .headers()
        .iter()
        .find(|h| h.field.equiv("Last-Event-ID"))
        .and_then(|h| h.value.as_str().trim().parse::<u64>().ok());
    let mut writer = request.into_writer();
    let head = head(
        200,
        &[
            ("Content-Type", "text/event-stream"),
            ("Cache-Control", "no-cache"),
            ("X-Accel-Buffering", "no"),
        ],
    );
    log(Level::Info, format_args!("a fault stream opened: {open} of {MAX_STREAMS}"));
    if writer.write_all(head.as_bytes()).and_then(|()| writer.flush()).is_ok() {
        stream(&mut writer, shared, after);
    }
    drop(place);
    let open = shared.streams.load(Ordering::Acquire);
    log(Level::Info, format_args!("a fault stream closed: {open} of {MAX_STREAMS} open"));
}

/// Write each event after `after` (the next new one when `None`) until the client is gone.
/// An id this start has not given yet is of an earlier start of the server, whose events
/// are gone: that client gets every kept event.
fn stream(writer: &mut dyn Write, shared: &Shared, after: Option<u64>) {
    let newest = shared.lock().next_event.saturating_sub(1);
    let mut last = after.map_or(newest, |after| if after > newest { 0 } else { after });
    loop {
        let frames: Vec<(u64, String)> = {
            let state = shared.lock();
            let (state, _) = shared
                .event
                .wait_timeout_while(state, KEEP_ALIVE, |state| state.next_event <= last + 1)
                .unwrap_or_else(PoisonError::into_inner);
            state.events.iter().filter(|(id, _)| *id > last).cloned().collect()
        };
        let text: String = if frames.is_empty() {
            ": keep-alive\n\n".to_owned()
        } else {
            frames.iter().map(|(_, frame)| frame.as_str()).collect()
        };
        if let Some((id, _)) = frames.last() {
            last = *id;
        }
        if writer.write_all(text.as_bytes()).and_then(|()| writer.flush()).is_err() {
            return;
        }
    }
}

#[cfg(test)]
#[path = "server_tests.rs"]
mod tests;
