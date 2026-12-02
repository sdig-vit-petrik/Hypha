//! Typed clock domains: monotonic host time and framework time.
//!
//! On host time hypha uses two clocks on purpose: the UTC wall clock for framework time
//! and send stamps, and `CLOCK_MONOTONIC` for ages, silence limits, timers, and
//! fallbacks. Representing both as distinct types prevents accidental cross-clock
//! comparison or subtraction at compile time:
//!
//! ```compile_fail
//! use hypha_time::{FrameworkTime, MonotonicTime};
//!
//! let steady = MonotonicTime::from_nanos(100);
//! let stamp = FrameworkTime::from_nanos(100);
//! let _ = steady < stamp;
//! ```
//!
//! ```compile_fail
//! use hypha_time::{FrameworkTime, MonotonicTime};
//!
//! let steady = MonotonicTime::from_nanos(100);
//! let stamp = FrameworkTime::from_nanos(100);
//! let _ = steady - stamp;
//! ```
//!
//! ```compile_fail
//! use hypha_time::{FrameworkTime, MonotonicTime};
//!
//! let steady = MonotonicTime::from_nanos(100);
//! let stamp = FrameworkTime::from_nanos(100);
//! let _ = steady == stamp;
//! ```

use core::fmt;
use core::ops::{Add, AddAssign, Sub};

use crate::Duration;
use crate::format::format_nanos;

/// A host monotonic instant (`CLOCK_MONOTONIC`) with nanosecond resolution.
///
/// Ignores simulated time and system wall-clock steps. Used for transport send times,
/// capture clocks, silence limits, host timers, and fallbacks.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct MonotonicTime {
    nanoseconds: i64,
}

/// A framework instant with nanosecond resolution.
///
/// Reads the UTC wall clock on host time, or the simulated clock under replay. Used for
/// framework send stamps, `hypha::now()`, replay cuts, and simulated-time deadlines.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct FrameworkTime {
    nanoseconds: i64,
}

impl MonotonicTime {
    /// The zero monotonic instant.
    pub const ZERO: Self = Self { nanoseconds: 0 };

    /// Construct a monotonic instant from raw nanoseconds.
    #[must_use]
    pub const fn from_nanos(nanos: i64) -> Self {
        Self { nanoseconds: nanos }
    }

    /// Raw nanosecond count.
    #[must_use]
    pub const fn nanos(self) -> i64 {
        self.nanoseconds
    }

    /// True when the instant is zero.
    #[must_use]
    pub const fn is_zero(self) -> bool {
        self.nanoseconds == 0
    }

    /// Checked addition of a [`Duration`]. Returns `None` on overflow.
    #[must_use]
    pub const fn checked_add(self, span: Duration) -> Option<Self> {
        match self.nanoseconds.checked_add(span.nanos()) {
            Some(nanoseconds) => Some(Self { nanoseconds }),
            None => None,
        }
    }

    /// Checked subtraction of a [`Duration`]. Returns `None` on overflow.
    #[must_use]
    pub const fn checked_sub(self, span: Duration) -> Option<Self> {
        match self.nanoseconds.checked_sub(span.nanos()) {
            Some(nanoseconds) => Some(Self { nanoseconds }),
            None => None,
        }
    }

    /// Checked signed span `self - earlier`. Returns `None` on overflow.
    #[must_use]
    pub const fn checked_duration_since(self, earlier: Self) -> Option<Duration> {
        match self.nanoseconds.checked_sub(earlier.nanoseconds) {
            Some(nanos) => Some(Duration::from_nanos(nanos)),
            None => None,
        }
    }

    /// Map a framework send `stamp` onto the host monotonic clock using a paired
    /// `(steady, wall)` reading taken together: `steady - (wall - stamp).max(0)`.
    ///
    /// A stamp ahead of `wall` maps to `steady` (age zero). Returns `None` on
    /// arithmetic overflow.
    #[must_use]
    pub const fn from_framework_stamp(
        steady: Self,
        wall: FrameworkTime,
        stamp: FrameworkTime,
    ) -> Option<Self> {
        let Some(age) = wall.checked_duration_since(stamp) else {
            return None;
        };
        let clamped = if age.nanos() > 0 { age } else { Duration::ZERO };
        steady.checked_sub(clamped)
    }
}

impl Add<Duration> for MonotonicTime {
    type Output = Self;
    fn add(self, span: Duration) -> Self {
        Self { nanoseconds: self.nanoseconds.saturating_add(span.nanos()) }
    }
}

impl Sub<Duration> for MonotonicTime {
    type Output = Self;
    fn sub(self, span: Duration) -> Self {
        Self { nanoseconds: self.nanoseconds.saturating_sub(span.nanos()) }
    }
}

impl Sub for MonotonicTime {
    type Output = Duration;
    fn sub(self, other: Self) -> Duration {
        Duration::from_nanos(self.nanoseconds.saturating_sub(other.nanoseconds))
    }
}

impl AddAssign<Duration> for MonotonicTime {
    fn add_assign(&mut self, span: Duration) {
        self.nanoseconds = self.nanoseconds.saturating_add(span.nanos());
    }
}

impl fmt::Display for MonotonicTime {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        format_nanos(self.nanoseconds, out)
    }
}

impl FrameworkTime {
    /// The zero framework instant, which means "time is not yet known".
    pub const ZERO: Self = Self { nanoseconds: 0 };

    /// Construct a framework instant from raw nanoseconds.
    #[must_use]
    pub const fn from_nanos(nanos: i64) -> Self {
        Self { nanoseconds: nanos }
    }

    /// Raw nanosecond count.
    #[must_use]
    pub const fn nanos(self) -> i64 {
        self.nanoseconds
    }

    /// This time as a UTC date. Meaningful on host wall time.
    #[must_use]
    pub const fn utc(self) -> crate::Utc {
        crate::Utc::new(self.nanoseconds)
    }

    /// The instant in seconds.
    #[must_use]
    pub fn seconds(self) -> f64 {
        Duration::from_nanos(self.nanoseconds).seconds()
    }

    /// True when the instant is zero.
    #[must_use]
    pub const fn is_zero(self) -> bool {
        self.nanoseconds == 0
    }

    /// Checked addition of a [`Duration`]. Returns `None` on overflow.
    #[must_use]
    pub const fn checked_add(self, span: Duration) -> Option<Self> {
        match self.nanoseconds.checked_add(span.nanos()) {
            Some(nanoseconds) => Some(Self { nanoseconds }),
            None => None,
        }
    }

    /// Checked subtraction of a [`Duration`]. Returns `None` on overflow.
    #[must_use]
    pub const fn checked_sub(self, span: Duration) -> Option<Self> {
        match self.nanoseconds.checked_sub(span.nanos()) {
            Some(nanoseconds) => Some(Self { nanoseconds }),
            None => None,
        }
    }

    /// Checked signed span `self - earlier`. Returns `None` on overflow.
    #[must_use]
    pub const fn checked_duration_since(self, earlier: Self) -> Option<Duration> {
        match self.nanoseconds.checked_sub(earlier.nanoseconds) {
            Some(nanos) => Some(Duration::from_nanos(nanos)),
            None => None,
        }
    }
}

impl Add<Duration> for FrameworkTime {
    type Output = Self;
    fn add(self, span: Duration) -> Self {
        Self { nanoseconds: self.nanoseconds.saturating_add(span.nanos()) }
    }
}

impl Sub<Duration> for FrameworkTime {
    type Output = Self;
    fn sub(self, span: Duration) -> Self {
        Self { nanoseconds: self.nanoseconds.saturating_sub(span.nanos()) }
    }
}

impl Sub for FrameworkTime {
    type Output = Duration;
    fn sub(self, other: Self) -> Duration {
        Duration::from_nanos(self.nanoseconds.saturating_sub(other.nanoseconds))
    }
}

impl AddAssign<Duration> for FrameworkTime {
    fn add_assign(&mut self, span: Duration) {
        self.nanoseconds = self.nanoseconds.saturating_add(span.nanos());
    }
}

impl fmt::Display for FrameworkTime {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        format_nanos(self.nanoseconds, out)
    }
}

#[cfg(test)]
mod tests {
    use super::{FrameworkTime, MonotonicTime};
    use crate::Duration;

    #[test]
    fn maps_past_and_future_framework_stamps_onto_monotonic_clock() {
        let steady = MonotonicTime::from_nanos(5_000);
        let wall = FrameworkTime::from_nanos(1_000_000);
        // Past stamp: age 250 ns is subtracted from steady.
        assert_eq!(
            MonotonicTime::from_framework_stamp(steady, wall, FrameworkTime::from_nanos(999_750)),
            Some(MonotonicTime::from_nanos(4_750))
        );
        // Future stamp: clamped to steady (age 0).
        assert_eq!(
            MonotonicTime::from_framework_stamp(steady, wall, FrameworkTime::from_nanos(1_000_500)),
            Some(steady)
        );
    }

    #[test]
    fn mapping_overflow_returns_none() {
        assert_eq!(
            MonotonicTime::from_framework_stamp(
                MonotonicTime::from_nanos(i64::MIN),
                FrameworkTime::from_nanos(100),
                FrameworkTime::from_nanos(50),
            ),
            None
        );
        assert_eq!(
            MonotonicTime::from_framework_stamp(
                MonotonicTime::from_nanos(100),
                FrameworkTime::from_nanos(i64::MAX),
                FrameworkTime::from_nanos(-1),
            ),
            None
        );
    }

    #[test]
    fn same_domain_arithmetic_saturates_and_checked_detects_overflow() {
        let m = MonotonicTime::from_nanos(100);
        assert_eq!(m + Duration::from_nanos(50), MonotonicTime::from_nanos(150));
        assert_eq!(m - MonotonicTime::from_nanos(40), Duration::from_nanos(60));
        assert_eq!(MonotonicTime::from_nanos(i64::MAX).checked_add(Duration::from_nanos(1)), None);

        let f = FrameworkTime::from_nanos(200);
        assert_eq!(f + Duration::from_nanos(25), FrameworkTime::from_nanos(225));
        assert_eq!(f - FrameworkTime::from_nanos(50), Duration::from_nanos(150));
        assert_eq!(FrameworkTime::from_nanos(i64::MIN).checked_sub(Duration::from_nanos(1)), None);
    }

    /// The rest of each domain's arithmetic: subtraction and accumulation saturate, the
    /// checked forms report overflow, and both print as `Time` does (#193).
    #[test]
    fn each_domain_saturates_reports_overflow_and_prints_as_time() {
        let span = Duration::from_nanos(30);
        let mut monotonic = MonotonicTime::from_nanos(100);
        monotonic += span;
        assert_eq!(monotonic, MonotonicTime::from_nanos(130));
        assert_eq!(monotonic - span, MonotonicTime::from_nanos(100));
        assert_eq!(MonotonicTime::from_nanos(i64::MIN) - span, MonotonicTime::from_nanos(i64::MIN));
        assert_eq!(
            monotonic.checked_duration_since(MonotonicTime::from_nanos(30)),
            Some(Duration::from_nanos(100))
        );
        assert_eq!(MonotonicTime::from_nanos(i64::MIN).checked_duration_since(monotonic), None);
        assert!(MonotonicTime::from_nanos(0).is_zero() && !monotonic.is_zero());

        let mut framework = FrameworkTime::from_nanos(i64::MAX - 10);
        framework += span;
        assert_eq!(framework, FrameworkTime::from_nanos(i64::MAX));
        assert_eq!(FrameworkTime::from_nanos(i64::MIN) - span, FrameworkTime::from_nanos(i64::MIN));
        assert_eq!(
            FrameworkTime::from_nanos(5).checked_add(span),
            Some(FrameworkTime::from_nanos(35))
        );
        assert_eq!(framework.checked_add(span), None);
        assert!(FrameworkTime::ZERO.is_zero() && !framework.is_zero());

        let stamp = 12_250_000_000;
        let time = crate::Time::from_nanos(stamp);
        // 12.25 s is exact in binary, so the bits compare.
        assert_eq!(FrameworkTime::from_nanos(stamp).seconds().to_bits(), 12.25_f64.to_bits());
        assert_eq!(FrameworkTime::from_nanos(stamp).utc().to_string(), time.utc().to_string());
        assert_eq!(FrameworkTime::from_nanos(stamp).to_string(), "12.250000000");
        assert_eq!(MonotonicTime::from_nanos(stamp).to_string(), time.to_string());
    }
}
