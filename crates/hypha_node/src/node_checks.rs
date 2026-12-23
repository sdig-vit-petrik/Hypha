//! The checks an application declares about itself, for `~/state` (#819).
//!
//! An application knows what its inputs cannot say: the device answers, the fix is held,
//! the calibration is loaded. It declares each such fact once, with a name, a description and
//! a freshness rule, and sets it by the id the declaration returns. The rules that judge a
//! check fresh, stale or not set are in `hypha_cycle::check_freshness`; the rule that turns a
//! check into the state of the node is in `node_state`.
//!
//! Bounds keep reading the state bounded: at most [`MAX_CHECKS`] checks, a name of at most
//! [`MAX_NAME_BYTES`] bytes of `[a-z0-9_/]`, a description of at most
//! [`MAX_DESCRIPTION_BYTES`] bytes, a message cut at [`MAX_MESSAGE_BYTES`] bytes.

use std::sync::atomic::{AtomicU64, Ordering};

use hypha_cycle::check_freshness::{CheckVerdict, Freshness, SetLevel, SetMark, judge, same_step};
use hypha_msgs::hypha_msgs::NodeCheck;

use crate::node::HyphaNode;
use crate::status::Error;

/// The most checks one node declares.
pub const MAX_CHECKS: usize = 64;
/// The longest name of a check, in bytes.
pub const MAX_NAME_BYTES: usize = 128;
/// The longest description of a check, in bytes.
pub const MAX_DESCRIPTION_BYTES: usize = 128;
/// The longest message of a check, in bytes; a longer one is cut and ends in `...`.
pub const MAX_MESSAGE_BYTES: usize = 256;

const CUT_MARK: &str = "...";

/// Names one declared check of a node: its index in declaration order.
pub type CheckId = u32;

/// One declaration: what a check is and how often it must be set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckDeclaration {
    /// `component/check`, `[a-z0-9_/]`.
    pub name: String,
    /// What is checked.
    pub description: String,
    /// How often the check must be set.
    pub freshness: Freshness,
    /// The cycle whose completed steps an `EveryStep` check counts; empty for another rule.
    pub cycle: String,
}

/// One declared check and what its owner set last.
#[derive(Debug)]
struct Declared {
    declaration: CheckDeclaration,
    last: Option<(SetMark, SetLevel)>,
    message: String,
    /// The owner released the check: it is stale from then on.
    released: bool,
    /// The verdict last logged, so each transition is logged once.
    logged: CheckVerdict,
}

impl Declared {
    /// Set the check at `mark`. A set of the step of the set before replaces it only when it
    /// is no better, so the worst level of a step stays, with its message.
    fn set(&mut self, mark: SetMark, level: SetLevel, message: &str) {
        let rule = self.declaration.freshness;
        let merged = self.last.filter(|(previous, _)| same_step(rule, *previous, mark));
        if merged.is_none_or(|(_, before)| before <= level) {
            self.last = Some((mark, level));
            keep_message(&mut self.message, message);
        }
    }
}

/// The checks a node declared.
#[derive(Debug, Default)]
pub(crate) struct NodeChecks {
    checks: Vec<Declared>,
}

fn refuse(error: Error, reason: &str) -> Error {
    crate::last_error::refuse(error, reason)
}

/// Whether `name` is a check name: 1 to [`MAX_NAME_BYTES`] bytes of `[a-z0-9_/]`.
fn valid_name(name: &str) -> bool {
    let allowed =
        |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_/".contains(&byte);
    !name.is_empty() && name.len() <= MAX_NAME_BYTES && name.bytes().all(allowed)
}

impl NodeChecks {
    fn declare(&mut self, declaration: CheckDeclaration) -> Result<CheckId, Error> {
        let name = declaration.name.as_str();
        if !valid_name(name) {
            let reason = format!(
                "check '{name}': a name is 1 to {MAX_NAME_BYTES} bytes of a-z, 0-9, '_' and '/'"
            );
            return Err(refuse(Error::InvalidArgument, &reason));
        }
        if declaration.description.len() > MAX_DESCRIPTION_BYTES {
            let reason =
                format!("check '{name}': a description is at most {MAX_DESCRIPTION_BYTES} bytes");
            return Err(refuse(Error::InvalidArgument, &reason));
        }
        let rule_fits = match declaration.freshness {
            Freshness::EveryStep => !declaration.cycle.is_empty(),
            Freshness::Silence { nanos } => nanos > 0 && declaration.cycle.is_empty(),
            Freshness::Holds => declaration.cycle.is_empty(),
        };
        if !rule_fits {
            let reason = format!(
                "check '{name}': every step names its cycle, a silence is above zero, and no other rule names a cycle"
            );
            return Err(refuse(Error::InvalidArgument, &reason));
        }
        if self.checks.iter().any(|known| known.declaration.name == name) {
            let reason = format!("check '{name}' is declared twice");
            return Err(refuse(Error::InvalidArgument, &reason));
        }
        if self.checks.len() >= MAX_CHECKS {
            let reason = format!("a node declares at most {MAX_CHECKS} checks");
            return Err(refuse(Error::TooLarge, &reason));
        }
        let id = CheckId::try_from(self.checks.len())
            .map_err(|_| refuse(Error::TooLarge, "too many checks"))?;
        self.checks.push(Declared {
            declaration,
            last: None,
            message: String::with_capacity(MAX_MESSAGE_BYTES),
            released: false,
            logged: CheckVerdict::NotSet,
        });
        Ok(id)
    }

    fn get_mut(&mut self, id: CheckId) -> Result<&mut Declared, Error> {
        usize::try_from(id)
            .ok()
            .and_then(|index| self.checks.get_mut(index))
            .ok_or_else(|| refuse(Error::InvalidArgument, &format!("no check has the id {id}")))
    }
}

/// Copy `message` into `kept` as at most [`MAX_MESSAGE_BYTES`] bytes: a longer one is cut at a
/// character boundary and ends in `...`. `kept` holds that many bytes from its declaration,
/// so a set allocates nothing.
fn keep_message(kept: &mut String, message: &str) {
    kept.clear();
    if message.len() <= MAX_MESSAGE_BYTES {
        kept.push_str(message);
        return;
    }
    let keep = MAX_MESSAGE_BYTES.saturating_sub(CUT_MARK.len());
    let end = (0..=keep).rev().find(|&at| message.is_char_boundary(at)).unwrap_or(0);
    kept.push_str(message.get(..end).unwrap_or_default());
    kept.push_str(CUT_MARK);
}

/// The steps the cycle named `cycle` of `node` has completed; 0 for no name or no such cycle.
fn completed_steps(node: &HyphaNode, cycle: &str) -> u64 {
    if cycle.is_empty() {
        return 0;
    }
    node.cycle_list
        .all()
        .iter()
        .find(|snapshots| snapshots.name == cycle)
        .map_or(0, |snapshots| snapshots.completed_steps.load(Ordering::Acquire))
}

/// The mark of now for a check counted by `cycle`. On host time it reads the monotonic clock:
/// a step of the wall clock moves no silence limit.
fn mark_now(node: &HyphaNode, cycle: &str) -> SetMark {
    let now =
        if node.on_sim_time() { hypha_time::framework_now() } else { node.host_clock().steady() };
    SetMark { completed_steps: completed_steps(node, cycle), at_nanos: now.nanos() }
}

/// Declare one check of `node`; the id names it to [`node_check_set`].
///
/// # Errors
/// `InvalidArgument` for a name that is empty, too long or has a character outside
/// `[a-z0-9_/]`, a description over [`MAX_DESCRIPTION_BYTES`] bytes, a rule that does not fit
/// (an `EveryStep` check names its cycle, a silence is above zero, no other rule names a
/// cycle) or a name declared before; `TooLarge` past [`MAX_CHECKS`] checks.
pub fn node_check_declare(
    node: &HyphaNode,
    declaration: CheckDeclaration,
) -> Result<CheckId, Error> {
    crate::locked(&node.checks).declare(declaration)
}

/// Set the check `id` of `node` to `level` with `message`. Within one step of an `EveryStep`
/// check the worst level wins, with its message.
///
/// # Errors
/// `InvalidArgument` for an id `node` did not return.
pub fn node_check_set(
    node: &HyphaNode,
    id: CheckId,
    level: SetLevel,
    message: &str,
) -> Result<(), Error> {
    let mut checks = crate::locked(&node.checks);
    let check = checks.get_mut(id)?;
    let mark = mark_now(node, &check.declaration.cycle);
    check.set(mark, level, message);
    Ok(())
}

/// The owner of the check `id` of `node` is gone: the check is stale from now on.
///
/// # Errors
/// `InvalidArgument` for an id `node` did not return.
pub fn node_check_release(node: &HyphaNode, id: CheckId) -> Result<(), Error> {
    crate::locked(&node.checks).get_mut(id)?.released = true;
    Ok(())
}

/// The level and message of one check judged now.
fn verdict_row(check: &Declared, verdict: CheckVerdict) -> (u8, String) {
    match verdict {
        CheckVerdict::NotSet => (NodeCheck::NOT_SET, String::new()),
        CheckVerdict::Set(level) => {
            let code = match level {
                SetLevel::Ok => NodeCheck::OK,
                SetLevel::Warn => NodeCheck::WARN,
                SetLevel::Error => NodeCheck::ERROR,
            };
            (code, check.message.clone())
        }
        CheckVerdict::Stale if check.released => (NodeCheck::STALE, "owner destroyed".to_owned()),
        CheckVerdict::Stale => {
            let declaration = &check.declaration;
            let text = match declaration.freshness {
                Freshness::EveryStep => format!("not set in a step of '{}'", declaration.cycle),
                Freshness::Silence { nanos } => format!("not set for {} ms", nanos / 1_000_000),
                // COVERAGE: `judge` never finds a check that holds stale; the arm completes
                // the match.
                Freshness::Holds => String::new(),
            };
            (NodeCheck::STALE, text)
        }
    }
}

/// The log line of a check whose verdict changed to `verdict`, and its severity.
fn transition_line(check: &Declared, verdict: CheckVerdict) -> (log::Level, String) {
    let (level, message) = verdict_row(check, verdict);
    let (severity, word) = match level {
        NodeCheck::OK => (log::Level::Info, "OK"),
        NodeCheck::WARN => (log::Level::Warn, "WARN"),
        NodeCheck::ERROR => (log::Level::Warn, "ERROR"),
        NodeCheck::STALE => (log::Level::Warn, "STALE"),
        _ => (log::Level::Info, "NOT_SET"),
    };
    (severity, format!("hypha: check '{}': {word} {message}", check.declaration.name))
}

/// The verdict of one check now.
fn verdict_of(node: &HyphaNode, check: &Declared) -> CheckVerdict {
    if check.released {
        return CheckVerdict::Stale;
    }
    judge(check.declaration.freshness, check.last, mark_now(node, &check.declaration.cycle))
}

/// Every check of `node`, judged now, in declaration order.
pub(crate) fn judged_checks(node: &HyphaNode) -> Vec<NodeCheck> {
    let checks = crate::locked(&node.checks);
    checks
        .checks
        .iter()
        .map(|check| {
            let (level, message) = verdict_row(check, verdict_of(node, check));
            let declaration = &check.declaration;
            let (freshness, silence_nanos) = match declaration.freshness {
                Freshness::EveryStep => (NodeCheck::EVERY_STEP, 0),
                Freshness::Silence { nanos } => (NodeCheck::SILENCE, nanos),
                Freshness::Holds => (NodeCheck::HOLDS, 0),
            };
            NodeCheck {
                name: declaration.name.clone(),
                description: declaration.description.clone(),
                level,
                message,
                freshness,
                cycle: declaration.cycle.clone(),
                silence_nanos,
            }
        })
        .collect()
}

/// Judge the checks of `node` that `due` selects, and log each one whose verdict changed since
/// it was last logged, once. The step end of a cycle judges its `EveryStep` checks; the node's
/// report tick judges the others, whether or not anyone reads `~/state`.
fn log_transitions(node: &HyphaNode, due: impl Fn(&CheckDeclaration) -> bool) {
    let mut checks = crate::locked(&node.checks);
    for check in checks.checks.iter_mut().filter(|check| due(&check.declaration)) {
        let verdict = verdict_of(node, check);
        if verdict == check.logged {
            continue;
        }
        check.logged = verdict;
        let (severity, line) = transition_line(check, verdict);
        log::log!(target: "hypha", severity, "{line}");
    }
}

/// A step of `cycle` ran: count it in `completed`, then judge the checks of `node` (none for a
/// step harness).
pub(crate) fn step_completed(completed: &AtomicU64, node: Option<&HyphaNode>, cycle: &str) {
    completed.fetch_add(1, Ordering::AcqRel);
    if let Some(node) = node {
        judge_step_end(node, cycle);
    }
}

/// At the end of a step of `cycle`: log the transitions of the `EveryStep` checks it counts.
pub(crate) fn judge_step_end(node: &HyphaNode, cycle: &str) {
    log_transitions(node, |declaration| {
        declaration.freshness == Freshness::EveryStep && declaration.cycle == cycle
    });
}

/// On the node's report tick: log the transitions of the checks no step judges.
pub fn node_checks_tick(node: &HyphaNode) {
    log_transitions(node, |declaration| declaration.freshness != Freshness::EveryStep);
}

#[cfg(test)]
#[path = "node_checks/tests.rs"]
mod tests;
