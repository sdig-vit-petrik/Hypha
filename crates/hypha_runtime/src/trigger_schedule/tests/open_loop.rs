//! Simulated time outside the replay lockstep (#412): two publishers' samples arrive in
//! any order, so a trigger stamped before the last step runs the next step instead of
//! stopping the cycle.

use super::*;

fn open(now: i64) -> TriggerClock<'static> {
    TriggerClock::OpenLoop { now: FrameworkTime::from_nanos(now) }
}

#[test]
fn a_trigger_of_another_port_stamped_before_the_last_step_runs_at_that_steps_time() {
    let mut s = TriggerSchedule::new(&[0, 0]).unwrap();
    assert_eq!(run_ports(&mut s, &[vec![387], vec![]], open(400)), vec![trigger(387, 0)]);
    assert_eq!(run_ports(&mut s, &[vec![], vec![302]], open(400)), vec![trigger(387, 1)]);
    assert_eq!(
        run_ports(&mut s, &[vec![390], vec![310]], open(400)),
        vec![trigger(387, 1), trigger(390, 0)],
        "merge order by stamp; a step time never goes back"
    );
}

#[test]
fn a_trigger_stamped_before_its_own_ports_last_step_is_late() {
    let mut s = TriggerSchedule::new(&[0, 0]).unwrap();
    assert_eq!(run_ports(&mut s, &[vec![387], vec![]], open(400)), vec![trigger(387, 0)]);
    assert_eq!(
        run_ports(&mut s, &[vec![380, 395], vec![]], open(400)),
        vec![late(380, 0), trigger(395, 0)]
    );
}

#[test]
fn the_lockstep_still_refuses_what_the_open_loop_takes() {
    let mut s = TriggerSchedule::new(&[0, 0]).unwrap();
    assert_eq!(run_ports(&mut s, &[vec![387], vec![]], sim(400)), vec![trigger(387, 0)]);
    let mut out = Vec::new();
    assert_eq!(
        s.admit(&[vec![], vec![302]], sim(400), &mut out),
        Ok(TriggerAdmit::OutOfOrder { stamp: 302, before: 387 })
    );
}

/// In order, the open loop runs what the lockstep runs with no upstream: the clock bounds
/// each event, and each fallback runs at its own time.
#[test]
fn samples_in_order_run_as_under_simulated_time() {
    let turns: [(&[i64], i64); 5] =
        [(&[], 0), (&[50], 40), (&[50, 120], 130), (&[], 360), (&[400, 400], 500)];
    let mut lockstep = one(S);
    let mut open_loop = one(S);
    for (pending, now) in turns {
        assert_eq!(
            run(&mut open_loop, pending, open(now)),
            run(&mut lockstep, pending, sim(now)),
            "pending {pending:?} at {now}"
        );
    }
}
