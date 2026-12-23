//! Messages on a chunk boundary, and a pass that ends on the grid or off it.

use super::*;

#[test]
fn a_message_on_a_chunk_boundary_goes_out_before_the_clock_that_closes_it() {
    let start = start_nanos();
    // At the start, twice at one boundary, and last on the grid.
    let messages = [(0, 1), (100, 2), (100, 3), (200, 4), (300, 5)];
    let path = recording_path("boundary");
    write_recording(&path, start, &messages);

    let bus = BusNode::new(PARTICIPANT).expect("the participant's bus");
    // This test opens the topic first.
    let data_md5 =
        hypha_sdk::md5::md5_from_definition("std_msgs/UInt8", "uint8 data\n").expect("MD5");
    let _data_opener = bus
        .publish_raw(DATA_TOPIC, "std_msgs/UInt8", &data_md5, "uint8 data\n")
        .expect("the data topic's opener");
    let mut data = bus
        .subscribe_raw_with_schema(
            DATA_TOPIC,
            "std_msgs/UInt8",
            "",
            hypha_sdk::SubscriberOptions::default().keeping(8),
        )
        .expect("a data subscriber");
    let mut responder = Responder::new(&bus, PARTICIPANT);
    let mut child = spawn_player(&path, &["--nodes", PARTICIPANT, "--rate", "max"]);
    let run = serve(&mut child, &mut responder, &mut data, Policy::Always, |_| false);
    let status = run.status.expect("the child exits");
    std::fs::remove_file(&path).expect("remove the recording");
    assert!(status.success(), "the replay succeeds");

    // The messages at 100 ms go out before /clock 100 ms, the message at the start after
    // the start barrier's clock, and the pass ends at the first boundary after its last
    // message.
    let boundaries: Vec<u64> = [0, 100, 200, 300, 400].iter().map(|ms| at(start, *ms)).collect();
    assert_eq!(clock_values(&run.trace), boundaries);
    let timed: Vec<(u64, u8)> =
        messages.iter().map(|(offset, value)| (at(start, *offset), *value)).collect();
    assert_message_order(&run.trace, &timed);
}

#[test]
fn a_window_that_ends_off_the_chunk_grid_ends_the_clock_at_its_end() {
    let start = start_nanos();
    let path = recording_path("off_grid_end");
    write_recording(&path, start, &MESSAGES);

    let bus = BusNode::new(PARTICIPANT).expect("the participant's bus");
    // This test opens the topic first.
    let data_md5 =
        hypha_sdk::md5::md5_from_definition("std_msgs/UInt8", "uint8 data\n").expect("MD5");
    let _data_opener = bus
        .publish_raw(DATA_TOPIC, "std_msgs/UInt8", &data_md5, "uint8 data\n")
        .expect("the data topic's opener");
    let mut data = bus
        .subscribe_raw_with_schema(
            DATA_TOPIC,
            "std_msgs/UInt8",
            "",
            hypha_sdk::SubscriberOptions::default().keeping(8),
        )
        .expect("a data subscriber");
    let mut responder = Responder::new(&bus, PARTICIPANT);
    // The window ends at 450 ms, which is not a chunk boundary. The last clock is 450 ms, not 500.
    let mut child = spawn_player(
        &path,
        &["--nodes", PARTICIPANT, "--rate", "max", "--end-utc", "2026-10-08T12:00:00.450Z"],
    );
    let run = serve(&mut child, &mut responder, &mut data, Policy::Always, |_| false);
    let status = run.status.expect("the child exits");
    std::fs::remove_file(&path).expect("remove the recording");
    assert!(status.success(), "the replay succeeds");

    let boundaries: Vec<u64> =
        [0, 100, 200, 300, 400, 450].iter().map(|ms| at(start, *ms)).collect();
    assert_eq!(clock_values(&run.trace), boundaries);
    assert_message_order(&run.trace, &messages_at(start));
}

#[test]
fn a_tie_on_two_topics_at_a_boundary_goes_out_before_its_clock() {
    const OTHER_TOPIC: &str = "/flow_data_other";
    let start = start_nanos();
    let messages =
        [(0, 1, DATA_TOPIC), (100, 2, DATA_TOPIC), (100, 3, OTHER_TOPIC), (150, 4, OTHER_TOPIC)];
    let path = recording_path("tie");
    write_on_topics(&path, start, &messages);

    let bus = BusNode::new(PARTICIPANT).expect("the participant's bus");
    let (_opener, data) = open_data(&bus);
    let (_other_opener, other) = open_topic(&bus, OTHER_TOPIC);
    let mut data = [data, other];
    let mut responder = Responder::new(&bus, PARTICIPANT);
    let mut child = spawn_player(&path, &["--nodes", PARTICIPANT, "--rate", "max"]);
    let run = serve_topics(&mut child, &mut responder, &mut data, Policy::Always, |_| false);
    let status = run.status.expect("the child exits");
    std::fs::remove_file(&path).expect("remove the recording");
    assert!(status.success(), "the replay succeeds");

    // Both messages at 100 ms, one on each topic, are out before /clock 100 ms.
    let boundaries: Vec<u64> = [0, 100, 200].iter().map(|ms| at(start, *ms)).collect();
    assert_eq!(clock_values(&run.trace), boundaries);
    assert_eq!(run.trace.data.len(), messages.len(), "every message went out");
    let timed: Vec<(u64, u8)> =
        messages.iter().map(|(offset, value, _)| (at(start, *offset), *value)).collect();
    assert_in_its_chunk(&run.trace, &timed);
}

#[test]
fn a_window_that_ends_after_a_last_message_on_the_grid_closes_that_boundary_first() {
    let start = start_nanos();
    let messages = [(0, 1), (150, 2), (300, 3)];
    let path = recording_path("grid_end_window");
    write_recording(&path, start, &messages);

    let bus = BusNode::new(PARTICIPANT).expect("the participant's bus");
    let (_opener, mut data) = open_data(&bus);
    let mut responder = Responder::new(&bus, PARTICIPANT);
    let mut child = spawn_player(
        &path,
        &["--nodes", PARTICIPANT, "--rate", "max", "--end-utc", "2026-10-08T12:00:00.350Z"],
    );
    let run = serve(&mut child, &mut responder, &mut data, Policy::Always, |_| false);
    let status = run.status.expect("the child exits");
    std::fs::remove_file(&path).expect("remove the recording");
    assert!(status.success(), "the replay succeeds");

    // The message at 300 ms is closed by /clock 300 ms; the window's end, 350 ms, ends the pass.
    let boundaries: Vec<u64> = [0, 100, 200, 300, 350].iter().map(|ms| at(start, *ms)).collect();
    assert_eq!(clock_values(&run.trace), boundaries);
    let timed: Vec<(u64, u8)> =
        messages.iter().map(|(offset, value)| (at(start, *offset), *value)).collect();
    assert_message_order(&run.trace, &timed);
}

#[test]
fn a_loop_ends_each_pass_after_a_last_message_on_the_grid() {
    let start = start_nanos();
    let messages = [(0, 1), (150, 2), (300, 3)];
    let path = recording_path("grid_end_loop");
    write_recording(&path, start, &messages);

    let bus = BusNode::new(PARTICIPANT).expect("the participant's bus");
    let (_opener, mut data) = open_data(&bus);
    let mut responder = Responder::new(&bus, PARTICIPANT);
    let mut child = spawn_player(&path, &["--nodes", PARTICIPANT, "--rate", "max", "--loop"]);
    let wanted = 2 * messages.len();
    let run = serve(&mut child, &mut responder, &mut data, Policy::Always, |trace| {
        trace.data.len() >= wanted
    });
    assert!(run.status.is_none(), "the loop keeps playing until stopped");
    let _ = child.kill();
    let _ = child.wait();
    std::fs::remove_file(&path).expect("remove the recording");

    // The first pass closes 300 ms with its last message, ends at 400 ms, and only then
    // goes back to the start.
    let values = clock_values(&run.trace);
    let pass: Vec<u64> = [0, 100, 200, 300, 400, 0].iter().map(|ms| at(start, *ms)).collect();
    assert_eq!(values.get(..pass.len()), Some(&pass[..]), "{values:?}");
    let (_, last_sent) = run.trace.data.get(2).copied().expect("the last message of pass one");
    let closing = first_sent(&run.trace, at(start, 300)).expect("the clock at the last message");
    assert!(last_sent < closing, "the last message went out after the clock that closes it");
}
