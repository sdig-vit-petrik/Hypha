//! The open loop (`HYPHA_OPEN_LOOP=1`): the player waits for nobody.

use super::*;

/// Starts an open-loop player (`HYPHA_OPEN_LOOP=1`) with `--clock`.
fn spawn_open_loop_player(path: &Path, extra: &[&str]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_hypha"))
        .env("HYPHA_OPEN_LOOP", "1")
        .arg("play")
        .arg("--input")
        .arg(path)
        .args(["--clock", "--start-utc", START])
        .args(extra)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("hypha_play")
}

#[test]
fn an_open_loop_replay_does_not_wait_for_a_participant_that_never_answers() {
    let start = start_nanos();
    let path = recording_path("open_loop");
    write_recording(&path, start, &MESSAGES);

    let bus = BusNode::new(PARTICIPANT).expect("the participant's bus");
    let (_opener, mut data) = open_data(&bus);
    let mut responder = Responder::new(&bus, PARTICIPANT);
    let mut child = spawn_open_loop_player(&path, &["--rate", "20"]);

    let run = serve(&mut child, &mut responder, &mut data, Policy::Silent { after: 0 }, |_| false);
    let status = run.status.expect("the child exits");
    std::fs::remove_file(&path).expect("remove the recording");
    assert!(status.success(), "an open-loop replay waits for no answer");
    // The participant reports on /clock_progress: the player says that the modes differ.
    let mut stderr = String::new();
    child.stderr.take().expect("stderr").read_to_string(&mut stderr).expect("stderr text");
    assert!(stderr.contains("1 process(es) report on /clock_progress"), "{stderr}");
    let boundaries: Vec<u64> =
        [0, 100, 200, 300, 400, 500].iter().map(|ms| at(start, *ms)).collect();
    assert_eq!(clock_values(&run.trace), boundaries, "one /clock per chunk, sent once each");
    assert_eq!(run.trace.clocks.len(), boundaries.len(), "no /clock is sent again");
    assert_message_order(&run.trace, &messages_at(start));
}

#[test]
fn an_open_loop_loop_sends_the_clock_back_without_waiting_for_a_restart() {
    let start = start_nanos();
    let path = recording_path("open_loop_loop");
    write_recording(&path, start, &MESSAGES);

    let bus = BusNode::new(PARTICIPANT).expect("the participant's bus");
    let (_opener, mut data) = open_data(&bus);
    let mut responder = Responder::new(&bus, PARTICIPANT);
    let mut child = spawn_open_loop_player(&path, &["--rate", "20", "--loop"]);

    let wanted = 2 * MESSAGES.len();
    let run = serve(&mut child, &mut responder, &mut data, Policy::Silent { after: 0 }, |trace| {
        trace.data.len() >= wanted
    });
    assert!(run.status.is_none(), "the loop keeps playing until stopped");
    let _ = child.kill();
    let _ = child.wait();
    std::fs::remove_file(&path).expect("remove the recording");

    let values = clock_values(&run.trace);
    let tail = values.iter().position(|nanos| *nanos == at(start, 500)).expect("a tail clock");
    assert_eq!(values.get(tail + 1), Some(&start), "the next pass starts with the clock back");
    let values: Vec<u8> = run.trace.data.iter().map(|(value, _)| *value).collect();
    assert_eq!(values.get(..wanted), Some(&[1, 2, 3, 4, 1, 2, 3, 4][..]), "two passes went out");
}

#[test]
fn an_open_loop_replay_refuses_rate_max() {
    let path = recording_path("open_loop_max");
    write_recording(&path, start_nanos(), &MESSAGES);
    let mut child = spawn_open_loop_player(&path, &["--rate", "max"]);
    let status = child.wait().expect("the child exits");
    let mut stderr = String::new();
    child.stderr.take().expect("stderr").read_to_string(&mut stderr).expect("stderr text");
    std::fs::remove_file(&path).expect("remove the recording");
    assert!(!status.success(), "nothing would pace an open-loop replay at max");
    assert!(stderr.contains("--rate max"), "the refusal names the flag: {stderr}");
}
