//! The acknowledgement rules of a lockstep `/clock`, shared by `hypha play` and the
//! clock driver of a simulator: which nodes take part, which have acknowledged a
//! `/clock` value, which has gone silent, and when the start barrier is met.
//!
//! A value is acknowledged once every participant has reported a clock at or beyond
//! it for a `/clock` sample sent at or after its send floor; host monotonic send time
//! tells a rewind's samples from the old ones.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// Longest start wait for the nodes a driver or player names.
pub const NAMED_START_TIMEOUT: Duration = Duration::from_secs(30);
/// How often an unacknowledged `/clock` value is sent again.
pub const CLOCK_RESEND_INTERVAL: Duration = Duration::from_millis(200);
/// The samples kept of `/clock_progress` for a node that is behind.
pub const PROGRESS_DEPTH: usize = 8;

/// The definition of `hypha_msgs/ReplayProgress` and the `next_nanos` of a participant that
/// knows of no event, for a tool that reports as a participant does.
pub use crate::replay_progress::{
    Activity, NO_NEXT_EVENT, REPLAY_PROGRESS_DEFINITION as PROGRESS_DEFINITION,
};

/// Bytes of a `rosgraph_msgs/Clock` payload: a ROS time, two `u32`.
pub const CLOCK_PAYLOAD_BYTES: usize = 8;
/// The first value, in seconds, that a `/clock` message cannot carry: it holds seconds in 32 bits.
const CLOCK_SECONDS_LIMIT: i64 = 1 << 32;
/// The largest `hypha_msgs/ReplayProgress` payload: name length prefix, the longest
/// node name, three `u64` and one `u32`.
pub const PROGRESS_MAX_PAYLOAD_BYTES: usize = 4 + hypha_core::port::MAX_NODE_NAME_LENGTH + 28;

/// The environment variable that turns the replay lockstep on for a whole launch: the
/// player and every node on simulated time read it. Unset, `0` or `false` is an open-loop
/// playback.
pub const LOCKSTEP_VARIABLE: &str = "HYPHA_ENABLE_LOCKSTEP";
/// The variable that [`LOCKSTEP_VARIABLE`] replaced. Its default was the opposite, so a
/// launch that still sets it is refused instead of changing mode in silence.
pub const RETIRED_LOCKSTEP_VARIABLE: &str = "HYPHA_REPLAY_LOCKSTEP";

/// The value `text` of the on/off environment variable `variable`: `1` or `true` is on,
/// `0` or `false` is off, in any letter case.
///
/// # Errors
/// A message naming the variable for any other text: a wrong deployment setting must stop
/// the process.
pub fn parse_switch(variable: &str, text: &str) -> Result<bool, String> {
    if text == "1" || text.eq_ignore_ascii_case("true") {
        Ok(true)
    } else if text == "0" || text.eq_ignore_ascii_case("false") {
        Ok(false)
    } else {
        Err(format!("{variable} must be 1, true, 0 or false, not '{text}'"))
    }
}

/// The on/off environment variable `variable`; unset is off.
///
/// # Errors
/// The message of [`parse_switch`], or one for a value that is not text.
pub fn switch_from_env(variable: &str) -> Result<bool, String> {
    match std::env::var(variable) {
        Ok(text) => parse_switch(variable, &text),
        Err(std::env::VarError::NotPresent) => Ok(false),
        Err(std::env::VarError::NotUnicode(_)) => Err(format!("{variable} is not readable text")),
    }
}

/// Whether the environment turns the replay lockstep on ([`LOCKSTEP_VARIABLE`]); unset is
/// off.
///
/// # Errors
/// The message of [`switch_from_env`], or one that names [`LOCKSTEP_VARIABLE`] when
/// [`RETIRED_LOCKSTEP_VARIABLE`] is set.
pub fn lockstep_from_env() -> Result<bool, String> {
    if std::env::var_os(RETIRED_LOCKSTEP_VARIABLE).is_some() {
        return Err(format!(
            "{RETIRED_LOCKSTEP_VARIABLE} is gone: the open loop is now the default; set \
             {LOCKSTEP_VARIABLE}=1 for the whole launch to play in the lockstep, and remove \
             {RETIRED_LOCKSTEP_VARIABLE}"
        ));
    }
    switch_from_env(LOCKSTEP_VARIABLE)
}

/// Whether `/clock` can carry `nanos`: a driver's start value and every step after it.
///
/// # Errors
/// A message naming the range when `nanos` is negative or 2^32 seconds or more.
pub fn check_clock_value(nanos: i64) -> Result<(), String> {
    const NANOS_PER_SECOND: i64 = 1_000_000_000;
    if (0..CLOCK_SECONDS_LIMIT * NANOS_PER_SECOND).contains(&nanos) {
        return Ok(());
    }
    Err(format!(
        "the start clock value {nanos} ns is outside what /clock carries: 0 s up to, not \
         including, {CLOCK_SECONDS_LIMIT} s"
    ))
}

/// What the player has heard from one node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Heard {
    /// The clock value of the node's newest report.
    pub clock_nanos: u64,
    /// The send time of the `/clock` sample of the node's newest report.
    pub sent_nanos: u64,
    /// When that report arrived.
    pub at: Instant,
    /// The earliest event the node knows of and has not run, from its newest report;
    /// [`NO_NEXT_EVENT`] for none.
    pub next_nanos: u64,
    /// The samples the node reported as sent since the current round began.
    pub sent_in_round: u64,
}

/// The nodes that take part in a replay, and what each has reported.
#[derive(Debug, Clone)]
pub struct Participants {
    heard: BTreeMap<String, Heard>,
    last_join: Instant,
}

impl Participants {
    /// No participant yet. `now` is the start of the start barrier.
    #[must_use]
    pub fn new(now: Instant) -> Self {
        Self { heard: BTreeMap::new(), last_join: now }
    }

    /// Records that `node` reported `clock_nanos` for the `/clock` sample sent at
    /// `sent_nanos`. Returns true when the node has not been heard from before.
    pub fn observe(&mut self, node: &str, clock_nanos: u64, sent_nanos: u64, now: Instant) -> bool {
        let quiet = Activity { next_nanos: NO_NEXT_EVENT, sent: 0 };
        self.observe_activity(node, clock_nanos, sent_nanos, quiet, now)
    }

    /// [`Self::observe`], with what the report says of the node's events and sends. The
    /// samples it sent add to those of the current round.
    pub fn observe_activity(
        &mut self,
        node: &str,
        clock_nanos: u64,
        sent_nanos: u64,
        activity: Activity,
        now: Instant,
    ) -> bool {
        let report = |before: u64| Heard {
            clock_nanos,
            sent_nanos,
            at: now,
            next_nanos: activity.next_nanos,
            sent_in_round: before.saturating_add(u64::from(activity.sent)),
        };
        // A node that reported before costs no allocation: only a new node gets a name.
        if let Some(heard) = self.heard.get_mut(node) {
            *heard = report(heard.sent_in_round);
            return false;
        }
        self.heard.insert(node.to_owned(), report(0));
        self.last_join = now;
        true
    }

    /// A new round begins: a `/clock` sample is about to go out. The samples the nodes
    /// reported as sent so far belong to the rounds before it.
    pub fn begin_round(&mut self) {
        self.heard.values_mut().for_each(|heard| heard.sent_in_round = 0);
    }

    /// What `node` last reported, or `None` when it has never reported.
    #[must_use]
    pub fn get(&self, node: &str) -> Option<&Heard> {
        self.heard.get(node)
    }

    /// The names of every participant, in order.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.heard.keys().cloned().collect()
    }

    /// The names of every participant, in order, without copying them.
    pub fn names_iter(&self) -> impl Iterator<Item = &str> {
        self.heard.keys().map(String::as_str)
    }

    /// When the newest participant first reported.
    #[must_use]
    pub fn last_join(&self) -> Instant {
        self.last_join
    }

    /// The number of participants.
    #[must_use]
    pub fn len(&self) -> usize {
        self.heard.len()
    }

    /// Whether no node has reported.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.heard.is_empty()
    }
}

/// The nodes of `required` that have not acknowledged the `/clock` sample for `value`, in
/// order: a node's newest report must be sent at or after `floor` with a clock at or
/// beyond `value`.
#[must_use]
pub fn unacknowledged(
    participants: &Participants,
    required: &[String],
    floor: u64,
    value: u64,
) -> Vec<String> {
    required
        .iter()
        .filter(|node| {
            participants
                .get(node)
                .is_none_or(|heard| heard.sent_nanos < floor || heard.clock_nanos < value)
        })
        .cloned()
        .collect()
}

/// How a round stands, without the names: [`Round`] with its lists left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoundKind {
    Waiting,
    Again,
    Settled,
}

/// The nodes of `required` that have not answered a sample sent at or after `newest_floor`.
fn unanswered<'a>(
    participants: &'a Participants,
    required: &'a [String],
    newest_floor: u64,
) -> impl Iterator<Item = &'a String> {
    required.iter().filter(move |node| {
        participants.get(node).is_none_or(|heard| heard.sent_nanos < newest_floor)
    })
}

/// The nodes of `required` that hold steps at `value` or sent a sample in the round.
fn busy_nodes<'a>(
    participants: &'a Participants,
    required: &'a [String],
    value: u64,
) -> impl Iterator<Item = &'a String> {
    required.iter().filter(move |node| {
        participants
            .get(node)
            .is_some_and(|heard| heard.clock_nanos < value || heard.sent_in_round > 0)
    })
}

/// [`round_state`] without building the lists of names.
fn round_kind(
    participants: &Participants,
    required: &[String],
    newest_floor: u64,
    value: u64,
) -> RoundKind {
    if unanswered(participants, required, newest_floor).next().is_some() {
        RoundKind::Waiting
    } else if busy_nodes(participants, required, value).next().is_some() {
        RoundKind::Again
    } else {
        RoundKind::Settled
    }
}

/// The most rounds in a row at one `/clock` value in which no participant's clock rose. A
/// loop with no delay, such as two triggered cycles that trigger each other at one instant,
/// sends in every round and never settles: the scheduler stops at this bound and names it.
pub const MAX_FRUITLESS_ROUNDS: u32 = 1000;

/// Where one round at a `/clock` value stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Round {
    /// Some of these participants have not answered the newest sample.
    Waiting(Vec<String>),
    /// Every participant answered the newest sample, and these still hold steps at the
    /// value or sent a sample in the round: the value goes out again.
    Again(Vec<String>),
    /// Every participant answered the newest sample at the value, and none sent: the value
    /// is settled.
    Settled,
}

/// Where the round of the `/clock` sample for `value`, sent at or after `newest_floor`,
/// stands for the participants `required`.
#[must_use]
pub fn round_state(
    participants: &Participants,
    required: &[String],
    newest_floor: u64,
    value: u64,
) -> Round {
    match round_kind(participants, required, newest_floor, value) {
        RoundKind::Waiting => {
            Round::Waiting(unanswered(participants, required, newest_floor).cloned().collect())
        }
        RoundKind::Again => {
            Round::Again(busy_nodes(participants, required, value).cloned().collect())
        }
        RoundKind::Settled => Round::Settled,
    }
}

/// The `/clock` value after the settled `value`: the earliest event any participant of
/// `required` knows of, and at most `end`, the last value the data published so far allows.
#[must_use]
pub fn next_value(participants: &Participants, required: &[String], value: u64, end: u64) -> u64 {
    let known = required.iter().filter_map(|node| participants.get(node));
    let earliest = known.map(|heard| heard.next_nanos).filter(|&next| next > value).min();
    earliest.map_or(end, |next| next.min(end)).max(value)
}

/// A participant that has reported nothing for the timeout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Silent {
    /// The node's name.
    pub node: String,
    /// The clock value of its last report, or `None` when it never reported.
    pub last_clock_nanos: Option<u64>,
}

/// The node of `pending` quiet the longest past `timeout`, counted from `since` or its
/// last report, whichever is later. A tie goes to the earlier node of `pending`.
#[must_use]
pub fn first_silent(
    participants: &Participants,
    pending: &[String],
    since: Instant,
    now: Instant,
    timeout: Duration,
) -> Option<Silent> {
    first_silent_among(participants, pending.iter(), since, now, timeout)
}

/// [`first_silent`] over any run of names, so that a caller need not collect them.
fn first_silent_among<'a>(
    participants: &Participants,
    pending: impl Iterator<Item = &'a String>,
    since: Instant,
    now: Instant,
    timeout: Duration,
) -> Option<Silent> {
    pending
        .filter_map(|node| {
            let heard = participants.get(node);
            let quiet_since = heard.map_or(since, |heard| heard.at.max(since));
            (now.saturating_duration_since(quiet_since) >= timeout).then_some((
                quiet_since,
                node,
                heard,
            ))
        })
        // `min_by_key` returns the first of equal minima, so a tie keeps the order of `pending`.
        .min_by_key(|(quiet_since, _, _)| *quiet_since)
        .map(|(_, node, heard)| Silent {
            node: node.clone(),
            last_clock_nanos: heard.map(|heard| heard.clock_nanos),
        })
}

/// Where the start barrier stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartState {
    /// Keep waiting.
    Waiting,
    /// The barrier is met. The nodes that reported are the participants.
    Ready,
    /// No node reported within the settle time. The replay paces by `--rate` alone.
    NoneSeen,
    /// Some node named by `--nodes` did not report within [`NAMED_START_TIMEOUT`].
    Missing(Vec<String>),
}

/// Where the start barrier stands at `now`.
///
///
/// With `named` empty the barrier is met once a node has reported and none has been
/// new for `settle`; with `named` set, once every named node has reported. A
/// connected publisher that has not reported delays the start by at most `settle`.
#[must_use]
pub fn start_state(
    participants: &Participants,
    named: &[String],
    started: Instant,
    now: Instant,
    settle: Duration,
    publishers: usize,
) -> StartState {
    let ready = if !named.is_empty() {
        let missing: Vec<String> =
            named.iter().filter(|node| participants.get(node).is_none()).cloned().collect();
        if missing.is_empty() {
            true
        } else if now.saturating_duration_since(started) >= NAMED_START_TIMEOUT {
            return StartState::Missing(missing);
        } else {
            false
        }
    } else if participants.is_empty() {
        return if now.saturating_duration_since(started) >= settle {
            StartState::NoneSeen
        } else {
            StartState::Waiting
        };
    } else {
        now.saturating_duration_since(participants.last_join()) >= settle
    };
    let unheard_publisher = publishers > participants.len();
    if ready && !(unheard_publisher && now.saturating_duration_since(started) < settle) {
        StartState::Ready
    } else {
        StartState::Waiting
    }
}

/// The payload of `rosgraph_msgs/Clock` for `nanos`: seconds, then nanoseconds, each a
/// little-endian `u32`. `None` when the seconds do not fit or `nanos` is negative.
#[must_use]
pub fn clock_payload(nanos: i64) -> Option<[u8; CLOCK_PAYLOAD_BYTES]> {
    const NANOS_PER_SECOND: i64 = 1_000_000_000;
    let secs = u32::try_from(nanos.div_euclid(NANOS_PER_SECOND)).ok()?.to_le_bytes();
    let subsec = u32::try_from(nanos.rem_euclid(NANOS_PER_SECOND)).ok()?.to_le_bytes();
    let mut payload = [0_u8; CLOCK_PAYLOAD_BYTES];
    let (head, tail) = payload.split_at_mut(4);
    head.copy_from_slice(&secs);
    tail.copy_from_slice(&subsec);
    Some(payload)
}

mod driver;
pub use driver::{DriverAction, DriverOptions, DriverSchedule};

#[cfg(test)]
mod tests;
