//! The trigger bindings of a data-triggered cycle.
#![cfg(test)]
#![expect(
    clippy::arithmetic_side_effects,
    reason = "test timestamps and counters are small known constants"
)]

mod common;
use common::{RunIteration, TestError, captures};
use hypha_cycle::{
    BindingCapture, BindingOptions, CaptureMode, CycleError, CycleHistory, CycleRuntime, CycleTime,
    FAULT_STALE, InputVerdict, JudgementEvent, Passed, QueueOverflowPolicy, SupervisionLimits,
    TriggerPorts, TriggerStep,
};
use std::sync::{Arc, Mutex};

fn options(mode: CaptureMode, arrivals: usize, policy: QueueOverflowPolicy) -> BindingOptions {
    BindingOptions {
        mode,
        silence_nanos: 0,
        max_samples_per_iteration: arrivals,
        overflow_policy: policy,
    }
}

fn queued(arrivals: usize) -> BindingOptions {
    options(CaptureMode::Queued, arrivals, QueueOverflowPolicy::DropOldest)
}

fn latest() -> BindingOptions {
    options(CaptureMode::Latest, 1, QueueOverflowPolicy::DropOldest)
}

/// A history whose samples carry their framework stamp as payload and stamp.
fn history(stamps: &[u64]) -> Arc<Mutex<CycleHistory>> {
    let history = Arc::new(Mutex::new(CycleHistory::new(16).expect("valid history")));
    push(&history, stamps);
    history
}

/// Append samples sent at `stamps`, on both clocks.
fn push(history: &Mutex<CycleHistory>, stamps: &[u64]) {
    let mut history = history.lock().expect("history");
    for stamp in stamps {
        let _ = history.push(&stamp.to_le_bytes(), *stamp, *stamp);
    }
}

fn stamps(capture: &BindingCapture) -> Vec<u64> {
    capture.samples.iter().map(|sample| sample.framework_sent_nanos).collect()
}

/// A step on the oldest pending sample of trigger port `port`.
fn fires(port: usize) -> TriggerStep {
    TriggerStep::Sample { port }
}

/// A fallback step whose `due` ports read stale.
fn falls_back(due: &[usize]) -> TriggerStep {
    let due = due.iter().fold(TriggerPorts::default(), |set, &port| set.with(port).expect("fits"));
    TriggerStep::Fallback { due }
}

/// Supervise binding `index` with a silence limit of `silence_nanos`.
fn supervise(runtime: &mut CycleRuntime, index: u32, silence_nanos: u64) {
    let limits = SupervisionLimits { silence_nanos, stagnation_nanos: 0 };
    runtime.set_supervision(index as usize, limits).expect("supervision");
}

/// Run one replay step at `cut` whose trigger ports hold `trigger`.
fn step(runtime: &mut CycleRuntime, cut: u64, trigger: TriggerStep) -> Vec<BindingCapture> {
    let time = CycleTime {
        scheduled_nanos: i64::try_from(cut).expect("small"),
        replay_cut_nanos: Some(cut),
        trigger_step: Some(trigger),
        ..CycleTime::default()
    };
    captures(runtime, time)
}

fn pending(runtime: &CycleRuntime) -> Vec<Vec<i64>> {
    let mut pending = Vec::new();
    runtime.pending_trigger_stamps(&mut pending).expect("pending");
    pending
}

/// A cycle whose every binding is a trigger: the stamps in its history and its silence limit,
/// 0 for none.
fn triggered(ports: &[(&[u64], u64)]) -> CycleRuntime {
    let mut runtime = CycleRuntime::new();
    for (stamps, silence_nanos) in ports {
        let index = runtime.add_binding(history(stamps), queued(1)).expect("binding");
        supervise(&mut runtime, index, *silence_nanos);
        runtime.set_trigger(index as usize).expect("trigger");
    }
    runtime
}

#[test]
fn a_trigger_is_an_enabled_queued_binding() {
    let mut runtime = CycleRuntime::new();
    let _ = runtime.add_binding(history(&[]), latest()).expect("binding 0");
    let _ = runtime.add_disabled_binding(queued(1)).expect("binding 1");
    let _ = runtime.add_binding(history(&[10]), queued(1)).expect("binding 2");
    let _ = runtime.add_binding(history(&[]), queued(1)).expect("binding 3");
    for index in [3, 2, 3] {
        runtime.set_trigger(index).expect("a queued trigger");
    }
    for index in [0, 1, 4] {
        assert_eq!(runtime.set_trigger(index), Err(CycleError::InvalidArgument), "{index}");
    }
    assert_eq!(runtime.triggers(), [2, 3], "in binding order, each once");
}

#[test]
fn a_port_set_holds_a_port_added_twice() {
    let set = |ports: &[usize]| {
        ports.iter().try_fold(TriggerPorts::default(), |set, &port| set.with(port))
    };
    assert_eq!(set(&[3, 5, 3]), set(&[3, 5]));
    assert!(set(&[3, 5, 3]).is_some_and(|ports| ports.contains(3) && !ports.contains(4)));
    assert_eq!(set(&[TriggerPorts::CAPACITY]), None);
}

#[test]
fn set_trigger_refuses_more_triggers_than_a_cycle_has() {
    let mut runtime = CycleRuntime::new();
    for index in 0..=TriggerPorts::CAPACITY {
        let _ = runtime.add_binding(history(&[]), queued(1)).expect("binding");
        let set = runtime.set_trigger(index);
        let expected =
            if index < TriggerPorts::CAPACITY { Ok(()) } else { Err(CycleError::ResourceLimit) };
        assert_eq!(set, expected, "trigger {index}");
    }
}

#[test]
fn a_step_takes_the_oldest_sample_of_the_port_that_fires_and_leaves_the_others_pending() {
    assert!(pending(&CycleRuntime::new()).is_empty(), "no trigger is fine");
    // Two publishers on the first topic: a history keeps their arrival order.
    let mut runtime = triggered(&[(&[20, 10], 0), (&[20], 0)]);
    assert_eq!(pending(&runtime), [vec![20, 10], vec![20]]);
    let seen = step(&mut runtime, 20, fires(0));
    assert_eq!([stamps(&seen[0]), stamps(&seen[1])], [vec![20], vec![]]);
    assert_eq!(pending(&runtime), [vec![10], vec![20]]);
    let seen = step(&mut runtime, 20, fires(1));
    assert_eq!([stamps(&seen[0]), stamps(&seen[1])], [vec![], vec![20]]);
}

#[test]
fn a_tied_sample_is_in_every_trigger_verdict() {
    let mut runtime = triggered(&[(&[10], 5), (&[10], 5)]);
    // Port 0 fires first; port 1's tied sample, still pending, already counts for it.
    for seen in step(&mut runtime, 10, fires(0)) {
        assert_eq!((seen.verdict, seen.age_nanos), (InputVerdict::Usable, 0));
    }
}

#[test]
fn a_non_firing_trigger_exactly_at_its_limit_is_usable_with_exact_age() {
    let mut runtime = triggered(&[(&[110], 100), (&[10], 100)]);
    let _ = step(&mut runtime, 10, fires(1));
    let seen = step(&mut runtime, 110, fires(0));
    assert_eq!(seen[1].verdict, InputVerdict::Usable, "100 ns old under a 100 ns limit");
    assert_eq!(seen[1].age_nanos, 100);
    assert!(!seen[1].stale());
}

#[test]
fn other_bindings_are_read_through_the_trigger_stamp_and_not_past_it() {
    let mut runtime = triggered(&[(&[10], 0), (&[10], 0)]);
    let _ = runtime.add_binding(history(&[9, 10, 11]), latest()).expect("binding");
    let _ = runtime.add_binding(history(&[9, 10, 11]), queued(8)).expect("binding");
    let seen = step(&mut runtime, 10, fires(1));
    assert_eq!(stamps(&seen[1]), [10]);
    assert_eq!(stamps(&seen[2]), [10], "the newest sample at or before the step");
    assert_eq!(stamps(&seen[3]), [9, 10], "11 belongs to a later step");
    assert_eq!(seen[3].age_nanos, 0);
}

#[test]
fn a_fallback_step_reads_the_other_inputs_through_its_time() {
    let mut runtime = CycleRuntime::new();
    let trigger = runtime.add_binding(history(&[]), queued(1)).expect("binding");
    let queue = runtime.add_binding(history(&[90, 100, 110]), queued(8)).expect("binding");
    runtime.set_trigger(trigger as usize).expect("trigger");
    let seen = step(&mut runtime, 100, falls_back(&[]));
    assert_eq!(stamps(&seen[queue as usize]), [90, 100]);
}

/// The trigger sample and the partner that one upstream step sent, as each step of a
/// triggered cycle holds them. The step sent both with one stamp, which is its host send
/// time and its framework time alike; `replay` steps at each trigger stamp, else on host
/// time once both pairs were drained.
fn pairs_of_one_upstream_step(replay: bool) -> Vec<(Vec<u64>, Vec<u64>)> {
    let mut runtime = CycleRuntime::new();
    let trigger = runtime.add_binding(history(&[100, 200]), queued(8)).expect("binding") as usize;
    let partner = runtime.add_binding(history(&[100, 200]), queued(8)).expect("binding") as usize;
    runtime.set_trigger(trigger).expect("trigger");
    [100, 200]
        .into_iter()
        .map(|at| {
            let seen = if replay {
                step(&mut runtime, at, fires(0))
            } else {
                host_step_at(&mut runtime, 300, fires(0))
            };
            (stamps(&seen[trigger]), stamps(&seen[partner]))
        })
        .collect()
}

#[test]
fn a_partner_sent_by_the_trigger_samples_upstream_step_is_in_its_step_on_both_clocks() {
    // #231: one rule for both clocks; the partner of the next pair waits on both.
    let expected = vec![(vec![100], vec![100]), (vec![200], vec![200])];
    assert_eq!(pairs_of_one_upstream_step(true), expected, "simulated time");
    assert_eq!(pairs_of_one_upstream_step(false), expected, "host time");
}

#[test]
fn a_trigger_ignores_its_arrivals_limit_and_drops_no_arrival() {
    let mut runtime = triggered(&[(&[10, 20, 30], 0)]);
    for stamp in [10, 20, 30] {
        let seen = step(&mut runtime, stamp, fires(0));
        assert_eq!(stamps(&seen[0]), [stamp]);
        assert_eq!(seen[0].counters.work_limit_drops_total, 0);
    }
}

/// The schedule decides which ports are silent, whatever the capture clock reads: here every
/// port is still within its limit.
#[test]
fn a_fallback_step_takes_no_sample_and_marks_the_due_ports_with_a_limit_stale() {
    let mut runtime = triggered(&[(&[10], 100), (&[], 100), (&[10], 500), (&[10], 0)]);
    runtime.start_trigger_silence(20);
    for port in [0, 2, 3] {
        let _ = step(&mut runtime, 10, fires(port));
    }
    let seen = step(&mut runtime, 109, falls_back(&[0, 1, 3]));
    let faults = |seen: &BindingCapture| seen.supervision().expect("supervised").faults();
    let expected = [
        (InputVerdict::Stale, FAULT_STALE),
        (InputVerdict::NeverArrived, FAULT_STALE),
        (InputVerdict::Usable, 0),
        (InputVerdict::Usable, 0),
    ];
    for (port, (seen, (verdict, fault))) in seen.iter().zip(expected).enumerate() {
        assert!(seen.samples.is_empty(), "port {port}");
        assert_eq!((seen.verdict, faults(seen)), (verdict, fault), "port {port}");
        assert_eq!(seen.stale(), fault == FAULT_STALE, "port {port}");
    }
}

#[test]
fn a_trigger_that_never_arrived_counts_its_silence_from_the_first_evaluation() {
    let mut runtime = triggered(&[(&[], 100), (&[], 500)]);
    runtime.start_trigger_silence(0);
    let seen = step(&mut runtime, 100, falls_back(&[0]));
    assert_eq!((seen[1].verdict, seen[1].age_nanos), (InputVerdict::NeverArrived, 100));
    let seen = step(&mut runtime, 600, falls_back(&[0, 1]));
    assert!(seen[1].stale(), "past its own limit at 500");
}

#[test]
fn a_late_pass_consumes_and_counts_the_oldest_sample_of_the_named_port() {
    let mut runtime = triggered(&[(&[10, 20], 0), (&[15], 0)]);
    runtime.pass_trigger(0, Passed::Late).expect("a pending sample");
    assert_eq!(pending(&runtime), [vec![20], vec![15]]);
    runtime.pass_trigger(1, Passed::Late).expect("a pending sample");
    assert_eq!(pending(&runtime), [vec![20], vec![]]);
    for port in 0..2 {
        let capture = runtime.binding_capture(port).expect("capture");
        assert_eq!(capture.counters.age_rejections_total, 1, "port {port}");
    }
    for (port, why) in [(1, "nothing left"), (2, "no third port")] {
        let passed = runtime.pass_trigger(port, Passed::Late);
        assert_eq!(passed, Err(CycleError::InvalidArgument), "{why}");
    }
}

#[test]
fn a_superseded_pass_takes_the_oldest_sample_as_a_work_limit_drop_of_the_next_step() {
    let mut runtime = triggered(&[(&[10, 20, 30], 0)]);
    runtime.pass_trigger(0, Passed::Superseded).expect("a pending sample");
    runtime.pass_trigger(0, Passed::Superseded).expect("the second sample");
    assert_eq!(pending(&runtime), [vec![30]]);
    let seen = step(&mut runtime, 30, fires(0));
    assert_eq!(stamps(&seen[0]), [30]);
    assert_eq!(seen[0].work_limit_drops, 2, "reported by the step after them");
    assert_eq!(seen[0].counters.work_limit_drops_total, 2);
    assert_eq!(seen[0].counters.age_rejections_total, 0, "passed, not late");
    let nothing_left = runtime.pass_trigger(0, Passed::Superseded);
    assert_eq!(nothing_left, Err(CycleError::InvalidArgument));
}

#[test]
fn an_overrun_counts_on_its_own_trigger_port_only() {
    let mut runtime = CycleRuntime::new();
    let small = Arc::new(Mutex::new(CycleHistory::new(2).expect("valid history")));
    let a = runtime.add_binding(Arc::clone(&small), queued(1)).expect("binding");
    let b = runtime.add_binding(history(&[10]), queued(1)).expect("binding");
    runtime.set_trigger(a as usize).expect("trigger");
    runtime.set_trigger(b as usize).expect("trigger");
    // The history of port 0 holds two samples: 10 is gone before the port reads it.
    push(&small, &[10, 20, 30]);
    let seen = step(&mut runtime, 10, fires(1));
    assert_eq!(seen[a as usize].counters.overrun_total, 1);
    assert_eq!(seen[b as usize].counters.overrun_total, 0);
}

/// Passing a sample does not hide those the history evicted before it.
#[test]
fn an_overrun_counts_when_the_next_sample_is_passed() {
    let mut runtime = CycleRuntime::new();
    let small = Arc::new(Mutex::new(CycleHistory::new(2).expect("valid history")));
    let index = runtime.add_binding(Arc::clone(&small), queued(1)).expect("binding");
    runtime.set_trigger(index as usize).expect("trigger");
    push(&small, &[10, 20, 30, 40]);
    runtime.pass_trigger(0, Passed::Superseded).expect("a pending sample");
    let seen = step(&mut runtime, 40, fires(0));
    assert_eq!(stamps(&seen[0]), [40]);
    let lost = (seen[0].counters.overrun_total, seen[0].lost_since_capture);
    assert_eq!(lost, (2, 2), "10 and 20 are gone unread");
}

#[test]
fn the_firing_sample_is_delivered_even_past_its_limit_at_capture() {
    let mut runtime = CycleRuntime::new();
    let index = runtime.add_binding(history(&[10]), queued(1)).expect("binding");
    supervise(&mut runtime, index, 100);
    runtime.set_trigger(index as usize).expect("trigger");
    // Host time: the schedule admitted the sample; the capture runs 1 µs after its send.
    let time = CycleTime {
        scheduled_nanos: 10,
        capture_steady_nanos: 1_010,
        trigger_step: Some(fires(0)),
        ..CycleTime::default()
    };
    let seen = captures(&mut runtime, time);
    assert_eq!(stamps(&seen[0]), [10], "the schedule's judgement is the one judgement");
    assert_eq!(seen[0].verdict, InputVerdict::Stale);
    assert_eq!(seen[0].counters.age_rejections_total, 0);
}

#[test]
fn a_triggered_cycle_refuses_a_step_that_names_no_trigger_step() {
    let mut runtime = CycleRuntime::new();
    let index = runtime.add_binding(history(&[10]), queued(1)).expect("binding");
    runtime.set_trigger(index as usize).expect("trigger");
    let time =
        CycleTime { scheduled_nanos: 10, replay_cut_nanos: Some(10), ..CycleTime::default() };
    let refused = runtime.run_iteration(time, || 10, None, |_, _| Ok(Vec::new()), |_, _| Ok(()));
    assert_eq!(refused, Err(TestError::Cycle(CycleError::InvalidArgument)));
}

/// A history whose samples were sent at host monotonic times `sent`, each stamped on the
/// wall clock an epoch later.
fn host_history(sent: &[u64]) -> Arc<Mutex<CycleHistory>> {
    const EPOCH: u64 = 1_700_000_000_000_000_000;
    let mut history = CycleHistory::new(16).expect("valid history");
    for at in sent {
        let _ = history.push(&at.to_le_bytes(), *at, EPOCH + *at);
    }
    Arc::new(Mutex::new(history))
}

fn sent(capture: &BindingCapture) -> Vec<u64> {
    capture.samples.iter().map(|sample| sample.transport_sent_nanos).collect()
}

/// Run one step on host time at monotonic time 100. The step time is monotonic and the
/// framework stamps are wall time, so neither orders two samples; their host send times do.
fn host_step(runtime: &mut CycleRuntime, trigger: TriggerStep) -> Vec<BindingCapture> {
    host_step_at(runtime, 100, trigger)
}

/// [`host_step`] captured at monotonic time `steady`.
fn host_step_at(
    runtime: &mut CycleRuntime,
    steady: i64,
    trigger: TriggerStep,
) -> Vec<BindingCapture> {
    let time = CycleTime {
        scheduled_nanos: steady,
        capture_steady_nanos: steady,
        trigger_step: Some(trigger),
        ..CycleTime::default()
    };
    captures(runtime, time)
}

#[test]
fn on_host_time_an_arrival_sent_after_the_firing_sample_waits_for_a_later_step() {
    // Two pairs drained in one turn: each trigger sample follows its partner on the wire.
    let mut runtime = CycleRuntime::new();
    let trigger =
        runtime.add_binding(host_history(&[11, 21]), queued(8)).expect("binding") as usize;
    let partner =
        runtime.add_binding(host_history(&[10, 20]), queued(8)).expect("binding") as usize;
    runtime.set_trigger(trigger).expect("trigger");

    let first = host_step(&mut runtime, TriggerStep::Sample { port: 0 });
    assert_eq!(sent(&first[trigger]), [11]);
    assert_eq!(sent(&first[partner]), [10], "the partner of the second pair is not due yet");

    let second = host_step(&mut runtime, TriggerStep::Sample { port: 0 });
    assert_eq!(sent(&second[trigger]), [21]);
    assert_eq!(sent(&second[partner]), [20]);
}

#[test]
fn on_host_time_the_arrivals_are_cut_at_the_sample_of_the_port_that_fires() {
    // Two trigger ports drained in one turn, and one queued input between their samples.
    let mut runtime = CycleRuntime::new();
    let early = runtime.add_binding(host_history(&[10]), queued(8)).expect("binding") as usize;
    let late = runtime.add_binding(host_history(&[30]), queued(8)).expect("binding") as usize;
    let other =
        runtime.add_binding(host_history(&[5, 20, 40]), queued(8)).expect("binding") as usize;
    runtime.set_trigger(early).expect("trigger");
    runtime.set_trigger(late).expect("trigger");

    let first = host_step(&mut runtime, TriggerStep::Sample { port: 0 });
    assert_eq!(sent(&first[other]), [5]);
    let second = host_step(&mut runtime, TriggerStep::Sample { port: 1 });
    assert_eq!(sent(&second[other]), [20]);
}

#[test]
fn on_host_time_a_fallback_step_takes_every_arrival() {
    let mut runtime = CycleRuntime::new();
    let trigger = runtime.add_binding(host_history(&[]), queued(8)).expect("binding") as usize;
    let other = runtime.add_binding(host_history(&[10, 20]), queued(8)).expect("binding") as usize;
    runtime.set_trigger(trigger).expect("trigger");

    let seen = host_step(&mut runtime, TriggerStep::Fallback { due: TriggerPorts::default() });
    assert_eq!(sent(&seen[other]), [10, 20]);
}

#[test]
fn on_host_time_a_partner_sent_with_the_firing_sample_is_in_its_step() {
    // One step of one upstream cycle stamps all its outputs with one host send time.
    let mut runtime = CycleRuntime::new();
    let trigger =
        runtime.add_binding(host_history(&[100, 200]), queued(8)).expect("binding") as usize;
    let partner =
        runtime.add_binding(host_history(&[100, 200]), queued(8)).expect("binding") as usize;
    runtime.set_trigger(trigger).expect("trigger");

    let first = host_step_at(&mut runtime, 300, TriggerStep::Sample { port: 0 });
    assert_eq!(sent(&first[partner]), [100]);
    let second = host_step_at(&mut runtime, 300, TriggerStep::Sample { port: 0 });
    assert_eq!(sent(&second[partner]), [200]);
}

#[test]
fn on_host_time_arrivals_are_taken_up_to_the_first_one_sent_after_the_firing_sample() {
    // Two publishers on the partner topic: the history is in arrival order, not send order.
    let mut runtime = CycleRuntime::new();
    let trigger =
        runtime.add_binding(host_history(&[20, 40]), queued(8)).expect("binding") as usize;
    let partner =
        runtime.add_binding(host_history(&[10, 30, 15]), queued(8)).expect("binding") as usize;
    runtime.set_trigger(trigger).expect("trigger");

    let first = host_step(&mut runtime, TriggerStep::Sample { port: 0 });
    assert_eq!(sent(&first[partner]), [10], "30 ends the run, so 15 waits behind it");

    let second = host_step(&mut runtime, TriggerStep::Sample { port: 0 });
    assert_eq!(sent(&second[partner]), [30, 15], "nothing is lost and nothing comes twice");
}

#[test]
fn on_host_time_a_drop_under_the_bound_counts_every_sample_it_passes() {
    let mut runtime = CycleRuntime::new();
    let trigger =
        runtime.add_binding(host_history(&[20, 40]), queued(8)).expect("binding") as usize;
    let partner =
        runtime.add_binding(host_history(&[10, 30, 15, 16]), queued(1)).expect("binding") as usize;
    runtime.set_trigger(trigger).expect("trigger");

    let first = host_step(&mut runtime, TriggerStep::Sample { port: 0 });
    assert_eq!(sent(&first[partner]), [10]);
    assert_eq!(first[partner].work_limit_drops, 0);

    let second = host_step(&mut runtime, TriggerStep::Sample { port: 0 });
    assert_eq!(sent(&second[partner]), [16], "one sample a step: the newest of the three due");
    assert_eq!(second[partner].work_limit_drops, 2, "30 and 15 are passed, and both counted");
    assert_eq!(second[partner].counters.overrun_total, 0);
}

#[test]
fn on_host_time_an_input_whose_samples_wait_behind_the_firing_one_stays_usable() {
    // The partner's only sample was sent after the firing one: it has arrived, so the
    // input is not silent, though this step takes nothing from it.
    let mut runtime = CycleRuntime::new();
    let trigger = runtime.add_binding(host_history(&[100]), queued(8)).expect("binding");
    let partner = runtime.add_binding(host_history(&[105]), queued(8)).expect("binding");
    runtime.set_trigger(trigger as usize).expect("trigger");
    supervise(&mut runtime, partner, 50);

    let seen = host_step_at(&mut runtime, 130, TriggerStep::Sample { port: 0 });
    assert_eq!(sent(&seen[partner as usize]), []);
    assert_eq!(seen[partner as usize].verdict, InputVerdict::Usable);
}

/// What an input loses in each round of the test below.
struct Loss {
    case: &'static str,
    options: BindingOptions,
    /// How long before the step its samples were sent.
    age_nanos: u64,
    /// The samples sent in a round.
    sent: usize,
    /// Why the schedule passes them all without a step; `None` for an input that is no trigger.
    passed: Option<Passed>,
    /// The `(too_old, over_share)` of a round; `None` where nothing is reported.
    reported: Option<(u64, u64)>,
}

/// #1066: the samples of an input that no step read come in one event, at most one per 10 s,
/// and a newest-only input reports none.
#[test]
fn samples_lost_unread_are_reported_at_most_once_per_ten_seconds() {
    const SECOND: u64 = 1_000_000_000;
    const SILENCE: u64 = SECOND / 2;
    let newest = options(CaptureMode::Queued, 1, QueueOverflowPolicy::PassOlder);
    let late = Some(Passed::Late);
    let superseded = Some(Passed::Superseded);
    let (old, new) = (SILENCE + 1, 0);
    #[rustfmt::skip]
    let losses = [
        Loss { case: "too old at the step", options: queued(8), age_nanos: old, sent: 3, passed: None, reported: Some((3, 0)) },
        Loss { case: "over perStep()", options: queued(2), age_nanos: new, sent: 5, passed: None, reported: Some((0, 3)) },
        Loss { case: "both", options: queued(2), age_nanos: old, sent: 5, passed: None, reported: Some((2, 3)) },
        Loss { case: "a late trigger", options: queued(8), age_nanos: old, sent: 2, passed: late, reported: Some((2, 0)) },
        Loss { case: "newest only", options: newest, age_nanos: new, sent: 5, passed: None, reported: None },
        Loss { case: "a newest-only trigger", options: newest, age_nanos: new, sent: 5, passed: superseded, reported: None },
        Loss { case: "nothing lost", options: queued(8), age_nanos: new, sent: 3, passed: None, reported: None },
    ];
    for Loss { case, options, age_nanos, sent, passed, reported } in losses {
        let history = history(&[]);
        let mut runtime = CycleRuntime::new();
        let _ = runtime.add_binding(Arc::clone(&history), options).expect("binding");
        supervise(&mut runtime, 0, SILENCE);
        if passed.is_some() {
            runtime.set_trigger(0).expect("trigger");
        }
        let mut lose = |at: u64| {
            push(&history, &vec![at - age_nanos; sent]);
            if let Some(why) = passed {
                (0..sent).for_each(|_| runtime.pass_trigger(0, why).expect("a pending sample"));
            }
            let _ = step(&mut runtime, at, falls_back(&[]));
            runtime.take_unread_event(0, at)
        };
        let rounds = |count: u64| {
            reported.map(|(too_old, over_share)| JudgementEvent::Unread {
                too_old: too_old * count,
                over_share: over_share * count,
                limit_nanos: SILENCE,
                share: options.max_samples_per_iteration,
            })
        };
        assert_eq!(lose(SECOND), rounds(1), "{case}: the first loss is reported at once");
        assert_eq!(lose(2 * SECOND), None, "{case}: within 10 s");
        assert_eq!(lose(11 * SECOND), rounds(2), "{case}: the losses since the last event");
        assert_eq!(runtime.take_unread_event(0, 60 * SECOND), None, "{case}: nothing new");
    }
}
