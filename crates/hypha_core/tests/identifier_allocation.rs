//! Identifier allocation wraps, and never hands out zero or a live identifier.

use hypha_core::port::dispatch::{LAST_NATIVE_IDENTIFIER as LAST, next_free_identifier};

#[test]
fn the_next_free_identifier_skips_the_live_ones_and_wraps_past_zero() {
    let cases: [(u64, &[u64], u64); 6] = [
        // (previous, live, next)
        (0, &[], 1),
        (41, &[], 42),
        (LAST - 1, &[], LAST),
        (LAST, &[], 1),
        (4, &[5, 6], 7),
        (LAST - 1, &[LAST, 1, 2], 3),
    ];
    for (previous, live, next) in cases {
        let found = next_free_identifier(previous, live.len(), |id| live.contains(&id));
        assert_eq!(found, Some(next), "after {previous} with {live:?} live");
    }
}

#[test]
fn a_count_lower_than_the_identifiers_in_use_ends_the_search() {
    assert_eq!(next_free_identifier(0, 3, |_| true), None);
}
