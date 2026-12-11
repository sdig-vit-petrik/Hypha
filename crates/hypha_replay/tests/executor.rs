//! The virtual clock and the executor's clocks and guard, through their public API. The pass
//! loop is tested with real nodes in `hypha_node`'s `tests/runtime/executor.rs`.
#![cfg(test)]

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use hypha_node::status::Error;
use hypha_node::timeline::HostClock;
use hypha_replay::executor::{Executor, VirtualClock};

/// The executor and simulated time are process-wide: a test of them holds the turn.
static SERIAL: Mutex<()> = Mutex::new(());

fn turn() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

#[test]
fn the_virtual_clock_reads_one_time_in_every_form() {
    let clock = VirtualClock::new();
    clock.set(5_000);
    let offset = clock.wall().nanos() - clock.steady().nanos();
    assert_ne!(offset, 0, "the wall clock reads a fixed offset from the steady clock");
    let first = clock.instant();
    clock.set(7_500);
    assert_eq!(clock.steady().nanos(), 7_500);
    assert_eq!(clock.wall().nanos(), 7_500 + offset);
    assert_eq!(clock.instant() - first, Duration::from_nanos(2_500));
    assert!(!clock.sleeps(), "a virtual clock never sleeps");
}

#[test]
fn a_wall_clock_past_the_range_reads_before_the_epoch() {
    let clock = VirtualClock::new();
    clock.set(i64::MAX);
    assert_eq!(clock.try_wall(), None);
    assert_eq!(clock.wall(), hypha_time::Time::ZERO);
}

#[test]
fn an_executor_moves_both_clocks_together_and_never_back() {
    let _turn = turn();
    let executor = Executor::new(1_000).expect("an executor");
    assert!(hypha_time::is_sim_time());
    assert_eq!(executor.now(), 1_000);
    executor.advance_to(2_500).expect("forward");
    assert_eq!(executor.now(), 2_500);
    assert_eq!(hypha_time::now().nanos(), 2_500);
    assert_eq!(executor.source().host_clock().steady().nanos(), 2_500);
    assert_eq!(executor.advance_to(2_499), Err(Error::ClockRewound));
    assert_eq!(executor.now(), 2_500);
    assert_eq!(executor.advance_to_next(&[]), Ok(None), "no wake, no move");
    assert_eq!(executor.now(), 2_500);
}

#[test]
fn one_executor_lives_in_a_process_and_its_drop_ends_simulated_time() {
    let _turn = turn();
    assert_eq!(Executor::new(-1).err(), Some(Error::InvalidArgument));
    let executor = Executor::new(0).expect("an executor");
    assert_eq!(Executor::new(0).err(), Some(Error::InvalidState));
    drop(executor);
    assert!(!hypha_time::is_sim_time());
    drop(Executor::new(0).expect("a new executor after the drop"));
}
