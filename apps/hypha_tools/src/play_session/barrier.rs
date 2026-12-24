//! The `/clock` barrier: participant reports, the clock sample, and the wait for acknowledgements.

use super::waiting::AckWait;
use super::{CLOCK_RESEND_INTERVAL, CLOCK_TOPIC, CONTROL_POLL_INTERVAL, Flow, Session, reports};
use crate::replay_sync;
use crate::replay_sync::PROGRESS_TOPIC;
use hypha_sdk::clock_barrier::{self, Activity};
use hypha_sdk::clock_barrier::{
    MAX_FRUITLESS_ROUNDS, Participants, Round, next_value, round_state, unacknowledged,
};
use std::time::{Duration, Instant};

impl Session<'_> {
    /// Runs the executor for `wait`, then reads the participants' reports.
    pub(super) fn serve(&mut self, wait: Duration) -> Result<(), String> {
        if let Some(error) = self.waitset.run_for(wait).err() {
            return Err(format!("the replay executor failed: {error}"));
        }
        self.drain_progress()
    }

    /// Reads every report queued on [`PROGRESS_TOPIC`] into the participants.
    pub(super) fn drain_progress(&mut self) -> Result<(), String> {
        let Some(progress) = self.progress.as_ref() else {
            return Ok(());
        };
        let taken = reports::take(progress);
        if taken.malformed {
            return Err(format!("a malformed sample on {PROGRESS_TOPIC}"));
        }
        if taken.dropped > 0 {
            eprintln!(
                "hypha play: {} report(s) on {PROGRESS_TOPIC} dropped: the player did not read them in time",
                taken.dropped
            );
        }
        let now = Instant::now();
        for bytes in &taken.payloads {
            let report = replay_sync::decode_progress(bytes)
                .map_err(|error| format!("{PROGRESS_TOPIC}: {error}"))?;
            let activity = Activity { next_nanos: report.next_nanos, sent: report.sent };
            if self.participants.observe_activity(
                &report.node,
                report.clock_nanos,
                report.clock_sent_nanos,
                activity,
                now,
            ) {
                println!("hypha play: '{}' takes part in the replay", report.node);
            }
        }
        Ok(())
    }

    /// Publishes the `/clock` sample for `log_time`, stamped with the same value and with the
    /// host monotonic send time `sent_nanos`.
    fn publish_clock_frame(&mut self, log_time: u64, sent_nanos: u64) -> Result<(), String> {
        let payload = i64::try_from(log_time)
            .ok()
            .and_then(clock_barrier::clock_payload)
            .ok_or_else(|| "UTC timestamp exceeds the ROS clock range".to_string())?;
        let Some(clock) = self.clock.as_mut() else {
            return Err("cannot publish UTC replay clock: no clock publisher".to_string());
        };
        if clock.publish_standing(&payload, log_time, sent_nanos) {
            Ok(())
        } else {
            Err(format!("cannot publish {CLOCK_TOPIC}"))
        }
    }

    /// Sends a new `/clock` sample and returns its floor: its send time
    /// ([`clock_barrier::clock_send_time`]). A report that answers this sample names a send time at or after it.
    pub(super) fn send_clock(&mut self, log_time: u64) -> Result<u64, String> {
        let floor = clock_barrier::clock_send_time(hypha_sdk::clock::steady_now_nanos())
            .ok_or_else(|| "the host monotonic clock reads a negative time".to_string())?;
        self.publish_clock_frame(log_time, floor)?;
        Ok(floor)
    }

    /// Settles `/clock` at `log_time`: sends the value, waits until every participant has
    /// answered, and sends it again, a round, while any participant still holds steps at
    /// the value or sent a sample in the round. The value is settled by a round in which
    /// every participant is at the value and none sent: nothing is in flight then.
    ///
    /// While it waits for an answer the sample is sent again every
    /// [`CLOCK_RESEND_INTERVAL`], a wait longer than a second names the nodes it waits for,
    /// and a participant that answers nothing for the timeout stops the replay with their
    /// names. Rounds that raise no clock stop it at [`MAX_FRUITLESS_ROUNDS`]: a loop with
    /// no delay.
    pub(super) fn settle(&mut self, log_time: u64, sent_at: Instant) -> Result<Flow, String> {
        let required = self.participants.names();
        self.participants.begin_round();
        let first_floor = self.send_clock(log_time)?;
        let mut newest_floor = first_floor;
        let started = Instant::now();
        let mut last_send = started;
        let mut wait = AckWait::new(log_time, started);
        let mut fruitless = Fruitless::default();
        // Each participant's first answer at the value, as this loop saw it, for the rate report.
        let mut first_acks: Vec<(String, Instant)> = Vec::new();
        loop {
            if self.stopping() {
                return Ok(Flow::Halt);
            }
            let now = Instant::now();
            let below = unacknowledged(&self.participants, &required, first_floor, log_time);
            for node in &required {
                if !below.contains(node) && !first_acks.iter().any(|(name, _)| name == node) {
                    first_acks.push((node.clone(), now));
                }
            }
            let waiting = match round_state(&self.participants, &required, newest_floor, log_time) {
                Round::Settled => {
                    self.report.record_barrier(sent_at, &first_acks);
                    return Ok(Flow::Go);
                }
                Round::Again(busy) => {
                    if fruitless.count(&self.participants, &required) >= MAX_FRUITLESS_ROUNDS {
                        return Err(loop_error(log_time, &busy));
                    }
                    self.participants.begin_round();
                    newest_floor = self.send_clock(log_time)?;
                    last_send = now;
                    wait.begin_round(now);
                    continue;
                }
                Round::Waiting(waiting) => waiting,
            };
            wait.observe(&self.participants, &waiting, now);
            // Named first, so a timeout as short as the notice time still shows the wait.
            if let Some(line) = wait.notice(&self.participants, &waiting, now) {
                eprintln!("{line}");
            }
            let timeout = self.config.sync.timeout;
            if let Some(message) = wait.give_up(&self.participants, &waiting, now, timeout) {
                return Err(format!("{message}{}", self.left_the_bus(&waiting)?));
            }
            // A participant that missed the sample answers its repeat. The repeat keeps the send
            // time: a step reads what was sent before the sample of its round, so a new time
            // would let a step at the value miss or read a sample by how fast the host is.
            if now.saturating_duration_since(last_send) >= CLOCK_RESEND_INTERVAL {
                self.publish_clock_frame(log_time, newest_floor)?;
                last_send = now;
            }
            // A report wakes the wait; the slice bounds it for keys and the resend.
            self.idle(CONTROL_POLL_INTERVAL)?;
        }
    }

    /// What to add to the error of a wait that gave up on `pending`: the nodes among them
    /// that no longer run, which exited or were killed. Empty when all still run.
    fn left_the_bus(&self, pending: &[String]) -> Result<String, String> {
        let running = self.bus.list_nodes()?;
        let gone: Vec<String> = pending
            .iter()
            .filter(|node| !running.iter().any(|info| info.is_alive && &info.name == *node))
            .map(|node| format!("'{node}'"))
            .collect();
        if gone.is_empty() {
            return Ok(String::new());
        }
        Ok(format!("; no longer on the bus (exited or killed): {}", gone.join(", ")))
    }

    /// Advances `/clock` to `log_time`. In the lockstep the clock goes there event by
    /// event: the last settled value is settled again, so that every participant reports
    /// its next event with the data published since; then each value is the earliest event
    /// any participant knows of, at most `log_time`, and is settled before the next. So no
    /// participant runs two event times in one round. An open-loop playback sends
    /// `log_time` and goes on.
    pub(super) fn barrier(&mut self, log_time: u64) -> Result<Flow, String> {
        if !self.in_lockstep() {
            self.send_clock(log_time)?;
            return Ok(Flow::Go);
        }
        let mut value = self.settled.map_or(log_time, |settled| settled.min(log_time));
        loop {
            if self.settle(value, Instant::now())? == Flow::Halt {
                return Ok(Flow::Halt);
            }
            self.settled = Some(value);
            if value >= log_time {
                return Ok(Flow::Go);
            }
            let required = self.participants.names();
            value = next_value(&self.participants, &required, value, log_time);
        }
    }

    /// Counts the data up to `boundary` as published. Called once the chunk is acknowledged.
    pub(super) fn account_data(&mut self, boundary: u64) {
        self.report.add_data(boundary.saturating_sub(self.last_boundary));
        self.last_boundary = boundary;
    }
}

/// The rounds in a row, at one `/clock` value, in which no participant's clock rose.
#[derive(Default)]
struct Fruitless {
    clocks: Vec<Option<u64>>,
    rounds: u32,
}

impl Fruitless {
    /// Counts the round that just ended for `required`, and returns the rounds in a row
    /// that raised no clock.
    fn count(&mut self, participants: &Participants, required: &[String]) -> u32 {
        let clocks: Vec<Option<u64>> = required
            .iter()
            .map(|node| participants.get(node).map(|heard| heard.clock_nanos))
            .collect();
        let rose = clocks.len() != self.clocks.len()
            || clocks.iter().zip(&self.clocks).any(|(now, before)| now > before);
        self.rounds = if rose { 0 } else { self.rounds.saturating_add(1) };
        self.clocks = clocks;
        self.rounds
    }
}

/// The error of a `/clock` value that never settles: the participants `busy` sent or held
/// steps in every round.
fn loop_error(value: u64, busy: &[String]) -> String {
    let named: Vec<String> = busy.iter().map(|node| format!("'{node}'")).collect();
    format!(
        "/clock {value} ns does not settle: after {MAX_FRUITLESS_ROUNDS} rounds {} still send or hold steps at it, and no clock rises. This is a loop with no delay, such as triggered cycles that trigger each other, or a triggered cycle that triggers on its own output, at one instant; a rate cycle in the loop is the delay (replay-flow-control.md §6.4)",
        named.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::{Fruitless, loop_error};
    use hypha_sdk::clock_barrier::Participants;
    use std::time::Instant;

    #[test]
    fn rounds_that_raise_no_clock_are_counted_and_a_rise_starts_over() {
        let now = Instant::now();
        let required = vec!["a".to_owned(), "b".to_owned()];
        let mut participants = Participants::new(now);
        participants.observe("a", 5, 1, now);
        participants.observe("b", 5, 1, now);
        let mut fruitless = Fruitless::default();
        assert_eq!(fruitless.count(&participants, &required), 0, "the first round sets the clocks");
        assert_eq!(fruitless.count(&participants, &required), 1);
        assert_eq!(fruitless.count(&participants, &required), 2);
        participants.observe("b", 6, 2, now);
        assert_eq!(fruitless.count(&participants, &required), 0, "b's clock rose");
        assert_eq!(fruitless.count(&participants, &required), 1);
    }

    #[test]
    fn the_error_of_a_value_that_never_settles_names_the_nodes_and_the_cause() {
        let message = loop_error(1_000, &["a".to_owned(), "b".to_owned()]);
        assert!(message.contains("/clock 1000 ns does not settle"), "{message}");
        assert!(message.contains("'a', 'b'"), "{message}");
        assert!(message.contains("a loop with no delay"), "{message}");
        assert!(message.contains("triggers on its own output"), "{message}");
    }
}
