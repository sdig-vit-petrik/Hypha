//! The start of a pass: the start barrier that waits for the participants, once, and the first `/clock`.

use super::waiting::{LOCKSTEP_ADVICE, WAIT_NOTICE, missing_reason};
use super::{CLOCK_RESEND_INTERVAL, CONTROL_POLL_INTERVAL, Flow, Session};
use crate::replay_bus;
use crate::replay_sync::{ChunkPlan, PROGRESS_TOPIC};
use hypha_sdk::clock_barrier::{NAMED_START_TIMEOUT, OPEN_LOOP_VARIABLE, StartState, start_state};
use std::time::Instant;

impl Session<'_> {
    /// The start barrier of the replay: waits until the participants are known, once.
    pub(super) fn discover(&mut self, log_time: u64) -> Result<Flow, String> {
        let started = Instant::now();
        let mut last_send = started;
        // The named nodes still missing at the last notice: a notice repeats when they change.
        let mut noticed: Option<Vec<String>> = None;
        loop {
            if self.stopping() {
                return Ok(Flow::Halt);
            }
            let now = Instant::now();
            let named = &self.config.sync.nodes;
            // A publisher that has connected but not reported yet is a participant still to hear from.
            let publishers = self.progress_publisher_count()?;
            let state = start_state(
                &self.participants,
                named,
                started,
                now,
                self.config.sync.settle,
                publishers,
            );
            match state {
                StartState::Ready => return Ok(Flow::Go),
                StartState::NoneSeen => {
                    return Err(format!(
                        "no node takes part in the lockstep: none reported on {PROGRESS_TOPIC} within {:?}. A participant is a node with HYPHA_USE_SIM_TIME=1, no {OPEN_LOOP_VARIABLE} and a rate or triggered cycle, or hypha record --sync; name a slow starter with --nodes, or play in the open loop with {OPEN_LOOP_VARIABLE}=1",
                        self.config.sync.settle
                    ));
                }
                StartState::Missing(missing) if self.rejoining => {
                    return Err(format!(
                        "{} did not rejoin within {NAMED_START_TIMEOUT:?} after /clock went back; a participant must restart itself (hypha_sdk::runNode does)",
                        missing.join(", ")
                    ));
                }
                StartState::Missing(missing) => {
                    return Err(format!(
                        "--nodes: no progress report within {NAMED_START_TIMEOUT:?}: {}; {LOCKSTEP_ADVICE}",
                        self.missing_reasons(&missing)?
                    ));
                }
                StartState::Waiting => {}
            }
            let missing: Vec<String> = named
                .iter()
                .filter(|node| self.participants.get(node).is_none())
                .cloned()
                .collect();
            let due = now.saturating_duration_since(started) >= WAIT_NOTICE;
            if due && !missing.is_empty() && noticed.as_ref() != Some(&missing) {
                eprintln!(
                    "hypha play: waiting for --nodes to report on /clock_progress: {}",
                    self.missing_reasons(&missing)?
                );
                noticed = Some(missing);
            }
            if now.saturating_duration_since(last_send) >= CLOCK_RESEND_INTERVAL {
                self.publish_clock_frame(log_time)?;
                last_send = now;
            }
            self.idle(CONTROL_POLL_INTERVAL)?;
        }
    }

    /// Open loop: warn once when nodes run in the lockstep, which this player does not
    /// serve. They hold their steps for one another and fail on a lost sample, while the
    /// player waits for none of them: the two modes are set per launch, not per process.
    fn warn_of_lockstep_nodes(&self) -> Result<(), String> {
        let reporting = replay_bus::progress_subscriber(self.bus)
            .map_err(|error| format!("cannot read {PROGRESS_TOPIC}: {error}"))?
            .publisher_count()?;
        if reporting > 0 {
            eprintln!(
                "hypha play: {reporting} process(es) report on {PROGRESS_TOPIC}: they run in the replay lockstep (no {OPEN_LOOP_VARIABLE}), but this player plays in the open loop and waits for none; set {OPEN_LOOP_VARIABLE} alike for the player and every node"
            );
        }
        Ok(())
    }

    /// Why each of `missing` has not reported: a node of that name runs, or none does.
    fn missing_reasons(&self, missing: &[String]) -> Result<String, String> {
        let running = self.bus.list_nodes()?;
        let reasons: Vec<String> = missing
            .iter()
            .map(|node| {
                let runs = running.iter().any(|info| info.is_alive && &info.name == node);
                missing_reason(node, runs)
            })
            .collect();
        Ok(reasons.join(", "))
    }

    /// Starts a pass: anchors it on its first log time, and holds the data until every
    /// participant has answered that `/clock` sample.
    pub(super) fn start_pass(&mut self, first_log_time: u64) -> Result<Flow, String> {
        let start = self.config.utc_range.start().unwrap_or(first_log_time);
        self.pass_start_log = start;
        self.last_boundary = start;
        self.plan = Some(ChunkPlan::new(start, self.config.sync.chunk_nanos)?);
        if self.clock.is_none() {
            self.schedule.reanchor(start, Instant::now());
            return Ok(Flow::Go);
        }
        // Open loop: the pass starts with its first /clock, and no node is waited for.
        if !self.in_lockstep() {
            if self.replay_started.is_none() {
                self.warn_of_lockstep_nodes()?;
            }
            self.publish_clock_frame(start)?;
            self.replay_started.get_or_insert_with(Instant::now);
            self.schedule.reanchor(start, Instant::now());
            return Ok(Flow::Go);
        }
        if self.restart_participants(start)? == Flow::Halt {
            return Ok(Flow::Halt);
        }
        // The first sample of the pass: the participants answer it, and so become known.
        self.send_clock(start)?;
        if !self.discovered {
            if self.discover(start)? == Flow::Halt {
                return Ok(Flow::Halt);
            }
            // Checked again: a second player that started at the same time has published by now.
            replay_bus::ensure_sole_clock_publisher(self.bus)?;
            self.discovered = true;
            if std::mem::take(&mut self.rejoining) {
                println!("hypha play: every participant rejoined");
            }
        }
        // The start barrier's own wait is not charged to the rate: the replay's wall time
        // starts once the participants are known, so the wait is taken from here.
        if self.settle(start, Instant::now())? == Flow::Halt {
            return Ok(Flow::Halt);
        }
        self.settled = Some(start);
        self.replay_started.get_or_insert_with(Instant::now);
        self.schedule.reanchor(start, Instant::now());
        Ok(Flow::Go)
    }
}
