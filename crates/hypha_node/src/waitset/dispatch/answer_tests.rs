//! The rules by which the run loop reads a callback's answer (#283): what it decides, and
//! what the node's counters keep. The table stays as it is while the answer's type changes.

use super::super::{HYPHA_ACTION_CONTINUE, HYPHA_ACTION_FAIL, HYPHA_ACTION_STOP};
use super::super::{HyphaCallbackResult, HyphaStatus, Progression};
use super::record_action;
use crate::node_health::ExecutionHealth;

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
    let decision = match record_action(running, &mut failure, 7, health.recorded(result)) {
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
