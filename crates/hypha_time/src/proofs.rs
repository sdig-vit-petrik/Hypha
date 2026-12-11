//! Kani proofs of the period kernel and of the span conversion, for every `i64` time and
//! period (`scripts/kani.sh`). The expiry path of `Cadence::advance` and the grid divide
//! two `i128` values: CBMC turns that into a bit-level divider it does not solve in hours,
//! so `tests/cadence_policies.rs` covers those paths.

use core::time::Duration as StdDuration;

use crate::{Cadence, Duration, Time};

/// A deadline short of the latest time is exact; the latest time may be saturated.
fn exact(deadline: Time) -> bool {
    deadline.nanos() < i64::MAX
}

/// A new cadence of any period at any time has its deadline one period later, saturated
/// at the bounds of the time range.
#[kani::proof]
fn first_deadline_is_one_period_later() {
    let period = Duration::from_nanos(kani::any());
    let start = Time::from_nanos(kani::any());
    let cadence = Cadence::new(period, start);
    assert_eq!(cadence.next_deadline().nanos(), start.nanos().saturating_add(period.nanos()));
    assert_eq!(cadence.anchor(), start);
}

/// An advance before the deadline expires nothing and keeps the deadline; an advance to an
/// earlier time reports the rewind and sets an exact deadline after it.
#[kani::proof]
fn advance_before_the_deadline() {
    let period = Duration::from_nanos(kani::any());
    let mut cadence = Cadence::new(period, Time::from_nanos(kani::any()));
    let before = cadence.next_deadline();
    let anchor = cadence.anchor();
    let now = Time::from_nanos(kani::any());
    kani::assume(now < before || now < anchor);
    let step = cadence.advance(now);
    assert_eq!(step.expired, 0);
    assert_eq!(step.rewound, now < anchor);
    if step.rewound && period.is_positive() {
        let after = cadence.next_deadline();
        assert!(!exact(after) || after > now);
    } else if !step.rewound {
        assert_eq!(cadence.next_deadline(), before);
    }
}

/// Any standard span converts without a panic, to its nanoseconds or to the latest span.
#[kani::proof]
fn std_spans_saturate() {
    let nanos: u32 = kani::any();
    kani::assume(nanos < 1_000_000_000);
    let span = StdDuration::new(kani::any(), nanos);
    let converted = Duration::from_std(span);
    assert!(converted.nanos() >= 0);
    let expected = i64::try_from(span.as_nanos()).unwrap_or(i64::MAX);
    assert_eq!(converted.nanos(), expected);
}
