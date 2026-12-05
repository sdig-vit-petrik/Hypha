#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires"
)]
//! The lockstep clock driver allocates nothing per poll or per report in steady state.
//!
//! This test binary owns a counting global allocator; it needs `unsafe`, which only the
//! C boundary crate may use.
#![expect(
    clippy::expect_used,
    reason = "a failed test setup should stop the test with its message"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::{Duration, Instant};

use hypha_replay::rules::clock_barrier::{Activity, DriverAction, DriverOptions, DriverSchedule};

/// Counts the allocations made by the thread that has counting switched on.
struct CountingAllocator;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

fn count_allocation() {
    let _ = COUNTING.try_with(|on| {
        if on.get() {
            let _ = ALLOCATIONS.try_with(|count| count.set(count.get().saturating_add(1)));
        }
    });
}

// SAFETY: every call forwards to the system allocator with the same arguments.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count_allocation();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count_allocation();
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn allocations_during(work: impl FnOnce()) -> usize {
    ALLOCATIONS.with(|count| count.set(0));
    COUNTING.with(|on| on.set(true));
    work();
    COUNTING.with(|on| on.set(false));
    ALLOCATIONS.with(Cell::get)
}

const POLLS: u32 = 1000;
const QUIET: Activity = Activity { next_nanos: u64::MAX, sent: 0 };

fn schedule(now: Instant) -> DriverSchedule {
    let options = DriverOptions {
        start_nanos: 0,
        period_nanos: 10,
        timeout: Duration::from_secs(60),
        real_time_factor: None,
        expected: vec!["a".to_owned(), "b".to_owned()],
        lockstep: true,
    };
    DriverSchedule::new(options, now).expect("valid options")
}

#[test]
fn a_new_node_allocates_so_the_counter_sees_a_name() {
    let now = Instant::now();
    let mut schedule = schedule(now);
    assert!(allocations_during(|| schedule.observe("a", 0, 1, now)) > 0);
}

#[test]
fn a_waiting_poll_and_a_report_of_a_known_node_allocate_nothing() {
    let now = Instant::now();
    let mut schedule = schedule(now);
    assert_eq!(schedule.next(now), DriverAction::Announce { value: 0 });
    schedule.sent(0, 5, now);
    schedule.observe("a", 0, 5, now);
    schedule.observe("b", 0, 6, now);
    assert_eq!(schedule.next(now), DriverAction::Step { deadline: 10 });
    schedule.sent(10, 20, now);
    // The first poll of a join builds the sorted names, and a late node adds to them.
    schedule.observe("c", 0, 1, now);
    assert_eq!(schedule.next(now), DriverAction::Wait);

    let polling = allocations_during(|| {
        for _ in 0..POLLS {
            // `a` and `b` answered the value before the floor: the round still waits.
            assert_eq!(schedule.next(now), DriverAction::Wait);
        }
    });
    assert_eq!(polling, 0, "a waiting poll allocated");

    let reporting = allocations_during(|| {
        for _ in 0..POLLS {
            schedule.observe("a", 0, 5, now);
            schedule.observe_activity("b", 0, 6, QUIET, now);
        }
    });
    assert_eq!(reporting, 0, "a report of a known node allocated");
}

#[test]
fn settling_polls_and_rounds_that_go_again_allocate_nothing() {
    let now = Instant::now();
    let mut schedule = schedule(now);
    assert_eq!(schedule.next(now), DriverAction::Announce { value: 0 });
    schedule.sent(0, 5, now);
    schedule.observe("a", 0, 5, now);
    schedule.observe("b", 0, 6, now);
    // Warm up the round counter, whose buffer is built once.
    let busy = Activity { next_nanos: u64::MAX, sent: 1 };
    schedule.observe_activity("a", 0, 7, busy, now);
    assert_eq!(schedule.next(now), DriverAction::Announce { value: 0 });

    let again = allocations_during(|| {
        // Fewer rounds than `MAX_FRUITLESS_ROUNDS`, which would fail the run.
        for _ in 0..POLLS / 2 {
            schedule.observe_activity("a", 0, 7, busy, now);
            assert_eq!(schedule.next(now), DriverAction::Announce { value: 0 });
        }
    });
    assert_eq!(again, 0, "a round that goes again allocated");

    schedule.observe("a", 0, 8, now);
    let settled = allocations_during(|| {
        assert_eq!(schedule.next(now), DriverAction::Step { deadline: 10 });
    });
    assert_eq!(settled, 0, "a settled poll allocated");
}
