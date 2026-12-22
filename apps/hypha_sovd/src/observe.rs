//! What fails in a node's report: the checks of its `~/state` (#819), and the node itself.

use hypha_sdk::msgs::hypha_msgs::{NodeCheck, NodeState};

use crate::fault::{Failing, Severity};

/// A node whose `~/state` stayed away this long is silent, a fault: three missed reports.
pub(crate) const SILENT_AFTER_NANOS: i64 = 3_000_000_000;

/// The code of a node that is dead or silent.
pub(crate) const NODE_DEAD: &str = "NODE_DEAD";

/// The sources that fail in `state`: each check that is `ERROR` or `STALE` (an error) or
/// `WARN` (a warning). A check never set holds the node waiting and is no fault.
#[must_use]
pub fn failing_of(state: &NodeState) -> Vec<Failing> {
    state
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
        .collect()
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
    fn a_node_is_dead_when_not_alive_or_silent() {
        assert_eq!(node_dead(true, SILENT_AFTER_NANOS), None);
        let silent = node_dead(true, 4_000_000_000).map(|f| f.message);
        assert_eq!(silent.as_deref(), Some("no report for 4 s"));
        let dead = node_dead(false, 0).map(|f| f.message);
        assert_eq!(dead.as_deref(), Some("the process is not alive"));
    }
}
