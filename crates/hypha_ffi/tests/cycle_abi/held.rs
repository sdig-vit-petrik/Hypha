//! The held sample and the message stamp a step reads through the C calls. The held rules
//! are tested in `hypha_cycle` (`tests/cycle_held_capture.rs`).

use std::time::{SystemTime, UNIX_EPOCH};

use super::*;
use crate::common::cycle::{bind_input, commit, image_binding, run_until, source};
use crate::common::replay::{SimulatedClock, set_clock};

#[derive(Debug, Clone)]
struct HeldTick {
    held: Result<(Vec<u8>, u64, u64), HyphaStatus>,
    report: Option<HyphaCycleHeldReport>,
    /// Binding 0 into a null out, then binding 99.
    refused: [HyphaStatus; 2],
    stamp: (i64, bool),
}

#[derive(Default)]
struct HeldContext {
    ticks: Mutex<Vec<HeldTick>>,
}

impl HeldContext {
    fn ticks(&self) -> Vec<HeldTick> {
        self.ticks.lock().map_or_else(|_| Vec::new(), |ticks| ticks.clone())
    }
}

/// Records the held sample, the held report and the stamp of every step.
extern "C" fn record_held(
    image: *const HyphaCycleImage,
    time: *const HyphaCycleTime,
    _emission: *mut HyphaCycleEmission,
    context: *mut c_void,
) -> HyphaCallbackResult {
    // SAFETY: the context is the test's `HeldContext`; the image and time are this step's.
    unsafe {
        let context = &*context.cast::<HeldContext>();
        let time = *time;
        let mut view = HyphaCycleSampleView {
            payload: ptr::null(),
            payload_len: 0,
            transport_sent_nanos: 0,
            sequence: 0,
            publisher_id: 0,
            publisher_sequence: 0,
        };
        let held = match hypha_cycle_image_held(image, 0, &raw mut view) {
            HyphaStatus::Ok => {
                let payload = std::slice::from_raw_parts(view.payload, view.payload_len).to_vec();
                Ok((payload, view.publisher_id, view.publisher_sequence))
            }
            refused => Err(refused),
        };
        let refused = [
            hypha_cycle_image_held(image, 0, ptr::null_mut()),
            hypha_cycle_image_held(image, 99, &raw mut view),
        ];
        let tick = HeldTick {
            held,
            report: image_binding(image, 0).ok().map(|binding| binding.held),
            refused,
            stamp: (time.message_stamp_nanos, time.message_stamp_valid != 0),
        };
        if let Ok(mut ticks) = context.ticks.lock() {
            ticks.push(tick);
        }
    }
    CONTINUE
}

#[test]
fn the_held_sample_and_report_follow_the_newest_usable_sample() {
    let rig = Rig::new("cyc_held");
    let context = HeldContext::default();
    // SAFETY: the rig's handles are live; `context` outlives the cycle.
    unsafe {
        let pointer = (&raw const context).cast_mut().cast();
        let cycle = super::common::cycle::create(
            rig.waitset,
            "held",
            10_000_000,
            Some(record_held),
            pointer,
        );
        let input = source(rig.waitset, rig.subscriber);
        bind_input(cycle, input, HyphaCycleInputMode::Latest, 1);
        commit(cycle);
        assert!(run_until(rig.waitset, || !context.ticks().is_empty()));
        for payload in [&[10_u8, 20, 30, 40][..], &[50]] {
            send_payload(rig.publisher, payload);
            let held = || {
                context
                    .ticks()
                    .last()
                    .is_some_and(|tick| tick.held.as_ref().is_ok_and(|held| held.0 == payload))
            };
            assert!(run_until(rig.waitset, held), "{payload:?} never became held");
        }
        let ticks = context.ticks();
        let first = ticks.first().expect("the first step");
        assert_eq!(first.held, Err(HyphaStatus::NotAvailable));
        assert_eq!(
            first.report.map(|report| (report.has_held, report.received_total)),
            Some((0, 0))
        );
        let last = ticks.last().expect("the last step");
        assert_eq!(
            last.report.map(|report| (
                report.has_held,
                report.held_sequence,
                report.received_total
            )),
            Some((1, 1, 2))
        );
        // The view names the frame's publisher and its send sequence: the second sample of
        // one publisher follows the first by one.
        let earlier = ticks
            .iter()
            .find_map(|tick| tick.held.as_ref().ok().filter(|held| held.0 == [10, 20, 30, 40]));
        let (_, publisher, sequence) = earlier.expect("the first sample was held");
        let (_, last_publisher, last_sequence) = last.held.as_ref().expect("the second sample");
        assert_eq!((*last_publisher, *last_sequence), (*publisher, sequence.wrapping_add(1)));
        assert!(ticks.iter().all(|tick| tick.refused == [HyphaStatus::InvalidArgument; 2]));
        assert_eq!(hypha_cycle_destroy(cycle), HyphaStatus::Ok);
        assert_eq!(hypha_input_source_destroy(input), HyphaStatus::Ok);
        hypha_publisher_destroy(rig.publisher);
    }
}

fn unix_nanos() -> i64 {
    let since_epoch = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    i64::try_from(since_epoch).unwrap_or(i64::MAX)
}

/// The stamps of the first steps of a 10 ms cycle of `waitset`; `prepare` runs after the
/// commit.
///
/// # Safety
/// `waitset` is live.
unsafe fn stamps(waitset: *mut HyphaWaitSet, prepare: impl FnOnce()) -> Vec<(i64, bool)> {
    let context = HeldContext::default();
    let pointer = (&raw const context).cast_mut().cast();
    // SAFETY: `waitset` is live by the caller; `context` outlives the cycle.
    unsafe {
        let cycle =
            super::common::cycle::create(waitset, "stamp", 10_000_000, Some(record_held), pointer);
        commit(cycle);
        prepare();
        assert!(run_until(waitset, || !context.ticks().is_empty()));
        assert_eq!(hypha_cycle_destroy(cycle), HyphaStatus::Ok);
    }
    context.ticks().iter().map(|tick| tick.stamp).collect()
}

#[test]
fn the_message_stamp_is_framework_time_on_simulated_time_and_wall_time_otherwise() {
    let rig = Rig::new("cyc_stamp");
    let before = unix_nanos();
    // SAFETY: the rig's `WaitSet` is live.
    let wall = unsafe { stamps(rig.waitset, || {}) };
    let after = unix_nanos();
    assert!(
        wall.iter().all(|(stamp, valid)| *valid && (before..=after).contains(stamp)),
        "{wall:?}"
    );
    drop(rig);

    let node = create_node(&unique("cyc_stamp_sim"));
    let clock = SimulatedClock::start(1_000_000_000);
    // SAFETY: `node` is live until destroyed below.
    let simulated = unsafe { stamps(create_waitset(node), || set_clock(1_500_000_000)) };
    // A step stamps its own deadline, one per 10 ms period, up to the clock value the run
    // reached.
    assert!(simulated.windows(2).all(|pair| pair.first() < pair.last()), "{simulated:?}");
    assert!(
        simulated
            .iter()
            .all(|(stamp, valid)| *valid && stamp % 10_000_000 == 0 && *stamp <= 1_500_000_000)
    );
    assert_eq!(simulated.last().map(|stamp| stamp.0), Some(1_500_000_000));
    drop(clock);
    // SAFETY: `node` is live and destroyed once.
    unsafe { hypha_node_destroy(node) };
}
