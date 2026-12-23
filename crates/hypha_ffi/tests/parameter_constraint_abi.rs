#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires"
)]
//! Configuration value checks through the C ABI.

use std::ptr;

use hypha_ffi::*;

/// Each number of the C enum reaches its own check; which values a check accepts is tested in
/// `hypha_core`.
#[test]
fn a_number_is_checked_by_the_constraint_its_caller_names() {
    use HyphaNumberConstraint::{Finite, Negative, NonNegative, NonPositive, Positive, Range};
    // (constraint, whether it accepts -1, 0, 1 and 3); the range is 0 to 2.
    let cases = [
        (Finite, [true, true, true, true]),
        (Positive, [false, false, true, true]),
        (Range, [false, true, true, false]),
        (NonNegative, [false, true, true, true]),
        (Negative, [true, false, false, false]),
        (NonPositive, [true, true, false, false]),
    ];
    for (constraint, accepted) in cases {
        let checked = [-1.0, 0.0, 1.0, 3.0].map(|value| {
            hypha_param_validate_number(value, constraint as u32, 0.0, 2.0) == HyphaStatus::Ok
        });
        assert_eq!(checked, accepted, "constraint {}", constraint as u32);
    }
    for unknown in [6, u32::MAX] {
        let status = hypha_param_validate_number(1.0, unknown, 0.0, 2.0);
        assert_eq!(status, HyphaStatus::InvalidArgument, "constraint {unknown}");
    }
    let refused = hypha_param_validate_number(f64::NAN, Finite as u32, 0.0, 2.0);
    assert_eq!(refused, HyphaStatus::InvalidArgument);
}

#[test]
fn nonempty_refuses_empty_null_and_invalid_text() {
    let text = "topic";
    let accepted = unsafe { hypha_param_validate_nonempty(text.as_ptr().cast(), text.len()) };
    assert_eq!(accepted, HyphaStatus::Ok);
    let empty = unsafe { hypha_param_validate_nonempty(text.as_ptr().cast(), 0) };
    assert_eq!(empty, HyphaStatus::InvalidArgument);
    let null = unsafe { hypha_param_validate_nonempty(ptr::null(), 4) };
    assert_eq!(null, HyphaStatus::InvalidArgument);
    let invalid = [0xff_u8, 0xfe];
    let not_utf8 = unsafe { hypha_param_validate_nonempty(invalid.as_ptr().cast(), invalid.len()) };
    assert_eq!(not_utf8, HyphaStatus::InvalidArgument);
}
