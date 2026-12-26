//! What fails in a node's report: the checks of its `~/state` (#819), the state its step
//! returned (#964), and the node itself.

use hypha_sdk::msgs::hypha_msgs::{NodeCheck, NodeState};

use crate::fault::{Failing, Severity};

/// A node whose `~/state` stayed away this long is silent, a fault: three missed reports.
const SILENT_AFTER_NANOS: i64 = 3_000_000_000;

/// The code of a node that is dead or silent.
pub(crate) const NODE_DEAD: &str = "NODE_DEAD";

/// The code of a node whose step returned `DEGRADED`. The reason is the message, never part of
/// the code, so a new text starts no new history.
const STATE: &str = "STATE";

/// The sources that fail in `state`: each check that is `ERROR` or `STALE` (an error) or
/// `WARN` (a warning), and the state `DEGRADED` unless a failed check says what is wrong, so
/// that one problem is not stored twice. A check never set and a node that waits are no faults:
/// each start passes through both.
#[must_use]
pub fn failing_of(state: &NodeState) -> Vec<Failing> {
    let mut failing: Vec<Failing> = state
        .checks
        .iter()
        .filter_map(|check| {
            let severity = match check.level {
                NodeCheck::ERROR | NodeCheck::STALE => Severity::Error,
                NodeCheck::WARN => Severity::Warn,
                _ => return None,
            };
            Some(Failing {
                code: format!("CHECK:{}", check.name),
                name: check.description.clone(),
                severity,
                message: check.message.clone(),
            })
        })
        .collect();
    let explained = failing.iter().any(|source| source.severity == Severity::Error);
    if state.state == NodeState::DEGRADED && !explained {
        failing.push(Failing {
            code: STATE.to_owned(),
            name: "The node can do its work".to_owned(),
            severity: Severity::Error,
            message: state.reason.clone(),
        });
    }
    failing
}

/// The fault of a node seen before that is now dead, or silent for `silent_nanos`.
#[must_use]
pub fn node_dead(alive: bool, silent_nanos: i64) -> Option<Failing> {
    let message = if !alive {
        "the process is not alive".to_owned()
    } else if silent_nanos > SILENT_AFTER_NANOS {
        format!("no report for {} s", silent_nanos / 1_000_000_000)
    } else {
        return None;
    };
    let name = "The node runs and reports its state".to_owned();
    Some(Failing { code: NODE_DEAD.to_owned(), name, severity: Severity::Error, message })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(name: &str, level: u8) -> NodeCheck {
        NodeCheck {
            name: name.into(),
            description: format!("d {name}"),
            level,
            message: "m".into(),
            ..NodeCheck::default()
        }
    }

    #[test]
    fn error_stale_and_warn_checks_fail_and_the_others_do_not() {
        let checks = [
            check("ok", NodeCheck::OK),
            check("warn", NodeCheck::WARN),
            check("error", NodeCheck::ERROR),
            check("stale", NodeCheck::STALE),
            check("not_set", NodeCheck::NOT_SET),
        ];
        let state = NodeState { checks: checks.to_vec(), ..NodeState::default() };
        let failing: Vec<_> =
            failing_of(&state).into_iter().map(|f| (f.code, f.severity, f.name)).collect();
        assert_eq!(
            failing,
            [
                ("CHECK:warn".into(), Severity::Warn, "d warn".into()),
                ("CHECK:error".into(), Severity::Error, "d error".into()),
                ("CHECK:stale".into(), Severity::Error, "d stale".into()),
            ]
        );
    }

    #[test]
    fn a_degraded_state_fails_with_its_reason_unless_a_failed_check_explains_it() {
        let codes = |state: u8, checks: Vec<NodeCheck>| -> Vec<(String, String)> {
            let state =
                NodeState { state, reason: "3 satellites".into(), checks, ..NodeState::default() };
            failing_of(&state).into_iter().map(|f| (f.code, f.message)).collect()
        };
        let own = ("STATE".to_owned(), "3 satellites".to_owned());
        let of = |name: &str| (format!("CHECK:{name}"), "m".to_owned());
        assert_eq!(codes(NodeState::DEGRADED, vec![]), std::slice::from_ref(&own));
        let warned = codes(NodeState::DEGRADED, vec![check("rate", NodeCheck::WARN)]);
        assert_eq!(warned, [of("rate"), own], "a warning does not explain it");
        for level in [NodeCheck::ERROR, NodeCheck::STALE] {
            assert_eq!(codes(NodeState::DEGRADED, vec![check("fix", level)]), [of("fix")]);
        }
        for state in [NodeState::READY, NodeState::WAITING] {
            assert!(codes(state, vec![]).is_empty(), "state {state} is no fault");
        }
    }

    #[test]
    fn a_node_is_dead_when_not_alive_or_silent() {
        assert_eq!(node_dead(true, SILENT_AFTER_NANOS), None);
        let silent = node_dead(true, 4_000_000_000).map(|f| f.message);
        assert_eq!(silent.as_deref(), Some("no report for 4 s"));
        let dead = node_dead(false, 0).map(|f| f.message);
        assert_eq!(dead.as_deref(), Some("the process is not alive"));
    }
}
