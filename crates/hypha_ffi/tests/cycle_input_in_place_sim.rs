//! A cycle input on simulated time: an open-loop playback reads a large frame in place as
//! host time does; the lockstep copies it into the history. The simulated clock is
//! process-wide, so these cases run apart from the host-time ones.
#![expect(clippy::expect_used, reason = "a failing test stops with its message")]

mod common;
use crate::common::c_text;
use crate::common::in_place::{create_sim_node, rig_on, run, send};

use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use hypha_ffi::*;

static SERIAL: Mutex<()> = Mutex::new(());

/// Publish `/clock` at `nanos` from `node`.
unsafe fn publish_clock(clock: *mut HyphaPublisher, nanos: u64) {
    let mut payload = [0_u8; 8];
    let secs = u32::try_from(nanos / 1_000_000_000).expect("secs");
    let nsecs = u32::try_from(nanos % 1_000_000_000).expect("nsecs");
    payload[..4].copy_from_slice(&secs.to_le_bytes());
    payload[4..].copy_from_slice(&nsecs.to_le_bytes());
    let mut loan = ptr::null_mut();
    let mut bytes = ptr::null_mut();
    let status =
        unsafe { hypha_publisher_loan_frame(clock, payload.len(), &raw mut loan, &raw mut bytes) };
    assert_eq!(status, HyphaStatus::Ok);
    unsafe { ptr::copy_nonoverlapping(payload.as_ptr(), bytes, payload.len()) };
    assert_eq!(unsafe { hypha_loan_send(loan, -1) }, HyphaStatus::Ok);
}

fn clock_publisher(node: *mut HyphaNode) -> *mut HyphaPublisher {
    let topic = c_text("/clock");
    let md5 = c_text("a9c97c1d230cfc112e270351a944ee47");
    let options = HyphaPublisherOptions {
        latch: 0,
        loaned_samples: 0,
        qos: crate::common::qos_for_topic("/clock"),
    };
    let mut publisher = ptr::null_mut();
    let status = unsafe {
        hypha_publish_with_qos(
            node,
            topic.as_ptr(),
            topic.as_bytes().len(),
            c"rosgraph_msgs/Clock".as_ptr(),
            "rosgraph_msgs/Clock".len(),
            md5.as_ptr(),
            32,
            c"".as_ptr(),
            0,
            &raw const options,
            &raw mut publisher,
        )
    };
    assert_eq!(status, HyphaStatus::Ok);
    publisher
}

/// Play frames 1 to 3 on simulated time, one `/clock` step after each, and say what each
/// step saw: the samples in place during the step, and the frames it read.
fn play_on_simulated_time(mode: HyphaCycleInputMode, lockstep: bool) -> (Vec<usize>, Vec<u8>) {
    // Simulated time never goes back in a process: each case starts a minute after the last.
    static CASES: AtomicU64 = AtomicU64::new(0);
    const PERIOD: u64 = 10_000_000;
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    let start =
        60_000_000_000_u64.saturating_mul(CASES.fetch_add(1, Ordering::Relaxed).saturating_add(1));
    let rig = unsafe { rig_on(mode, create_sim_node(lockstep)) };
    let clock = clock_publisher(rig.node);
    unsafe { publish_clock(clock, start) };
    run(rig.waitset, 30_000_000);
    for value in 1..=3_u8 {
        unsafe { send(rig.publisher, value) };
        unsafe {
            publish_clock(clock, start.saturating_add(u64::from(value).saturating_mul(PERIOD)));
        };
        run(rig.waitset, 30_000_000);
    }
    let in_step = std::mem::take(&mut *rig.seen.in_place_in_step.lock().expect("seen"));
    let mut frames: Vec<u8> =
        rig.steps().into_iter().flatten().filter(|seen| seen.1).map(|seen| seen.0).collect();
    // A `Latest` step also reads the held sample again.
    frames.dedup();
    unsafe { hypha_publisher_destroy(clock) };
    (in_step, frames)
}

#[test]
fn an_open_loop_playback_reads_each_large_frame_in_place() {
    let (in_step, frames) = play_on_simulated_time(HyphaCycleInputMode::Queued, false);
    assert_eq!(frames, vec![1, 2, 3], "every byte is the one sent");
    assert_eq!(in_step, vec![1; 3], "each step read its frame where it arrived");
}

#[test]
fn the_lockstep_copies_each_large_frame_into_the_history() {
    let (in_step, frames) = play_on_simulated_time(HyphaCycleInputMode::Queued, true);
    assert_eq!(frames, vec![1, 2, 3], "every byte is the one sent");
    assert_eq!(in_step, vec![0; 3], "the slot went back at the drain");
}

#[test]
fn an_open_loop_latest_input_copies_a_frame_a_cut_may_leave_behind() {
    let (in_step, frames) = play_on_simulated_time(HyphaCycleInputMode::Latest, false);
    assert_eq!(frames, vec![1, 2, 3], "every byte is the one sent");
    assert_eq!(in_step, vec![0; 3]);
}
