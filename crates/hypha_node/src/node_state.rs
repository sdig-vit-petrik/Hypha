//! What a node reports about itself: its state, its inputs and its checks.
//!
//! The step returns the state of the node, and that return is the state (#964). With several
//! cycles the worst of the states they returned last counts: `DEGRADED`, then `WAITING`, then
//! `READY`. A cycle that has not stepped is `WAITING`. A node without a cycle sets its state
//! itself ([`node_set_state`]).
//!
//! The required inputs and the declared checks (`node_checks`) stand beside the state as facts
//! and never change it. Bindings of one stream (one topic, type and MD5) give one input row
//! with the worst verdict; two schemas of one topic are two rows. Reading the state has no side
//! effect, and needs neither the `WaitSet` slot (it may be lent to a Rust owner) nor a step: the
//! node lists the snapshots of its cycles.

use hypha_cycle::InputVerdict;
use hypha_msgs::hypha_msgs::{NodeCheck, NodeCycle, NodeState, RequiredInput};

use crate::cycle::{CycleState, InputState, cycle_state};
use crate::node::HyphaNode;
use crate::node_checks::{MAX_MESSAGE_BYTES, keep_message};
use crate::status::Error;

/// What a step, or a node without a cycle, says of the node. The worst is the greatest.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum StateLevel {
    /// The node can do its work now.
    Ready = NodeState::READY,
    /// The node cannot do its work yet.
    #[default]
    Waiting = NodeState::WAITING,
    /// The node cannot do its work as it should.
    Degraded = NodeState::DEGRADED,
}

impl StateLevel {
    /// The code of the level in `hypha_msgs/NodeState`.
    #[must_use]
    pub const fn code(self) -> u8 {
        self as u8
    }

    /// The level of `code`; `None` for a code that names none.
    #[must_use]
    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            NodeState::READY => Some(Self::Ready),
            NodeState::WAITING => Some(Self::Waiting),
            NodeState::DEGRADED => Some(Self::Degraded),
            _ => None,
        }
    }
}

/// A state and why. The default is that of a cycle before its first step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportedState {
    /// The state.
    pub level: StateLevel,
    /// Why, at most [`MAX_MESSAGE_BYTES`] bytes; empty for none.
    pub reason: String,
}

impl Default for ReportedState {
    fn default() -> Self {
        Self::new("not stepped yet")
    }
}

impl ReportedState {
    /// `WAITING` for `reason`. The buffer holds the longest reason, so a later
    /// [`Self::set`] allocates nothing.
    fn new(reason: &str) -> Self {
        let mut state =
            Self { level: StateLevel::Waiting, reason: String::with_capacity(MAX_MESSAGE_BYTES) };
        state.set(StateLevel::Waiting, reason);
        state
    }

    /// The state is `level` for `reason`, which is cut as the message of a check is.
    pub(crate) fn set(&mut self, level: StateLevel, reason: &str) {
        self.level = level;
        keep_message(&mut self.reason, reason);
    }
}

/// What the node keeps of its state between two report ticks.
#[derive(Debug)]
pub(crate) struct OwnState {
    /// What the application of a node without a cycle set.
    set: ReportedState,
    /// The state logged last. A start is `WAITING`, which logs no line.
    logged: StateLevel,
}

impl Default for OwnState {
    fn default() -> Self {
        Self { set: ReportedState::new("no state set yet"), logged: StateLevel::Waiting }
    }
}

/// Set the state of `node`, which has no cycle, to `level` for `reason`, which is cut as the
/// message of a check is. It holds until the next call. Any thread may call it.
///
/// # Errors
/// `InvalidState` for a node with a cycle: its step returns the state.
pub fn node_set_state(node: &HyphaNode, level: StateLevel, reason: &str) -> Result<(), Error> {
    if !node.cycle_list.is_empty() {
        let refusal = "the node has a cycle, and the step returns the state";
        return Err(crate::last_error::refuse(Error::InvalidState, refusal));
    }
    crate::locked(&node.own_state).set.set(level, reason);
    Ok(())
}

/// The worst of the states `cycles` returned last, of the first cycle that returned it; `None`
/// without a cycle. Among several cycles the reason names that cycle, except that a node that is
/// `READY` for no reason has none.
fn worst_of(cycles: &[CycleState]) -> Option<ReportedState> {
    // `max_by_key` takes the last of equals, so the list is read from its end.
    let worst = cycles.iter().rev().max_by_key(|cycle| cycle.reported.level)?;
    let ReportedState { level, reason } = &worst.reported;
    let reason = match (cycles.len(), reason.as_str()) {
        (1, reason) => reason.to_owned(),
        (_, "") if *level == StateLevel::Ready => String::new(),
        (_, "") => format!("cycle '{}'", worst.name),
        (_, reason) => format!("cycle '{}': {reason}", worst.name),
    };
    Some(ReportedState { level: *level, reason })
}

/// On the report tick of `node`: log its state when it changed since the tick before. A new
/// reason of the same state logs nothing.
pub(crate) fn log_state_change(node: &HyphaNode) {
    let record = node_record(node);
    let ReportedState { level, reason } = record.state;
    let previous = std::mem::replace(&mut crate::locked(&node.own_state).logged, level);
    if previous == level {
        return;
    }
    let (severity, word) = match level {
        StateLevel::Ready => (log::Level::Info, "READY"),
        StateLevel::Waiting => (log::Level::Info, "WAITING"),
        StateLevel::Degraded => (log::Level::Warn, "DEGRADED"),
    };
    let separator = if reason.is_empty() { "" } else { ": " };
    log::log!(target: "hypha", severity, "hypha: the node is {word}{separator}{reason}");
}

// The `RequiredInput` verdict codes are the codes of `InputVerdict`.
const _: () = {
    assert!(RequiredInput::USABLE == InputVerdict::Usable.code());
    assert!(RequiredInput::NEVER_ARRIVED == InputVerdict::NeverArrived.code());
    assert!(RequiredInput::STALE == InputVerdict::Stale.code());
};

/// Everything a node reports about itself, as one record: `~/state` is a projection of it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NodeRecord {
    /// The node's name.
    pub name: String,
    /// The state of the node: the worst its cycles returned, or what a node without one set.
    pub state: ReportedState,
    /// The state of each cycle, in creation order.
    pub cycles: Vec<CycleState>,
    /// The checks the application declared, judged when the record was read.
    pub checks: Vec<NodeCheck>,
    /// Console log lines the log engine dropped.
    pub log_lines_dropped: u64,
    /// Log writes that failed.
    pub log_write_failures: u64,
}

/// One row per stream of `inputs`, with the verdict and age of its worst input.
fn input_rows<'a>(inputs: impl IntoIterator<Item = &'a InputState>) -> Vec<RequiredInput> {
    // The verdict that each row's code stands for, beside the row.
    let mut rows: Vec<(InputVerdict, RequiredInput)> = Vec::new();
    for input in inputs {
        let capture = input.capture.unwrap_or_default();
        let (verdict, dropped, rejected) =
            (capture.verdict, input.loss.total(), input.transport.rejected());
        let row_of_stream = |(_, row): &&mut (InputVerdict, RequiredInput)| {
            row.topic == input.topic && row.data_type == input.data_type && row.md5 == input.md5
        };
        match rows.iter_mut().find(row_of_stream) {
            Some((worst, known)) => {
                if verdict.severity() > worst.severity() {
                    *worst = verdict;
                    known.verdict = verdict.code();
                    known.age_nanos = capture.age_nanos;
                }
                known.stagnant |= capture.stagnant;
                known.dropped = known.dropped.wrapping_add(dropped);
                known.rejected = known.rejected.max(rejected);
                known.undecodable = known.undecodable.max(input.undecodable);
            }
            None => {
                rows.push((
                    verdict,
                    RequiredInput {
                        topic: input.topic.clone(),
                        data_type: input.data_type.clone(),
                        md5: input.md5.clone(),
                        verdict: verdict.code(),
                        age_nanos: capture.age_nanos,
                        stagnant: capture.stagnant,
                        dropped,
                        rejected,
                        undecodable: input.undecodable,
                    },
                ));
            }
        }
    }
    rows.into_iter().map(|(_, input)| input).collect()
}

/// The row of `cycle`, whose node reads `now_nanos` on its event clock, which never runs back
/// within a run. An age and a longest gap that do not exist are 0, as the message says.
fn cycle_row(cycle: &CycleState, now_nanos: i64) -> NodeCycle {
    let age = cycle.stepped_at_nanos.map_or(0, |at| now_nanos.saturating_sub(at).max(0));
    NodeCycle {
        name: cycle.name.clone(),
        state: cycle.reported.level.code(),
        reason: cycle.reported.reason.clone(),
        steps: cycle.steps,
        age_nanos: age.unsigned_abs(),
        due_nanos: cycle.due_nanos.map_or(0, i64::unsigned_abs),
    }
}

/// The record of `node` now: the state of its cycles and inputs, the checks of its
/// application and the log engine's losses. Reading it has no side effect, and needs neither
/// the `WaitSet` slot nor a step.
#[must_use]
pub fn node_record(node: &HyphaNode) -> NodeRecord {
    let log = hypha_log::health();
    let cycles: Vec<CycleState> =
        node.cycle_list.all().iter().map(|cycle| cycle_state(cycle)).collect();
    NodeRecord {
        name: node.name.clone(),
        state: worst_of(&cycles).unwrap_or_else(|| crate::locked(&node.own_state).set.clone()),
        cycles,
        checks: crate::node_checks::judged_checks(node),
        log_lines_dropped: log.console_lines_dropped,
        log_write_failures: log.write_failures,
    }
}

/// The `~/state` message of `node` now: its state, its cycles, the verdicts of their required
/// inputs, the checks of its application and the log engine's losses.
#[must_use]
pub fn node_state(node: &HyphaNode) -> NodeState {
    let record = node_record(node);
    let now_nanos = node.event_now().nanos();
    let required =
        record.cycles.iter().flat_map(|cycle| &cycle.inputs).filter(|input| input.required);
    NodeState {
        state: record.state.level.code(),
        reason: record.state.reason,
        inputs: input_rows(required),
        cycles: record.cycles.iter().map(|cycle| cycle_row(cycle, now_nanos)).collect(),
        checks: record.checks,
        node: record.name,
        log_lines_dropped: record.log_lines_dropped,
        log_write_failures: record.log_write_failures,
    }
}

/// The `.msg` sources of `hypha_msgs/NodeState` and the types it nests: package,
/// name, text. The first is the root.
const STATE_SOURCES: [(&str, &str, &str); 4] = [
    ("hypha_msgs", "NodeState", include_str!("../../hypha_msgs/msg/hypha_msgs/NodeState.msg")),
    ("hypha_msgs", "NodeCycle", include_str!("../../hypha_msgs/msg/hypha_msgs/NodeCycle.msg")),
    ("hypha_msgs", "NodeCheck", include_str!("../../hypha_msgs/msg/hypha_msgs/NodeCheck.msg")),
    (
        "hypha_msgs",
        "RequiredInput",
        include_str!("../../hypha_msgs/msg/hypha_msgs/RequiredInput.msg"),
    ),
];

/// The `.msg` sources of `diagnostic_msgs/DiagnosticArray` and the types it nests.
const DIAGNOSTICS_SOURCES: [(&str, &str, &str); 4] = [
    (
        "diagnostic_msgs",
        "DiagnosticArray",
        include_str!("../../hypha_msgs/msg/diagnostic_msgs/DiagnosticArray.msg"),
    ),
    ("std_msgs", "Header", include_str!("../../hypha_msgs/msg/std_msgs/Header.msg")),
    (
        "diagnostic_msgs",
        "DiagnosticStatus",
        include_str!("../../hypha_msgs/msg/diagnostic_msgs/DiagnosticStatus.msg"),
    ),
    (
        "diagnostic_msgs",
        "KeyValue",
        include_str!("../../hypha_msgs/msg/diagnostic_msgs/KeyValue.msg"),
    ),
];

/// The definition text of the first of `sources`, with the types it nests, as a schema
/// record carries it.
fn definition_of(sources: &[(&str, &str, &str)]) -> Result<String, Error> {
    use hypha_msgdef::spec::TypeName;
    let invalid = Error::InvalidSchema;
    let (root_package, root_name, _) = sources.first().ok_or(invalid)?;
    let separator = "=".repeat(80);
    let mut text = String::new();
    for (index, (package, name, source)) in sources.iter().enumerate() {
        if index > 0 {
            text.push_str(&separator);
            text.push_str("\nMSG: ");
            text.push_str(package);
            text.push('/');
            text.push_str(name);
            text.push('\n');
        }
        text.push_str(source);
        if !source.ends_with('\n') {
            text.push('\n');
        }
    }
    let root = TypeName::new(root_package, root_name);
    hypha_msgdef::definition::parse_definition(&root, &text)
        .ok()
        .and_then(|specs| hypha_msgdef::resolve::definition_text(&specs, &root).ok())
        .ok_or(invalid)
}

/// The definition text of `hypha_msgs/NodeState`, as the schema record of `~/state`
/// carries it, so a tool decodes the report with no compiled-in type.
///
/// # Errors
/// `InvalidSchema` when the sources do not parse; they are compiled in, so this never
/// happens in a build whose tests pass.
pub fn node_state_definition() -> Result<String, Error> {
    definition_of(&STATE_SOURCES)
}

/// The definition text of `diagnostic_msgs/DiagnosticArray`, for a node that publishes
/// its own diagnostics.
///
/// # Errors
/// As [`node_state_definition`].
pub fn diagnostics_definition() -> Result<String, Error> {
    definition_of(&DIAGNOSTICS_SOURCES)
}

#[cfg(test)]
#[path = "node_state/tests.rs"]
mod tests;
