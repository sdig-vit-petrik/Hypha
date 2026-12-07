//! The supervision of an outgoing route's bus input: `silence_ms`, the longest gap
//! between two accepted messages, and `stagnation_ms`, the longest time the route's alive
//! field may keep one value.
//!
//! Time is the framework clock the caller passes in, so a test drives it with the
//! simulated clock.

use crate::field::Num;

/// What the supervision says about a bus input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Health {
    /// Every check holds.
    Fresh = 0,
    /// No message was accepted yet.
    Waiting = 1,
    /// The last accepted message is older than `silence_ms`.
    Silent = 2,
    /// The alive field kept one value for longer than `stagnation_ms`.
    Stagnant = 3,
}

const NANOS_PER_MILLI: i64 = 1_000_000;

/// The supervision state of one bus input.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Supervisor {
    silence_nanos: i64,
    stagnation_nanos: i64,
    last_arrival: Option<i64>,
    /// The alive field's value, and when it last changed.
    alive: Option<(Num, i64)>,
}

impl Supervisor {
    /// The supervision of a route; `stagnation_ms` applies only with an alive field.
    pub(crate) fn new(silence_ms: u32, stagnation_ms: u32, has_alive_field: bool) -> Self {
        let stagnation_ms = if has_alive_field { stagnation_ms } else { 0 };
        Self {
            silence_nanos: i64::from(silence_ms).saturating_mul(NANOS_PER_MILLI),
            stagnation_nanos: i64::from(stagnation_ms).saturating_mul(NANOS_PER_MILLI),
            last_arrival: None,
            alive: None,
        }
    }

    /// One message accepted at `now`, with the alive field's value.
    pub(crate) fn observe(&mut self, now: i64, alive: Option<Num>) {
        self.last_arrival = Some(now);
        if let Some(value) = alive {
            let changed = self.alive.is_none_or(|(last, _)| last != value);
            if changed {
                self.alive = Some((value, now));
            }
        }
    }

    /// The health at `now`.
    pub(crate) fn health(&self, now: i64) -> Health {
        let Some(arrival) = self.last_arrival else {
            return Health::Waiting;
        };
        let expired = |since: i64, limit: i64| limit > 0 && now.saturating_sub(since) > limit;
        if expired(arrival, self.silence_nanos) {
            return Health::Silent;
        }
        match self.alive {
            Some((_, changed)) if expired(changed, self.stagnation_nanos) => Health::Stagnant,
            _ => Health::Fresh,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Health, Num, Supervisor};

    const MS: i64 = 1_000_000;

    #[test]
    fn silence_and_stagnation_follow_the_clock_passed_in() {
        let mut supervisor = Supervisor::new(50, 200, true);
        assert_eq!(supervisor.health(0), Health::Waiting);
        supervisor.observe(0, Some(Num::Unsigned(1)));
        assert_eq!(supervisor.health(50 * MS), Health::Fresh, "the limit itself still holds");
        assert_eq!(supervisor.health(51 * MS), Health::Silent);
        for step in 1..=5 {
            supervisor.observe(step * 40 * MS, Some(Num::Unsigned(1)));
        }
        assert_eq!(supervisor.health(200 * MS), Health::Fresh);
        supervisor.observe(240 * MS, Some(Num::Unsigned(1)));
        assert_eq!(supervisor.health(240 * MS), Health::Stagnant, "the value stood since 0");
        supervisor.observe(260 * MS, Some(Num::Unsigned(2)));
        assert_eq!(supervisor.health(260 * MS), Health::Fresh, "a new value is alive again");
    }

    #[test]
    fn a_zero_limit_or_a_route_without_alive_field_checks_nothing() {
        let mut supervisor = Supervisor::new(0, 200, false);
        supervisor.observe(0, None);
        assert_eq!(supervisor.health(i64::MAX), Health::Fresh);
    }
}
