//! Numeric and text checks for typed configuration values.

use hypha_core::parameter_constraints::NumberConstraint::{
    Finite, Negative, NonNegative, NonPositive, Positive, Range,
};
use hypha_core::parameter_constraints::nonempty;

/// The smallest step away from zero.
const TINY: f64 = f64::from_bits(1);

#[test]
fn a_constraint_accepts_the_finite_numbers_of_its_side_and_refuses_the_rest() {
    let range = Range { minimum: -2.0, maximum: 2.0 };
    let cases: [(_, &[f64], &[f64]); 6] = [
        // (constraint, accepted, refused)
        (Finite, &[f64::MIN, -TINY, 0.0, TINY, f64::MAX], &[]),
        (Positive, &[TINY, f64::MAX], &[0.0, -0.0, -TINY]),
        (NonNegative, &[0.0, -0.0, TINY, f64::MAX], &[-TINY]),
        (Negative, &[-TINY, f64::MIN], &[0.0, -0.0, TINY]),
        (NonPositive, &[0.0, -0.0, -TINY, f64::MIN], &[TINY]),
        (range, &[-2.0, 0.0, 2.0], &[-2.1, 2.1]),
    ];
    for (constraint, accepted, refused) in cases {
        for &value in accepted {
            assert!(constraint.accepts(value), "{constraint:?} accepts {value}");
        }
        for &value in refused.iter().chain(&[f64::NAN, f64::INFINITY, f64::NEG_INFINITY]) {
            assert!(!constraint.accepts(value), "{constraint:?} refuses {value}");
        }
    }
}

#[test]
fn a_range_with_invalid_bounds_accepts_nothing() {
    for (minimum, maximum, value) in
        [(2.0, 1.0, 1.5), (f64::NAN, 1.0, 0.0), (0.0, f64::INFINITY, 1.0)]
    {
        assert!(!Range { minimum, maximum }.accepts(value), "[{minimum}, {maximum}]");
    }
}

#[test]
fn text_is_nonempty_from_its_first_byte() {
    assert!(!nonempty(""));
    assert!(nonempty(" "));
}
