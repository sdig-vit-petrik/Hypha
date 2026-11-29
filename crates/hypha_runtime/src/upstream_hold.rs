//! The upstream hold of a replay cycle, as pure rules.
//!
//! A cycle runs a deadline only when the nodes it reads from have run every deadline
//! before it, so a feedback loop does not deadlock. A deadline that must wait is kept
//! as a backlog, so the timer never sees the wait as a rewind.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

/// How often a stalled replay cycle re-resolves its upstream names to drop killed nodes.
pub const RESOLVE_WHILE_STALLED: Duration = Duration::from_millis(250);

/// How long a cycle holds every deadline before its node says what it waits for.
pub const STALL_NOTICE: Duration = Duration::from_secs(2);

/// Consecutive deadlines of one replay cycle that have been counted but not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    /// The first deadline of the window, in nanoseconds.
    pub first_nanos: i64,
    /// The number of consecutive deadlines in the window.
    pub periods: u64,
}

/// The deadlines the upstream nodes allow: those at or before `at`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limit {
    /// The newest deadline that may run, or `None` when nothing is held.
    pub at: Option<i64>,
    /// The upstream node that holds the limit, with the last clock it reported.
    pub blocking: Option<(String, Option<u64>)>,
}

impl Limit {
    /// The lower of two limits; `None` (nothing held) is the higher.
    #[must_use]
    pub fn min(self, other: Self) -> Self {
        match (self.at, other.at) {
            (Some(a), Some(b)) if b < a => other,
            (None, Some(_)) => other,
            _ => self,
        }
    }

    /// This limit of a strict edge (a request or a response edge, cut strictly before a
    /// step's time), as a triggered step reads it: a step at `t` runs when `t < at`, and
    /// such an edge needs its upstream at `t - 1 ns` only, one more nanosecond than a
    /// topic edge (execution-model.md §6.6 item 5).
    #[must_use]
    pub fn through_strict_edge(self) -> Self {
        Self {
            at: self.at.map(|at| if at == i64::MIN { at } else { at.saturating_add(1) }),
            ..self
        }
    }
}

/// What a replay turn does with its deadlines.
#[derive(Debug, PartialEq, Eq)]
pub enum Admit {
    /// Run these deadlines now. Zero periods means nothing runs.
    Run(Window),
    /// Keep every deadline held, and try again on a later turn; no time limit of its own.
    Hold,
}

/// A refusal of the hold. Each one is an invalid state of the cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldError {
    /// The period is not positive.
    InvalidPeriod,
    /// A window does not continue the held deadlines without a gap.
    Gap,
    /// A deadline or a count is not representable.
    Overflow,
    /// The pending stamps of a triggered cycle name other ports than its schedule.
    Ports,
}

/// The held deadlines of one replay cycle and the upstream nodes it waits for.
#[derive(Default)]
pub struct UpstreamHold {
    /// The upstream node names, sorted. Empty means nothing is held.
    names: Vec<String>,
    /// The upstream node names across a request or a response edge, sorted: the clients
    /// of the cycle's servers and the servers of its clients that report progress.
    service_names: Vec<String>,
    /// The node ids the names were resolved for: the inputs' publishers, the service
    /// peers, then the progress input's publishers.
    resolved_for: Option<(Vec<u128>, Vec<u128>, Vec<u128>)>,
    backlog: Option<Window>,
    /// The last deadline counted by the newest admission, run or held.
    counted_last: Option<i64>,
    stalled_since: Option<Instant>,
    last_forced_resolve: Option<Instant>,
    /// Whether the stall that began at `stalled_since` has been named.
    stall_noticed: bool,
}

impl UpstreamHold {
    /// Resolve the upstream names of the cycle from the publisher node ids of its inputs,
    /// the node ids of its service peers (`service_ids`) and the publisher node ids of
    /// `/clock_progress`. The names of each edge are those that also report progress,
    /// without `own_name`.
    ///
    /// When the hold is stalled, the names are re-resolved at most once per
    /// [`RESOLVE_WHILE_STALLED`], so a dead node drops out.
    ///
    /// # Errors
    /// Returns the error of `names_of`.
    pub fn resolve<E>(
        &mut self,
        input_ids: &[u128],
        service_ids: &[u128],
        progress_ids: &[u128],
        own_name: &str,
        now: Instant,
        names_of: impl FnOnce(&[u128]) -> Result<BTreeMap<u128, String>, E>,
    ) -> Result<(), E> {
        if self.stalled_since.is_some() {
            let re_resolve = self
                .last_forced_resolve
                .is_none_or(|last| now.saturating_duration_since(last) >= RESOLVE_WHILE_STALLED);
            if re_resolve {
                self.resolved_for = None;
                self.last_forced_resolve = Some(now);
            }
        }
        let resolved = self.resolved_for.as_ref().is_some_and(|(inputs, services, progress)| {
            inputs == input_ids && services == service_ids && progress == progress_ids
        });
        if resolved {
            return Ok(());
        }
        let mut ids: Vec<u128> =
            input_ids.iter().chain(service_ids).chain(progress_ids).copied().collect();
        ids.sort_unstable();
        ids.dedup();
        let names = names_of(&ids)?;
        let names_in = |ids: &[u128]| -> BTreeSet<String> {
            ids.iter().filter_map(|id| names.get(id).cloned()).collect()
        };
        let reporters_named = names_in(progress_ids);
        let upstream = |edge: &BTreeSet<String>| -> Vec<String> {
            edge.intersection(&reporters_named)
                .filter(|name| name.as_str() != own_name)
                .cloned()
                .collect()
        };
        self.names = upstream(&names_in(input_ids));
        self.service_names = upstream(&names_in(service_ids));
        self.resolved_for = Some((input_ids.to_vec(), service_ids.to_vec(), progress_ids.to_vec()));
        Ok(())
    }

    /// Forget the resolved names, after the progress input is gone.
    pub fn clear_resolution(&mut self) {
        self.names.clear();
        self.service_names.clear();
        self.resolved_for = None;
        self.last_forced_resolve = None;
    }

    /// The limit while the progress input is busy: the names resolved last, or a hold
    /// of every deadline.
    #[must_use]
    pub fn limit_while_busy(&self, clocks: impl Fn(&str) -> (Option<u64>, Option<u64>)) -> Limit {
        if self.resolved_for.is_some() {
            return self.limit(clocks);
        }
        Limit {
            at: Some(i64::MIN),
            blocking: Some(("the progress input, which is busy".to_owned(), None)),
        }
    }

    /// The limit that the upstream names of the topic edges give now.
    #[must_use]
    pub fn limit(&self, clocks: impl Fn(&str) -> (Option<u64>, Option<u64>)) -> Limit {
        limit_over(&self.names, clocks)
    }

    /// The limit that the upstream names of the request and response edges give now, as
    /// [`Self::limit`] gives it: deadlines up to one past the lowest clock. Both edges are
    /// cut strictly before a step's time, so a triggered step at `t` needs these
    /// upstreams at `t - 1 ns` only ([`Limit::through_strict_edge`]).
    #[must_use]
    pub fn service_limit(&self, clocks: impl Fn(&str) -> (Option<u64>, Option<u64>)) -> Limit {
        limit_over(&self.service_names, clocks)
    }

    /// Merge `incoming` with the held deadlines, run what `limit` allows, and hold the rest.
    ///
    /// `incoming` must continue the held deadlines without a gap.
    ///
    /// # Errors
    /// Returns a [`HoldError`] for a period that is not positive, a window that does not
    /// follow the held one, or a value that is not representable.
    pub fn admit(
        &mut self,
        incoming: Option<Window>,
        period: i64,
        limit: &Limit,
        now: Instant,
    ) -> Result<Admit, HoldError> {
        if period <= 0 {
            return Err(HoldError::InvalidPeriod);
        }
        let Some(window) = self.merge(incoming, period)? else {
            self.counted_last = None;
            self.stall_noticed = false;
            self.stalled_since = None;
            self.last_forced_resolve = None;
            return Ok(Admit::Run(Window { first_nanos: 0, periods: 0 }));
        };
        self.counted_last = window
            .periods
            .checked_sub(1)
            .and_then(|last| nth_deadline(window.first_nanos, period, last));
        let (run, rest) = match limit.at {
            None => (window, None),
            Some(at) => split(window, period, at)?,
        };
        self.backlog = rest;
        match rest {
            None => {
                self.stall_noticed = false;
                self.stalled_since = None;
                self.last_forced_resolve = None;
            }
            Some(_) => {
                if run.periods > 0 || self.stalled_since.is_none() {
                    self.stall_noticed = false;
                    self.stalled_since = Some(now);
                    self.last_forced_resolve = Some(now);
                }
            }
        }
        let held_only = rest.is_some() && run.periods == 0;
        if held_only {
            return Ok(Admit::Hold);
        }
        Ok(Admit::Run(run))
    }

    /// Whether to name now what the held deadlines wait for: once per stall, when no
    /// deadline has run for [`STALL_NOTICE`]. A wait is never silent (#148).
    pub fn stall_notice_due(&mut self, now: Instant) -> bool {
        let long = self
            .stalled_since
            .is_some_and(|since| now.saturating_duration_since(since) >= STALL_NOTICE);
        let due = long && !self.stall_noticed;
        self.stall_noticed |= due;
        due
    }

    /// The first held deadline, if any; a cycle with a backlog reports up to it, exclusive.
    #[must_use]
    pub fn backlog_first(&self) -> Option<i64> {
        self.backlog.map(|window| window.first_nanos)
    }

    /// The last deadline counted by the newest admission, run or held.
    #[must_use]
    pub fn counted_last(&self) -> Option<i64> {
        self.counted_last
    }

    /// The held deadlines joined with `new`, or whichever of the two exists.
    fn merge(&mut self, new: Option<Window>, period: i64) -> Result<Option<Window>, HoldError> {
        let held = self.backlog.take();
        let (Some(held), Some(new)) = (held, new) else {
            return Ok(held.or(new));
        };
        if nth_deadline(held.first_nanos, period, held.periods) != Some(new.first_nanos) {
            return Err(HoldError::Gap);
        }
        let periods = held.periods.checked_add(new.periods).ok_or(HoldError::Overflow)?;
        Ok(Some(Window { first_nanos: held.first_nanos, periods }))
    }
}

/// The deadline `index` periods after `first_nanos`, or `None` when it is not representable.
#[must_use]
pub fn nth_deadline(first_nanos: i64, period_nanos: i64, index: u64) -> Option<i64> {
    let advance = i128::from(period_nanos).checked_mul(i128::from(index))?;
    let deadline = i128::from(first_nanos).checked_add(advance)?;
    i64::try_from(deadline).ok()
}

/// The limit of `names`: a name without a valid clock holds every deadline, otherwise
/// deadlines up to one past the lowest clock may run.
fn limit_over(names: &[String], clocks: impl Fn(&str) -> (Option<u64>, Option<u64>)) -> Limit {
    let mut lowest: Option<(String, u64)> = None;
    for name in names {
        let (valid, last) = clocks(name);
        let Some(clock) = valid else {
            return Limit { at: Some(i64::MIN), blocking: Some((name.clone(), last)) };
        };
        if lowest.as_ref().is_none_or(|(_, low)| clock < *low) {
            lowest = Some((name.clone(), clock));
        }
    }
    match lowest {
        None => Limit { at: None, blocking: None },
        Some((name, clock)) => {
            let at = i64::try_from(clock).unwrap_or(i64::MAX).saturating_add(1);
            Limit { at: Some(at), blocking: Some((name, Some(clock))) }
        }
    }
}

/// Split `window` at `at`: the periods that run now, and the rest that stay held.
fn split(window: Window, period: i64, at: i64) -> Result<(Window, Option<Window>), HoldError> {
    if window.periods == 0 {
        return Ok((window, None));
    }
    let runs = due_by(window, period, at)?;
    let run = Window { periods: runs, ..window };
    if runs >= window.periods {
        return Ok((run, None));
    }
    let first = nth_deadline(window.first_nanos, period, runs).ok_or(HoldError::Overflow)?;
    let periods = window.periods.checked_sub(runs).ok_or(HoldError::Overflow)?;
    Ok((run, Some(Window { first_nanos: first, periods })))
}

/// How many of the periods of `window` are at or before `at`.
fn due_by(window: Window, period: i64, at: i64) -> Result<u64, HoldError> {
    if at < window.first_nanos {
        return Ok(0);
    }
    let span =
        i128::from(at).checked_sub(i128::from(window.first_nanos)).ok_or(HoldError::Overflow)?;
    let steps = span.checked_div(i128::from(period)).ok_or(HoldError::Overflow)?;
    let count = steps.checked_add(1).ok_or(HoldError::Overflow)?;
    Ok(u64::try_from(count).unwrap_or(u64::MAX).min(window.periods))
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a failing test stops with its message")]
mod tests {
    use super::*;

    const PERIOD: i64 = 10;

    fn window(first_nanos: i64, periods: u64) -> Window {
        Window { first_nanos, periods }
    }

    fn at(value: Option<i64>) -> Limit {
        Limit { at: value, blocking: Some(("up".to_owned(), Some(0))) }
    }

    #[test]
    fn a_stall_is_named_once_after_the_notice_time_and_again_after_progress() {
        let start = Instant::now();
        let mut hold = UpstreamHold::default();
        assert!(!hold.stall_notice_due(start + STALL_NOTICE), "nothing is held");
        assert_eq!(hold.admit(Some(window(100, 2)), PERIOD, &at(Some(99)), start), Ok(Admit::Hold));
        assert!(!hold.stall_notice_due(start + STALL_NOTICE / 2), "too early");
        assert!(hold.stall_notice_due(start + STALL_NOTICE));
        assert!(!hold.stall_notice_due(start + 2 * STALL_NOTICE), "once per stall");
        // One deadline runs: the stall starts over.
        let later = start + 3 * STALL_NOTICE;
        assert_eq!(hold.admit(None, PERIOD, &at(Some(100)), later), Ok(Admit::Run(window(100, 1))));
        assert!(!hold.stall_notice_due(later));
        assert!(hold.stall_notice_due(later + STALL_NOTICE), "a new stall is named again");
    }

    #[test]
    fn deadlines_up_to_the_limit_run_and_the_rest_are_held_then_resume() {
        let now = Instant::now();
        let mut hold = UpstreamHold::default();
        let run = hold.admit(Some(window(100, 5)), PERIOD, &at(Some(125)), now);
        assert_eq!(run.unwrap(), Admit::Run(window(100, 3)));
        assert_eq!(hold.backlog_first(), Some(130));
        assert_eq!(hold.admit(None, PERIOD, &at(Some(99)), now).unwrap(), Admit::Hold);
        assert_eq!(hold.backlog_first(), Some(130));
        let resumed = hold.admit(None, PERIOD, &at(None), now);
        assert_eq!(resumed.unwrap(), Admit::Run(window(130, 2)));
        assert_eq!(hold.backlog_first(), None);
    }

    #[test]
    fn a_limit_at_a_deadline_runs_that_deadline() {
        let now = Instant::now();
        let mut hold = UpstreamHold::default();
        let run = hold.admit(Some(window(100, 5)), PERIOD, &at(Some(140)), now);
        assert_eq!(run.unwrap(), Admit::Run(window(100, 5)));
        assert_eq!(hold.backlog_first(), None);
    }

    #[test]
    fn a_held_window_merges_with_a_contiguous_window() {
        let now = Instant::now();
        let mut hold = UpstreamHold::default();
        let run = hold.admit(Some(window(100, 5)), PERIOD, &at(Some(105)), now);
        assert_eq!(run.unwrap(), Admit::Run(window(100, 1)));
        assert_eq!(hold.backlog_first(), Some(110));
        let merged = hold.admit(Some(window(150, 2)), PERIOD, &at(Some(140)), now);
        assert_eq!(merged.unwrap(), Admit::Run(window(110, 4)));
        assert_eq!(hold.backlog_first(), Some(150));
    }

    #[test]
    fn a_window_that_does_not_follow_the_held_one_is_refused() {
        let now = Instant::now();
        let mut hold = UpstreamHold::default();
        hold.admit(Some(window(100, 5)), PERIOD, &at(Some(105)), now).unwrap();
        let refused = hold.admit(Some(window(160, 1)), PERIOD, &at(None), now);
        assert_eq!(refused, Err(HoldError::Gap));
    }

    #[test]
    fn a_period_that_is_not_positive_is_refused() {
        let now = Instant::now();
        let mut hold = UpstreamHold::default();
        let refused = hold.admit(Some(window(100, 5)), 0, &at(None), now);
        assert_eq!(refused, Err(HoldError::InvalidPeriod));
    }

    #[test]
    fn no_limit_runs_everything_and_the_lowest_limit_holds_everything() {
        let now = Instant::now();
        let mut hold = UpstreamHold::default();
        let outcome = hold.admit(Some(window(100, 5)), PERIOD, &at(Some(i64::MIN)), now);
        assert_eq!(outcome.unwrap(), Admit::Hold);
        let all = hold.admit(None, PERIOD, &at(None), now);
        assert_eq!(all.unwrap(), Admit::Run(window(100, 5)));
    }

    #[test]
    fn a_held_window_holds_with_no_time_limit() {
        let start = Instant::now();
        let mut hold = UpstreamHold::default();
        let stuck = at(Some(i64::MIN));
        assert_eq!(hold.admit(Some(window(100, 5)), PERIOD, &stuck, start).unwrap(), Admit::Hold);
        let an_hour_later = start + Duration::from_secs(3_600);
        assert_eq!(hold.admit(None, PERIOD, &stuck, an_hour_later).unwrap(), Admit::Hold);
        let progressed = hold.admit(None, PERIOD, &at(Some(100)), an_hour_later);
        assert_eq!(progressed.unwrap(), Admit::Run(window(100, 1)));
    }

    #[test]
    fn the_limit_follows_the_lowest_valid_clock_and_a_missing_one_holds_all() {
        let names = ["a".to_owned(), "b".to_owned()];
        let lowest = limit_over(&names, |name| match name {
            "a" => (Some(500), Some(500)),
            _ => (Some(300), Some(300)),
        });
        assert_eq!(lowest, Limit { at: Some(301), blocking: Some(("b".to_owned(), Some(300))) });
        let missing = limit_over(&names, |name| match name {
            "a" => (None, Some(200)),
            _ => (Some(300), Some(300)),
        });
        assert_eq!(
            missing,
            Limit { at: Some(i64::MIN), blocking: Some(("a".to_owned(), Some(200))) }
        );
        let never = limit_over(&names, |_| (None, None));
        assert_eq!(never, Limit { at: Some(i64::MIN), blocking: Some(("a".to_owned(), None)) });
        assert_eq!(limit_over(&[], |_| (None, None)), Limit { at: None, blocking: None });
    }

    #[test]
    fn a_resolution_names_the_nodes_that_both_read_and_report_except_this_one() {
        let names = BTreeMap::from([
            (1_u128, "up".to_owned()),
            (2_u128, "me".to_owned()),
            (3_u128, "reader_only".to_owned()),
        ]);
        let mut hold = UpstreamHold::default();
        hold.resolve(&[1, 2, 3], &[], &[1, 2], "me", Instant::now(), |_| Ok::<_, ()>(names))
            .unwrap();
        let limit = hold.limit(|name| {
            assert_eq!(name, "up");
            (Some(50), Some(50))
        });
        assert_eq!(limit, Limit { at: Some(51), blocking: Some(("up".to_owned(), Some(50))) });
    }

    #[test]
    fn a_service_peer_is_an_upstream_of_its_own_edge_which_a_triggered_step_needs_at_t_minus_1() {
        let names = BTreeMap::from([
            (1_u128, "topic_up".to_owned()),
            (2_u128, "server".to_owned()),
            (3_u128, "tool".to_owned()),
        ]);
        let mut hold = UpstreamHold::default();
        // The tool calls too, but reports no progress: it is no upstream.
        let resolved =
            hold.resolve(&[1], &[2, 3], &[1, 2], "me", Instant::now(), |_| Ok::<_, ()>(names));
        resolved.unwrap();
        assert_eq!(hold.names, vec!["topic_up".to_owned()]);
        assert_eq!(hold.service_names, vec!["server".to_owned()]);
        let clocks = |name: &str| match name {
            "topic_up" => (Some(500), Some(500)),
            _ => (Some(300), Some(300)),
        };
        assert_eq!(hold.limit(clocks).at, Some(501));
        let service = hold.service_limit(clocks);
        assert_eq!(service.at, Some(301), "a deadline at 301 needs the server at 300");
        // A triggered step at t runs when t < at: through a strict edge it may run at 301
        // with the server at 300, the request and the response being cut before 301.
        assert_eq!(service.clone().through_strict_edge().at, Some(302));
        let holds_all = Limit { at: Some(i64::MIN), blocking: None };
        assert_eq!(holds_all.clone().through_strict_edge().at, Some(i64::MIN));
        assert_eq!(hold.limit(clocks).min(service.clone()).at, Some(301));
        assert_eq!(Limit { at: None, blocking: None }.min(service).at, Some(301));
        assert_eq!(holds_all.min(Limit { at: None, blocking: None }).at, Some(i64::MIN));
    }

    #[test]
    fn a_failed_resolution_leaves_the_hold_busy_and_unresolved() {
        let mut hold = UpstreamHold::default();
        let failed = hold.resolve(&[1], &[], &[1], "me", Instant::now(), |_| Err("refused"));
        assert_eq!(failed, Err("refused"));
        let busy = hold.limit_while_busy(|_| (None, None));
        assert_eq!(
            busy,
            Limit {
                at: Some(i64::MIN),
                blocking: Some(("the progress input, which is busy".to_owned(), None)),
            }
        );
    }

    #[test]
    fn the_counted_end_is_the_end_of_the_held_window_not_of_the_run() {
        let now = Instant::now();
        let mut hold = UpstreamHold::default();
        hold.admit(Some(window(100, 5)), PERIOD, &at(Some(125)), now).unwrap();
        assert_eq!(hold.counted_last(), Some(140));
    }

    #[test]
    fn a_stalled_hold_re_resolves_upstream_names_after_the_interval() {
        let start = Instant::now();
        let mut hold = UpstreamHold::default();
        let calls = std::cell::Cell::new(0);
        let resolve = |hold: &mut UpstreamHold, now: Instant, dead: bool| {
            hold.resolve(&[1], &[], &[1], "me", now, |_| {
                calls.set(calls.get() + 1);
                Ok::<_, ()>(if dead {
                    BTreeMap::new()
                } else {
                    BTreeMap::from([(1, "dead".into())])
                })
            })
        };
        resolve(&mut hold, start, false).unwrap();
        assert_eq!(calls.get(), 1);
        let limit = hold.limit(|_| (None, None));
        let outcome = hold.admit(Some(window(100, 2)), PERIOD, &limit, start).unwrap();
        assert_eq!(outcome, Admit::Hold);
        resolve(&mut hold, start + Duration::from_millis(100), true).unwrap();
        assert_eq!(calls.get(), 1);
        assert_eq!(hold.names, vec!["dead".to_owned()]);
        let at_interval = start + RESOLVE_WHILE_STALLED;
        resolve(&mut hold, at_interval, true).unwrap();
        assert_eq!(calls.get(), 2);
        assert_eq!(hold.names, Vec::<String>::new());
        let unblocked = hold.limit(|_| (None, None));
        let resumed = hold.admit(None, PERIOD, &unblocked, at_interval).unwrap();
        assert_eq!(resumed, Admit::Run(window(100, 2)));
        assert_eq!(hold.backlog_first(), None);
        assert!(hold.stalled_since.is_none());
        assert!(hold.last_forced_resolve.is_none());
    }
}
