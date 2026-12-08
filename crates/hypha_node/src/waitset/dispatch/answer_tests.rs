//! The rules by which the run loop reads a callback's answer (#283): what it decides. The C answer is read into a [`CallbackAction`] where a C
//! callback returns; the table stayed as it was when the answer got that type.

use super::super::{HYPHA_ACTION_CONTINUE, HYPHA_ACTION_FAIL, HYPHA_ACTION_STOP};
use super::super::{HyphaCallbackResult, HyphaStatus, Progression};
use super::{Subject, record_action};
use crate::status::CallbackAction;
use hypha_core::port::PortError;

/// What the run loop makes of one answer.
#[derive(Debug, PartialEq, Eq)]
enum Read {
    Continue,
    Stop,
    Fail(HyphaStatus),
}

/// The decision for `result` while the node runs or not.
fn read(result: HyphaCallbackResult, running: bool) -> Read {
    match record_action(running, 7, CallbackAction::from(result)) {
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
    let answer = |action, status| HyphaCallbackResult { action, status };
    let invalid = HyphaStatus::InvalidState as i32;
    let unknown_action = 77;
    let unknown_status = 999;
    let cases = [
        (answer(HYPHA_ACTION_CONTINUE, 0), true, Read::Continue),
        (answer(HYPHA_ACTION_CONTINUE, invalid), true, Read::Continue),
        (answer(HYPHA_ACTION_STOP, 0), true, Read::Stop),
        (answer(HYPHA_ACTION_STOP, invalid), true, Read::Stop),
        // A failure the callback did not qualify is still a failure.
        (answer(HYPHA_ACTION_FAIL, 0), true, Read::Fail(HyphaStatus::Backend)),
        (answer(HYPHA_ACTION_FAIL, invalid), true, Read::Fail(HyphaStatus::InvalidState)),
        // An unknown action continues; a status that is no status value fails the run.
        (answer(unknown_action, 0), true, Read::Continue),
        (answer(unknown_action, unknown_status), true, Read::Fail(HyphaStatus::InvalidArgument)),
        (
            answer(HYPHA_ACTION_CONTINUE, unknown_status),
            true,
            Read::Fail(HyphaStatus::InvalidArgument),
        ),
        (answer(HYPHA_ACTION_FAIL, unknown_status), true, Read::Fail(HyphaStatus::InvalidArgument)),
        // A node asked to stop ends the run on any answer that would continue it.
        (answer(HYPHA_ACTION_CONTINUE, 0), false, Read::Stop),
        (answer(unknown_action, invalid), false, Read::Stop),
        (answer(HYPHA_ACTION_FAIL, invalid), false, Read::Fail(HyphaStatus::InvalidState)),
    ];
    for (result, running, decision) in cases {
        assert_eq!(read(result, running), decision, "{result:?}, running {running}");
    }
}

/// A C step refuses an action it does not know, where a callback continues; and every
/// answer reads back from the C answer it becomes (`cycle_tick`).
#[test]
fn a_step_refuses_an_unknown_action_and_every_answer_round_trips_through_c() {
    use crate::status::Error;
    let answer = |action, status| HyphaCallbackResult { action, status };
    assert_eq!(
        CallbackAction::of_step(answer(77, 0)),
        CallbackAction::Fail(Error::InvalidArgument)
    );
    assert_eq!(CallbackAction::from(answer(77, 0)), CallbackAction::Continue);
    assert_eq!(CallbackAction::of_step(answer(HYPHA_ACTION_STOP, 0)), CallbackAction::Stop);
    let every = [
        CallbackAction::Continue,
        CallbackAction::ContinueAfter(Error::Timeout),
        CallbackAction::Stop,
        CallbackAction::StopAfter(Error::Timeout),
        CallbackAction::Fail(Error::Backend),
    ];
    for action in every {
        assert_eq!(CallbackAction::from(HyphaCallbackResult::from(action)), action, "{action:?}");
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
