//! How the emission calls of a step and its answer reach the run report: a latched error,
//! a protocol mistake, `STOP` and `CONTINUE` with a status. The emission budget is tested
//! in `hypha_cycle`; the step answers in `hypha_node` (`status.rs`).

use super::*;
use crate::common::cycle::{bind_output, commit, health, run, run_until};
use crate::common::emit_message;

/// What a step does with its emission and what it answers.
#[derive(Clone, Copy, Debug)]
enum Plan {
    /// Stage on an unknown output, then on output 0: the first error latches.
    Latch,
    /// Commit with no reservation open.
    CommitAlone,
    /// Reserve a second message before committing the first.
    ReserveTwice,
    /// Return with a reservation still open.
    LeaveOpen,
    /// Stage a message and answer `STOP`.
    Stop,
    /// Stage a message and answer `CONTINUE` with a status.
    ContinueWithStatus,
}

extern "C" fn planned_step(
    _image: *const HyphaCycleImage,
    _time: *const HyphaCycleTime,
    emission: *mut HyphaCycleEmission,
    context: *mut c_void,
) -> HyphaCallbackResult {
    // SAFETY: the context is the test's `Plan`; the emission is this step's.
    unsafe {
        let mut payload = ptr::null_mut();
        match *context.cast::<Plan>() {
            Plan::Latch => {
                let _ = emit_message(emission, 99, &[1]);
                let _ = emit_message(emission, 0, &[1]);
            }
            Plan::CommitAlone => {
                let _ = hypha_cycle_emission_commit(emission);
            }
            Plan::ReserveTwice => {
                let _ = hypha_cycle_emission_reserve(emission, 0, 1, &raw mut payload);
                let _ = hypha_cycle_emission_reserve(emission, 0, 1, &raw mut payload);
            }
            Plan::LeaveOpen => {
                let _ = hypha_cycle_emission_reserve(emission, 0, 1, &raw mut payload);
            }
            Plan::Stop => {
                let _ = emit_message(emission, 0, &[7]);
                return HyphaCallbackResult { action: HYPHA_ACTION_STOP, status: 0 };
            }
            Plan::ContinueWithStatus => {
                let _ = emit_message(emission, 0, &[7]);
                let status = HyphaStatus::Timeout as i32;
                return HyphaCallbackResult { action: HYPHA_ACTION_CONTINUE, status };
            }
        }
    }
    CONTINUE
}

#[test]
fn a_step_answer_and_its_emission_errors_reach_the_run_report() {
    use HyphaStatus::{InvalidArgument, InvalidState, Ok};
    // (plan, the run's reason, its status, the output attempts)
    let cases = [
        (Plan::Latch, HYPHA_RUN_REASON_RUNTIME_FAILED, InvalidArgument as i32, 0),
        (Plan::CommitAlone, HYPHA_RUN_REASON_RUNTIME_FAILED, InvalidState as i32, 0),
        (Plan::ReserveTwice, HYPHA_RUN_REASON_RUNTIME_FAILED, InvalidState as i32, 0),
        (Plan::LeaveOpen, HYPHA_RUN_REASON_RUNTIME_FAILED, InvalidState as i32, 0),
        (Plan::Stop, HYPHA_RUN_REASON_STOPPED, Ok as i32, 0),
        (Plan::ContinueWithStatus, HYPHA_RUN_REASON_DEADLINE, Ok as i32, 0),
    ];
    for (plan, reason, status, attempts) in cases {
        let rig = Rig::new("cyc_plan");
        let context = (&raw const plan).cast_mut().cast();
        // SAFETY: the rig's handles are live; `plan` outlives the cycle.
        unsafe {
            let cycle = super::common::cycle::create(
                rig.waitset,
                "plan",
                1_000_000,
                Some(planned_step),
                context,
            );
            bind_output(cycle, rig.publisher, 2);
            commit(cycle);
            // A failing or stopping step ends the run at once; the bound only stops a run
            // whose step never came. A step that goes on runs until the first one ran.
            let report = match plan {
                Plan::ContinueWithStatus => {
                    assert!(run_until(rig.waitset, || health(cycle).steps > 0));
                    run(rig.waitset, 1_000_000)
                }
                _ => run(rig.waitset, 60_000_000_000),
            };
            assert_eq!((report.reason, report.status), (reason, status), "{plan:?}");
            assert_eq!(health(cycle).output_attempts, attempts, "{plan:?}");
            assert_eq!(hypha_cycle_destroy(cycle), HyphaStatus::Ok);
            hypha_subscriber_destroy(rig.subscriber);
        }
    }
}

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
