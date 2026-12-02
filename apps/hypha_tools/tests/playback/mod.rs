//! Real binaries of the playback scenarios (`playback_scenarios.rs`, #149): the player, the C++
//! participant `replay_restart_peer` under its `hypha launch unit` supervisor, and the recorder.
//! Every process is stopped when its guard drops, passed or not, so a run leaves none behind.

use hypha_tools::launch_supervisor::STOP_GRACE_PERIOD;
use hypha_tools::utc_time::parse_utc_nanos;
use mcap::records::MessageHeader;
use mcap::{WriteOptions, Writer};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub(crate) const PEER: &str =
    concat!(env!("CARGO_MANIFEST_DIR"), "/../../build/crates/hypha-cxx/replay_restart_peer");
pub(crate) const PEER_NAME: &str = "replay_restart_peer";
pub(crate) const HYPHA: &str = env!("CARGO_BIN_EXE_hypha");
pub(crate) const START: &str = "2026-10-08T12:00:00Z";
pub(crate) const TOPIC: &str = "/restart_data";
/// The longest a scenario waits for what it counts; it only ends a run that never gets there.
pub(crate) const RUN_LIMIT: Duration = Duration::from_secs(60);

/// Lockstep (`HYPHA_ENABLE_LOCKSTEP=1` for the player and every node) or open loop (the default).
#[derive(Clone, Copy, Debug)]
pub(crate) enum Mode {
    Lockstep,
    OpenLoop,
}

impl Mode {
    pub(crate) fn lockstep_env(self) -> &'static str {
        match self {
            Self::Lockstep => "1",
            Self::OpenLoop => "0",
        }
    }
}

/// Kills the process when the test ends, passed or not.
pub(crate) struct Killed(pub(crate) Child);

impl Killed {
    /// Stops the process as Ctrl-C does (SIGINT), so a recorder finishes its file, and waits.
    pub(crate) fn interrupt(mut self) {
        let pid = nix::unistd::Pid::from_raw(i32::try_from(self.0.id()).unwrap_or(i32::MAX));
        let _ = nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGINT);
        let began = Instant::now();
        while began.elapsed() < RUN_LIMIT && matches!(self.0.try_wait(), Ok(None)) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A `hypha launch unit` supervisor, stopped as an operator stops it: SIGTERM, which it passes
/// on to its node's process group, then a wait. A SIGKILL could not be passed on and would leave
/// the node running with parent 1 (#92); it goes only to a supervisor past its grace period.
pub(crate) struct Supervisor(pub(crate) Child);

impl Supervisor {
    /// The pid of the node the supervisor runs now, if any.
    pub(crate) fn node_pid(&self) -> Option<i32> {
        let output = Command::new("pgrep").args(["-P", &self.0.id().to_string()]).output().ok()?;
        String::from_utf8_lossy(&output.stdout).lines().next()?.trim().parse().ok()
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        let pid = nix::unistd::Pid::from_raw(i32::try_from(self.0.id()).unwrap_or(i32::MAX));
        let _ = nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM);
        let began = Instant::now();
        let limit = STOP_GRACE_PERIOD.saturating_add(Duration::from_secs(5));
        while began.elapsed() < limit {
            if !matches!(self.0.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The files of one scenario, removed when it ends.
pub(crate) struct Scratch(Vec<PathBuf>);

impl Scratch {
    pub(crate) fn new() -> Self {
        Self(Vec::new())
    }

    pub(crate) fn path(&mut self, scenario: &str, name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("playback_{}_{scenario}_{name}", std::process::id()));
        self.0.push(path.clone());
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

pub(crate) fn require_peer() {
    assert!(
        Path::new(PEER).is_file(),
        "the C++ peer is not built at {PEER}; run: ./build.sh --tests --target replay_restart_peer"
    );
}

/// `count` messages on `/restart_data`, `spacing_ms` apart from 10 ms after the start.
pub(crate) fn write_recording(path: &Path, count: u32, spacing_ms: u64) {
    let start = parse_utc_nanos(START).expect("the UTC start");
    let mut writer = Writer::with_options(
        File::create(path).expect("the recording file"),
        WriteOptions::new().profile("ros1"),
    )
    .expect("a writer");
    let schema = writer.add_schema("std_msgs/UInt8", "ros1msg", b"uint8 data\n").expect("schema");
    let md5 = hypha_sdk::md5::md5_from_definition("std_msgs/UInt8", "uint8 data\n").expect("MD5");
    let metadata = BTreeMap::from([("md5sum".to_string(), md5)]);
    let channel = writer.add_channel(schema, TOPIC, "ros1", &metadata).expect("channel");
    for sequence in 0..count {
        let offset_ms = 10_u64.saturating_add(u64::from(sequence).saturating_mul(spacing_ms));
        let time = start.saturating_add(offset_ms.saturating_mul(1_000_000));
        let header =
            MessageHeader { channel_id: channel, sequence, log_time: time, publish_time: time };
        writer.write_to_known_channel(&header, &[1]).expect("message");
    }
    writer.finish().expect("finish");
}

/// A units file of the peer, with `restart` and extra environment, in `mode`.
pub(crate) fn peer_units(path: &Path, mode: Mode, restart: &str, env: &[(&str, &str)]) {
    let mut text = format!(
        "[[units]]\nname = \"peer\"\nexec = \"{PEER}\"\nrestart = \"{restart}\"\nrestartDelaySeconds = 0.0\n[units.env]\nHYPHA_USE_SIM_TIME = \"1\"\nHYPHA_ENABLE_LOCKSTEP = \"{}\"\n",
        mode.lockstep_env()
    );
    for (key, value) in env {
        let _ = writeln!(text, "{key} = \"{value}\"");
    }
    std::fs::write(path, text).expect("the units file");
}

/// The supervisor of unit `name` of `units`, its output (the node's and its own) in `out`.
pub(crate) fn spawn_unit(units: &Path, name: &str, out: &Path) -> Supervisor {
    let child = Command::new(HYPHA)
        .args(["launch", "unit"])
        .arg(units)
        .arg(name)
        .stdout(File::create(out).expect("the unit output"))
        .stderr(Stdio::null())
        .spawn()
        .expect("the supervisor");
    Supervisor(child)
}

/// The arguments of a player of `recording` in `mode`: lockstep as fast as the peer answers,
/// open loop at twice the recorded rate (the open loop refuses `--rate max` and `--nodes`).
pub(crate) fn player_args(recording: &Path, mode: Mode, extra: &[&str]) -> Vec<String> {
    let mut args = vec!["play".to_owned(), "--input".to_owned()];
    args.push(recording.display().to_string());
    args.extend(["--clock", "--start-utc", START].map(str::to_owned));
    match mode {
        Mode::Lockstep => args.extend(["--nodes", PEER_NAME, "--rate", "max"].map(str::to_owned)),
        Mode::OpenLoop => args.extend(["--rate", "2"].map(str::to_owned)),
    }
    args.extend(extra.iter().map(|arg| (*arg).to_owned()));
    args
}

/// Starts the player of `recording` in `mode`; `out` takes what it prints, errors included.
pub(crate) fn spawn_player(recording: &Path, mode: Mode, extra: &[&str], out: &Path) -> Killed {
    let output = File::create(out).expect("the player output");
    let child = Command::new(HYPHA)
        .args(player_args(recording, mode, extra))
        .env("HYPHA_ENABLE_LOCKSTEP", mode.lockstep_env())
        .stderr(output.try_clone().expect("the player output, for its errors"))
        .stdout(output)
        .spawn()
        .expect("hypha play");
    Killed(child)
}

/// Starts `hypha record` of `/restart_data` (`--sync` when `sync`) and returns once it follows.
pub(crate) fn spawn_recorder(output: &Path, sync: bool) -> Killed {
    let mut command = Command::new(HYPHA);
    command.arg("record");
    if sync {
        command.arg("--sync");
    }
    let mut recorder = command
        .args(["--topics", TOPIC, "--compression", "none", "-o"])
        .arg(output)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("hypha record");
    let mut stdout = BufReader::new(recorder.stdout.take().expect("the recorder's stdout"));
    let following = (&mut stdout).lines().map_while(Result::ok).any(|l| l.starts_with("Following"));
    assert!(following, "the recorder follows its topics");
    // The pipe stays open: a recorder whose stdout is closed ends at its next line, and a
    // player started after that does not wait for it.
    recorder.stdout = Some(stdout.into_inner());
    Killed(recorder)
}

pub(crate) fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// The newest `received <n>` of the peer's output, 0 before any.
pub(crate) fn received(out: &Path) -> u64 {
    read(out)
        .lines()
        .filter_map(|line| line.strip_prefix("replay_restart_peer: received "))
        .filter_map(|count| count.trim().parse().ok())
        .max()
        .unwrap_or(0)
}

/// Waits until `done` holds, within `RUN_LIMIT`; `context` names what was awaited.
pub(crate) fn wait_until(what: &str, mut done: impl FnMut() -> bool, context: impl Fn() -> String) {
    let began = Instant::now();
    while !done() {
        assert!(began.elapsed() < RUN_LIMIT, "no {what} within {RUN_LIMIT:?}; {}", context());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Waits for the player to end and returns its exit code.
pub(crate) fn player_exit(player: &mut Killed, context: impl Fn() -> String) -> Option<i32> {
    let mut code = None;
    wait_until(
        "player exit",
        || match player.0.try_wait() {
            Ok(Some(status)) => {
                code = status.code();
                true
            }
            _ => false,
        },
        context,
    );
    code
}

/// The number of messages on `/restart_data` in the MCAP file `path`.
pub(crate) fn recorded(path: &Path) -> usize {
    let bytes = std::fs::read(path).unwrap_or_default();
    mcap::MessageStream::new(&bytes).map_or(0, |stream| {
        stream.filter_map(Result::ok).filter(|message| message.channel.topic == TOPIC).count()
    })
}
