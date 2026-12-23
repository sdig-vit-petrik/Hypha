//! Staleness, stagnation and clock rules of input supervision.
#![cfg(test)]

mod common;
use common::{RunIteration, TestError};
use hypha_cycle::{
    BindingOptions, CaptureMode, CycleError, CycleHistory, CycleRuntime, CycleTime, FAULT_STAGNANT,
    FAULT_STALE, InputVerdict, JudgementEvent, QueueOverflowPolicy, Supervision, SupervisionLimits,
};
use std::sync::{Arc, Mutex};

fn latest(silence_nanos: u64) -> BindingOptions {
    BindingOptions {
        mode: CaptureMode::Latest,
        silence_nanos,
        max_samples_per_iteration: 1,
        overflow_policy: QueueOverflowPolicy::Carry,
    }
}

fn queued(max_samples_per_iteration: usize, silence_nanos: u64) -> BindingOptions {
    BindingOptions {
        mode: CaptureMode::Queued,
        silence_nanos,
        max_samples_per_iteration,
        overflow_policy: QueueOverflowPolicy::Carry,
    }
}

fn silence(silence_nanos: u64) -> SupervisionLimits {
    SupervisionLimits { silence_nanos, stagnation_nanos: 0 }
}

fn stagnation(stagnation_nanos: u64) -> SupervisionLimits {
    SupervisionLimits { silence_nanos: 0, stagnation_nanos }
}

fn runtime_with(history: &Arc<Mutex<CycleHistory>>, options: BindingOptions) -> CycleRuntime {
    let mut runtime = CycleRuntime::new();
    runtime.add_binding(Arc::clone(history), options).expect("binding");
    runtime
}

fn new_history() -> Arc<Mutex<CycleHistory>> {
    Arc::new(Mutex::new(CycleHistory::new(8).expect("valid limits")))
}

fn push(history: &Arc<Mutex<CycleHistory>>, payload: &[u8], sent_nanos: u64) {
    history.lock().expect("history").push(payload, sent_nanos, sent_nanos);
}

/// One iteration at framework time `scheduled` and host steady time `steady`. Staleness
/// follows `steady`; stagnation follows `scheduled`.
fn tick(runtime: &mut CycleRuntime, scheduled: i64, steady: i64) -> Result<(), TestError> {
    tick_on_wall(runtime, scheduled, steady, scheduled)
}

/// As [`tick`], with the host wall clock, the step's `callback_start_nanos`, at `wall`.
fn tick_on_wall(
    runtime: &mut CycleRuntime,
    scheduled: i64,
    steady: i64,
    wall: i64,
) -> Result<(), TestError> {
    let time = CycleTime {
        scheduled_nanos: scheduled,
        capture_steady_nanos: steady,
        ..CycleTime::default()
    };
    runtime.run_iteration(time, move || wall, Some(0), |_, _| Ok(Vec::new()), |_, _| Ok(()))
}

fn faults(runtime: &CycleRuntime, index: usize) -> u32 {
    runtime
        .binding_capture(index)
        .and_then(|capture| capture.supervision())
        .expect("supervised binding")
        .faults()
}

#[test]
fn a_port_is_not_stale_before_the_limit_since_its_start() {
    let history = new_history();
    let mut runtime = runtime_with(&history, latest(0));
    runtime.set_supervision(0, silence(1_000)).expect("supervision");

    assert_eq!(tick(&mut runtime, 5_000, 5_000), Ok(()));
    assert_eq!(tick(&mut runtime, 6_000, 6_000), Ok(()));
    assert_eq!(faults(&runtime, 0), 0, "exactly the limit after the start is not stale");

    assert_eq!(tick(&mut runtime, 6_001, 6_001), Ok(()));
    assert_eq!(faults(&runtime, 0), FAULT_STALE, "past the limit the port is stale");
}

#[test]
fn staleness_follows_the_capture_clock_not_framework_time() {
    let history = new_history();
    let mut runtime = runtime_with(&history, latest(0));
    runtime.set_supervision(0, silence(100)).expect("supervision");

    // Framework time runs far ahead while host time moves 50 ns: not stale.
    tick(&mut runtime, 0, 0).expect("iteration");
    tick(&mut runtime, 10_000_000, 50).expect("iteration");
    assert_eq!(faults(&runtime, 0), 0);

    // Host time passes the limit while framework time stands still: stale.
    tick(&mut runtime, 0, 101).expect("iteration");
    assert_eq!(faults(&runtime, 0), FAULT_STALE);
}

#[test]
fn an_alive_value_before_the_first_iteration_is_not_stamped() {
    let history = new_history();
    let mut runtime = runtime_with(&history, latest(0));
    runtime.set_supervision(0, stagnation(100)).expect("supervision");
    runtime.apply_alive(0, 1);

    push(&history, &[1], 1_000_000);
    tick(&mut runtime, 1_000_000, 1_000_000).expect("iteration");
    assert_eq!(faults(&runtime, 0), 0, "no alive value was stamped before the first capture");

    runtime.apply_alive(0, 1);
    tick(&mut runtime, 1_000_100, 1_000_100).expect("iteration");
    assert_eq!(faults(&runtime, 0), 0, "the stamp starts at the first capture instant");
    tick(&mut runtime, 1_000_101, 1_000_101).expect("iteration");
    assert_eq!(faults(&runtime, 0), FAULT_STAGNANT);
}

#[test]
fn a_clock_that_goes_backward_judges_the_newer_sample_stale_and_not_stagnant() {
    let history = new_history();
    let mut runtime = runtime_with(&history, latest(0));
    runtime
        .set_supervision(0, SupervisionLimits { silence_nanos: 100, stagnation_nanos: 100 })
        .expect("supervision");
    push(&history, &[1], 1_000);
    tick(&mut runtime, 1_000, 1_000).expect("iteration");
    runtime.apply_alive(0, 5);
    tick(&mut runtime, 1_050, 1_050).expect("iteration");
    assert_eq!(faults(&runtime, 0), 0);

    tick(&mut runtime, 900, 900).expect("iteration");

    // A sample stamped after the capture clock is not usable: the verdict and the fault
    // say so together.
    assert_eq!(faults(&runtime, 0), FAULT_STALE);
    assert_eq!(runtime.binding_capture(0).expect("capture").verdict, InputVerdict::Stale);
}

#[test]
fn a_fresh_sample_clears_staleness_at_once() {
    let history = new_history();
    let mut runtime = runtime_with(&history, latest(0));
    runtime.set_supervision(0, silence(100)).expect("supervision");
    tick(&mut runtime, 0, 0).expect("iteration");
    tick(&mut runtime, 101, 101).expect("iteration");
    assert_eq!(faults(&runtime, 0), FAULT_STALE);

    push(&history, &[1], 150);
    tick(&mut runtime, 150, 150).expect("iteration");

    assert_eq!(faults(&runtime, 0), 0, "a sample sent at 150 is fresh at 150");
}

#[test]
fn a_value_exactly_at_the_limit_is_not_stale() {
    let history = new_history();
    let mut runtime = runtime_with(&history, latest(0));
    runtime.set_supervision(0, silence(100)).expect("supervision");
    push(&history, &[1], 0);

    tick(&mut runtime, 100, 100).expect("iteration");
    assert_eq!(runtime.binding_capture(0).expect("capture").verdict, InputVerdict::Usable);
    assert_eq!(faults(&runtime, 0), 0, "an age equal to the limit is usable");

    tick(&mut runtime, 101, 101).expect("iteration");
    assert_eq!(runtime.binding_capture(0).expect("capture").verdict, InputVerdict::Stale);
    assert_eq!(faults(&runtime, 0), FAULT_STALE, "one nanosecond past it is stale");
}

fn age_rejections(runtime: &CycleRuntime) -> u64 {
    runtime.binding_capture(0).expect("capture").counters.age_rejections_total
}

#[test]
fn a_sample_that_arrives_late_does_not_clear_staleness() {
    let history = new_history();
    let mut runtime = runtime_with(&history, latest(0));
    runtime.set_supervision(0, silence(100)).expect("supervision");
    tick(&mut runtime, 0, 0).expect("iteration");

    // Sent at 0 and first seen at 150: delivered, but older than the limit.
    push(&history, &[1], 0);
    tick(&mut runtime, 150, 150).expect("iteration");

    let capture = runtime.binding_capture(0).expect("capture");
    assert_eq!(capture.verdict, InputVerdict::Stale);
    assert_eq!(capture.received_total(), 1);
    assert_eq!(age_rejections(&runtime), 1);
    assert_eq!(faults(&runtime, 0), FAULT_STALE, "an old sample proves nothing about now");

    // The counter counts samples, not the steps that find the same one too old.
    tick(&mut runtime, 160, 160).expect("iteration");
    assert_eq!(age_rejections(&runtime), 1);
    push(&history, &[2], 40);
    tick(&mut runtime, 170, 170).expect("iteration");
    assert_eq!(age_rejections(&runtime), 2);
    // A value that a step took and that grows too old since was not refused.
    push(&history, &[3], 180);
    for now in [200, 300, 400] {
        tick(&mut runtime, now, now).expect("iteration");
    }
    assert_eq!(faults(&runtime, 0), FAULT_STALE);
    assert_eq!(age_rejections(&runtime), 2);
}

#[test]
fn the_silence_limit_is_the_binding_limit() {
    let history = new_history();
    // The binding was registered without a limit; supervision sets it.
    let mut runtime = runtime_with(&history, latest(0));
    runtime.set_supervision(0, silence(100)).expect("supervision");
    push(&history, &[1], 0);
    tick(&mut runtime, 101, 101).expect("iteration");
    assert_eq!(runtime.binding_capture(0).expect("capture").verdict, InputVerdict::Stale);
}

#[test]
fn a_limit_without_supervision_judges_the_value_only() {
    let history = new_history();
    let mut runtime = runtime_with(&history, latest(100));
    push(&history, &[1], 0);
    tick(&mut runtime, 101, 101).expect("iteration");
    let capture = runtime.binding_capture(0).expect("capture");
    assert_eq!(capture.verdict, InputVerdict::Stale);
    assert!(capture.stale());
    assert!(capture.supervision().is_none());
}

#[test]
fn a_counter_that_does_not_change_makes_the_port_stagnant_after_the_limit() {
    let history = new_history();
    let mut runtime = runtime_with(&history, latest(0));
    runtime.set_supervision(0, stagnation(100)).expect("supervision");
    push(&history, &[1], 10);
    tick(&mut runtime, 10, 10).expect("iteration");
    runtime.apply_alive(0, u64::MAX);

    tick(&mut runtime, 110, 110).expect("iteration");
    assert_eq!(faults(&runtime, 0), 0, "the stagnation limit itself still holds");
    tick(&mut runtime, 111, 111).expect("iteration");
    assert_eq!(faults(&runtime, 0), FAULT_STAGNANT);

    // A counter wrap from u64::MAX to 0 is a change.
    runtime.apply_alive(0, 0);
    assert_eq!(faults(&runtime, 0), 0, "a wrap restarts the stagnation timer");
}

#[test]
fn a_wall_clock_step_neither_brings_a_stagnation_forward_nor_holds_it_back() {
    let history = new_history();
    let mut runtime = runtime_with(&history, latest(0));
    runtime.set_supervision(0, stagnation(100)).expect("supervision");
    push(&history, &[1], 10);
    tick_on_wall(&mut runtime, 10, 10, 10).expect("iteration");
    runtime.apply_alive(0, 7);

    // The wall clock leaps a day ahead while the deadline moves 50 ns: not stagnant.
    let day = 86_400_000_000_000;
    tick_on_wall(&mut runtime, 60, 60, 10 + day).expect("iteration");
    assert_eq!(faults(&runtime, 0), 0, "a forward wall step brings no stagnation forward");

    // The wall clock sits a day behind while the deadline passes the limit: stagnant.
    tick_on_wall(&mut runtime, 111, 111, 10 - day).expect("iteration");
    assert_eq!(faults(&runtime, 0), FAULT_STAGNANT, "a backward wall step holds none back");
}

#[test]
fn a_port_with_no_sample_is_stale_and_never_stagnant() {
    let history = new_history();
    let mut runtime = runtime_with(&history, latest(0));
    runtime
        .set_supervision(0, SupervisionLimits { silence_nanos: 100, stagnation_nanos: 100 })
        .expect("supervision");
    tick(&mut runtime, 0, 0).expect("iteration");
    runtime.apply_alive(0, 7);

    tick(&mut runtime, 500, 500).expect("iteration");

    assert_eq!(faults(&runtime, 0), FAULT_STALE);
}

#[test]
fn a_queued_port_is_stale_by_its_newest_sample() {
    let history = new_history();
    let mut runtime = runtime_with(&history, queued(4, 0));
    runtime.set_supervision(0, silence(100)).expect("supervision");
    tick(&mut runtime, 0, 0).expect("iteration");
    tick(&mut runtime, 101, 101).expect("iteration");
    assert_eq!(faults(&runtime, 0), FAULT_STALE);

    push(&history, &[1], 150);
    tick(&mut runtime, 150, 150).expect("iteration");
    assert_eq!(faults(&runtime, 0), 0);

    // A capture with no new sample is usable while the newest sample is within the limit.
    tick(&mut runtime, 250, 250).expect("iteration");
    let capture = runtime.binding_capture(0).expect("capture");
    assert_eq!(capture.verdict, InputVerdict::Usable);
    assert!(capture.samples.is_empty(), "{:?}", capture.samples);
    assert_eq!(faults(&runtime, 0), 0);
    tick(&mut runtime, 251, 251).expect("iteration");
    assert_eq!(faults(&runtime, 0), FAULT_STALE);
}

fn verdict(runtime: &CycleRuntime, index: usize) -> InputVerdict {
    runtime.binding_capture(index).expect("capture").verdict
}

#[test]
fn a_silent_queued_port_is_stale_until_a_fresh_sample() {
    let history = new_history();
    let mut runtime = runtime_with(&history, queued(4, 0));
    runtime.set_supervision(0, silence(100)).expect("supervision");
    tick(&mut runtime, 0, 0).expect("iteration");
    tick(&mut runtime, 101, 101).expect("iteration");
    assert_eq!(verdict(&runtime, 0), InputVerdict::NeverArrived, "nothing arrived yet");
    assert_eq!(faults(&runtime, 0), FAULT_STALE);

    push(&history, &[1], 150);
    tick(&mut runtime, 150, 150).expect("iteration");
    assert_eq!(verdict(&runtime, 0), InputVerdict::Usable);

    // A publisher slower than the cycle: nothing new, and the newest sample is young.
    tick(&mut runtime, 250, 250).expect("iteration");
    assert_eq!(verdict(&runtime, 0), InputVerdict::Usable);
    assert_eq!(faults(&runtime, 0), 0);

    // The publisher stopped: the verdict states the silence, as the fault does.
    for at in [251, 10_000] {
        tick(&mut runtime, at, at).expect("iteration");
        assert_eq!(verdict(&runtime, 0), InputVerdict::Stale, "silent at {at}");
        assert_eq!(faults(&runtime, 0), FAULT_STALE);
    }

    push(&history, &[2], 10_050);
    tick(&mut runtime, 10_050, 10_050).expect("iteration");
    assert_eq!(verdict(&runtime, 0), InputVerdict::Usable);
    assert_eq!(faults(&runtime, 0), 0);
}

#[test]
fn a_queued_port_without_a_silence_limit_is_never_stale() {
    let history = new_history();
    let mut runtime = runtime_with(&history, queued(4, 0));
    push(&history, &[1], 0);
    tick(&mut runtime, 0, 0).expect("iteration");
    tick(&mut runtime, 1_000_000_000, 1_000_000_000).expect("iteration");
    assert_eq!(verdict(&runtime, 0), InputVerdict::Usable);
}

#[test]
fn a_binding_without_supervision_reports_no_faults() {
    let history = new_history();
    let mut runtime = runtime_with(&history, latest(0));
    tick(&mut runtime, 0, 0).expect("iteration");
    tick(&mut runtime, 1_000, 1_000).expect("iteration");
    runtime.apply_alive(0, 3);

    let capture = runtime.binding_capture(0).expect("capture");
    assert!(capture.supervision().is_none());
}

#[test]
fn supervision_calls_ignore_an_unknown_index() {
    let history = new_history();
    let mut runtime = runtime_with(&history, latest(0));

    assert_eq!(
        runtime.set_supervision(5, silence(100)),
        Err(CycleError::InvalidArgument),
        "an unknown index is refused"
    );
    runtime.apply_alive(5, 1);

    assert!(runtime.binding_capture(0).expect("capture").supervision().is_none());
}

fn take(runtime: &mut CycleRuntime, index: usize) -> Option<JudgementEvent> {
    runtime.take_judgement_event(index)
}

const NOTHING: Option<JudgementEvent> = None;

#[test]
fn each_change_is_reported_once_and_a_judgement_that_stays_is_not() {
    let history = new_history();
    let mut runtime = runtime_with(&history, latest(0));
    runtime.set_supervision(0, silence(100)).expect("supervision");
    tick(&mut runtime, 0, 0).expect("iteration");
    assert_eq!(take(&mut runtime, 0), NOTHING, "the initial wait logs nothing");

    tick(&mut runtime, 101, 101).expect("iteration");
    let never = JudgementEvent::NeverArrived { age_nanos: 101, limit_nanos: 100 };
    assert_eq!(take(&mut runtime, 0), Some(never));
    tick(&mut runtime, 200, 200).expect("iteration");
    assert_eq!(take(&mut runtime, 0), NOTHING, "never arrived is logged once");

    push(&history, &[1], 250);
    tick(&mut runtime, 250, 250).expect("iteration");
    assert_eq!(take(&mut runtime, 0), Some(JudgementEvent::Usable));
    tick(&mut runtime, 300, 300).expect("iteration");
    assert_eq!(take(&mut runtime, 0), NOTHING, "a steady input logs nothing");

    tick(&mut runtime, 351, 351).expect("iteration");
    let stale = JudgementEvent::Stale { age_nanos: 101, limit_nanos: 100 };
    assert_eq!(take(&mut runtime, 0), Some(stale));
    push(&history, &[2], 400);
    tick(&mut runtime, 400, 400).expect("iteration");
    assert_eq!(take(&mut runtime, 0), Some(JudgementEvent::UsableAgain));
}

#[test]
fn an_input_without_a_limit_logs_only_its_first_sample() {
    let history = new_history();
    let mut runtime = runtime_with(&history, latest(0));
    tick(&mut runtime, 0, 0).expect("iteration");
    tick(&mut runtime, 1_000_000_000, 1_000_000_000).expect("iteration");
    assert_eq!(take(&mut runtime, 0), NOTHING, "no limit: never arrived is never logged");
    push(&history, &[1], 1_000_000_001);
    tick(&mut runtime, 1_000_000_002, 1_000_000_002).expect("iteration");
    assert_eq!(take(&mut runtime, 0), Some(JudgementEvent::Usable));
    tick(&mut runtime, 9_000_000_000, 9_000_000_000).expect("iteration");
    assert_eq!(take(&mut runtime, 0), NOTHING);
}

#[test]
fn a_stuck_alive_value_is_reported_as_stagnant_with_its_time() {
    let history = new_history();
    let mut runtime = runtime_with(&history, latest(0));
    let limits = SupervisionLimits { silence_nanos: 1_000, stagnation_nanos: 100 };
    runtime.set_supervision(0, limits).expect("supervision");
    push(&history, &[1], 0);
    tick(&mut runtime, 0, 0).expect("iteration");
    runtime.apply_alive(0, 5);
    assert_eq!(take(&mut runtime, 0), Some(JudgementEvent::Usable));

    push(&history, &[1], 120);
    tick(&mut runtime, 120, 120).expect("iteration");
    runtime.apply_alive(0, 5);
    let stagnant = JudgementEvent::Stagnant { unchanged_nanos: 120, limit_nanos: 100 };
    assert_eq!(take(&mut runtime, 0), Some(stagnant));

    push(&history, &[2], 130);
    tick(&mut runtime, 130, 130).expect("iteration");
    runtime.apply_alive(0, 6);
    tick(&mut runtime, 140, 140).expect("iteration");
    assert_eq!(take(&mut runtime, 0), Some(JudgementEvent::UsableAgain));
}

#[test]
fn an_unknown_index_reports_nothing() {
    let history = new_history();
    let mut runtime = runtime_with(&history, latest(0));
    assert_eq!(take(&mut runtime, 5), NOTHING);
}

/// A rejection of an unknown binding, or of one with no source, changes nothing.
#[test]
fn a_rejected_sample_of_an_unknown_or_unwired_binding_is_ignored() {
    let history = new_history();
    push(&history, &[1], 10);
    let mut runtime = runtime_with(&history, latest(0));
    let unwired = runtime.add_disabled_binding(latest(100)).expect("disabled binding");
    tick(&mut runtime, 20, 20).expect("iteration");
    runtime.reject_sample(9, 0);
    runtime.reject_sample(unwired as usize, 0);
    assert_eq!(verdict(&runtime, 0), InputVerdict::Usable);
    assert_eq!(verdict(&runtime, unwired as usize), InputVerdict::NeverArrived);
}

/// The two checks of one input, read through the methods a supervisor calls.
#[test]
fn a_supervised_input_reports_its_faults_and_how_long_its_alive_value_has_held() {
    let mut supervision =
        Supervision::new(SupervisionLimits { silence_nanos: 1_000, stagnation_nanos: 50 });
    assert!(!supervision.faulted());
    assert_eq!(supervision.alive_unchanged_nanos(), 0, "no alive value yet");

    supervision.on_capture(10, 1, false);
    supervision.on_alive(5);
    supervision.on_capture(40, 2, false);
    assert_eq!(supervision.alive_unchanged_nanos(), 30);
    assert!(!supervision.faulted());

    supervision.on_capture(60, 3, false);
    assert!(!supervision.faulted(), "the stagnation limit itself still holds");
    supervision.on_capture(61, 3, false);
    assert_eq!((supervision.faults(), supervision.faulted()), (FAULT_STAGNANT, true));

    supervision.on_capture(70, 4, true);
    assert_eq!((supervision.faults(), supervision.faulted()), (FAULT_STALE, true));

    supervision.set_forced_stagnant(false);
    supervision.on_capture(80, 5, false);
    assert!(supervision.faulted(), "the counter stood still for 70 ns");
    supervision.on_alive(6);
    assert!(!supervision.faulted());
}
