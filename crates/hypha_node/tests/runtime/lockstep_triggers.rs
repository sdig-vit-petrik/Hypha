//! Triggered nodes in the replay lockstep: fallbacks at deterministic times, ties between
//! two triggers in port order, loops, a rewind and a trigger port's overflow. The trigger
//! schedule is tested in `hypha_cycle` (`trigger_schedule`).
#![expect(clippy::arithmetic_side_effects, reason = "test arithmetic on small known values")]

use hypha_node::safe::Error;

use crate::lockstep_chain::{
    BASE, Chain, Input, Kind, PERIOD, PERIODS, SILENCE, STEPS, observed, on, signed,
};

/// The deadlines a triggered stage on `triggers` stepped, fed `feeds` samples per topic.
fn fallback_times(chunk: u64, triggers: &[Input<'_>], feeds: &[(&str, u64)]) -> Vec<i64> {
    let mut chain = Chain::new();
    let stage = chain.add("tfall", Kind::Tag, triggers, &["/tfall_out"], 0);
    for &(topic, count) in feeds {
        chain.feed(topic, count);
    }
    chain.replay(chunk, &[stage], || {});
    chain.stage(stage).deadlines()
}

#[test]
fn a_triggered_cycle_falls_back_at_deterministic_times() {
    let (base, period, silence) = (signed(BASE), signed(PERIOD), signed(SILENCE));
    let last_trigger = base + 9 * period;
    let end = base + signed(PERIODS) * period;
    let fallbacks = (1..).map(|k| last_trigger + k * silence).take_while(|time| *time <= end);
    // One trigger with ten samples.
    let mut one: Vec<i64> = (0..10).map(|index| base + index * period).collect();
    one.extend(fallbacks.clone());
    // Both ports send at the first five periods, port 0 alone at the next five; then the
    // fallbacks count the shorter limit, port 0's.
    let mut two: Vec<i64> = (0..10)
        .flat_map(|index| std::iter::repeat_n(base + index * period, if index < 5 { 2 } else { 1 }))
        .collect();
    two.extend(fallbacks);
    let both = [on("/ttf_a", SILENCE), on("/ttf_b", 2 * SILENCE)];
    for chunk in [1, 4] {
        assert_eq!(fallback_times(chunk, &both[..1], &[("/ttf_a", 10)]), one, "chunk {chunk}");
        assert_eq!(
            fallback_times(chunk, &both, &[("/ttf_a", 10), ("/ttf_b", 5)]),
            two,
            "chunk {chunk}"
        );
    }
}

/// The steps of a cycle triggered each period, with a silence limit of `limit`: the period
/// of each, and whether it held a sample. The triggers come from the player, or with `node`
/// from a rate cycle, whose node runs last with `node_last`.
fn steps_at_the_limit(limit: u64, node: bool, node_last: bool) -> Vec<(u64, bool)> {
    let mut chain = Chain::new();
    let cycle = chain.add("fl_cycle", Kind::Echo, &[on("/fl_mid", limit)], &["/fl_out"], 0);
    let mut order = vec![cycle];
    if node {
        let upstream = chain.rate("fl_up", Kind::Echo, "/fl_in", "/fl_mid");
        order.insert(usize::from(node_last), upstream);
    } else {
        chain.feed("/fl_mid", 5);
    }
    (0..5).for_each(|period| chain.advance(BASE + period * PERIOD, &order));
    let steps = chain.stage(cycle).steps();
    steps.iter().map(|s| ((s.scheduled.unsigned_abs() - BASE) / PERIOD, s.seen.is_some())).collect()
}

/// A trigger at the fallback time replaces the fallback only when it was sent before the
/// clock reached that time (`docs/execution-model/cycles.md` §6.6, item 3).
#[test]
fn a_trigger_that_a_node_sends_at_the_fallback_time_steps_after_the_fallback() {
    let each = |periods: std::ops::Range<u64>| periods.map(|period| (period, true));
    let both = (1..5).flat_map(|period| [(period, false), (period, true)]);
    for node_last in [false, true] {
        assert!(steps_at_the_limit(PERIOD, false, node_last).into_iter().eq(each(0..5)));
        assert!(steps_at_the_limit(PERIOD, true, node_last).into_iter().eq(both.clone()));
        assert!(steps_at_the_limit(2 * PERIOD, true, node_last).into_iter().eq(each(1..5)));
    }
}

/// The output of a cycle that steps on the outputs of two rate stages, which read one
/// player input and so tie at every deadline; `mux_first` runs it before them.
fn two_trigger_output(chunk: u64, mux_first: bool) -> Vec<(u64, u64)> {
    let mut chain = Chain::new();
    let a = chain.rate("tt_a", Kind::Relay, "/tt_in", "/tt_a");
    let b = chain.rate("tt_b", Kind::Relay, "/tt_in", "/tt_b");
    let mux = chain.add(
        "tt_mux",
        Kind::Tag,
        &[on("/tt_a", SILENCE), on("/tt_b", 2 * SILENCE)],
        &["/tt_out"],
        0,
    );
    let observer = chain.observe("/tt_out");
    chain.feed("/tt_in", PERIODS);
    let order = if mux_first { [mux, a, b] } else { [a, b, mux] };
    let mut seen = Vec::new();
    chain.replay(chunk, &order, || seen.extend(observed(&observer)));
    seen
}

#[test]
fn two_triggers_give_the_same_output_in_any_turn_order_and_a_tie_runs_in_port_order() {
    let reference = two_trigger_output(1, false);
    assert_eq!(reference.len(), 2 * STEPS, "{reference:?}");
    for chunk in [1, 3, 7] {
        for mux_first in [false, true] {
            assert_eq!(
                two_trigger_output(chunk, mux_first),
                reference,
                "chunk {chunk}, mux first {mux_first}"
            );
        }
    }
    // A tie runs once both upstreams reported, port 0 first.
    for pair in reference.chunks_exact(2) {
        let ((first, first_stamp), (second, second_stamp)) = (pair[0], pair[1]);
        assert_eq!(first_stamp, second_stamp, "{pair:?}");
        assert_eq!((first / 1_000_000, second / 1_000_000), (1, 2), "port 0 first: {pair:?}");
    }
}

#[test]
fn a_loop_of_a_rate_cycle_and_a_two_trigger_cycle_does_not_deadlock() {
    let mut chain = Chain::new();
    let rate = chain.rate("lp_rate", Kind::Echo, "/lp_mux_out", "/lp_rate_out");
    let triggers = [on("/lp_rate_out", SILENCE), on("/lp_player", 2 * SILENCE)];
    let mux = chain.add("lp_mux", Kind::Tag, &triggers, &["/lp_mux_out"], 0);
    chain.feed("/lp_player", PERIODS);
    chain.replay(1, &[rate, mux], || {});
    assert_eq!(chain.stage(rate).steps().len(), STEPS);
    // One step per rate output and one per player sample.
    let fired = chain.stage(mux).steps().iter().filter(|step| step.seen.is_some()).count();
    assert_eq!(fired, 2 * STEPS);
}

/// A `/clock` that goes back ends the run of a cycle on `triggers` with `ClockRewound`, so
/// that the process restarts. A process sees one rewind: each case runs alone.
fn rewind_ends_the_run(triggers: &[Input<'_>]) {
    let mut chain = Chain::new();
    let stage = chain.add("trewind", Kind::Tag, triggers, &["/trewind_out"], 0);
    chain.advance(BASE + 10 * PERIOD, &[stage]);
    chain.tick(BASE + 2 * PERIOD);
    assert_eq!(chain.stage(stage).run_until_failure(), Error::ClockRewound as i32);
}

#[test]
fn a_rewind_of_the_bus_clock_ends_the_run_of_a_triggered_cycle() {
    rewind_ends_the_run(&[on("/trw_a", SILENCE)]);
}

#[test]
fn a_rewind_ends_the_run_of_a_two_trigger_cycle() {
    rewind_ends_the_run(&[on("/trw_a", SILENCE), on("/trw_b", 2 * SILENCE)]);
}

#[test]
fn a_trigger_port_overflow_fails_with_sequence_gap_on_that_port() {
    let mut chain = Chain::new();
    let small = Input { depth: 4, ..on("/tov_b", 2 * SILENCE) };
    let stage = chain.add("tov", Kind::Tag, &[on("/tov_a", SILENCE), small], &["/tov_out"], 0);
    let (a, b) = (chain.publisher("/tov_a"), chain.publisher("/tov_b"));
    chain.send(a, BASE);
    chain.send(b, BASE);
    chain.advance(BASE, &[stage]);
    // Ten samples into a queue of four, before the step that reads them.
    (1..=10).for_each(|index| chain.send(b, BASE + index * PERIOD));
    chain.tick(BASE + 20 * PERIOD);
    assert_eq!(chain.stage(stage).run_until_failure(), Error::SequenceGap as i32);
    let overrun = |index| {
        let loss = chain.stage(stage).cycle.binding(index).loss;
        loss.overflow + loss.sequence
    };
    assert_eq!(overrun(0), 0, "port 0 lost nothing");
    assert!(overrun(1) > 0, "port 1 lost its oldest samples");
}
