//! A null out pointer of an emission call is refused without latching. How emission errors
//! and the step's answer reach the run report is tested in `hypha_node/tests/runtime`
//! (`cycle_steps.rs`), the emission budget in `hypha_cycle`.

use super::*;
use crate::common::cycle::{bind_output, commit, health, run_until};
use crate::common::emit_message;

struct NullOut {
    statuses: Mutex<Option<[HyphaStatus; 2]>>,
}

extern "C" fn null_out_step(
    _image: *const HyphaCycleImage,
    _time: *const HyphaCycleTime,
    emission: *mut HyphaCycleEmission,
    context: *mut c_void,
) -> HyphaCallbackResult {
    // SAFETY: the context is the test's `NullOut`; the emission is this step's. A null out
    // pointer is refused before it is written.
    unsafe {
        let state = &*context.cast::<NullOut>();
        let first = hypha_cycle_emission_reserve(emission, 0, 1, ptr::null_mut());
        let second = emit_message(emission, 0, &[9]);
        if let Ok(mut statuses) = state.statuses.lock() {
            statuses.get_or_insert([first, second]);
        }
    }
    CONTINUE
}

#[test]
fn a_null_out_pointer_is_refused_without_latching() {
    let rig = Rig::new("cyc_null_out");
    let state = NullOut { statuses: Mutex::new(None) };
    // SAFETY: the rig's handles are live; `state` outlives the cycle.
    unsafe {
        let context = (&raw const state).cast_mut().cast();
        let cycle = super::common::cycle::create(
            rig.waitset,
            "null_out",
            1_000_000,
            Some(null_out_step),
            context,
        );
        bind_output(cycle, rig.publisher, 1);
        commit(cycle);
        assert!(run_until(rig.waitset, || state.statuses.lock().is_ok_and(|seen| seen.is_some())));
        let statuses = *state.statuses.lock().expect("statuses");
        assert_eq!(statuses, Some([HyphaStatus::InvalidArgument, HyphaStatus::Ok]));
        // Every step sends its one good message.
        let health = health(cycle);
        assert!(health.iterations >= 1);
        assert_eq!(
            (health.output_attempts, health.output_successes),
            (health.iterations, health.iterations)
        );
        assert_eq!(hypha_cycle_destroy(cycle), HyphaStatus::Ok);
        hypha_subscriber_destroy(rig.subscriber);
    }
}
