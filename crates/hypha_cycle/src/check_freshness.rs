//! The freshness rules of a node's declared application checks (#819).
//!
//! A check says something the inputs cannot: a device answers, a fix is held. Its owner sets
//! it, and the rule it was declared with says how often: in every completed step of one cycle,
//! within a silence on the node clock, or once, as a fact that holds. A check its owner stopped
//! setting is `STALE`, the framework's verdict; a check never set is `NOT_SET`.
//!
//! The rules count and compare; they read no clock. Steps are counted, so a live run and a
//! lockstep replay judge the same. Times are the node clock's: monotonic on host time, simulated
//! time in a replay.

/// How often a check must be set to stay fresh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    /// Set in every completed step of the cycle it is bound to.
    EveryStep,
    /// Set at least once in every span of this many nanoseconds of the node clock.
    Silence {
        /// The longest span without a set, above zero.
        nanos: i64,
    },
    /// Set once: a fact that holds until its owner goes.
    Holds,
}

/// A check's level as its owner set it, worst last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SetLevel {
    /// Nothing wrong.
    Ok,
    /// Needs attention; the node stays ready.
    Warn,
    /// The node cannot do its work.
    Error,
}

/// What the framework judges a check to be now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckVerdict {
    /// Declared and never set.
    NotSet,
    /// Set within its rule, at this level.
    Set(SetLevel),
    /// Not set within its rule.
    Stale,
}

/// Where in time a check was last set: the steps the bound cycle had completed then, and the
/// node clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetMark {
    /// Completed steps of the bound cycle when the check was set; 0 for a check bound to none.
    pub completed_steps: u64,
    /// The node clock when the check was set, in nanoseconds.
    pub at_nanos: i64,
}

/// Where in time the check is judged: the steps the bound cycle has completed, and the node
/// clock.
pub type JudgeMark = SetMark;

/// The verdict of a check declared with `rule`, last set at `last` with `level`, judged at
/// `now`.
///
/// An `EveryStep` check set during a step is marked with the steps completed before that step;
/// it stays fresh when that step completes, and is stale once a later step completed in which
/// it was not set. A `Silence` check is
/// stale once more than its span passed since the last set. A `Holds` check never goes stale.
#[must_use]
pub fn judge(rule: Freshness, last: Option<(SetMark, SetLevel)>, now: JudgeMark) -> CheckVerdict {
    let Some((mark, level)) = last else {
        return CheckVerdict::NotSet;
    };
    let stale = match rule {
        Freshness::EveryStep => now.completed_steps > mark.completed_steps.saturating_add(1),
        Freshness::Silence { nanos } => now.at_nanos.saturating_sub(mark.at_nanos) > nanos,
        Freshness::Holds => false,
    };
    if stale { CheckVerdict::Stale } else { CheckVerdict::Set(level) }
}

/// Whether a set at `mark` falls in the same step as the set before it at `previous`: then the
/// worse of the two levels wins, so a step that found a fault and then an `ok()` reports the
/// fault. Only an `EveryStep` check has steps; any other set replaces the one before.
#[must_use]
pub fn same_step(rule: Freshness, previous: SetMark, mark: SetMark) -> bool {
    rule == Freshness::EveryStep && previous.completed_steps == mark.completed_steps
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(completed_steps: u64, at_nanos: i64) -> SetMark {
        SetMark { completed_steps, at_nanos }
    }

    #[test]
    fn a_check_is_judged_by_its_rule() {
        use CheckVerdict::{NotSet, Set, Stale};
        use SetLevel::Warn;
        let silence = Freshness::Silence { nanos: 100 };
        let cases = [
            (Freshness::EveryStep, None, mark(9, 0), NotSet),
            (Freshness::EveryStep, Some(mark(3, 0)), mark(3, 0), Set(Warn)),
            (Freshness::EveryStep, Some(mark(3, 0)), mark(4, 0), Set(Warn)),
            (Freshness::EveryStep, Some(mark(3, 0)), mark(5, 0), Stale),
            (silence, None, mark(0, 1_000), NotSet),
            (silence, Some(mark(0, 50)), mark(0, 150), Set(Warn)),
            (silence, Some(mark(0, 50)), mark(0, 151), Stale),
            (Freshness::Holds, Some(mark(0, 0)), mark(1_000, i64::MAX), Set(Warn)),
        ];
        for (rule, set, now, expected) in cases {
            let last = set.map(|set| (set, Warn));
            assert_eq!(judge(rule, last, now), expected, "{rule:?} set {set:?} judged {now:?}");
        }
    }

    #[test]
    fn only_sets_of_one_step_of_an_every_step_check_merge() {
        assert!(same_step(Freshness::EveryStep, mark(2, 0), mark(2, 9)));
        assert!(!same_step(Freshness::EveryStep, mark(2, 0), mark(3, 0)));
        assert!(!same_step(Freshness::Silence { nanos: 5 }, mark(0, 0), mark(0, 1)));
        assert!(!same_step(Freshness::Holds, mark(0, 0), mark(0, 0)));
    }
}
