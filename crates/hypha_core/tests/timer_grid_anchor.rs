//! A grid timer without a phase fires nothing until it is anchored, and anchors once.

use hypha_core::timer::{Observation, Timer};
use hypha_time::{Duration, Time};

fn ms(millis: i64) -> Time {
    Time::from_nanos(millis.wrapping_mul(1_000_000))
}

#[test]
fn an_unanchored_grid_timer_observes_nothing_and_counts_no_missed_period() {
    let mut timer = Timer::awaiting_grid(Duration::from_millis(100));
    assert!(timer.awaiting_anchor() && timer.is_grid());
    for now in [ms(50), ms(5_000), ms(10)] {
        assert_eq!(timer.observe(now), Observation { fired: 0, rewound: false });
    }
    assert_eq!(timer.poll(ms(9_000)), 0);
    assert_eq!(timer.missed_count(), 0);
}

#[test]
fn the_first_anchor_sets_the_phase_and_a_later_one_changes_nothing() {
    let mut timer = Timer::awaiting_grid(Duration::from_millis(100));
    timer.anchor_grid(ms(250));
    assert!(!timer.awaiting_anchor());
    assert_eq!(timer.next_due(), ms(300));
    timer.anchor_grid(ms(910));
    assert_eq!(timer.next_due(), ms(300));
    assert_eq!(timer.poll(ms(300)), 1);
}
