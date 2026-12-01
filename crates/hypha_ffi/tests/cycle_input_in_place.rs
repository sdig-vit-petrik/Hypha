//! A cycle input reads a large message in place, where it arrived: the step's view points
//! into the subscriber's slot, a slot goes back once every binding took its sample, and a
//! sample held past the borrow budget is copied out, counted, with its bytes unchanged.
#![expect(clippy::expect_used, reason = "a failing test stops with its message")]

mod common;
use crate::common::in_place::{rig, run, send};

use std::sync::{Mutex, PoisonError};

use hypha_ffi::*;

static SERIAL: Mutex<()> = Mutex::new(());

#[test]
fn arrivals_read_each_large_frame_in_place_and_give_the_slot_back_once_taken() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    let rig = unsafe { rig(HyphaCycleInputMode::Queued) };
    for value in 1..=6_u8 {
        unsafe { send(rig.publisher, value) };
        run(rig.waitset, 30_000_000);
        let (in_place, copied) = rig.in_place();
        assert!(in_place <= 1, "frame {value} at most is read in place, the ones before went back");
        assert_eq!(copied, 0, "a frame each step takes is never copied");
    }
    let steps: Vec<(u8, bool)> = rig.steps().into_iter().flatten().collect();
    assert_eq!(steps, (1..=6).map(|value| (value, true)).collect::<Vec<_>>());
    let in_step = std::mem::take(&mut *rig.seen.in_place_in_step.lock().expect("seen"));
    assert_eq!(in_step, vec![1; 6], "each step read its frame where it arrived");
}

#[test]
fn a_burst_past_the_borrow_budget_copies_the_oldest_out_and_keeps_its_bytes() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    let rig = unsafe { rig(HyphaCycleInputMode::Queued) };
    for value in [7_u8, 8, 9] {
        unsafe { send(rig.publisher, value) };
    }
    run(rig.waitset, 30_000_000);
    let (_, copied) = rig.in_place();
    assert!(copied >= 1, "two frames fill the budget: the oldest was copied out ({copied})");
    let steps: Vec<(u8, bool)> = rig.steps().into_iter().flatten().collect();
    assert_eq!(steps, vec![(7, true), (8, true), (9, true)], "every byte is the one sent");
}

#[test]
fn a_latest_input_keeps_only_the_newest_frame_in_place() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    let rig = unsafe { rig(HyphaCycleInputMode::Latest) };
    for value in [3_u8, 4, 5] {
        unsafe { send(rig.publisher, value) };
    }
    run(rig.waitset, 30_000_000);
    assert_eq!(rig.in_place(), (1, 0), "the newest frame in place, the others went back");
    let in_step = std::mem::take(&mut *rig.seen.in_place_in_step.lock().expect("seen"));
    assert!(in_step.iter().all(|count| *count == 1), "{in_step:?}");
    let steps = rig.steps();
    assert!(
        !steps.is_empty() && steps.iter().flatten().all(|seen| *seen == (5, true)),
        "{steps:?}"
    );
    unsafe { send(rig.publisher, 6) };
    run(rig.waitset, 30_000_000);
    assert_eq!(rig.in_place(), (1, 0));
    let steps = rig.steps();
    assert!(
        !steps.is_empty() && steps.iter().flatten().all(|seen| *seen == (6, true)),
        "{steps:?}"
    );
}
