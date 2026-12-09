//! What a triggered cycle registers on its `WaitSet`, and that only a destroy after the run
//! detaches it. The trigger rules are tested in `hypha_cycle` (`tests/trigger_capture.rs`)
//! and `hypha_cycle` (`trigger_schedule`); the node's refusals and wake-ups in
//! `hypha_node/tests/runtime`.

use std::sync::atomic::{AtomicPtr, Ordering};

use super::*;
use crate::common::cycle::{bind_input, commit, source, spare_registrations};
use crate::common::pull::run_until_serving;
use crate::common::supervision::{bind_trigger, node_with_triggers};

/// What a step's attempt to destroy its own cycle gave.
struct SelfDestroy {
    cycle: AtomicPtr<HyphaCycle>,
    status: Mutex<Option<HyphaStatus>>,
}

/// The work of a step: destroy the cycle it belongs to.
fn destroy_own_cycle(attempt: &SelfDestroy) {
    // SAFETY: the handle is the live cycle of the step.
    let status = unsafe { hypha_cycle_destroy(attempt.cycle.load(Ordering::SeqCst)) };
    if let Ok(mut held) = attempt.status.lock() {
        held.get_or_insert(status);
    }
}

/// A node with trigger tables of 1 s and 10 s, its `WaitSet`, and a period-less cycle with
/// one trigger per table, each on a topic of its own. Returns the publishers of the triggers.
///
/// # Safety
/// `node` and `waitset` are live.
unsafe fn two_triggers(
    node: *mut HyphaNode,
    waitset: *mut HyphaWaitSet,
) -> (*mut HyphaCycle, Vec<*mut HyphaPublisher>) {
    // SAFETY: the handles are live, as the caller promises.
    unsafe {
        let (status, cycle) = super::common::cycle::try_create(waitset, "triggered", 0);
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
    // SAFETY: `node` is live until destroyed below.
    unsafe {
        let waitset = create_waitset(node);
        let spare = spare_registrations(waitset);
        let (cycle, publishers) = two_triggers(node, waitset);
        assert_eq!(spare_registrations(waitset), spare - 3, "one wake and two listeners");
        assert_eq!(hypha_cycle_destroy(cycle), HyphaStatus::Ok);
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
        let (cycle, publishers) = two_triggers(node, waitset);
        attempt.cycle.store(cycle, Ordering::SeqCst);
        send_payload(*publishers.get(1).expect("the second trigger"), &[1]);
        let attempted = || attempt.status.lock().is_ok_and(|status| status.is_some());
        let serve = |work: &HyphaWork| {
            if work.kind == HYPHA_WORK_STEP {
                destroy_own_cycle(&attempt);
            }
            HyphaStatus::Ok
        };
        assert!(run_until_serving(waitset, attempted, serve));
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
