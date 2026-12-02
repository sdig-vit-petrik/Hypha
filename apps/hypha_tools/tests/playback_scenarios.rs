//! The playback scenarios that must always work (#149), with real binaries: `hypha play`, the
//! C++ participant `replay_restart_peer` under `hypha launch unit`, and `hypha record`. Each
//! scenario runs in the lockstep and, where it applies, in the open loop
//! (no `HYPHA_ENABLE_LOCKSTEP`). Assertions are on counts and exit codes, never on host speed;
//! the wait limit only ends a run that never gets there.

#![expect(clippy::expect_used, reason = "test setup must succeed")]

mod playback;

use std::fmt::Write as _;

use playback::{
    Mode, PEER_NAME, Scratch, peer_units, player_exit, read, received, recorded, require_peer,
    spawn_player, spawn_recorder, spawn_unit, wait_until, write_recording,
};

/// Messages in the short recording, and their spacing.
const COUNT: u32 = 10;
const SPACING_MS: u64 = 50;

fn peer_ready(out: &std::path::Path) -> bool {
    read(out).contains("replay_restart_peer: ready")
}

// ---- Start order ----

/// A node that runs before the player receives every message.
fn node_then_player(mode: Mode) {
    require_peer();
    let mut files = Scratch::new();
    let scenario = format!("node_first_{mode:?}");
    let (recording, units) = (files.path(&scenario, "in.mcap"), files.path(&scenario, "u.toml"));
    let (peer_out, player_out) = (files.path(&scenario, "peer"), files.path(&scenario, "player"));
    write_recording(&recording, COUNT, SPACING_MS);
    peer_units(&units, mode, "no", &[]);
    let _peer = spawn_unit(&units, "peer", &peer_out);
    wait_until("peer ready", || peer_ready(&peer_out), || read(&peer_out));
    let mut player = spawn_player(&recording, mode, &[], &player_out);
    assert_eq!(player_exit(&mut player, || read(&player_out)), Some(0), "{}", read(&player_out));
    let all = u64::from(COUNT);
    wait_until("every message", || received(&peer_out) == all, || read(&peer_out));
}

#[test]
fn a_node_started_first_receives_every_message_in_the_lockstep() {
    node_then_player(Mode::Lockstep);
}

#[test]
fn a_node_started_first_receives_every_message_in_the_open_loop() {
    node_then_player(Mode::OpenLoop);
}

/// A player that runs before the node: the lockstep waits for it at the start barrier, so it
/// receives every message; the open loop waits for no one, so it receives what it was there for.
fn player_then_node(mode: Mode) {
    require_peer();
    let mut files = Scratch::new();
    let scenario = format!("player_first_{mode:?}");
    let (recording, units) = (files.path(&scenario, "in.mcap"), files.path(&scenario, "u.toml"));
    let (peer_out, player_out) = (files.path(&scenario, "peer"), files.path(&scenario, "player"));
    write_recording(&recording, COUNT, SPACING_MS);
    peer_units(&units, mode, "no", &[]);
    let mut player = spawn_player(&recording, mode, &[], &player_out);
    let _peer = spawn_unit(&units, "peer", &peer_out);
    assert_eq!(player_exit(&mut player, || read(&player_out)), Some(0), "{}", read(&player_out));
    let all = u64::from(COUNT);
    match mode {
        Mode::Lockstep => {
            wait_until("every message", || received(&peer_out) == all, || read(&peer_out));
        }
        Mode::OpenLoop => assert!(received(&peer_out) <= all, "{}", read(&peer_out)),
    }
}

#[test]
fn a_player_started_first_waits_for_its_node_in_the_lockstep() {
    player_then_node(Mode::Lockstep);
}

#[test]
fn a_player_started_first_plays_through_in_the_open_loop() {
    player_then_node(Mode::OpenLoop);
}

// ---- A node slower than the rate ----

/// Every step of the node sleeps 30 ms, more than its 20 ms period: the lockstep waits for it
/// and names it as what set the rate; the open loop plays on.
fn slow_node(mode: Mode) {
    require_peer();
    let mut files = Scratch::new();
    let scenario = format!("slow_{mode:?}");
    let (recording, units) = (files.path(&scenario, "in.mcap"), files.path(&scenario, "u.toml"));
    let (peer_out, player_out) = (files.path(&scenario, "peer"), files.path(&scenario, "player"));
    write_recording(&recording, COUNT, SPACING_MS);
    peer_units(&units, mode, "no", &[("HYPHA_TEST_STEP_MS", "30")]);
    let _peer = spawn_unit(&units, "peer", &peer_out);
    wait_until("peer ready", || peer_ready(&peer_out), || read(&peer_out));
    let mut player = spawn_player(&recording, mode, &[], &player_out);
    assert_eq!(player_exit(&mut player, || read(&player_out)), Some(0), "{}", read(&player_out));
    let all = u64::from(COUNT);
    match mode {
        Mode::Lockstep => {
            wait_until("every message", || received(&peer_out) == all, || read(&peer_out));
            let rate = read(&player_out);
            assert!(
                rate.contains(&format!("set by '{PEER_NAME}'")),
                "the slow node set it: {rate}"
            );
        }
        Mode::OpenLoop => assert!(received(&peer_out) <= all, "{}", read(&peer_out)),
    }
}

#[test]
fn a_slow_node_sets_the_rate_of_the_lockstep() {
    slow_node(Mode::Lockstep);
}

#[test]
fn a_slow_node_does_not_stop_the_open_loop() {
    slow_node(Mode::OpenLoop);
}

// ---- --loop ----

/// `--loop` sends `/clock` back each pass: the node is built again in its process, with no
/// exit and no supervisor restart. The lockstep waits until it rejoined (and a `--sync` recorder
/// stays); the open loop goes on, and the node is still built again each pass.
fn loop_restarts_the_node(mode: Mode, with_recorder: bool) {
    require_peer();
    let mut files = Scratch::new();
    let scenario = format!("loop_{mode:?}_{with_recorder}");
    let (recording, units) = (files.path(&scenario, "in.mcap"), files.path(&scenario, "u.toml"));
    let (peer_out, player_out) = (files.path(&scenario, "peer"), files.path(&scenario, "player"));
    let recorder_out = files.path(&scenario, "rec.mcap");
    write_recording(&recording, 3, 120);
    let _recorder = with_recorder.then(|| spawn_recorder(&recorder_out, true));
    peer_units(&units, mode, "no", &[]);
    let _peer = spawn_unit(&units, "peer", &peer_out);
    wait_until("peer ready", || peer_ready(&peer_out), || read(&peer_out));
    let mut player = spawn_player(&recording, mode, &["--loop"], &player_out);
    wait_until(
        "two restarts",
        || {
            let rejoined = read(&peer_out).matches("first step, rejoined 1").count() >= 2;
            let waited = read(&player_out).matches("every participant rejoined").count() >= 2;
            rejoined && (waited || matches!(mode, Mode::OpenLoop))
        },
        || format!("peer: {}; player: {}", read(&peer_out), read(&player_out)),
    );
    assert!(player.0.try_wait().expect("the player status").is_none(), "the player loops on");
    let started = read(&peer_out).matches("[hypha launch] started 'peer'").count();
    assert_eq!(started, 1, "the process of the node never exits: {}", read(&peer_out));
}

#[test]
fn a_loop_restarts_the_node_and_it_rejoins_every_pass() {
    loop_restarts_the_node(Mode::Lockstep, false);
}

#[test]
fn a_sync_recorder_stays_while_the_node_restarts_on_a_loop() {
    loop_restarts_the_node(Mode::Lockstep, true);
}

#[test]
fn a_loop_in_the_open_loop_restarts_the_node_every_pass() {
    loop_restarts_the_node(Mode::OpenLoop, false);
}

// ---- A node killed and restarted during the replay ----

/// The node is killed after its first message and its supervisor starts it again: the
/// lockstep waits for the new node and finishes; the open loop finishes regardless.
fn killed_node_restarts(mode: Mode) {
    require_peer();
    let mut files = Scratch::new();
    let scenario = format!("killed_{mode:?}");
    let (recording, units) = (files.path(&scenario, "in.mcap"), files.path(&scenario, "u.toml"));
    let (peer_out, player_out) = (files.path(&scenario, "peer"), files.path(&scenario, "player"));
    write_recording(&recording, 30, SPACING_MS);
    peer_units(&units, mode, "on-failure", &[("HYPHA_TEST_STEP_MS", "20")]);
    let peer = spawn_unit(&units, "peer", &peer_out);
    wait_until("peer ready", || peer_ready(&peer_out), || read(&peer_out));
    let mut player = spawn_player(&recording, mode, &[], &player_out);
    wait_until("a first message", || received(&peer_out) > 0, || read(&peer_out));
    let node = peer.node_pid().expect("the supervisor runs its node");
    let pid = nix::unistd::Pid::from_raw(node);
    nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGKILL).expect("kill the node");
    wait_until(
        "the restart",
        || read(&peer_out).matches("replay_restart_peer: ready").count() >= 2,
        || read(&peer_out),
    );
    assert_eq!(player_exit(&mut player, || read(&player_out)), Some(0), "{}", read(&player_out));
    assert!(
        read(&peer_out).contains("SIGKILL"),
        "the supervisor saw the kill: {}",
        read(&peer_out)
    );
}

/// The node is killed and nothing starts it again: the lockstep stops, and its error says
/// that the node is no longer on the bus.
#[test]
fn a_node_killed_for_good_stops_the_lockstep_and_is_named_as_gone() {
    require_peer();
    let mut files = Scratch::new();
    let (recording, units) = (files.path("gone", "in.mcap"), files.path("gone", "u.toml"));
    let (peer_out, player_out) = (files.path("gone", "peer"), files.path("gone", "player"));
    write_recording(&recording, 30, SPACING_MS);
    peer_units(&units, Mode::Lockstep, "no", &[("HYPHA_TEST_STEP_MS", "20")]);
    let peer = spawn_unit(&units, "peer", &peer_out);
    wait_until("peer ready", || peer_ready(&peer_out), || read(&peer_out));
    let mut player = spawn_player(&recording, Mode::Lockstep, &["--timeout", "1"], &player_out);
    wait_until("a first message", || received(&peer_out) > 0, || read(&peer_out));
    let node = peer.node_pid().expect("the supervisor runs its node");
    let pid = nix::unistd::Pid::from_raw(node);
    nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGKILL).expect("kill the node");
    assert_eq!(player_exit(&mut player, || read(&player_out)), Some(1), "{}", read(&player_out));
    let said = read(&player_out);
    assert!(
        said.contains("no longer on the bus (exited or killed): 'replay_restart_peer'"),
        "{said}"
    );
}

#[test]
fn a_node_killed_during_the_lockstep_restarts_and_the_replay_finishes() {
    killed_node_restarts(Mode::Lockstep);
}

#[test]
fn a_node_killed_during_the_open_loop_restarts_and_the_replay_finishes() {
    killed_node_restarts(Mode::OpenLoop);
}

// ---- A recorder attached ----

/// A `--sync` recorder takes part in the lockstep and records every message; one without it
/// records what it read, never more.
fn recorder_attached(sync: bool) {
    require_peer();
    let mut files = Scratch::new();
    let scenario = format!("recorder_{sync}");
    let (recording, units) = (files.path(&scenario, "in.mcap"), files.path(&scenario, "u.toml"));
    let (peer_out, player_out) = (files.path(&scenario, "peer"), files.path(&scenario, "player"));
    let recorder_out = files.path(&scenario, "rec.mcap");
    write_recording(&recording, COUNT, SPACING_MS);
    let recorder = spawn_recorder(&recorder_out, sync);
    peer_units(&units, Mode::Lockstep, "no", &[]);
    let _peer = spawn_unit(&units, "peer", &peer_out);
    wait_until("peer ready", || peer_ready(&peer_out), || read(&peer_out));
    let mut player = spawn_player(&recording, Mode::Lockstep, &[], &player_out);
    assert_eq!(player_exit(&mut player, || read(&player_out)), Some(0), "{}", read(&player_out));
    let all = u64::from(COUNT);
    wait_until("every message", || received(&peer_out) == all, || read(&peer_out));
    // The recorder finishes its file when it is stopped as Ctrl-C stops it.
    recorder.interrupt();
    let count = recorded(&recorder_out);
    if sync {
        assert_eq!(
            count,
            COUNT as usize,
            "a --sync recorder records every message; the player: {}",
            read(&player_out)
        );
    } else {
        assert!(count <= COUNT as usize, "no message twice: {count}");
    }
}

#[test]
fn a_sync_recorder_records_every_message_of_the_lockstep() {
    recorder_attached(true);
}

#[test]
fn a_recorder_without_sync_records_no_message_twice() {
    recorder_attached(false);
}

// ---- The player as a launch unit ----

/// The player and the node as two units of one file, each under its supervisor, as
/// `hypha launch up` runs them.
#[test]
fn the_player_runs_as_a_launch_unit() {
    require_peer();
    let mut files = Scratch::new();
    let (recording, units) = (files.path("unit", "in.mcap"), files.path("unit", "u.toml"));
    let (peer_out, player_out) = (files.path("unit", "peer"), files.path("unit", "player"));
    write_recording(&recording, COUNT, SPACING_MS);
    peer_units(&units, Mode::Lockstep, "no", &[]);
    let args = playback::player_args(&recording, Mode::Lockstep, &[]);
    let quoted: Vec<String> = args.iter().map(|arg| format!("{arg:?}")).collect();
    let mut text = read(&units);
    let _ = write!(
        text,
        "\n[[units]]\nname = \"player\"\nexec = \"{}\"\nargs = [{}]\n[units.env]\nHYPHA_ENABLE_LOCKSTEP = \"1\"\n",
        playback::HYPHA,
        quoted.join(", ")
    );
    std::fs::write(&units, text).expect("the units file");
    let _peer = spawn_unit(&units, "peer", &peer_out);
    let _player = spawn_unit(&units, "player", &player_out);
    let all = u64::from(COUNT);
    wait_until("every message", || received(&peer_out) == all, || read(&peer_out));
    wait_until(
        "the player's end",
        || read(&player_out).contains("effective rate"),
        || read(&player_out),
    );
}
