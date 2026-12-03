//! The rules by which the run loop reads a callback's answer (#283): what it decides, and
//! what the node's counters keep. The C answer is read into a [`CallbackAction`] where a C
//! callback returns; the table stayed as it was when the answer got that type.

use super::super::{HYPHA_ACTION_CONTINUE, HYPHA_ACTION_FAIL, HYPHA_ACTION_STOP};
use super::super::{HyphaCallbackResult, HyphaStatus, Progression};
use super::{Subject, record_action};
use crate::node_state::ExecutionHealth;
use crate::status::CallbackAction;

/// What the run loop makes of one answer.
#[derive(Debug, PartialEq, Eq)]
enum Read {
    Continue,
    Stop,
    Fail(HyphaStatus),
}

/// The decision for `result` while the node runs or not, and the status the counters keep
/// when the answer counts as a failed callback.
fn read(result: HyphaCallbackResult, running: bool) -> (Read, Option<HyphaStatus>) {
    let health = ExecutionHealth::default();
    let mut failure = None;
    let decision = match record_action(
        running,
        &mut failure,
        7,
        health.recorded(CallbackAction::from(result)),
    ) {
        Progression::Continue => Read::Continue,
        Progression::Stop => Read::Stop,
        Progression::Fail(_) => Read::Fail(failure.map_or(HyphaStatus::Ok, |(_, status)| status)),
    };
    let (_, failed, _) = health.callback_counts();
    let mut last = 0;
    health.emit_metrics(&mut |name, value| {
        if name == "node.last_callback_status" {
            last = i32::try_from(value).unwrap_or(-1);
        }
    });
    (decision, (failed > 0).then(|| HyphaStatus::from_i32(last)))
}

#[test]
fn an_answer_decides_the_run_and_a_nonzero_status_is_counted_whatever_the_action() {
    let answer = |action, status| HyphaCallbackResult { action, status };
    let invalid = HyphaStatus::InvalidState as i32;
    let unknown_action = 77;
    let unknown_status = 999;
    let cases = [
        (answer(HYPHA_ACTION_CONTINUE, 0), true, Read::Continue, None),
        (
            answer(HYPHA_ACTION_CONTINUE, invalid),
            true,
            Read::Continue,
            Some(HyphaStatus::InvalidState),
        ),
        (answer(HYPHA_ACTION_STOP, 0), true, Read::Stop, None),
        (answer(HYPHA_ACTION_STOP, invalid), true, Read::Stop, Some(HyphaStatus::InvalidState)),
        // A failure the callback did not qualify is still a failure.
        (
            answer(HYPHA_ACTION_FAIL, 0),
            true,
            Read::Fail(HyphaStatus::Backend),
            Some(HyphaStatus::Backend),
        ),
        (
            answer(HYPHA_ACTION_FAIL, invalid),
            true,
            Read::Fail(HyphaStatus::InvalidState),
            Some(HyphaStatus::InvalidState),
        ),
        // An unknown action continues; an unknown status is a backend failure.
        (answer(unknown_action, 0), true, Read::Continue, None),
        (answer(unknown_action, unknown_status), true, Read::Continue, Some(HyphaStatus::Backend)),
        (
            answer(HYPHA_ACTION_FAIL, unknown_status),
            true,
            Read::Fail(HyphaStatus::Backend),
            Some(HyphaStatus::Backend),
        ),
        // A node asked to stop ends the run on any answer that would continue it.
        (answer(HYPHA_ACTION_CONTINUE, 0), false, Read::Stop, None),
        (answer(unknown_action, invalid), false, Read::Stop, Some(HyphaStatus::InvalidState)),
        (
            answer(HYPHA_ACTION_FAIL, invalid),
            false,
            Read::Fail(HyphaStatus::InvalidState),
            Some(HyphaStatus::InvalidState),
        ),
    ];
    for (result, running, decision, kept) in cases {
        assert_eq!(read(result, running), (decision, kept), "{result:?}, running {running}");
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
    #[cfg(feature = "services")]
    assert_eq!(Subject::Service("/reset").to_string(), "service '/reset'");
}
