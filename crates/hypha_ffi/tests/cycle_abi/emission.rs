//! A null out pointer of an emission call is refused without latching. How emission errors
//! and the step's answer reach the run report is tested in `hypha_node/tests/runtime`
//! (`cycle_steps.rs`), the emission budget in `hypha_cycle`.

use super::*;
use crate::common::cycle::{bind_output, commit, health};
use crate::common::emit_message;
use crate::common::pull::run_until_serving;

struct NullOut {
    statuses: Mutex<Option<[HyphaStatus; 2]>>,
}

/// The step: a null out pointer is refused before it is written.
fn null_out_step(state: &NullOut, step: HyphaStep) {
    // SAFETY: the step is this one's; the null out pointer is the argument under test.
    let (first, second) = unsafe {
        (hypha_cycle_emission_reserve(step, 0, 1, ptr::null_mut()), emit_message(step, 0, &[9]))
    };
    if let Ok(mut statuses) = state.statuses.lock() {
        statuses.get_or_insert([first, second]);
    }
}

#[test]
fn a_null_out_pointer_is_refused_without_latching() {
    let rig = Rig::new("cyc_null_out");
    let state = NullOut { statuses: Mutex::new(None) };
    // SAFETY: the rig's handles are live; `state` outlives the cycle.
    unsafe {
        let cycle = super::common::cycle::create(rig.waitset, "null_out", 1_000_000);
        bind_output(cycle, rig.publisher, 1);
        commit(cycle);
        let seen = || state.statuses.lock().is_ok_and(|seen| seen.is_some());
        let serve = |work: &HyphaWork| {
            if work.kind == HYPHA_WORK_STEP {
                null_out_step(&state, work.token);
            }
            HyphaStatus::Ok
        };
        assert!(run_until_serving(rig.waitset, seen, serve));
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
