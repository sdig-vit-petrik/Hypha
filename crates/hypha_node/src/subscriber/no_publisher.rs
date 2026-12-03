//! The no-publisher warning of a subscriber: when it is due.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// The no-publisher warning of a subscriber. Once its stream has had no publisher port for
/// `after`, it warns once, and at most once per [`NoPublisherWatch::QUIET`]. A publisher of
/// its own stream re-arms it: a later absence warns again after `after`.
#[derive(Debug)]
pub(super) struct NoPublisherWatch {
    /// Zero: no warning.
    pub(super) after: Duration,
    /// Host time of the last check; zero before the first.
    checked_nanos: AtomicU64,
    state: std::sync::Mutex<WatchState>,
}

/// What a [`NoPublisherWatch`] knows between two checks.
#[derive(Debug)]
struct WatchState {
    /// Since when the stream has had no publisher; `None` while it has one.
    absent_since: Option<std::time::Instant>,
    /// True when it has warned since the stream last had a publisher.
    reported: bool,
    /// Before this instant no further warning is written.
    quiet_until: Option<std::time::Instant>,
}

impl NoPublisherWatch {
    /// The shortest time between two warnings of one subscriber.
    const QUIET: Duration = Duration::from_secs(10);

    /// A watch that warns after `after`, counted from `since`. Zero warns never.
    pub(super) fn new(after: Duration, since: std::time::Instant) -> Self {
        Self {
            after,
            checked_nanos: AtomicU64::new(0),
            state: std::sync::Mutex::new(WatchState {
                absent_since: Some(since),
                reported: false,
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

    /// Whether the stream has a publisher port (`publisher` true) at `now`. True when the
    /// warning is due now: the stream has had none for the delay, this absence was not
    /// said yet, and no warning was written in the last [`Self::QUIET`].
    pub(super) fn observe(&self, publisher: bool, now: std::time::Instant) -> bool {
        let mut state = crate::locked(&self.state);
        if publisher {
            state.absent_since = None;
            state.reported = false;
            return false;
        }
        let since = *state.absent_since.get_or_insert(now);
        if self.after.is_zero() || now.duration_since(since) < self.after || state.reported {
            return false;
        }
        if state.quiet_until.is_some_and(|until| now < until) {
            return false;
        }
        state.reported = true;
        state.quiet_until = now.checked_add(Self::QUIET);
        true
    }
}
