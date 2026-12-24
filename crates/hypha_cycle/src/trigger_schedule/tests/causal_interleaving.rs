//! Simulated time: the events do not depend on how the arrivals and the clock are split
//! into turns, as long as the clock reaches a value only after every sample stamped at
//! or before it arrived, which the scheduler's rounds give.

use proptest::prelude::*;

use super::*;

/// The grid the samples are stamped on; ties are common.
const GRID: i64 = 10;
/// The clock and every report once the case is over.
const END: i64 = 300;

#[derive(Debug, Clone, Copy)]
enum Action {
    /// The next sample of a port's upstream arrives.
    Arrive(usize),
    /// The node's clock moves to a grid point, if that is later.
    Clock(i64),
    /// The node runs a turn.
    Turn,
}

/// One node, whose trigger port `p` reads the samples of upstream `p`.
struct Node<'a> {
    samples: &'a [Vec<i64>],
    schedule: TriggerSchedule,
    arrived: Vec<usize>,
    consumed: Vec<usize>,
    now: i64,
    events: Vec<TriggerEvent>,
}

impl<'a> Node<'a> {
    /// A node with nothing arrived, whose first turn is at clock 0.
    fn new(silences: &[i64], newest: TriggerPorts, samples: &'a [Vec<i64>]) -> Self {
        let mut node = Self {
            samples,
            schedule: TriggerSchedule::new(silences).unwrap().newest_only(newest),
            arrived: vec![0; samples.len()],
            consumed: vec![0; samples.len()],
            now: 0,
            events: Vec::new(),
        };
        node.turn();
        node
    }

    fn apply(&mut self, action: Action) {
        let ports = self.samples.len();
        match action {
            Action::Arrive(port) => {
                let port = port % ports;
                if self.arrived[port] < self.samples[port].len() {
                    self.arrived[port] += 1;
                }
            }
            Action::Clock(now) => self.now = self.now.max(now),
            Action::Turn => self.turn(),
        }
    }

    /// Everything arrives and is reported, the clock reaches the end, and a turn runs.
    fn finish(mut self) -> Vec<TriggerEvent> {
        self.arrived = self.samples.iter().map(Vec::len).collect();
        self.now = END;
        self.turn();
        self.events
    }

    fn turn(&mut self) {
        loop {
            let pending: Vec<Vec<i64>> = self
                .samples
                .iter()
                .zip(self.consumed.iter().zip(&self.arrived))
                .map(|(stamps, (&from, &to))| stamps[from..to].to_vec())
                .collect();
            // The scheduler raises `/clock` to a value only once every sample stamped
            // at or before it is out: the clock stays below the next one to arrive.
            let arrived = &self.arrived;
            let unsent = self
                .samples
                .iter()
                .zip(arrived)
                .filter_map(|(stamps, &count)| stamps.get(count).copied())
                .min();
            let settled = unsent.map_or(self.now, |stamp| self.now.min(stamp - 1));
            let clock = TriggerClock::Sim { now: Time::from_nanos(settled) };
            let mut out = Vec::new();
            let admitted = self.schedule.admit(&pending, clock, &mut out);
            assert_eq!(admitted, Ok(TriggerAdmit::Run), "a causal replay is in order");
            for event in &out {
                if let TriggerEvent::Trigger { port, .. } | TriggerEvent::Superseded { port, .. } =
                    *event
                {
                    self.consumed[port] += 1;
                }
            }
            self.events.extend(out);
            if !self.schedule.sliced() {
                return;
            }
        }
    }
}

fn action() -> impl Strategy<Value = Action> {
    prop_oneof![
        (0..4_usize).prop_map(Action::Arrive),
        (0..=END / GRID).prop_map(|step| Action::Clock(step * GRID)),
        Just(Action::Turn),
    ]
}

/// One to four ports, each with its silence limit and its ascending grid samples.
fn ports() -> impl Strategy<Value = (Vec<i64>, Vec<Vec<i64>>)> {
    let port = (
        prop::sample::select(vec![20_i64, 30, 50]),
        prop::collection::vec(1..=20_i64, 0..6).prop_map(|steps| {
            let mut stamps: Vec<i64> = steps.into_iter().map(|step| step * GRID).collect();
            stamps.sort_unstable();
            stamps
        }),
    );
    prop::collection::vec(port, 1..=4).prop_map(|ports| ports.into_iter().unzip())
}

proptest! {
    // Miri interprets every step: a handful of cases still walks each code path.
    #![proptest_config(ProptestConfig::with_cases(if cfg!(miri) { 4 } else { 256 }))]

    #[test]
    fn any_causal_interleaving_of_arrivals_and_the_clock_gives_the_same_events(
        (silences, samples) in ports(),
        newest in any::<u8>(),
        actions in prop::collection::vec(action(), 0..48),
    ) {
        // A random subset of the ports steps on its newest pending sample only.
        let newest = TriggerPorts::of((0..silences.len()).filter(|port| newest & (1 << port) != 0));
        let newest = newest.unwrap();
        let reference = Node::new(&silences, newest, &samples).finish();
        let mut node = Node::new(&silences, newest, &samples);
        for action in actions {
            node.apply(action);
        }
        prop_assert_eq!(node.finish(), reference);
    }
}
