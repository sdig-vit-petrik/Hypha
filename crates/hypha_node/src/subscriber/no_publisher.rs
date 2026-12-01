//! The no-publisher warning of a subscriber: when it is due, and what it names.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

/// The no-publisher warning of a subscriber. Once its stream has had no publisher for
/// `after`, it warns, naming the other schemas of its topic that are published; it warns
/// again when those change while its stream still has none, at most once per
/// [`NoPublisherWatch::QUIET`]. A publisher of its own stream re-arms it: a later absence
/// warns again after `after`.
#[derive(Debug)]
pub(super) struct NoPublisherWatch {
    /// Zero: no warning. The stream and the other schemas are checked all the same.
    pub(super) after: Duration,
    /// Host time of the last check; zero before the first.
    checked_nanos: AtomicU64,
    /// True when a sample arrived since the last check.
    delivered: AtomicBool,
    /// Host time of the last check that found a delivery; zero for none yet.
    delivered_nanos: AtomicU64,
    /// Whether the stream had a publisher port at the last check.
    ports: AtomicBool,
    state: std::sync::Mutex<WatchState>,
}

/// What a [`NoPublisherWatch`] knows between two checks.
#[derive(Debug)]
struct WatchState {
    /// Since when the stream has had no publisher; `None` while it has one.
    absent_since: Option<std::time::Instant>,
    /// The other schemas the last warning named; `None` when it has not warned since the
    /// stream last had a publisher.
    reported: Option<Vec<hypha_iceoryx2::RecordedStream>>,
    /// Before this instant no further warning is written.
    quiet_until: Option<std::time::Instant>,
}

/// What a check of a [`NoPublisherWatch`] decided.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum WatchDecision {
    /// Nothing to say now.
    Quiet,
    /// The stream had no publisher for the delay.
    Absent,
}

impl NoPublisherWatch {
    /// The shortest time between two warnings of one subscriber.
    const QUIET: Duration = Duration::from_secs(10);

    /// A watch that warns after `after`, counted from `since`. Zero warns never.
    pub(super) fn new(after: Duration, since: std::time::Instant) -> Self {
        Self {
            after,
            checked_nanos: AtomicU64::new(0),
            delivered: AtomicBool::new(false),
            delivered_nanos: AtomicU64::new(0),
            ports: AtomicBool::new(false),
            state: std::sync::Mutex::new(WatchState {
                absent_since: Some(since),
                reported: None,
                quiet_until: None,
            }),
        }
    }

    /// How often the stream is checked: once a second, or once per `after` when that is
    /// shorter.
    pub(super) fn check_nanos(&self) -> u64 {
        let after = u64::try_from(self.after.as_nanos()).unwrap_or(u64::MAX);
        if after == 0 { 1_000_000_000 } else { after.clamp(1, 1_000_000_000) }
    }

    /// True when a check is due at host time `now_nanos`. At most one caller gets `true`
    /// per interval.
    pub(super) fn due(&self, now_nanos: u64) -> bool {
        let last = self.checked_nanos.load(Ordering::Acquire);
        if last != 0 && now_nanos.saturating_sub(last) < self.check_nanos() {
            return false;
        }
        self.checked_nanos
            .compare_exchange(last, now_nanos.max(1), Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Note whether the stream has a publisher port now; true when that changed since the
    /// last check.
    pub(super) fn ports_changed(&self, ports: bool) -> bool {
        self.ports.swap(ports, Ordering::Relaxed) != ports
    }

    /// Note that a sample arrived: its publisher is alive.
    pub(super) fn note_sample(&self) {
        self.delivered.store(true, Ordering::Relaxed);
    }

    /// True when a sample arrived within the warning delay (one second without a warning)
    /// before `now_nanos`, as seen by the checks. A stream that delivers has a live
    /// publisher, whatever a refresh of its topic last found.
    pub(super) fn delivering(&self, now_nanos: u64) -> bool {
        if self.delivered.swap(false, Ordering::Relaxed) {
            self.delivered_nanos.store(now_nanos.max(1), Ordering::Relaxed);
        }
        let last = self.delivered_nanos.load(Ordering::Relaxed);
        let window = if self.after.is_zero() {
            1_000_000_000
        } else {
            u64::try_from(self.after.as_nanos()).unwrap_or(u64::MAX)
        };
        last != 0 && now_nanos.saturating_sub(last) <= window
    }

    /// Whether the stream's publisher is there (`publisher` true) at `now`, and what that
    /// means for the warning.
    pub(super) fn observe(&self, publisher: bool, now: std::time::Instant) -> WatchDecision {
        let mut state = crate::locked(&self.state);
        if publisher {
            state.absent_since = None;
            state.reported = None;
            return WatchDecision::Quiet;
        }
        let since = *state.absent_since.get_or_insert(now);
        if self.after.is_zero() || now.duration_since(since) < self.after {
            return WatchDecision::Quiet;
        }
        WatchDecision::Absent
    }

    /// True when a warning naming `published`, the other schemas of the topic, is due at
    /// `now`: they differ from the last warning's and no warning was written in the last
    /// [`Self::QUIET`]. They then become the last warning's.
    pub(super) fn report(
        &self,
        published: &[hypha_iceoryx2::RecordedStream],
        now: std::time::Instant,
    ) -> bool {
        let mut state = crate::locked(&self.state);
        let unchanged = state.reported.as_deref() == Some(published);
        let quiet = state.quiet_until.is_some_and(|until| now < until);
        if unchanged || quiet {
            return false;
        }
        state.reported = Some(published.to_vec());
        state.quiet_until = now.checked_add(Self::QUIET);
        true
    }
}
