//! What a triggered cycle registers on its `WaitSet`, and that only a destroy after the run
//! detaches it. The trigger rules are tested in `hypha_cycle` (`tests/trigger_capture.rs`)
//! and `hypha_cycle` (`trigger_schedule`); the node's refusals and wake-ups in
//! `hypha_node/tests/runtime`.

use std::sync::atomic::{AtomicPtr, Ordering};

use super::*;
use crate::common::cycle::{bind_input, commit, source, spare_registrations};
use crate::common::pull::run_until_serving;
use crate::common::supervision::{bind_trigger, node_with_triggers};

/// What a step saw when it destroyed its own cycle: the registrations during the step, and the
/// image of the step after the destroy.
struct SelfDestroy {
    cycle: AtomicPtr<HyphaCycle>,
    seen: Mutex<Option<(usize, HyphaStatus)>>,
}

/// The work of a step: destroy the cycle it belongs to, then read the step's image.
fn destroy_own_cycle(waitset: *mut HyphaWaitSet, step: HyphaStep, attempt: &SelfDestroy) {
    // SAFETY: the handle is the live cycle of the step, and the step is open.
    unsafe { hypha_cycle_destroy(attempt.cycle.load(Ordering::SeqCst)) };
    let mut sample = std::mem::MaybeUninit::<HyphaCycleSampleView>::uninit();
    // SAFETY: the step is open and `sample` is writable.
    let read = unsafe { hypha_cycle_image_sample(step, 0, 0, sample.as_mut_ptr()) };
    // SAFETY: `waitset` is live; the claim of the run is this thread's.
    let spare = unsafe { spare_registrations(waitset) };
    if let Ok(mut held) = attempt.seen.lock() {
        held.get_or_insert((spare, read));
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
        hypha_cycle_destroy(cycle);
        assert_eq!(spare_registrations(waitset), spare);
        for publisher in publishers {
            hypha_publisher_destroy(publisher);
        }
        crate::common::destroy_node(node);
    }
}

#[test]
fn a_step_that_destroys_its_cycle_keeps_its_image_and_the_cycle_leaves_when_the_step_is_done() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    let node = node_with_triggers("cyc_trig_self", &[1_000, 10_000]);
    let attempt = SelfDestroy { cycle: AtomicPtr::new(ptr::null_mut()), seen: Mutex::new(None) };
    // SAFETY: `node` is live until destroyed below; `attempt` outlives the cycle.
    unsafe {
        let waitset = create_waitset(node);
        let spare = spare_registrations(waitset);
        let (cycle, publishers) = two_triggers(node, waitset);
        attempt.cycle.store(cycle, Ordering::SeqCst);
        send_payload(*publishers.get(1).expect("the second trigger"), &[1]);
        let attempted = || attempt.seen.lock().is_ok_and(|seen| seen.is_some());
        let serve = |work: &hypha_ffi::waitset::Work| {
            if work.kind == WorkKind::Step {
                destroy_own_cycle(waitset, work.token, &attempt);
            }
            HyphaStatus::Ok
        };
        assert!(run_until_serving(waitset, attempted, serve));
        let (during, read) = attempt.seen.lock().expect("seen").expect("the step ran");
        assert_eq!(during, spare - 3, "the cycle stays in its WaitSet while its step runs");
        assert_ne!(read, HyphaStatus::InvalidState, "the step's image stays valid");
        assert_eq!(
            spare_registrations(waitset),
            spare,
            "every listener left at the next safe point"
        );
        for publisher in publishers {
            hypha_publisher_destroy(publisher);
        }
        crate::common::destroy_node(node);
    }
}

/// `hypha_cycle_add_bell` on `cycle`: its status and the handle it wrote, null on a refusal.
///
/// # Safety
/// `cycle` is null or live.
unsafe fn add_bell(cycle: *mut HyphaCycle, silence_ms: u32) -> (HyphaStatus, *mut HyphaBell) {
    let mut bell = ptr::NonNull::<HyphaBell>::dangling().as_ptr();
    // SAFETY: `cycle` is null or live, and `bell` is writable.
    let status = unsafe { hypha_cycle_add_bell(cycle, silence_ms, &raw mut bell) };
    (status, bell)
}

#[test]
fn a_bell_is_the_callers_handle_and_a_ring_after_its_cycle_or_node_is_gone_is_refused() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    let node = create_node(&unique("cyc_bell"));
    // SAFETY: `node` is live until destroyed below, and every handle is used while it lives.
    unsafe {
        let waitset = create_waitset(node);
        let rate = super::common::cycle::create(waitset, "rate", 1_000_000);
        let cycle = super::common::cycle::create(waitset, "bell", 0);
        // A refusal writes null, and a null cycle or output is an invalid argument.
        for (target, silence_ms, expected) in [
            (ptr::null_mut(), 0, HyphaStatus::InvalidArgument),
            (rate, 0, HyphaStatus::InvalidArgument),
            (cycle, 3_600_001, HyphaStatus::InvalidArgument),
        ] {
            let (status, bell) = add_bell(target, silence_ms);
            assert_eq!((status, bell), (expected, ptr::null_mut()), "{silence_ms} ms");
        }
        assert_eq!(hypha_cycle_add_bell(cycle, 0, ptr::null_mut()), HyphaStatus::InvalidArgument);
        let (status, bell) = add_bell(cycle, 3_600_000);
        assert_eq!(status, HyphaStatus::Ok);
        assert!(!bell.is_null());
        let (again, nothing) = add_bell(cycle, 0);
        assert_eq!((again, nothing), (HyphaStatus::InvalidState, ptr::null_mut()));
        assert_eq!(hypha_bell_ring(ptr::null()), HyphaStatus::InvalidArgument);
        hypha_bell_destroy(ptr::null_mut());
        commit(cycle);
        let (late, nothing) = add_bell(cycle, 0);
        assert_eq!((late, nothing), (HyphaStatus::InvalidState, ptr::null_mut()));

        // A ring is safe from another thread.
        let address = bell as usize;
        let rung = std::thread::spawn(move || hypha_bell_ring(address as *const HyphaBell));
        assert_eq!(rung.join().expect("the ringing thread"), HyphaStatus::Ok);
        assert_eq!(hypha_bell_ring(bell), HyphaStatus::Ok);

        // The cycle's destroy closes the bell; the handle is still the caller's to free.
        hypha_cycle_destroy(cycle);
        assert_eq!(hypha_bell_ring(bell), HyphaStatus::Disconnected);
        hypha_bell_destroy(bell);

        // The handle of a bell outlives the node.
        let second = super::common::cycle::create(waitset, "second_bell", 0);
        let (status, kept) = add_bell(second, 0);
        assert_eq!(status, HyphaStatus::Ok);
        crate::common::destroy_node(node);
        assert_eq!(hypha_bell_ring(kept), HyphaStatus::Disconnected);
        hypha_bell_destroy(kept);
        hypha_cycle_destroy(second);
        hypha_cycle_destroy(rate);
    }
}
