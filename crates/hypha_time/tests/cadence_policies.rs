//! The period kernel behind every timer and rate cycle: expiry counting, the missed-period
//! count, rewinds, the epoch grid, its anchor and the representable range.

use hypha_time::{Cadence, Duration, Throttle, Time};

fn ms(millis: i64) -> Time {
    Time::from_nanos(millis.saturating_mul(1_000_000))
}

const PERIOD: Duration = Duration::from_millis(100);

#[test]
fn every_expired_period_is_counted() {
    let mut polled = Cadence::new(PERIOD, Time::ZERO);

    let step = polled.advance(ms(200));
    assert_eq!(step.expired, 2, "the deadlines at 100 ms and 200 ms both expired");
    assert_eq!(polled.next_deadline(), ms(300));
}

#[test]
fn a_rewind_is_measured_from_the_latest_time_seen() {
    let mut polled = Cadence::new(PERIOD, Time::ZERO);
    assert!(!polled.advance(ms(50)).rewound);

    assert!(!polled.advance(ms(60)).rewound, "60 ms is not earlier than the latest 50 ms");
    let step = polled.advance(ms(40));
    assert!(step.rewound);
    assert_eq!(step.expired, 0, "a rewind expires nothing");
    assert_eq!(polled.next_deadline(), ms(140));
}

#[test]
fn a_grid_cadence_keeps_its_phase_after_a_rewind() {
    // A grid cadence stays on the multiples of the period, so a rewind to 130 ms
    // leaves the next deadline at 200 ms, not at 230 ms.
    let mut polled = Cadence::on_grid(PERIOD, Time::ZERO);
    assert_eq!(polled.advance(ms(250)).expired, 2, "the deadlines at 100 and 200 ms expire");
    assert_eq!(polled.next_deadline(), ms(300));

    let step = polled.advance(ms(130));
    assert!(step.rewound);
    assert_eq!(polled.next_deadline(), ms(200), "the first grid point after the rewind");
}

#[test]
fn an_unrepresentable_deadline_exhausts_the_period() {
    let start = Time::from_nanos(i64::MAX - 5);
    let period = Duration::from_nanos(10);
    let maximum = Time::from_nanos(i64::MAX);

    let mut polled = Cadence::new(period, start);
    assert_eq!(
        polled.advance(maximum).expired,
        0,
        "the first deadline is past the representable range, so it never fires"
    );
    assert_eq!(polled.advance(maximum).expired, 0, "an exhausted period never fires");
}

#[test]
fn a_period_exhausts_after_it_fires_at_the_maximum() {
    let period = Duration::from_nanos(10);
    let maximum = Time::from_nanos(i64::MAX);
    let mut polled = Cadence::new(period, Time::from_nanos(i64::MAX - 10));
    assert_eq!(polled.next_deadline(), maximum);

    assert_eq!(polled.advance(maximum).expired, 1, "the deadline at i64::MAX expires");
    assert_eq!(
        polled.advance(maximum).expired,
        0,
        "the next deadline is past the range, so the period is exhausted"
    );
}

#[test]
fn a_rewind_revives_an_exhausted_period() {
    let period = Duration::from_nanos(10);
    let maximum = Time::from_nanos(i64::MAX);
    let mut polled = Cadence::new(period, Time::from_nanos(i64::MAX - 10));
    polled.advance(maximum);
    assert_eq!(polled.advance(maximum).expired, 0);

    let rewound = Time::from_nanos(i64::MAX - 20);
    let step = polled.advance(rewound);
    assert!(step.rewound, "time moved back from the maximum");
    assert_eq!(polled.next_deadline(), Time::from_nanos(i64::MAX - 10));
    assert_eq!(polled.advance(Time::from_nanos(i64::MAX - 10)).expired, 1);
}

#[test]
fn a_zero_period_never_expires_and_moves_no_anchor() {
    let mut polled = Cadence::new(Duration::ZERO, Time::ZERO);
    assert_eq!(polled.advance(ms(1_000)).expired, 0);
    assert_eq!(polled.anchor(), Time::ZERO, "time is not observed without a positive period");

    let step = polled.advance(ms(-1));
    assert!(step.rewound, "a rewind is still reported against the recorded time");
    assert_eq!(polled.anchor(), Time::ZERO, "a rewind does not move the recorded time");
}

#[test]
fn a_host_cadence_fed_only_steady_readings_fires_each_period() {
    // A host schedule reads only the monotonic clock: one period per reading, no rewind.
    let mut host = Cadence::new(PERIOD, ms(5_000));
    for index in 1..=10_i64 {
        let step = host.advance(ms(5_000 + 100 * index));
        assert!(!step.rewound, "a steady reading never moves back");
        assert_eq!(step.expired, 1, "period {index} expires once");
    }
    assert_eq!(host.next_deadline(), ms(6_100));
}

#[test]
fn a_grid_cadence_without_a_positive_period_falls_back_to_a_plain_one() {
    for period in [Duration::ZERO, Duration::from_millis(-100)] {
        let mut grid = Cadence::on_grid(period, ms(250));
        let plain = Cadence::new(period, ms(250));
        assert_eq!(grid.next_deadline(), plain.next_deadline(), "{period:?}");
        assert_eq!(grid.advance(ms(10_000)).expired, 0, "{period:?} never expires");
    }
}

/// `Cadence::advance` as the runtime reads it: how many periods fired, saturated.
fn fired(cadence: &mut Cadence, now: Time) -> u32 {
    cadence.advance(now).fired()
}

#[test]
fn an_advance_reports_every_expired_period_and_counts_the_extra_ones_as_missed() {
    let mut cadence = Cadence::new(PERIOD, ms(0));
    let step = cadence.advance(ms(350));
    assert_eq!((step.fired(), step.missed, step.rewound), (3, 2, false));
    assert_eq!(cadence.missed_count(), 2);

    let rewound = Cadence::new(PERIOD, ms(1_000)).advance(ms(500));
    assert_eq!((rewound.fired(), rewound.missed, rewound.rewound), (0, 0, true));
}

#[test]
fn the_missed_count_wraps_after_the_maximum_value() {
    let far_future = Time::from_nanos(i64::MAX);
    let mut cadence = Cadence::new(Duration::from_nanos(1), Time::ZERO);
    assert!(fired(&mut cadence, far_future) > 0);
    let one_jump = cadence.missed_count();
    assert!(one_jump > u64::MAX / 3, "three jumps must pass the maximum value");

    for _replay in 0..2 {
        assert_eq!(fired(&mut cadence, Time::ZERO), 0);
        assert!(fired(&mut cadence, far_future) > 0);
    }

    assert_eq!(cadence.missed_count(), one_jump.wrapping_mul(3));
}

#[test]
fn an_unanchored_grid_cadence_fires_nothing_and_counts_no_missed_period() {
    let mut cadence = Cadence::awaiting_grid(PERIOD);
    assert!(cadence.awaiting_anchor() && cadence.is_grid());
    for now in [ms(50), ms(5_000), ms(10)] {
        let step = cadence.advance(now);
        assert_eq!((step.fired(), step.missed, step.rewound), (0, 0, false));
    }
    assert_eq!(cadence.missed_count(), 0);
}

#[test]
fn the_first_anchor_sets_the_phase_and_a_later_one_changes_nothing() {
    let mut cadence = Cadence::awaiting_grid(PERIOD);
    cadence.anchor_grid(ms(250));
    assert!(!cadence.awaiting_anchor());
    assert_eq!(cadence.next_deadline(), ms(300));
    cadence.anchor_grid(ms(910));
    assert_eq!(cadence.next_deadline(), ms(300));
    assert_eq!(fired(&mut cadence, ms(300)), 1);
}

#[test]
fn a_reset_restarts_the_period_from_the_reset_time_and_counts_no_missed_period() {
    let mut cadence = Cadence::new(PERIOD, Time::ZERO);
    cadence.reset(ms(250));
    assert_eq!(cadence.next_deadline(), ms(350));
    assert_eq!(fired(&mut cadence, ms(349)), 0);
    assert_eq!(fired(&mut cadence, ms(350)), 1);

    let mut earlier = Cadence::new(PERIOD, ms(1_000));
    earlier.reset(ms(500));
    assert_eq!(fired(&mut earlier, ms(600)), 1);
    assert_eq!(earlier.missed_count(), 0);

    let mut zero = Cadence::new(Duration::ZERO, Time::ZERO);
    zero.reset(ms(10));
    assert_eq!(fired(&mut zero, ms(1_000_000)), 0);
}

#[test]
fn a_rewound_cadence_fires_one_period_after_the_new_time() {
    // Each row: creation time, the readings with the periods each fires, the next deadline.
    type Row = (i64, &'static [(i64, u32)], i64);
    let rows: [Row; 4] = [
        (1_000_000, &[(1_000_100, 1), (5_000, 0), (5_099, 0), (5_100, 1)], 5_200),
        (1_000, &[(1_050, 0), (1_020, 0), (1_100, 0), (1_120, 1)], 1_220),
        (10_000, &[(2_000, 0)], 2_100),
        (1_000, &[(1_100, 1), (0, 0), (100, 1)], 200),
    ];
    for (start, readings, next) in rows {
        let mut cadence = Cadence::new(PERIOD, ms(start));
        for &(at, expected) in readings {
            assert_eq!(fired(&mut cadence, ms(at)), expected, "start {start}, reading {at}");
        }
        assert_eq!(cadence.next_deadline(), ms(next), "start {start}");
        assert_eq!(cadence.missed_count(), 0, "a rewind counts no missed period");
    }
}

#[test]
fn a_repeated_replay_fires_the_same_way_every_time() {
    let mut cadence = Cadence::new(PERIOD, ms(0));
    for _replay in 0..3 {
        let in_replay: u32 = (1..=10_i64).map(|step| fired(&mut cadence, ms(step * 100))).sum();
        assert_eq!(in_replay, 10, "each replay of one second fires ten periods");
        assert_eq!(fired(&mut cadence, ms(0)), 0, "the replay starts again");
    }
    assert_eq!(cadence.missed_count(), 0);
}

#[test]
fn a_rewind_restarts_an_exhausted_cadence() {
    let maximum = Time::from_nanos(i64::MAX);
    let mut cadence = Cadence::new(Duration::from_nanos(10), Time::from_nanos(i64::MAX - 5));
    assert_eq!(fired(&mut cadence, maximum), 0);
    assert_eq!(fired(&mut cadence, Time::from_nanos(i64::MAX - 20)), 0);
    assert_eq!(cadence.next_deadline(), Time::from_nanos(i64::MAX - 10));
    assert_eq!(fired(&mut cadence, Time::from_nanos(i64::MAX - 10)), 1);
}

#[test]
fn a_cadence_without_a_positive_period_reports_a_rewind_against_its_creation_time() {
    let mut cadence = Cadence::new(Duration::ZERO, ms(1_000));
    assert!(cadence.advance(ms(500)).rewound);
    assert!(cadence.advance(ms(999)).rewound, "the rewind did not move the recorded time");
    assert!(!cadence.advance(ms(1_000)).rewound);
}

/// A throttle lets one line through per interval and counts the lines it held back, on the
/// times the caller passes: the first line, those inside the interval, the line at its end.
#[test]
fn a_throttle_lets_one_line_through_per_interval_and_counts_the_rest() {
    let throttle = Throttle::new(1_000);
    let rows: [(u64, Option<u64>); 6] =
        [(5, Some(0)), (6, None), (1_004, None), (1_005, Some(2)), (1_005, None), (9_000, Some(1))];
    for (now, expected) in rows {
        assert_eq!(throttle.due(now), expected, "at {now}");
    }
}
