//! What a triggered cycle registers on its `WaitSet`, and that only a destroy after the run
//! detaches it. The trigger rules are tested in `hypha_cycle` (`tests/trigger_capture.rs`)
//! and `hypha_runtime` (`trigger_schedule`); the node's refusals and wake-ups in
//! `hypha_node/tests/runtime`.

use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};

use super::*;
use crate::common::cycle::{bind_input, commit, run_until, source, spare_registrations};
use crate::common::supervision::{bind_trigger, node_with_triggers};

static RELEASES: AtomicU32 = AtomicU32::new(0);

extern "C" fn count_release(_context: *mut c_void) {
    RELEASES.fetch_add(1, Ordering::SeqCst);
}

/// The cycle a step tries to destroy, and the status the destroy gave.
struct SelfDestroy {
    cycle: AtomicPtr<HyphaCycle>,
    status: Mutex<Option<HyphaStatus>>,
}

extern "C" fn destroy_own_cycle(
    _image: *const HyphaCycleImage,
    _time: *const HyphaCycleTime,
    _emission: *mut HyphaCycleEmission,
    context: *mut c_void,
) -> HyphaCallbackResult {
    // SAFETY: the context is the test's `SelfDestroy`, alive until the cycle goes.
    let attempt = unsafe { &*context.cast::<SelfDestroy>() };
    // SAFETY: the handle is the live cycle of this step.
    let status = unsafe { hypha_cycle_destroy(attempt.cycle.load(Ordering::SeqCst)) };
    if let Ok(mut held) = attempt.status.lock() {
        held.get_or_insert(status);
    }
    CONTINUE
}

/// A node with trigger tables of 1 s and 10 s, its `WaitSet`, and a period-less cycle with
/// one trigger per table, each on a topic of its own, that `step` runs with `context` and
/// `release` releases. Returns the publishers of the triggers.
///
/// # Safety
/// `context` outlives the cycle as `step` and `release` expect.
unsafe fn two_triggers(
    node: *mut HyphaNode,
    waitset: *mut HyphaWaitSet,
    step: HyphaCycleStep,
    context: *mut c_void,
    release: HyphaContextRelease,
) -> (*mut HyphaCycle, Vec<*mut HyphaPublisher>) {
    // SAFETY: the handles are live, as the caller promises.
    unsafe {
        let (status, cycle) =
            super::common::cycle::try_create(waitset, "triggered", 0, step, context, release);
        assert_eq!(status, HyphaStatus::Ok);
        let publishers = [1_000, 10_000]
            .map(|silence_ms| {
                let (publisher, subscriber) =
                    create_pubsub(node, &format!("/{}", unique("trig")), 8);
                let index =
                    bind_input(cycle, source(waitset, subscriber), HyphaCycleInputMode::Queued, 1);
                let bound = bind_trigger(cycle, node, index, silence_ms);
                assert_eq!(bound.status, HyphaStatus::Ok, "{}", bound.detail);
                assert_eq!(hypha_cycle_set_trigger(cycle, index), HyphaStatus::Ok);
                publisher
            })
            .to_vec();
        commit(cycle);
        (cycle, publishers)
    }
}

#[test]
fn a_triggered_cycle_registers_a_wake_and_one_listener_per_trigger_until_its_destroy() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    let node = node_with_triggers("cyc_trig", &[1_000, 10_000]);
    // SAFETY: `node` is live until destroyed below; the release counts, it reads no context.
    unsafe {
        let waitset = create_waitset(node);
        let spare = spare_registrations(waitset);
        RELEASES.store(0, Ordering::SeqCst);
        let (cycle, publishers) =
            two_triggers(node, waitset, Some(empty_step), ptr::null_mut(), Some(count_release));
        assert_eq!(spare_registrations(waitset), spare - 3, "one wake and two listeners");
        assert_eq!(hypha_cycle_destroy(cycle), HyphaStatus::Ok);
        assert_eq!(RELEASES.load(Ordering::SeqCst), 1);
        assert_eq!(spare_registrations(waitset), spare);
        for publisher in publishers {
            hypha_publisher_destroy(publisher);
        }
        hypha_node_destroy(node);
    }
}

#[test]
fn a_step_cannot_destroy_its_cycle_and_the_destroy_after_the_run_detaches_every_listener() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    let node = node_with_triggers("cyc_trig_self", &[1_000, 10_000]);
    let attempt = SelfDestroy { cycle: AtomicPtr::new(ptr::null_mut()), status: Mutex::new(None) };
    // SAFETY: `node` is live until destroyed below; `attempt` outlives the cycle.
    unsafe {
        let waitset = create_waitset(node);
        let spare = spare_registrations(waitset);
        let context = (&raw const attempt).cast_mut().cast();
        let (cycle, publishers) =
            two_triggers(node, waitset, Some(destroy_own_cycle), context, None);
        attempt.cycle.store(cycle, Ordering::SeqCst);
        send_payload(*publishers.get(1).expect("the second trigger"), &[1]);
        assert!(run_until(waitset, || attempt.status.lock().is_ok_and(|status| status.is_some())));
        let status = *attempt.status.lock().expect("status");
        assert_eq!(status, Some(HyphaStatus::InvalidState), "a running WaitSet keeps its cycle");
        assert_eq!(spare_registrations(waitset), spare - 3, "every listener stays");
        assert_eq!(hypha_cycle_destroy(cycle), HyphaStatus::Ok);
        assert_eq!(spare_registrations(waitset), spare);
        for publisher in publishers {
            hypha_publisher_destroy(publisher);
        }
        hypha_node_destroy(node);
    }
}
