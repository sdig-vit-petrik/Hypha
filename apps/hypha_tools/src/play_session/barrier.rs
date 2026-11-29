//! The `/clock` barrier: participant reports, the clock sample, and the wait for acknowledgements.

use super::waiting::AckWait;
use super::{CLOCK_RESEND_INTERVAL, CLOCK_TOPIC, CONTROL_POLL_INTERVAL, Flow, Session, reports};
use crate::replay_sync;
use crate::replay_sync::PROGRESS_TOPIC;
use hypha_sdk::clock_barrier::unacknowledged;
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
            if self.participants.observe(
                &report.node,
                report.clock_nanos,
                report.clock_sent_nanos,
                now,
            ) {
                println!("hypha play: '{}' takes part in the replay", report.node);
            }
        }
        Ok(())
    }

    /// Publishes the `/clock` sample for `log_time`, stamped with the same value.
    pub(super) fn publish_clock_frame(&mut self, log_time: u64) -> Result<(), String> {
        let payload = replay_sync::clock_payload(log_time)?;
        let Some(clock) = self.clock.as_mut() else {
            return Err("cannot publish UTC replay clock: no clock publisher".to_string());
        };
        if clock.publish_at_framework_nanos(&payload, log_time) {
            Ok(())
        } else {
            Err(format!("cannot publish {CLOCK_TOPIC}"))
        }
    }

    /// Sends a new `/clock` sample and returns the floor for its acknowledgements: the
    /// host monotonic time just before the send.
    pub(super) fn send_clock(&mut self, log_time: u64) -> Result<u64, String> {
        let floor = u64::try_from(hypha_sdk::clock::steady_now_nanos())
            .map_err(|_| "the host monotonic clock reads a negative time".to_string())?;
        self.publish_clock_frame(log_time)?;
        Ok(floor)
    }

    /// Waits until every participant has answered a `/clock` sample for `log_time` sent at or
    /// after `floor`, with its clock at or beyond `log_time`. While it waits the sample is sent
    /// again, a wait longer than a second names the nodes it waits for, and a participant whose
    /// clock does not rise for the timeout, quiet or not, stops the replay with their names.
    pub(super) fn await_acks(
        &mut self,
        log_time: u64,
        floor: u64,
        sent_at: Instant,
    ) -> Result<Flow, String> {
        let required = self.participants.names();
        let started = Instant::now();
        let mut last_send = started;
        let mut rounds = Rounds::new(floor);
        let mut wait = AckWait::new(log_time, started);
        // Each participant's first answer, as this loop saw it, for the rate report.
        let mut first_acks: Vec<(String, Instant)> = Vec::new();
        loop {
            if self.stopping() {
                return Ok(Flow::Halt);
            }
            let now = Instant::now();
            // Only the nodes still awaited can be silent: one that answered has done its part.
            let pending = unacknowledged(&self.participants, &required, floor, log_time);
            for node in &required {
                if !pending.contains(node) && !first_acks.iter().any(|(name, _)| name == node) {
                    first_acks.push((node.clone(), now));
                }
            }
            if pending.is_empty() {
                self.report.record_barrier(sent_at, &first_acks);
                return Ok(Flow::Go);
            }
            wait.observe(&self.participants, &pending, now);
            // Named first, so a timeout as short as the notice time still shows the wait.
            if let Some(line) = wait.notice(&self.participants, &pending, now) {
                eprintln!("{line}");
            }
            let timeout = self.config.sync.timeout;
            if let Some(message) = wait.give_up(&self.participants, &pending, now, timeout) {
                return Err(format!("{message}{}", self.left_the_bus(&pending)?));
            }
            // Every awaited node has answered the newest sample and some still hold steps:
            // the next sample goes out at once, and each lets them run on (`Rounds`).
            let resend_after = rounds.resend_after(&self.participants, &pending);
            if now.saturating_duration_since(last_send) >= resend_after {
                rounds.sent(self.send_clock(log_time)?, &self.participants, &pending);
                last_send = now;
            }
            // A report wakes the wait; the slice bounds it for keys and the resend.
            self.idle(CONTROL_POLL_INTERVAL.min(resend_after.max(Rounds::SHORTEST)))?;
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

    /// Sends `/clock` for `log_time` and, in the lockstep, waits for every participant to
    /// answer it. An open-loop playback sends it and goes on.
    pub(super) fn barrier(&mut self, log_time: u64) -> Result<Flow, String> {
        if !self.in_lockstep() {
            self.publish_clock_frame(log_time)?;
            return Ok(Flow::Go);
        }
        let sent_at = Instant::now();
        let floor = self.send_clock(log_time)?;
        self.await_acks(log_time, floor, sent_at)
    }

    /// Counts the data up to `boundary` as published. Called once the chunk is acknowledged.
    pub(super) fn account_data(&mut self, boundary: u64) {
        self.report.add_data(boundary.saturating_sub(self.last_boundary));
        self.last_boundary = boundary;
    }
}

/// The rounds of one wait for acknowledgements. A node may hold steps until the other nodes
/// have answered a later `/clock` sample: it sends on each output only what the queues of
/// its readers hold (replay-flow-control.md §4.2). So once every awaited node has answered
/// the newest sample, the player sends the same value again at once, a round, instead of
/// after [`CLOCK_RESEND_INTERVAL`]. A round that raises no clock doubles the wait before
/// the next one, up to that interval: nodes that hold for each other are not flooded.
struct Rounds {
    /// The floor of the newest `/clock` sample sent in this wait.
    newest_floor: u64,
    /// The clocks of the awaited nodes when that sample went out.
    clocks: Vec<Option<u64>>,
    /// The wait before the next round.
    wait: Duration,
}

impl Rounds {
    /// The shortest wait between two rounds that raised no clock.
    const SHORTEST: Duration = Duration::from_millis(1);

    fn new(floor: u64) -> Self {
        Self { newest_floor: floor, clocks: Vec::new(), wait: Duration::ZERO }
    }

    /// How long after the last send the next one is due: the wait of a round when every
    /// node of `pending` has answered the newest sample, else the resend interval.
    fn resend_after(
        &self,
        participants: &hypha_sdk::clock_barrier::Participants,
        pending: &[String],
    ) -> Duration {
        let answered = |node: &String| {
            participants.get(node).is_some_and(|heard| heard.sent_nanos >= self.newest_floor)
        };
        if pending.iter().all(answered) { self.wait } else { CLOCK_RESEND_INTERVAL }
    }

    /// Notes that a sample with `floor` went out while `pending` were awaited: a send that
    /// follows one which raised no clock waits twice as long before the next.
    fn sent(
        &mut self,
        floor: u64,
        participants: &hypha_sdk::clock_barrier::Participants,
        pending: &[String],
    ) {
        let clocks: Vec<Option<u64>> = pending
            .iter()
            .map(|node| participants.get(node).map(|heard| heard.clock_nanos))
            .collect();
        let rose = clocks.len() != self.clocks.len()
            || clocks.iter().zip(&self.clocks).any(|(now, before)| now > before);
        self.wait = if rose {
            Duration::ZERO
        } else {
            self.wait.saturating_mul(2).clamp(Self::SHORTEST, CLOCK_RESEND_INTERVAL)
        };
        self.clocks = clocks;
        self.newest_floor = floor;
    }
}

#[cfg(test)]
mod tests {
    use super::{CLOCK_RESEND_INTERVAL, Rounds};
    use hypha_sdk::clock_barrier::Participants;
    use std::time::{Duration, Instant};

    #[test]
    fn a_round_follows_at_once_when_all_answered_and_backs_off_when_no_clock_rises() {
        let now = Instant::now();
        let pending = vec!["a".to_owned(), "b".to_owned()];
        let mut participants = Participants::new(now);
        let mut rounds = Rounds::new(10);
        participants.observe("a", 5, 10, now);
        let wait = rounds.resend_after(&participants, &pending);
        assert_eq!(wait, CLOCK_RESEND_INTERVAL, "b has not answered the newest sample");
        participants.observe("b", 5, 12, now);
        assert_eq!(rounds.resend_after(&participants, &pending), Duration::ZERO);
        rounds.sent(20, &participants, &pending);
        assert_eq!(rounds.resend_after(&participants, &pending), CLOCK_RESEND_INTERVAL);
        // Both answer the new sample, and a's clock rose: the next round is at once.
        participants.observe("a", 6, 20, now);
        participants.observe("b", 5, 20, now);
        rounds.sent(30, &participants, &pending);
        participants.observe("a", 6, 30, now);
        participants.observe("b", 5, 30, now);
        assert_eq!(rounds.resend_after(&participants, &pending), Duration::ZERO);
        // No clock rises from here on: each round waits twice as long, up to the interval.
        let mut floor = 40;
        let mut waits = Vec::new();
        for _ in 0..12 {
            rounds.sent(floor, &participants, &pending);
            participants.observe("a", 6, floor, now);
            participants.observe("b", 5, floor, now);
            waits.push(rounds.resend_after(&participants, &pending));
            floor += 10;
        }
        assert_eq!(waits.first(), Some(&Rounds::SHORTEST));
        assert_eq!(waits.get(1), Some(&(2 * Rounds::SHORTEST)));
        assert_eq!(waits.last(), Some(&CLOCK_RESEND_INTERVAL));
    }
}
