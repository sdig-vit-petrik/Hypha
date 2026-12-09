//! The rules by which the run loop reads the answer of a work item (#283): what it decides.

use super::super::{HyphaStatus, Progression};
use super::{Subject, record_action};
use crate::status::{CallbackAction, Error};
use hypha_core::port::PortError;

/// What the run loop makes of one answer.
#[derive(Debug, PartialEq, Eq)]
enum Read {
    Continue,
    Stop,
    Fail(HyphaStatus),
}

/// The decision for `answer` while the node runs or not.
fn read(answer: CallbackAction, running: bool) -> Read {
    match record_action(running, 7, answer) {
        Progression::Continue => Read::Continue,
        Progression::Stop => Read::Stop,
        Progression::Fail(PortError::Callback { status, .. }) => {
            Read::Fail(HyphaStatus::from_i32(status))
        }
        Progression::Fail(_) => Read::Fail(HyphaStatus::Ok),
    }
}

#[test]
fn an_answer_decides_the_run() {
    let timeout = Error::Timeout;
    let cases = [
        (CallbackAction::Continue, true, Read::Continue),
        (CallbackAction::ContinueAfter(timeout), true, Read::Continue),
        (CallbackAction::Stop, true, Read::Stop),
        (CallbackAction::StopAfter(timeout), true, Read::Stop),
        (CallbackAction::Fail(timeout), true, Read::Fail(HyphaStatus::Timeout)),
        // A node asked to stop ends the run on any answer that would continue it.
        (CallbackAction::Continue, false, Read::Stop),
        (CallbackAction::ContinueAfter(timeout), false, Read::Stop),
        (CallbackAction::Fail(timeout), false, Read::Fail(HyphaStatus::Timeout)),
    ];
    for (answer, running, decision) in cases {
        assert_eq!(read(answer, running), decision, "{answer:?}, running {running}");
    }
}

/// Only a clean continue authorizes a step to send its outputs (FSR-38).
#[test]
fn only_a_clean_continue_sends_outputs() {
    let every = [
        CallbackAction::Continue,
        CallbackAction::ContinueAfter(Error::Timeout),
        CallbackAction::Stop,
        CallbackAction::StopAfter(Error::Timeout),
        CallbackAction::Fail(Error::Backend),
    ];
    for action in every {
        assert_eq!(action.sends_outputs(), action == CallbackAction::Continue, "{action:?}");
    }
}

#[test]
fn a_slow_callback_is_named_by_its_topic_its_timer_period_or_its_cycle() {
    assert_eq!(
        Subject::Topic("/sensing/lidar/points").to_string(),
        "topic '/sensing/lidar/points'"
    );
    assert_eq!(Subject::Timer(100_000_000).to_string(), "timer 100 ms");
    assert_eq!(Subject::Timer(2_500_000).to_string(), "timer 2.5 ms");
    assert_eq!(Subject::Cycle("ekf").to_string(), "cycle 'ekf'");
}
