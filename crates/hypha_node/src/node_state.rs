//! What a node reports about itself: its state.
//!
//! A required input that is wired to a topic counts. The node is `WAITING` while a
//! counted binding that never arrived is not ok, else `DEGRADED` while any counted
//! binding is not ok, else `INPUTS_USABLE`. Bindings of one stream (one topic, type and
//! MD5) give one input with the worst verdict; two schemas of one topic are two inputs.
//! A check the application reports (`node_checks`) at `ERROR` or `STALE` counts as a
//! counted binding that is not ok: the node is `DEGRADED`, or `WAITING` when an input never
//! arrived. A `WARN` check shows in the state and changes nothing else. Reading the state
//! has no side effect, and needs neither the `WaitSet` slot (it may be lent to a Rust owner)
//! nor a step: the node lists the snapshots of its cycles. An input whose cycle the node
//! cannot read is an error (`InvalidState`), never a verdict.

use hypha_core::introspection::{EndpointRow, InputBindingRow, InputRole};
use hypha_cycle::ExecutionCounters;
use hypha_msgs::hypha_msgs::{NodeCheck, NodeState, RequiredInput};

use crate::cycle::InputCounts;
use crate::cycle::{
    HYPHA_CYCLE_VERDICT_STALE, HYPHA_CYCLE_VERDICT_USABLE, HYPHA_FAULT_STAGNANT,
    HyphaCycleBindingView,
};
use crate::node::HyphaNode;
use crate::status::{CallbackAction, Error};

/// The counters behind the `node.*` metrics; `transport.*` is process-wide.
///
/// The node owns them; each `WaitSet` holds a shared reference from its creation.
#[derive(Debug, Default)]
pub(crate) struct ExecutionHealth {
    counters: ExecutionCounters,
}

impl ExecutionHealth {
    /// Count one callback answer and return it unchanged.
    ///
    /// An answer that reports a failure counts as a failed callback, whatever the run
    /// does next ([`CallbackAction::failure`]).
    pub(crate) fn recorded(&self, answer: CallbackAction) -> CallbackAction {
        let failure = answer.failure();
        let status = failure.map_or(0, |error| error as i32);
        self.counters.record_callback(status, failure.is_some(), status);
        answer
    }

    pub(crate) fn add_slow_callbacks(&self, count: u64) {
        self.counters.add_slow_callbacks(count);
    }

    /// Record the end of one dispatch sweep at the current framework time.
    pub(crate) fn record_sweep_end(&self) {
        let now = u64::try_from(hypha_time::now().nanos()).unwrap_or(0);
        self.counters.record_sweep_end(now);
    }

    /// Emit the `node.*` metrics, in the order the metrics ABI documents.
    pub(crate) fn emit_metrics(&self, emit: &mut dyn FnMut(&str, u64)) {
        let snapshot = self.counters.snapshot();
        emit("node.callbacks_invoked", snapshot.callbacks_invoked);
        emit("node.callback_failures", snapshot.callback_failures);
        emit("node.slow_callbacks", snapshot.slow_callbacks);
        emit("node.sweeps", snapshot.sweeps);
        emit("node.last_sweep_end_nanos", snapshot.last_sweep_end_nanos);
        emit(
            "node.last_callback_status",
            u64::try_from(snapshot.last_callback_status).unwrap_or(0),
        );
        emit("node.is_sim_time", u64::from(hypha_time::is_sim_time()));
        emit("transport.failed_notifications", crate::backend::failed_notifications());
    }
}

/// The `RequiredInput` verdict of one capture verdict.
fn verdict_code(capture_verdict: u32) -> u8 {
    match capture_verdict {
        HYPHA_CYCLE_VERDICT_USABLE => RequiredInput::USABLE,
        HYPHA_CYCLE_VERDICT_STALE => RequiredInput::STALE,
        _ => RequiredInput::NEVER_ARRIVED,
    }
}

/// A larger value is a worse verdict.
fn severity(verdict: u8) -> u8 {
    match verdict {
        RequiredInput::NEVER_ARRIVED => 2,
        RequiredInput::STALE => 1,
        _ => 0,
    }
}

/// One counted binding at its cycle's last capture.
#[derive(Debug, Clone, Default, PartialEq)]
struct Judged {
    topic: String,
    /// The message type of the binding's subscriber.
    data_type: String,
    /// The MD5 of the binding's subscriber.
    md5: String,
    /// The `RequiredInput` verdict.
    verdict: u8,
    ok: bool,
    /// The age the verdict compared with the limit.
    age_nanos: u64,
    stagnant: bool,
    /// Samples the binding never delivered.
    dropped: u64,
    /// The frames its subscriber refused.
    rejected: u64,
    /// The samples a port of its source could not decode.
    undecodable: u64,
}

/// Whether a check says the node cannot do its work: `ERROR`, and `STALE` (a check that
/// cannot say is not one that passed). A level this code does not know is a fault too.
fn blocks_readiness(check: &NodeCheck) -> bool {
    !matches!(check.level, NodeCheck::OK | NodeCheck::WARN)
}

/// The state that the judged bindings and the application's checks imply for `node`. A
/// stream's row takes the verdict and age of its worst binding.
fn state_of(node: &str, judged: &[Judged], checks: Vec<NodeCheck>) -> NodeState {
    let mut inputs: Vec<RequiredInput> = Vec::new();
    let mut waiting = false;
    let mut degraded = checks.iter().any(blocks_readiness);
    for binding in judged {
        if !binding.ok {
            degraded = true;
            waiting |= binding.verdict == RequiredInput::NEVER_ARRIVED;
        }
        let row_of_stream = |input: &&mut RequiredInput| {
            input.topic == binding.topic
                && input.data_type == binding.data_type
                && input.md5 == binding.md5
        };
        match inputs.iter_mut().find(row_of_stream) {
            Some(known) => {
                if severity(binding.verdict) > severity(known.verdict) {
                    known.verdict = binding.verdict;
                    known.age_nanos = binding.age_nanos;
                }
                known.stagnant |= binding.stagnant;
                known.dropped = known.dropped.wrapping_add(binding.dropped);
                known.rejected = known.rejected.max(binding.rejected);
                known.undecodable = known.undecodable.max(binding.undecodable);
            }
            None => {
                inputs.push(RequiredInput {
                    topic: binding.topic.clone(),
                    data_type: binding.data_type.clone(),
                    md5: binding.md5.clone(),
                    verdict: binding.verdict,
                    age_nanos: binding.age_nanos,
                    stagnant: binding.stagnant,
                    dropped: binding.dropped,
                    rejected: binding.rejected,
                    undecodable: binding.undecodable,
                });
            }
        }
    }
    let state = if waiting {
        NodeState::WAITING
    } else if degraded {
        NodeState::DEGRADED
    } else {
        NodeState::INPUTS_USABLE
    };
    NodeState { node: node.to_owned(), state, inputs, checks, ..NodeState::default() }
}

fn judged_from(
    row: &InputBindingRow,
    subscriber: &EndpointRow,
    view: &HyphaCycleBindingView,
    counts: InputCounts,
) -> Judged {
    let faults = view.supervision.faults;
    let health = &view.health;
    Judged {
        topic: row.topic.clone(),
        data_type: subscriber.data_type.clone(),
        md5: subscriber.md5.clone(),
        verdict: verdict_code(health.capture.verdict),
        ok: view.ok != 0,
        age_nanos: view.age_nanos,
        stagnant: faults & HYPHA_FAULT_STAGNANT != 0,
        dropped: health.overrun_total.wrapping_add(health.work_limit_drops_total),
        rejected: counts.rejected,
        undecodable: counts.undecodable,
    }
}

/// The judgement of every required, wired binding at its cycle's last capture. A cycle
/// that has not stepped yet reports its bindings as never arrived. A binding whose cycle the
/// node does not list cannot be read, which no verdict may stand for: `InvalidState`, with
/// the binding as its reason.
fn judge(
    node: &HyphaNode,
    bindings: &[InputBindingRow],
    subscribers: &[EndpointRow],
) -> Result<Vec<Judged>, Error> {
    let view_of = |row: &InputBindingRow, subscriber: &EndpointRow| -> Option<Judged> {
        let cycle = node.cycle_list.find(&row.cycle)?;
        let last_step = crate::locked(&cycle.last_step);
        let index = hypha_cycle::widen(row.index);
        let view = last_step.bindings.get(index)?;
        let source = last_step.input_counts.get(index).copied().unwrap_or_default();
        Some(judged_from(row, subscriber, view, source))
    };
    let mut judged = Vec::new();
    for row in bindings {
        if row.role != InputRole::Required {
            continue;
        }
        let Some(id) = row.subscriber else { continue };
        let unknown = EndpointRow::new(row.topic.clone(), "");
        let subscriber = subscribers.iter().find(|endpoint| endpoint.id == id).unwrap_or(&unknown);
        let binding = view_of(row, subscriber).ok_or_else(|| {
            let reason = format!(
                "the state of input {} of cycle '{}' (topic {}) cannot be read",
                row.index, row.cycle, row.topic
            );
            crate::last_error::refuse(Error::InvalidState, &reason)
        })?;
        judged.push(binding);
    }
    Ok(judged)
}

/// The `~/state` message of `node` now: the input verdicts of its cycles, the checks of its
/// application and the log engine's losses.
///
/// # Errors
/// `InvalidState` when the state of a required input cannot be read: the node does not
/// list the cycle of a binding it reports, or the cycle has no view of it. The reason is
/// the last error. No verdict is made up for such an input.
pub fn node_state(node: &HyphaNode) -> Result<NodeState, Error> {
    let snapshot = node.introspection.snapshot();
    let judged = judge(node, &snapshot.input_bindings, &snapshot.subscribers)?;
    let checks = crate::locked(&node.checks).all();
    let mut state = state_of(&node.name, &judged, checks);
    let log = hypha_log::health();
    state.log_lines_dropped = log.console_lines_dropped;
    state.log_write_failures = log.write_failures;
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The state of a node with no application checks.
    fn inputs_state(node: &str, judged: &[Judged]) -> NodeState {
        state_of(node, judged, Vec::new())
    }

    fn check(name: &str, level: u8) -> NodeCheck {
        NodeCheck { name: name.to_owned(), level, message: format!("{name} says {level}") }
    }

    fn judged(rows: &[(&str, u8, bool)]) -> Vec<Judged> {
        rows.iter()
            .map(|(topic, verdict, ok)| Judged {
                topic: (*topic).to_owned(),
                verdict: *verdict,
                ok: *ok,
                ..Judged::default()
            })
            .collect()
    }

    #[test]
    fn a_node_without_required_inputs_is_usable() {
        let state = inputs_state("n", &[]);
        assert_eq!(state.state, NodeState::INPUTS_USABLE);
        assert!(state.inputs.is_empty(), "{:?}", state.inputs);
    }

    #[test]
    fn the_worst_binding_of_a_topic_is_its_verdict_and_never_arrived_wins() {
        let state = inputs_state(
            "n",
            &judged(&[
                ("/a", RequiredInput::USABLE, true),
                ("/b", RequiredInput::STALE, false),
                ("/a", RequiredInput::NEVER_ARRIVED, false),
            ]),
        );
        assert_eq!(state.state, NodeState::WAITING);
        let verdicts: Vec<(&str, u8)> =
            state.inputs.iter().map(|input| (input.topic.as_str(), input.verdict)).collect();
        assert_eq!(verdicts, [("/a", RequiredInput::NEVER_ARRIVED), ("/b", RequiredInput::STALE)]);
    }

    #[test]
    fn two_schemas_of_one_topic_are_two_rows() {
        let version = |md5: &str, verdict, ok| Judged {
            topic: "/a".to_owned(),
            data_type: "pkg/T".to_owned(),
            md5: md5.to_owned(),
            verdict,
            ok,
            ..Judged::default()
        };
        let state = inputs_state(
            "n",
            &[
                version("d9d213e8c146065ec958333c617eb1a6", RequiredInput::USABLE, true),
                version("581e4b1bda6a172aa19e1038a38e01eb", RequiredInput::NEVER_ARRIVED, false),
            ],
        );
        let rows: Vec<(&str, u8)> =
            state.inputs.iter().map(|input| (input.md5.as_str(), input.verdict)).collect();
        assert_eq!(
            rows,
            [
                ("d9d213e8c146065ec958333c617eb1a6", RequiredInput::USABLE),
                ("581e4b1bda6a172aa19e1038a38e01eb", RequiredInput::NEVER_ARRIVED),
            ]
        );
    }

    #[test]
    fn a_stale_input_degrades_the_node() {
        let state = inputs_state(
            "n",
            &judged(&[("/a", RequiredInput::USABLE, true), ("/b", RequiredInput::STALE, false)]),
        );
        assert_eq!(state.state, NodeState::DEGRADED);
    }

    #[test]
    fn the_state_follows_the_ok_bits_not_the_verdicts() {
        let stagnant = inputs_state("n", &judged(&[("/a", RequiredInput::USABLE, false)]));
        assert_eq!(stagnant.state, NodeState::DEGRADED, "a usable stagnant input is not ok");
    }

    #[test]
    fn every_capture_verdict_has_its_code() {
        assert_eq!(verdict_code(HYPHA_CYCLE_VERDICT_USABLE), RequiredInput::USABLE);
        assert_eq!(verdict_code(HYPHA_CYCLE_VERDICT_STALE), RequiredInput::STALE);
        assert_eq!(verdict_code(99), RequiredInput::NEVER_ARRIVED);
    }

    #[test]
    fn a_topic_row_takes_its_worst_binding_and_sums_what_was_dropped() {
        let usable = Judged {
            topic: "/a".to_owned(),
            data_type: "pkg/T".to_owned(),
            md5: "d9d213e8c146065ec958333c617eb1a6".to_owned(),
            verdict: RequiredInput::USABLE,
            ok: true,
            age_nanos: 5,
            stagnant: true,
            dropped: 2,
            rejected: 7,
            undecodable: 1,
        };
        let stale = Judged {
            verdict: RequiredInput::STALE,
            ok: false,
            age_nanos: 900,
            stagnant: false,
            dropped: 3,
            ..usable.clone()
        };
        let node = inputs_state("n", &[usable, stale]);
        let rows: Vec<(u8, u64, bool, u64, u64, u64)> = node
            .inputs
            .iter()
            .map(|row| {
                let RequiredInput { verdict, age_nanos, stagnant, dropped, rejected, .. } = row;
                (*verdict, *age_nanos, *stagnant, *dropped, *rejected, row.undecodable)
            })
            .collect();
        assert_eq!(rows, [(RequiredInput::STALE, 900, true, 5, 7, 1)]);
    }

    #[test]
    fn an_error_check_degrades_a_node_whose_inputs_are_usable() {
        let ok = judged(&[("/a", RequiredInput::USABLE, true)]);
        for level in [NodeCheck::ERROR, NodeCheck::STALE] {
            let state = state_of("n", &ok, vec![check("Device", level)]);
            assert_eq!(state.state, NodeState::DEGRADED, "level {level}");
            assert_eq!(state.checks, [check("Device", level)], "the row is kept");
        }
        let no_inputs = state_of("n", &[], vec![check("Device", NodeCheck::ERROR)]);
        assert_eq!(no_inputs.state, NodeState::DEGRADED, "a driver has no inputs to degrade");
    }

    #[test]
    fn a_warn_or_ok_check_shows_and_leaves_the_state_alone() {
        let checks = vec![check("Rate", NodeCheck::WARN), check("Device", NodeCheck::OK)];
        let state = state_of("n", &[], checks.clone());
        assert_eq!(state.state, NodeState::INPUTS_USABLE);
        assert_eq!(state.checks, checks);
    }

    #[test]
    fn a_level_nobody_defined_is_a_fault_not_a_pass() {
        let state = state_of("n", &[], vec![check("Device", 9)]);
        assert_eq!(state.state, NodeState::DEGRADED);
    }

    #[test]
    fn an_input_that_never_arrived_stays_waiting_beside_an_error_check() {
        let waiting = judged(&[("/a", RequiredInput::NEVER_ARRIVED, false)]);
        let state = state_of("n", &waiting, vec![check("Device", NodeCheck::ERROR)]);
        assert_eq!(state.state, NodeState::WAITING);
    }

    #[test]
    fn an_input_whose_cycle_the_node_does_not_list_is_unreadable_not_never_arrived() {
        use hypha_core::introspection::{InputBindingRow, Row};
        let name = hypha_testkit::unique_name("unreadable");
        let created = crate::node::node_create(&name, None, None);
        assert!(created.is_ok(), "a node");
        let Ok(node) = created else { return };
        let binding = InputBindingRow {
            cycle: "ghost".to_owned(),
            index: 0,
            topic: "/t".to_owned(),
            subscriber: Some(1),
            role: InputRole::Required,
        };
        let row = hypha_core::introspection::IntrospectionRow::new(
            &node.introspection,
            Row::InputBinding(binding),
        );
        assert_eq!(node_state(&node), Err(Error::InvalidState));
        let reason = crate::last_error::last_error();
        assert!(reason.contains("cycle 'ghost'"), "the reason names the binding: '{reason}'");
        drop(row);
        let usable = node_state(&node).map(|state| state.state);
        assert_eq!(usable, Ok(NodeState::INPUTS_USABLE), "no binding, no verdict");
        crate::node::node_destroy(&node);
    }
}
