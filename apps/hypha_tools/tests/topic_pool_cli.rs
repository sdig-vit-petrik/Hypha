//! `hypha topic pool` answers from the rule of the transport and needs no bus (issue 241).
#![cfg(test)]

use std::process::Command;

fn run(arguments: &[&str]) -> (Option<i32>, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_hypha"))
        .args(["topic", "pool"])
        .args(arguments)
        .output()
        .expect("run hypha topic pool");
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
    (output.status.code(), text(output.stdout), text(output.stderr))
}

#[test]
fn it_gives_the_pool_of_a_5_mp_mono8_camera_by_the_documented_rule() {
    let (code, stdout, stderr) =
        run(&["--payload", "5000048", "--publishers", "1", "--subscribers", "2", "--depth", "2"]);
    assert_eq!(code, Some(0), "{stderr}");
    assert!(stdout.contains("11 samples of 5000104 bytes"), "{stdout}");
    assert!(stdout.contains("= 55001144 bytes (52.45 MB)"), "{stdout}");
}

#[test]
fn a_count_it_does_not_give_is_one_subscriber_of_the_default_queue() {
    let (code, stdout, stderr) = run(&["--payload", "1800000"]);
    assert_eq!(code, Some(0), "{stderr}");
    assert!(stdout.contains("37 samples"), "{stdout}");
    assert!(stdout.contains("63.52 MB"), "{stdout}");
}

#[test]
fn a_depth_of_zero_is_refused() {
    let (code, stdout, stderr) = run(&["--payload", "10", "--depth", "0"]);
    assert_eq!(code, Some(1), "{stdout}");
    assert!(stderr.contains("a depth of 0 is outside 1 to 256"), "{stderr}");
}
