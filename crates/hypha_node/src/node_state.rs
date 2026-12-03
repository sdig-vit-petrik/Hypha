//! What a node reports about itself: its state.
//!
//! A required input that is wired to a topic counts. The node is `WAITING` while a
//! counted binding that never arrived is not ok, else `DEGRADED` while any counted
//! binding is not ok, else `INPUTS_USABLE`. Bindings of one stream (one topic, type and
//! MD5) give one input with the worst verdict; two schemas of one topic are two inputs.
//! A check the application reports (`node_checks`) at `ERROR` or `STALE` counts as a
//! counted binding that is not ok: the node is `DEGRADED`, or `WAITING` when an input never
//! arrived. A `WARN` check shows in the state and changes nothing else. Reading the state
//! has no side effect.

use hypha_cycle::ExecutionCounters;
use hypha_msgs::hypha_msgs::{CycleState, NodeCheck, NodeState, RequiredInput};
use hypha_support::introspection::{EndpointRow, InputBindingRow, InputRole};

use crate::cycle::InputCounts;
use crate::cycle::{
    HYPHA_CYCLE_VERDICT_STALE, HYPHA_CYCLE_VERDICT_USABLE, HYPHA_FAULT_STAGNANT,
    HyphaCycleBindingView,
};
use crate::node::HyphaNode;
use crate::status::CallbackAction;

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

    /// The callbacks invoked, the callbacks that failed and the slow callbacks so far.
    pub(crate) fn callback_counts(&self) -> (u64, u64, u64) {
        let snapshot = self.counters.snapshot();
        (snapshot.callbacks_invoked, snapshot.callback_failures, snapshot.slow_callbacks)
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
        emit("transport.failed_notifications", hypha_iceoryx2::failed_notifications());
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
    ignored: bool,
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
                known.ignored &= binding.ignored;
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
                    ignored: binding.ignored,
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
        ignored: view.supervision.ignored != 0,
        dropped: health.overrun_total.wrapping_add(health.work_limit_drops_total),
        rejected: counts.rejected,
        undecodable: counts.undecodable,
    }
}

/// The judgement of every required, wired binding at its cycle's last capture, and one
/// row per committed cycle. A binding whose cycle cannot be read counts as never arrived.
fn judge(
    node: &HyphaNode,
    bindings: &[InputBindingRow],
    subscribers: &[EndpointRow],
) -> (Vec<Judged>, Vec<CycleState>) {
    let waitset = crate::locked(&node.default_waitset);
    let cycles = waitset.held().and_then(|set| set.cycles().ok());
    let mut rows = Vec::new();
    for cycle in cycles.iter().flat_map(|cycles| cycles.iter()) {
        if !cycle.is_committed() {
            continue;
        }
        let health = crate::locked(&cycle.snapshots.last_step).health;
        let steps = crate::locked(&cycle.snapshots.step_times).summary();
        rows.push(CycleState {
            name: cycle.name().to_owned(),
            steps: health.steps,
            missed_periods: health.missed_periods,
            last_step_nanos: health.last_step_nanos,
            max_step_nanos: health.max_step_nanos,
            overruns: health.overruns,
            step_p50_nanos: steps.p50_nanos,
            step_p90_nanos: steps.p90_nanos,
            step_p99_nanos: steps.p99_nanos,
            recent_step_p50_nanos: steps.recent_p50_nanos,
            recent_step_p90_nanos: steps.recent_p90_nanos,
            recent_step_p99_nanos: steps.recent_p99_nanos,
            recent_step_max_nanos: steps.recent_max_nanos,
        });
    }
    let view_of = |row: &InputBindingRow, subscriber: &EndpointRow| -> Option<Judged> {
        let cycle = cycles.as_ref()?.iter().find(|cycle| cycle.name() == row.cycle)?;
        let index = hypha_cycle::widen(row.index);
        let last_step = crate::locked(&cycle.snapshots.last_step);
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
        let binding = view_of(row, subscriber).unwrap_or_else(|| Judged {
            topic: row.topic.clone(),
            data_type: subscriber.data_type.clone(),
            md5: subscriber.md5.clone(),
            verdict: RequiredInput::NEVER_ARRIVED,
            ..Judged::default()
        });
        judged.push(binding);
    }
    (judged, rows)
}

/// The `~/state` message of `node` now: the input verdicts of its cycles, the checks of its
/// application, its callback counts, the log engine's losses and whether the process runs on simulated time.
#[must_use]
pub fn node_state(node: &HyphaNode) -> NodeState {
    let snapshot = node.introspection.snapshot();
    let (judged, cycles) = judge(node, &snapshot.input_bindings, &snapshot.subscribers);
    let checks = crate::locked(&node.checks).all();
    let mut state = state_of(&snapshot.identity.node, &judged, checks);
    let (invoked, failures, slow) = node.health.callback_counts();
    state.callbacks_invoked = invoked;
    state.callback_failures = failures;
    state.slow_callbacks = slow;
    state.cycles = cycles;
    #[cfg(feature = "log-engine")]
    {
        let log = hypha_log::health();
        state.log_lines_dropped = log.console_lines_dropped;
        state.log_write_failures = log.write_failures;
    }
    // Without the engine the sink's own losses are the only ones this library sees.
    #[cfg(not(feature = "log-engine"))]
    {
        state.log_lines_dropped = hypha_log::dropped_lines();
    }
    state.sim_time = hypha_time::is_sim_time();
    state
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
        let ignored = inputs_state("n", &judged(&[("/a", RequiredInput::STALE, true)]));
        assert_eq!(ignored.state, NodeState::INPUTS_USABLE, "an ignored stale input is ok");
        let row = ignored.inputs.first().map(|input| input.verdict);
        assert_eq!(row, Some(RequiredInput::STALE), "the row keeps its verdict");
        let ignored_waiting =
            inputs_state("n", &judged(&[("/a", RequiredInput::NEVER_ARRIVED, true)]));
        assert_eq!(ignored_waiting.state, NodeState::INPUTS_USABLE);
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
            ignored: true,
            dropped: 2,
            rejected: 7,
            undecodable: 1,
        };
        let stale = Judged {
            verdict: RequiredInput::STALE,
            ok: false,
            age_nanos: 900,
            stagnant: false,
            ignored: false,
            dropped: 3,
            ..usable.clone()
        };
        let node = inputs_state("n", &[usable, stale]);
        let rows: Vec<(u8, u64, bool, bool, u64, u64, u64)> = node
            .inputs
            .iter()
            .map(|row| {
                let RequiredInput {
                    verdict, age_nanos, stagnant, ignored, dropped, rejected, ..
                } = row;
                (*verdict, *age_nanos, *stagnant, *ignored, *dropped, *rejected, row.undecodable)
            })
            .collect();
        assert_eq!(rows, [(RequiredInput::STALE, 900, true, false, 5, 7, 1)]);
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
}
