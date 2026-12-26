//! Helpers shared by the integration tests of this crate.

#[allow(dead_code, reason = "each test binary uses only some of the shared helpers")]
pub(crate) mod sealed_send;

/// The directory of the stream of `schema_hash` on `topic` in the domain of this process.
#[allow(dead_code, reason = "each test binary uses only some of the shared helpers")]
pub(crate) fn stream_directory(topic: &str, schema_hash: u64) -> std::path::PathBuf {
    let name = hypha_shm::stream_service_name(topic, schema_hash);
    let key = hypha_msgdef::md5::md5_hex(name.as_bytes());
    hypha_shm::domain::directory().expect("the domain").join("streams").join(key)
}

#[allow(dead_code, reason = "each test binary uses only some of the shared helpers")]
pub(crate) mod two_schemas;

/// The log capture of the unit tests: see the file.
#[allow(dead_code, reason = "each test binary uses only some of the shared helpers")]
#[path = "../../src/test_log.rs"]
pub(crate) mod test_log;

use core::time::Duration;

use hypha_core::port::dispatch::{AttachmentId, RunReport};
use hypha_shm::waitset::{Answer, Call, EventOutcome, Next, Progression, WaitSet};
use hypha_time::Time;

/// What a test answers in a run that [`drive`] makes.
#[allow(dead_code, reason = "each test binary uses only some of the shared helpers")]
pub(crate) trait Dispatcher {
    fn on_event(&mut self, attachment: AttachmentId) -> EventOutcome;

    fn on_timers(&mut self) -> Progression {
        Progression::Continue
    }

    fn on_tick(&mut self) -> Progression {
        Progression::Continue
    }

    fn next_deadline(&mut self, _now: Time) -> Option<Time> {
        None
    }
}

/// Run `waitset` on this thread for at most `limit` if it has one, each call answered by
/// `dispatcher`.
#[allow(dead_code, reason = "each test binary uses only some of the shared helpers")]
pub(crate) fn drive(
    waitset: &WaitSet,
    limit: Option<Duration>,
    dispatcher: &mut impl Dispatcher,
) -> RunReport {
    let mut run = waitset.start_run(limit);
    loop {
        let call = match run.next(waitset, |now| dispatcher.next_deadline(now)) {
            Next::Call(call) => call,
            Next::End(report) => return waitset.end_run(report),
        };
        let answer = match call {
            Call::Timers => Answer::Progress(dispatcher.on_timers()),
            Call::Event(attachment) => Answer::Event(dispatcher.on_event(attachment)),
            Call::Tick => Answer::Progress(dispatcher.on_tick()),
        };
        if let Some(report) = run.answer(answer) {
            return waitset.end_run(report);
        }
    }
}
